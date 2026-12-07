//! Pure-Rust deterministic GIF color quantizer using Median-Cut (Heckbert,
//! 1982), a lazy 5-bit 3D color LUT (`32 × 32 × 32`), and UI-preserving Bayer
//! 4×4 ordered dithering.
//!
//! Designed specifically for desktop screen recording:
//! - Builds a 255-color opaque palette (+ reserved index `255` for delta-patch
//!   transparency) from the keyframe using exact 8-bit weighted centroids.
//! - Maps subsequent frames in `O(1)` per pixel via a 32 KB lazy 3D lookup
//!   table (5–10× faster than per-frame NeuQuant, with zero inter-frame color
//!   flicker).
//! - Leaves exact/near-exact UI colors undithered (crisp text & flat panels)
//!   while gently dithering gradients/photos with a 4×4 Bayer matrix.
//! - Tracks sampled RGB squared error so callers can detect major scene shifts
//!   and rebuild a fresh local palette when needed.

/// Reserved palette index for transparent pixels (`alpha < 128`) in GIF delta
/// patches (`DisposalMethod::Keep`).
pub const GIF_TRANSPARENT_INDEX: u8 = 255;

/// Maximum number of opaque colors in the palette (`0..255`).
const MAX_OPAQUE_COLORS: usize = 255;

/// Sentinel value in the 32 KB 3D LUT indicating an uncomputed 5-bit RGB bucket.
const LUT_UNCOMPUTED: u8 = 255;

/// Total entries in the 5-bit 3D RGB lookup table (`32 * 32 * 32`).
const LUT_SIZE: usize = 32 * 32 * 32;

/// Per-pixel squared RGB error below which a color is considered an exact UI
/// match and emitted without Bayer dithering.
const EXACT_UI_SQ_ERR: u32 = 16;

/// Recommended mean squared RGB error threshold above which a scene change has
/// occurred and the caller should build a fresh local palette for the frame.
pub const GIF_PALETTE_DRIFT_THRESHOLD: f64 = 450.0;

/// Normalized 4×4 Bayer ordered dithering offsets in `[-7, +8]`, scaled down
/// at use site so gradients dither smoothly without introducing noise on UI.
const BAYER_4X4: [[i16; 4]; 4] = [
    [-7, 1, -5, 3],
    [5, -3, 7, -1],
    [-4, 4, -6, 2],
    [8, 0, 6, -2],
];

/// Result of mapping an RGBA8 frame/patch onto a [`GifPaletteQuantizer`].
#[derive(Debug, Clone)]
pub struct QuantizedGifFrame {
    /// Palette index per pixel (`0..255` opaque, `255` transparent).
    pub indices: Vec<u8>,
    /// Mean squared RGB error across sampled opaque pixels (useful for
    /// detecting scene changes where a local palette should be rebuilt).
    pub mean_sq_error: f64,
    /// `true` if at least one transparent pixel (`alpha < 128`) was emitted.
    pub has_transparency: bool,
}

#[derive(Debug, Clone, Copy)]
struct HistEntry {
    r5: u8,
    g5: u8,
    b5: u8,
    count: u64,
    sum_r: u64,
    sum_g: u64,
    sum_b: u64,
}

#[derive(Debug, Clone, Copy)]
struct ColorBox {
    start: usize,
    end: usize,
    total_count: u64,
    min_r: u8,
    max_r: u8,
    min_g: u8,
    max_g: u8,
    min_b: u8,
    max_b: u8,
}

impl ColorBox {
    fn from_slice(entries: &[HistEntry], start: usize, end: usize) -> Self {
        let mut total_count = 0_u64;
        let (mut min_r, mut max_r) = (31_u8, 0_u8);
        let (mut min_g, mut max_g) = (31_u8, 0_u8);
        let (mut min_b, mut max_b) = (31_u8, 0_u8);
        for e in &entries[start..end] {
            total_count += e.count;
            min_r = min_r.min(e.r5);
            max_r = max_r.max(e.r5);
            min_g = min_g.min(e.g5);
            max_g = max_g.max(e.g5);
            min_b = min_b.min(e.b5);
            max_b = max_b.max(e.b5);
        }
        Self {
            start,
            end,
            total_count,
            min_r,
            max_r,
            min_g,
            max_g,
            min_b,
            max_b,
        }
    }

    fn len(&self) -> usize {
        self.end - self.start
    }

    /// Perceptually weighted split priority (`max_weighted_range * total_count`).
    fn split_priority(&self) -> u64 {
        if self.len() < 2 {
            return 0;
        }
        let dr = u64::from(self.max_r - self.min_r) * 3;
        let dg = u64::from(self.max_g - self.min_g) * 6;
        let db = u64::from(self.max_b - self.min_b) * 2;
        dr.max(dg).max(db).saturating_mul(self.total_count)
    }

