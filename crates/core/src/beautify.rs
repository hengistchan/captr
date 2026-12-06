//! Pure-Rust inline Beautify mode: gradient/solid/transparent backdrops,
//! analytical SDF rounded-corner clipping, and soft diffused drop shadows.

use crate::coords::PhysicalSize;
use crate::image::{RgbaColor, RgbaImageData};

/// Curated backdrop presets for inline Beautify mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BeautifyPreset {
    /// Cool ocean blue-to-teal diagonal gradient.
    #[default]
    Ocean,
    /// Warm sunset coral-to-amber diagonal gradient.
    Sunset,
    /// Deep neutral graphite-to-slate gradient.
    Graphite,
    /// Clean studio light gray-white gradient.
    Snow,
    /// Transparent background (padding, rounded corners, and shadow only).
    Transparent,
}

impl BeautifyPreset {
    /// Returns all presets in toolbar display order.
    #[must_use]
    pub const fn all() -> [Self; 5] {
        [
            Self::Ocean,
            Self::Sunset,
            Self::Graphite,
            Self::Snow,
            Self::Transparent,
        ]
    }

    /// Returns the stable config identifier for this preset.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Ocean => "ocean",
            Self::Sunset => "sunset",
            Self::Graphite => "graphite",
            Self::Snow => "snow",
            Self::Transparent => "transparent",
        }
    }

    /// Parses a preset from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "ocean" => Some(Self::Ocean),
            "sunset" => Some(Self::Sunset),
            "graphite" => Some(Self::Graphite),
            "snow" => Some(Self::Snow),
            "transparent" => Some(Self::Transparent),
            _ => None,
        }
    }

    /// Returns `(top_left_color, bottom_right_color)` for this preset.
    /// Returns `None` for [`Self::Transparent`].
    #[must_use]
    pub const fn gradient_colors(self) -> Option<(RgbaColor, RgbaColor)> {
        match self {
            Self::Ocean => Some((
                RgbaColor::new(56, 189, 248, 255),
                RgbaColor::new(37, 99, 235, 255),
            )),
            Self::Sunset => Some((
                RgbaColor::new(251, 146, 60, 255),
                RgbaColor::new(225, 29, 72, 255),
            )),
            Self::Graphite => Some((
                RgbaColor::new(63, 63, 70, 255),
                RgbaColor::new(24, 24, 27, 255),
            )),
            Self::Snow => Some((
                RgbaColor::new(244, 244, 245, 255),
                RgbaColor::new(212, 212, 216, 255),
            )),
            Self::Transparent => None,
        }
    }
}

/// Configuration for inline Beautify mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeautifyConfig {
    /// Whether Beautify framing is enabled on export and live preview.
    pub enabled: bool,
    /// Active backdrop preset.
    pub preset: BeautifyPreset,
    /// Outer padding around the screenshot in logical points.
    pub padding: u32,
    /// Rounded corner radius of the screenshot in logical points.
    pub corner_radius: u32,
    /// Whether to render a soft diffused drop shadow beneath the screenshot.
    pub shadow: bool,
}

impl Default for BeautifyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: BeautifyPreset::Ocean,
            padding: 40,
            corner_radius: 12,
            shadow: true,
        }
    }
}

/// Padding presets in logical points (`Compact`, `Standard`, `Spacious`).
pub const BEAUTIFY_PADDING_PRESETS: [u32; 3] = [24, 40, 64];

/// Corner-radius presets in logical points (`Sharp`, `Rounded`, `Soft`).
pub const BEAUTIFY_RADIUS_PRESETS: [u32; 3] = [0, 12, 20];

/// 4x4 Bayer threshold matrix (values `0..16`).
const BAYER_4X4: [f64; 16] = [
    0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0,
];

