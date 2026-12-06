//! Pure-Rust incremental vertical scroll-capture frame aligner and stitcher.

use std::collections::VecDeque;

use crate::coords::PhysicalSize;
use crate::image::RgbaImageData;

/// Maximum stitched physical height (`32,768` px) to bound memory usage during
/// long scrolling captures (~150 MB at 1200px width).
pub const MAX_SCROLL_HEIGHT_PX: u32 = 32_768;

/// Result of attempting to stitch a newly captured frame onto a [`ScrollStitcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAppendOutcome {
    /// New rows were aligned and appended to the stitched image.
    Stitched {
        /// Newly appended physical pixel rows.
        added_rows: u32,
        /// Updated total stitched height in physical pixels.
        total_height: u32,
    },
    /// Frame was identical to the previous frame (no scroll occurred).
    NoScroll,
    /// Frame did not match any valid overlap or had incompatible dimensions.
    Mismatch,
}

/// Largest mean absolute channel difference accepted as a valid alignment.
const MAX_ACCEPT_MAD: f64 = 14.0;
/// Candidates within this MAD of the best are treated as equally good.
const AMBIGUITY_MARGIN: f64 = 0.75;

/// Incrementally stitches overlapping vertical scroll frames (both downward and
/// upward) into one tall [`RgbaImageData`].
///
/// Stores newly revealed strips in a [`VecDeque`] so both downward appends and
/// upward prepends run in `O(delta_rows)` with zero copying of previously
/// captured strips.
#[derive(Debug, Clone)]
pub struct ScrollStitcher {
    width: u32,
    frame_height: u32,
    total_height: u32,
    strips: VecDeque<Vec<u8>>,
    top_frame: Vec<u8>,
    bottom_frame: Vec<u8>,
    frame_count: usize,
    mismatch_count: usize,
}

impl ScrollStitcher {
    /// Initializes a stitcher with the initial `first_frame`.
    #[must_use]
    pub fn new(first_frame: &RgbaImageData) -> Self {
        let mut strips = VecDeque::with_capacity(64);
        strips.push_back(first_frame.rgba.clone());
        Self {
            width: first_frame.size.width,
            frame_height: first_frame.size.height,
            total_height: first_frame.size.height,
            strips,
            top_frame: first_frame.rgba.clone(),
            bottom_frame: first_frame.rgba.clone(),
            frame_count: 1,
            mismatch_count: 0,
        }
    }

    /// Returns the number of stitched frames so far (including the initial frame).
    #[must_use]
    pub const fn frame_count(&self) -> usize {
        self.frame_count
    }

    /// Returns how many frames could not be aligned (e.g. scrolled too fast).
    #[must_use]
    pub const fn mismatch_count(&self) -> usize {
        self.mismatch_count
    }

    /// Returns the current total stitched dimensions in physical pixels.
    #[must_use]
    pub const fn size(&self) -> PhysicalSize {
        PhysicalSize::new(self.width, self.total_height)
    }

    /// Returns a cloned [`RgbaImageData`] of the stitched result so far.
    #[must_use]
    pub fn to_image(&self) -> RgbaImageData {
        let total_bytes = (self.width as usize) * (self.total_height as usize) * 4;
        let mut rgba = Vec::with_capacity(total_bytes);
        for strip in &self.strips {
            rgba.extend_from_slice(strip);
        }
        RgbaImageData {
            size: self.size(),
            rgba,
        }
    }

    /// Consumes the stitcher and returns the final [`RgbaImageData`].
    #[must_use]
    pub fn into_image(mut self) -> RgbaImageData {
        let size = self.size();
        if self.strips.len() == 1
            && let Some(only) = self.strips.pop_front()
        {
            return RgbaImageData { size, rgba: only };
        }
        let total_bytes = (self.width as usize) * (self.total_height as usize) * 4;
        let mut rgba = Vec::with_capacity(total_bytes);
        while let Some(strip) = self.strips.pop_front() {
            rgba.extend_from_slice(&strip);
        }
        RgbaImageData { size, rgba }
    }