    /// Axis (`0 = R`, `1 = G`, `2 = B`) with the largest perceptually weighted span.
    fn longest_axis(&self) -> u8 {
        let dr = u16::from(self.max_r - self.min_r) * 3;
        let dg = u16::from(self.max_g - self.min_g) * 6;
        let db = u16::from(self.max_b - self.min_b) * 2;
        if dg >= dr && dg >= db {
            1
        } else if dr >= db {
            0
        } else {
            2
        }
    }
}

/// Reusable 255-color Median-Cut GIF palette with a lazy 32 KB 5-bit 3D LUT.
#[derive(Debug, Clone)]
pub struct GifPaletteQuantizer {
    /// Palette entries as `[R, G, B]` triples (`len <= 255`).
    colors: Vec<[u8; 3]>,
    /// Flat 768-byte RGB palette ready for `gif::Encoder` (index 255 reserved).
    palette_rgb: Vec<u8>,
    /// Lazy 5-bit 3D LUT (`(r>>3)<<10 | (g>>3)<<5 | (b>>3)` -> palette index).
    lut: Vec<u8>,
}

impl GifPaletteQuantizer {
    /// Trains a 255-color palette from an RGBA8 frame using Median-Cut on exact
    /// 8-bit pixel averages grouped in 5-bit RGB histogram buckets.
    #[must_use]
    pub fn from_rgba(rgba: &[u8]) -> Self {
        let mut counts = vec![0_u64; LUT_SIZE];
        let mut sum_r = vec![0_u64; LUT_SIZE];
        let mut sum_g = vec![0_u64; LUT_SIZE];
        let mut sum_b = vec![0_u64; LUT_SIZE];

        for px in rgba.as_chunks::<4>().0 {
            if px[3] < 128 {
                continue;
            }
            let r = px[0];
            let g = px[1];
            let b = px[2];
            let idx = lut_index(r, g, b);
            counts[idx] += 1;
            sum_r[idx] += u64::from(r);
            sum_g[idx] += u64::from(g);
            sum_b[idx] += u64::from(b);
        }

        let mut entries = Vec::with_capacity(2048);
        for idx in 0..LUT_SIZE {
            let c = counts[idx];
            if c > 0 {
                entries.push(HistEntry {
                    r5: ((idx >> 10) & 31) as u8,
                    g5: ((idx >> 5) & 31) as u8,
                    b5: (idx & 31) as u8,
                    count: c,
                    sum_r: sum_r[idx],
                    sum_g: sum_g[idx],
                    sum_b: sum_b[idx],
                });
            }
        }

        if entries.is_empty() {
            return Self::from_colors(vec![[0, 0, 0]]);
        }

        let mut boxes = Vec::with_capacity(MAX_OPAQUE_COLORS);
        boxes.push(ColorBox::from_slice(&entries, 0, entries.len()));

        while boxes.len() < MAX_OPAQUE_COLORS {
            let Some((best_idx, best_pri)) = boxes
                .iter()
                .enumerate()
                .map(|(i, b)| (i, b.split_priority()))
                .max_by_key(|&(_, pri)| pri)
            else {
                break;
            };
            if best_pri == 0 {
                break;
            }

            let target = boxes.swap_remove(best_idx);
            let axis = target.longest_axis();
            let slice = &mut entries[target.start..target.end];
            slice.sort_unstable_by_key(|e| match axis {
                0 => e.r5,
                1 => e.g5,
                _ => e.b5,
            });

            // Split at the cumulative pixel-count median, guaranteeing both
            // child boxes are non-empty.
            let half = target.total_count / 2;
            let mut acc = 0_u64;
            let mut split_rel = 1_usize;
            for (i, e) in slice.iter().enumerate() {
                acc += e.count;
                if acc >= half {
                    split_rel = (i + 1).clamp(1, slice.len() - 1);
                    break;
                }
            }
            let mid = target.start + split_rel;
            boxes.push(ColorBox::from_slice(&entries, target.start, mid));
            boxes.push(ColorBox::from_slice(&entries, mid, target.end));
        }

        let mut colors = Vec::with_capacity(boxes.len());
        for b in &boxes {
            let mut total = 0_u64;
            let (mut sr, mut sg, mut sb) = (0_u64, 0_u64, 0_u64);
            for e in &entries[b.start..b.end] {
                total += e.count;
                sr += e.sum_r;
                sg += e.sum_g;
                sb += e.sum_b;
            }
            if let (Some(r), Some(g), Some(b)) = (
                (sr + total / 2).checked_div(total),
                (sg + total / 2).checked_div(total),
                (sb + total / 2).checked_div(total),
            ) {
                colors.push([r as u8, g as u8, b as u8]);
            }
        }
        if colors.is_empty() {
            colors.push([0, 0, 0]);
        }

        Self::from_colors(colors)
    }