/// Composites `image` onto a beautified canvas with backdrop, padding,
/// analytical SDF rounded corners, and soft drop shadow.
#[must_use]
pub fn apply_beautify(
    image: &RgbaImageData,
    scale_factor: f64,
    config: &BeautifyConfig,
) -> RgbaImageData {
    if !config.enabled
        || image.size.width == 0
        || image.size.height == 0
        || !scale_factor.is_finite()
        || scale_factor <= 0.0
    {
        return image.clone();
    }

    let pad_px = ((f64::from(config.padding) * scale_factor).round() as u32).max(4);
    let out_w = image.size.width + pad_px * 2;
    let out_h = image.size.height + pad_px * 2;
    let mut out = vec![0u8; out_w as usize * out_h as usize * 4];

    let fg_w = f64::from(image.size.width);
    let fg_h = f64::from(image.size.height);
    let hw = fg_w * 0.5;
    let hh = fg_h * 0.5;
    let cx = f64::from(pad_px) + hw;
    let cy = f64::from(pad_px) + hh;
    let max_r = hw.min(hh);
    let radius = (f64::from(config.corner_radius) * scale_factor).clamp(0.0, max_r);

    let shadow_offset_y = 10.0 * scale_factor;
    let shadow_blur = (24.0 * scale_factor).max(4.0);
    let gradient = config.preset.gradient_colors();
    let denom_w = f64::from((out_w - 1).max(1));
    let denom_h = f64::from((out_h - 1).max(1));

    // Interior safe rectangle (strictly inside rounded corners) where opaque
    // foreground pixels can be copied directly without SDF or shadow math.
    let r_ceil = radius.ceil() as u32 + 1;
    let safe_x0 = pad_px + r_ceil;
    let safe_y0 = pad_px + r_ceil;
    let safe_x1 = (pad_px + image.size.width).saturating_sub(r_ceil);
    let safe_y1 = (pad_px + image.size.height).saturating_sub(r_ceil);

    for y in 0..out_h {
        let py = f64::from(y) + 0.5;
        let ty = f64::from(y) / denom_h;
        let row_base = y as usize * out_w as usize * 4;
        let in_safe_y = y >= safe_y0 && y < safe_y1;
        for x in 0..out_w {
            if in_safe_y && x >= safe_x0 && x < safe_x1 {
                let sx = (x - pad_px) as usize;
                let sy = (y - pad_px) as usize;
                let s_idx = (sy * image.size.width as usize + sx) * 4;
                if image.rgba[s_idx + 3] == 255 {
                    let idx = row_base + x as usize * 4;
                    out[idx..idx + 4].copy_from_slice(&image.rgba[s_idx..s_idx + 4]);
                    continue;
                }
            }
            let px = f64::from(x) + 0.5;
            let tx = f64::from(x) / denom_w;

            // 1. Backdrop pixel (linear diagonal gradient or transparent).
            let (mut br, mut bg, mut bb, mut ba) = if let Some((c0, c1)) = gradient {
                let t = (tx * 0.55 + ty * 0.45).clamp(0.0, 1.0);
                let inv = 1.0 - t;
                // 4x4 ordered dither (+-0.5 LSB) hides 8-bit gradient banding.
                let dither = (BAYER_4X4[(y as usize & 3) * 4 + (x as usize & 3)] - 7.5) / 16.0;
                (
                    f64::from(c0.r) * inv + f64::from(c1.r) * t + dither,
                    f64::from(c0.g) * inv + f64::from(c1.g) * t + dither,
                    f64::from(c0.b) * inv + f64::from(c1.b) * t + dither,
                    255.0,
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };

            // 2. Soft diffused drop shadow using rounded-box SDF falloff.
            if config.shadow {
                let d_shadow = sd_rounded_box(px - cx, py - (cy + shadow_offset_y), hw, hh, radius);
                if d_shadow < shadow_blur {
                    let norm = (d_shadow.max(0.0) / shadow_blur).clamp(0.0, 1.0);
                    let falloff = 1.0 - norm;
                    let shadow_alpha = 0.42 * falloff * falloff * falloff;
                    if ba > 0.0 {
                        let keep = 1.0 - shadow_alpha;
                        br *= keep;
                        bg *= keep;
                        bb *= keep;
                    } else {
                        ba = (shadow_alpha * 255.0).clamp(0.0, 255.0);
                    }
                }
            }

            // 3. Foreground screenshot clipped to anti-aliased rounded rectangle.
            let d_fg = sd_rounded_box(px - cx, py - cy, hw, hh, radius);
            if d_fg < 0.5 {
                let cov = (0.5 - d_fg).clamp(0.0, 1.0);
                let sx = (x as i32 - pad_px as i32).clamp(0, image.size.width as i32 - 1) as usize;
                let sy = (y as i32 - pad_px as i32).clamp(0, image.size.height as i32 - 1) as usize;
                let s_idx = (sy * image.size.width as usize + sx) * 4;
                let fg_a = (f64::from(image.rgba[s_idx + 3]) / 255.0) * cov;
                let inv_a = 1.0 - fg_a;
                let back_a = ba / 255.0;
                let out_a = fg_a + back_a * inv_a;
                if out_a > 0.0 {
                    // Straight-alpha "over" operator: weight each color by its
                    // own coverage, then un-premultiply (no dark fringes where
                    // the rounded corner meets a transparent shadow).
                    let back_w = back_a * inv_a;
                    br = (f64::from(image.rgba[s_idx]) * fg_a + br * back_w) / out_a;
                    bg = (f64::from(image.rgba[s_idx + 1]) * fg_a + bg * back_w) / out_a;
                    bb = (f64::from(image.rgba[s_idx + 2]) * fg_a + bb * back_w) / out_a;
                    ba = out_a * 255.0;
                }
            }

            let idx = row_base + x as usize * 4;
            out[idx] = br.round().clamp(0.0, 255.0) as u8;
            out[idx + 1] = bg.round().clamp(0.0, 255.0) as u8;
            out[idx + 2] = bb.round().clamp(0.0, 255.0) as u8;
            out[idx + 3] = ba.round().clamp(0.0, 255.0) as u8;
        }
    }

    RgbaImageData {
        size: PhysicalSize::new(out_w, out_h),
        rgba: out,
    }
}

/// Signed distance from `(px, py)` to an axis-aligned rounded box centered at
/// the origin with half-extents `(hw, hh)` and corner radius `r`.
#[inline]
fn sd_rounded_box(px: f64, py: f64, hw: f64, hh: f64, r: f64) -> f64 {
    let qx = px.abs() - (hw - r);
    let qy = py.abs() - (hh - r);
    let out_dist = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let in_dist = qx.max(qy).min(0.0);
    out_dist + in_dist - r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beautify_adds_padding_gradient_and_preserves_center_pixel() {
        let mut pixels = Vec::with_capacity(20 * 20 * 4);
        for _ in 0..(20 * 20) {
            pixels.extend_from_slice(&[240, 240, 240, 255]);
        }
        let fg = RgbaImageData {
            size: PhysicalSize::new(20, 20),
            rgba: pixels,
        };
        let cfg = BeautifyConfig {
            enabled: true,
            preset: BeautifyPreset::Ocean,
            padding: 10,
            corner_radius: 4,
            shadow: true,
        };
        let out = apply_beautify(&fg, 2.0, &cfg);
        // 20 + (10 * 2) * 2 = 60
        assert_eq!(out.size, PhysicalSize::new(60, 60));

        // Center pixel (30, 30) should be untouched foreground (240).
        let center_idx = (30 * 60 + 30) * 4;
        assert_eq!(out.rgba[center_idx], 240);

        // Top-left backdrop pixel (1, 1) should be near Ocean start (56, 189, 248).
        let bg_idx = (60 + 1) * 4;
        assert!(out.rgba[bg_idx + 2] > 220);
        assert_eq!(out.rgba[bg_idx + 3], 255);
    }

    #[test]
    fn disabled_beautify_returns_original_dimensions() {
        let fg = RgbaImageData {
            size: PhysicalSize::new(16, 12),
            rgba: vec![128; 16 * 12 * 4],
        };
        let cfg = BeautifyConfig::default();
        let out = apply_beautify(&fg, 2.0, &cfg);
        assert_eq!(out.size, PhysicalSize::new(16, 12));
    }
}