    /// Attempts to align `next` vertically below the previous frame and append
    /// only the newly revealed bottom rows.
    pub fn append_frame(&mut self, next: &RgbaImageData) -> ScrollAppendOutcome {
        if next.size.width != self.width
            || next.size.height != self.frame_height
            || self.width == 0
            || self.frame_height < 16
        {
            return ScrollAppendOutcome::Mismatch;
        }

        // Fast check: identical to either boundary frame means no new scroll edge.
        if row_band_mad(
            &self.bottom_frame,
            &next.rgba,
            self.width,
            self.frame_height,
            0,
        ) < 1.0
            || row_band_mad(
                &self.top_frame,
                &next.rgba,
                self.width,
                self.frame_height,
                0,
            ) < 1.0
        {
            return ScrollAppendOutcome::NoScroll;
        }

        let max_dy = (self.frame_height * 4) / 5;
        let min_dy = 4.min(max_dy);
        let (w, h) = (self.width, self.frame_height);

        // 1. Downward scroll: `bottom_frame[y + dy] == next[y]`.
        let (best_down_dy, best_down_mad) =
            best_alignment(&self.bottom_frame, &next.rgba, w, h, min_dy, max_dy);
        // 2. Upward scroll: `next[y + dy] == top_frame[y]`.
        let (best_up_dy, best_up_mad) =
            best_alignment(&next.rgba, &self.top_frame, w, h, min_dy, max_dy);

        let row_bytes = self.width as usize * 4;
        if best_down_dy > 0 && best_down_mad <= MAX_ACCEPT_MAD && best_down_mad <= best_up_mad {
            let remaining = MAX_SCROLL_HEIGHT_PX.saturating_sub(self.total_height);
            if remaining == 0 {
                return ScrollAppendOutcome::NoScroll;
            }
            let add_rows = best_down_dy.min(remaining);
            let src_start = (self.frame_height - add_rows) as usize * row_bytes;
            self.strips.push_back(next.rgba[src_start..].to_vec());
            self.total_height += add_rows;
            self.bottom_frame.clone_from(&next.rgba);
            self.frame_count += 1;

            ScrollAppendOutcome::Stitched {
                added_rows: add_rows,
                total_height: self.total_height,
            }
        } else if best_up_dy > 0 && best_up_mad <= MAX_ACCEPT_MAD {
            let remaining = MAX_SCROLL_HEIGHT_PX.saturating_sub(self.total_height);
            if remaining == 0 {
                return ScrollAppendOutcome::NoScroll;
            }
            let add_rows = best_up_dy.min(remaining);
            let new_top_bytes = add_rows as usize * row_bytes;
            self.strips.push_front(next.rgba[..new_top_bytes].to_vec());
            self.total_height += add_rows;
            self.top_frame.clone_from(&next.rgba);
            self.frame_count += 1;

            ScrollAppendOutcome::Stitched {
                added_rows: add_rows,
                total_height: self.total_height,
            }
        } else {
            self.mismatch_count += 1;
            ScrollAppendOutcome::Mismatch
        }
    }
}

/// Finds the vertical offset in `min_dy..=max_dy` that best aligns `prev` with
/// `next`, returning `(dy, mad)`; `dy == 0` means no candidate was usable.
///
/// Repeating content (tables, lists) yields several near-equal minima. Frames
/// are polled quickly, so the smallest offset within [`AMBIGUITY_MARGIN`] of the
/// best score wins.
fn best_alignment(
    prev: &[u8],
    next: &[u8],
    width: u32,
    frame_h: u32,
    min_dy: u32,
    max_dy: u32,
) -> (u32, f64) {
    // Zero-allocation two-pass alignment: find the global minimum MAD, then
    // return the smallest `dy` within `AMBIGUITY_MARGIN` of that minimum.
    let mut best = f64::INFINITY;
    let mut best_dy = 0_u32;
    for dy in min_dy..=max_dy {
        let mad = row_band_mad(prev, next, width, frame_h, dy);
        if mad < best {
            best = mad;
            best_dy = dy;
        }
    }
    if !best.is_finite() {
        return (0, f64::INFINITY);
    }
    let threshold = best + AMBIGUITY_MARGIN;
    for dy in min_dy..best_dy {
        let mad = row_band_mad(prev, next, width, frame_h, dy);
        if mad <= threshold {
            return (dy, mad);
        }
    }
    (best_dy, best)
}