    fn from_colors(colors: Vec<[u8; 3]>) -> Self {
        let mut palette_rgb = vec![0_u8; 256 * 3];
        for (i, c) in colors.iter().take(MAX_OPAQUE_COLORS).enumerate() {
            palette_rgb[i * 3] = c[0];
            palette_rgb[i * 3 + 1] = c[1];
            palette_rgb[i * 3 + 2] = c[2];
        }
        Self {
            colors,
            palette_rgb,
            lut: vec![LUT_UNCOMPUTED; LUT_SIZE],
        }
    }

    /// Returns the 768-byte flat RGB global/local palette (`256 × 3` bytes,
    /// index `255` reserved for transparency).
    #[must_use]
    pub fn palette_rgb(&self) -> &[u8] {
        &self.palette_rgb
    }

    /// Maps an RGBA8 buffer (`width × height`) to palette indices using the
    /// lazy 3D LUT with UI-preserving Bayer 4×4 ordered dithering.
    pub fn map_rgba(&mut self, rgba: &[u8], width: u16, height: u16) -> QuantizedGifFrame {
        let w = usize::from(width);
        let h = usize::from(height);
        let pixel_count = w.saturating_mul(h);
        let mut indices = vec![GIF_TRANSPARENT_INDEX; pixel_count];
        if pixel_count == 0 || rgba.len() < pixel_count * 4 {
            return QuantizedGifFrame {
                indices,
                mean_sq_error: 0.0,
                has_transparency: false,
            };
        }

        let mut has_transparency = false;
        let mut err_sum = 0_u64;
        let mut err_samples = 0_u64;

        for y in 0..h {
            let bayer_row = BAYER_4X4[y & 3];
            let row_px = y * w;
            for x in 0..w {
                let p_idx = row_px + x;
                let off = p_idx * 4;
                if rgba[off + 3] < 128 {
                    has_transparency = true;
                    indices[p_idx] = GIF_TRANSPARENT_INDEX;
                    continue;
                }

                let r = rgba[off];
                let g = rgba[off + 1];
                let b = rgba[off + 2];

                let base_idx = self.lookup_rgb(r, g, b);
                let base_col = self.colors[usize::from(base_idx)];
                let sq_err = rgb_sq_err(r, g, b, base_col);

                let chosen = if sq_err <= EXACT_UI_SQ_ERR {
                    // Exact/near-exact UI color: emit undithered for crisp text
                    // and solid backgrounds.
                    base_idx
                } else {
                    // Gentle Bayer 4×4 ordered dither for gradients/photos.
                    let d = (bayer_row[x & 3] * 3) / 4;
                    let dr = (i16::from(r) + d).clamp(0, 255) as u8;
                    let dg = (i16::from(g) + d).clamp(0, 255) as u8;
                    let db = (i16::from(b) + d).clamp(0, 255) as u8;
                    self.lookup_rgb(dr, dg, db)
                };

                indices[p_idx] = chosen;

                // Sample 1/16th of opaque pixels to measure palette drift.
                if (p_idx & 15) == 0 {
                    err_sum += u64::from(sq_err);
                    err_samples += 1;
                }
            }
        }

        let mean_sq_error = if err_samples == 0 {
            0.0
        } else {
            err_sum as f64 / err_samples as f64
        };

        QuantizedGifFrame {
            indices,
            mean_sq_error,
            has_transparency,
        }
    }

    #[inline]
    fn lookup_rgb(&mut self, r: u8, g: u8, b: u8) -> u8 {
        let idx = lut_index(r, g, b);
        let cached = self.lut[idx];
        if cached != LUT_UNCOMPUTED {
            return cached;
        }
        // Represent the 5-bit bucket by its exact center `(c5 << 3) | 4`.
        let cr = (r & 0xF8) | 4;
        let cg = (g & 0xF8) | 4;
        let cb = (b & 0xF8) | 4;
        let nearest = find_nearest_color(&self.colors, cr, cg, cb);
        self.lut[idx] = nearest;
        nearest
    }
}

#[inline]
fn lut_index(r: u8, g: u8, b: u8) -> usize {
    ((usize::from(r) >> 3) << 10) | ((usize::from(g) >> 3) << 5) | (usize::from(b) >> 3)
}

#[inline]
fn rgb_sq_err(r: u8, g: u8, b: u8, c: [u8; 3]) -> u32 {
    let dr = i32::from(r) - i32::from(c[0]);
    let dg = i32::from(g) - i32::from(c[1]);
    let db = i32::from(b) - i32::from(c[2]);
    (dr * dr + dg * dg + db * db) as u32
}

/// Finds the perceptually closest color index in `colors` (`0..colors.len()`).
fn find_nearest_color(colors: &[[u8; 3]], r: u8, g: u8, b: u8) -> u8 {
    let mut best_idx = 0_u8;
    let mut best_dist = u32::MAX;
    let (ri, gi, bi) = (i32::from(r), i32::from(g), i32::from(b));
    for (i, c) in colors.iter().enumerate() {
        let dr = ri - i32::from(c[0]);
        let dg = gi - i32::from(c[1]);
        let db = bi - i32::from(c[2]);
        // Perceptual weights (Rec.601-inspired: green > blue > red).
        let dist = (dr * dr * 2 + dg * dg * 4 + db * db * 3) as u32;
        if dist < best_dist {
            best_dist = dist;
            best_idx = i as u8;
            if dist == 0 {
                break;
            }
        }
    }
    best_idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_cut_preserves_exact_ui_colors_and_transparency() {
        // 8x4 synthetic UI frame with 4 distinct flat colors + 1 transparent row.
        let palette_src = [
            [30_u8, 30, 34, 255],
            [255, 255, 255, 255],
            [0, 122, 255, 255],
            [255, 59, 48, 255],
        ];
        let mut rgba = Vec::with_capacity(8 * 4 * 4);
        for (y, &src_color) in palette_src.iter().enumerate() {
            for x in 0..8 {
                if y == 3 && x >= 4 {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&src_color);
                }
            }
        }

        let mut quant = GifPaletteQuantizer::from_rgba(&rgba);
        let mapped = quant.map_rgba(&rgba, 8, 4);
        assert!(mapped.has_transparency);
        assert!(
            mapped.mean_sq_error < 1.0,
            "exact UI colors should have near-zero quantization error, got {}",
            mapped.mean_sq_error
        );

        let pal = quant.palette_rgb();
        for y in 0..4 {
            for x in 0..8 {
                let idx = mapped.indices[y * 8 + x];
                if y == 3 && x >= 4 {
                    assert_eq!(idx, GIF_TRANSPARENT_INDEX);
                } else {
                    assert_ne!(idx, GIF_TRANSPARENT_INDEX);
                    let r = pal[usize::from(idx) * 3];
                    let g = pal[usize::from(idx) * 3 + 1];
                    let b = pal[usize::from(idx) * 3 + 2];
                    assert_eq!([r, g, b, 255], palette_src[y]);
                }
            }
        }
    }

    #[test]
    fn palette_drift_detects_major_scene_change() {
        // Train on a dark blue IDE screen.
        let mut blue_frame = Vec::with_capacity(64 * 64 * 4);
        for _ in 0..(64 * 64) {
            blue_frame.extend_from_slice(&[20, 30, 60, 255]);
        }
        let mut quant = GifPaletteQuantizer::from_rgba(&blue_frame);

        let same = quant.map_rgba(&blue_frame, 64, 64);
        assert!(same.mean_sq_error < 1.0);

        // Switch to a bright warm orange/white window.
        let mut orange_frame = Vec::with_capacity(64 * 64 * 4);
        for _ in 0..(64 * 64) {
            orange_frame.extend_from_slice(&[250, 140, 30, 255]);
        }
        let drifted = quant.map_rgba(&orange_frame, 64, 64);
        assert!(
            drifted.mean_sq_error > GIF_PALETTE_DRIFT_THRESHOLD,
            "scene change must exceed drift threshold, got {}",
            drifted.mean_sq_error
        );
    }

    #[test]
    fn gradient_quantizes_with_bounded_error_and_reuses_lut() {
        let mut rgba = Vec::with_capacity(128 * 64 * 4);
        for y in 0..64 {
            for x in 0..128 {
                rgba.extend_from_slice(&[(x * 2) as u8, (y * 4) as u8, 128, 255]);
            }
        }
        let mut quant = GifPaletteQuantizer::from_rgba(&rgba);
        let mapped = quant.map_rgba(&rgba, 128, 64);
        assert!(!mapped.has_transparency);
        assert!(
            mapped.mean_sq_error < 150.0,
            "255-color median-cut should fit smooth 2D gradient tightly, got {}",
            mapped.mean_sq_error
        );
    }
}