/// Computes the mean absolute channel difference between `prev[y + dy]` and
/// `next[y]` across the interior overlap band (skipping 12% top/bottom margins
/// so sticky headers/footers do not confuse alignment).
fn row_band_mad(prev: &[u8], next: &[u8], width: u32, frame_h: u32, dy: u32) -> f64 {
    let overlap_h = frame_h.saturating_sub(dy);
    if overlap_h < 8 {
        return f64::INFINITY;
    }
    let margin = (frame_h / 8).max(1);
    let y_start = margin;
    let y_end = overlap_h.saturating_sub(margin);
    if y_end <= y_start {
        return f64::INFINITY;
    }

    let stride_px = (width / 20).max(1) as usize;
    let row_step = ((y_end - y_start) / 24).max(1);
    let row_bytes = width as usize * 4;
    let mut sum = 0_u64;
    let mut count = 0_u64;

    let mut y = y_start;
    while y < y_end {
        let prev_row = (y + dy) as usize * row_bytes;
        let next_row = y as usize * row_bytes;
        let mut x = 0_usize;
        while x < width as usize {
            let p_idx = prev_row + x * 4;
            let n_idx = next_row + x * 4;
            sum += u64::from(prev[p_idx].abs_diff(next[n_idx]));
            sum += u64::from(prev[p_idx + 1].abs_diff(next[n_idx + 1]));
            sum += u64::from(prev[p_idx + 2].abs_diff(next[n_idx + 2]));
            count += 3;
            x += stride_px;
        }
        y += row_step;
    }

    if count == 0 {
        f64::INFINITY
    } else {
        sum as f64 / count as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_tall_page(w: u32, h: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            // Unique non-repeating pattern per row so alignment is unambiguous.
            let r = ((y * 7) % 251) as u8;
            let g = ((y * 13 + 40) % 251) as u8;
            let b = ((y * 19 + 90) % 251) as u8;
            for x in 0..w {
                let dx = (x % 17) as u8;
                buf.extend_from_slice(&[r.wrapping_add(dx), g, b, 255]);
            }
        }
        buf
    }

    fn slice_frame(tall: &[u8], w: u32, y_offset: u32, frame_h: u32) -> RgbaImageData {
        let row_bytes = w as usize * 4;
        let start = y_offset as usize * row_bytes;
        let end = start + frame_h as usize * row_bytes;
        RgbaImageData {
            size: PhysicalSize::new(w, frame_h),
            rgba: tall[start..end].to_vec(),
        }
    }

    #[test]
    fn scroll_stitcher_aligns_overlapping_frames_and_rejects_duplicates() {
        let tall = synthetic_tall_page(80, 260);
        let f0 = slice_frame(&tall, 80, 0, 120);
        let f1 = slice_frame(&tall, 80, 50, 120);
        let f2 = slice_frame(&tall, 80, 110, 120);

        let mut stitcher = ScrollStitcher::new(&f0);
        assert_eq!(stitcher.append_frame(&f0), ScrollAppendOutcome::NoScroll);
        assert_eq!(
            stitcher.append_frame(&f1),
            ScrollAppendOutcome::Stitched {
                added_rows: 50,
                total_height: 170,
            }
        );
        assert_eq!(
            stitcher.append_frame(&f2),
            ScrollAppendOutcome::Stitched {
                added_rows: 60,
                total_height: 230,
            }
        );
        assert_eq!(stitcher.frame_count(), 3);

        let stitched = stitcher.into_image();
        assert_eq!(stitched.size, PhysicalSize::new(80, 230));
        assert_eq!(stitched.rgba, tall[..(230 * 80 * 4)]);
    }

    #[test]
    fn scroll_stitcher_supports_upward_and_downward_scrolling() {
        let tall = synthetic_tall_page(80, 260);
        // Start in the middle (y = 60..180), then scroll UP to y = 10..130 and DOWN to y = 110..230.
        let mid = slice_frame(&tall, 80, 60, 120);
        let up = slice_frame(&tall, 80, 10, 120);
        let down = slice_frame(&tall, 80, 110, 120);

        let mut stitcher = ScrollStitcher::new(&mid);
        assert_eq!(
            stitcher.append_frame(&up),
            ScrollAppendOutcome::Stitched {
                added_rows: 50,
                total_height: 170,
            }
        );
        assert_eq!(
            stitcher.append_frame(&down),
            ScrollAppendOutcome::Stitched {
                added_rows: 50,
                total_height: 220,
            }
        );

        let stitched = stitcher.into_image();
        assert_eq!(stitched.size, PhysicalSize::new(80, 220));
        assert_eq!(stitched.rgba, tall[(10 * 80 * 4)..(230 * 80 * 4)]);
    }
}
