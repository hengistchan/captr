//! Pure-Rust incremental vertical scroll-capture frame aligner and stitcher.
//!
//! Combines three mechanisms in pure Rust:
//! 1. **Dynamic-region masking** (`align.rs`): excludes static sidebars and
//!    sticky headers/footers detected at `dy = 0`.
//! 2. **Coarse-to-fine alignment + ZNCC verification** (`align.rs`): fast 1D
//!    row-signature search followed by 2D RGB MAD, exact ±2px refinement, and
//!    Zero-Mean Normalized Cross-Correlation (`ZNCC >= 0.85`).
//! 3. **Viewport tracking & invariant-safe splicing** (`mod.rs`): maintains
//!    `cursor_y` inside `[min_y, max_y]` so bounce-back or reverse scrolling
//!    never duplicates strips, and holds any detected sticky footer separately
//!    with an exact row-count invariant across consecutive scrolls.

mod align;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use crate::coords::PhysicalSize;
use crate::image::RgbaImageData;

use self::align::{
    AlignCtx, ZERO_SCROLL_MAD, align_bidirectional, align_one_way, detect_dynamic_region,
    has_small_shift_match, zero_shift_mad,
};

/// Maximum stitched physical height (`32,768` px) to bound memory usage during
/// long scrolling captures (~150 MB at 1200px width).
pub const MAX_SCROLL_HEIGHT_PX: u32 = 32_768;

/// Minimum vertical shift (physical pixels) before committing a stitched strip.
const MIN_STITCH_DY_PX: u32 = 16;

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
    /// Frame was identical to the previous frame, moved within already-captured
    /// bounds, or moved less than the minimum stitch step.
    NoScroll,
    /// Frame did not match any valid overlap or had incompatible dimensions.
    Mismatch,
}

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
    /// Optional sticky footer held separately so it is emitted once at the very
    /// bottom instead of being stamped repeatedly on every downward strip.
    trailing_footer: Vec<u8>,
    /// Exact height (in physical rows) of `trailing_footer` (`0` when empty).
    trailing_footer_rows: u32,
    /// Current viewport top coordinate relative to the initial frame (`0`).
    cursor_y: i64,
    /// Topmost covered viewport coordinate (`<= 0`).
    min_y: i64,
    /// Bottommost covered viewport coordinate (`>= 0`).
    max_y: i64,
    /// Most recently aligned frame at `cursor_y`.
    last_frame: Vec<u8>,
    /// Frame at `min_y`.
    top_frame: Vec<u8>,
    /// Frame at `max_y`.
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
            trailing_footer: Vec::new(),
            trailing_footer_rows: 0,
            cursor_y: 0,
            min_y: 0,
            max_y: 0,
            last_frame: first_frame.rgba.clone(),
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
        if !self.trailing_footer.is_empty() {
            rgba.extend_from_slice(&self.trailing_footer);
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
            && self.trailing_footer.is_empty()
            && let Some(only) = self.strips.pop_front()
        {
            return RgbaImageData { size, rgba: only };
        }
        let total_bytes = (self.width as usize) * (self.total_height as usize) * 4;
        let mut rgba = Vec::with_capacity(total_bytes);
        while let Some(strip) = self.strips.pop_front() {
            rgba.extend_from_slice(&strip);
        }
        if !self.trailing_footer.is_empty() {
            rgba.extend_from_slice(&self.trailing_footer);
        }
        RgbaImageData { size, rgba }
    }

    /// Attempts to align `next` vertically relative to the current viewport (or
    /// boundary frames) and append/prepend only newly revealed rows.
    pub fn append_frame(&mut self, next: &RgbaImageData) -> ScrollAppendOutcome {
        if next.size.width != self.width
            || next.size.height != self.frame_height
            || self.width == 0
            || self.frame_height < 16
        {
            return ScrollAppendOutcome::Mismatch;
        }

        let (w, h) = (self.width, self.frame_height);
        let max_dy = (h * 4) / 5;
        let min_dy = MIN_STITCH_DY_PX.min(max_dy).max(4.min(max_dy));

        // 1. Fast stationary check against current viewport `last_frame`.
        let region_last = detect_dynamic_region(&self.last_frame, &next.rgba, w, h);
        // Reject tiny localized patches (blinking caret, hover tooltip, spinner).
        if region_last.changed_row_ratio < 0.08 {
            return ScrollAppendOutcome::NoScroll;
        }
        let zero_mad_last = zero_shift_mad(&self.last_frame, &next.rgba, w, &region_last);
        if zero_mad_last < ZERO_SCROLL_MAD {
            return ScrollAppendOutcome::NoScroll;
        }

        let ctx_last = AlignCtx {
            prev: &self.last_frame,
            next: &next.rgba,
            width: w,
            frame_h: h,
            region: &region_last,
            zero_mad: zero_mad_last,
        };

        // 2. Primary alignment: track continuous motion relative to `last_frame`
        //    in both directions so bounce-back / reverse scrolling updates
        //    `cursor_y` smoothly without ever duplicating strips.
        if let Some((delta_y, _mad)) = align_bidirectional(&ctx_last, min_dy, max_dy) {
            let new_y = self.cursor_y + delta_y;
            self.cursor_y = new_y;
            copy_slice_into(&mut self.last_frame, &next.rgba);

            if new_y > self.max_y {
                let add = (new_y - self.max_y) as u32;
                let footer_h = region_last.sticky_footer_h;
                return self.commit_downward(&next.rgba, add, new_y, footer_h);
            }
            if new_y < self.min_y {
                let add = (self.min_y - new_y) as u32;
                return self.commit_upward(&next.rgba, add, new_y);
            }
            return ScrollAppendOutcome::NoScroll;
        }

        // 3. Sub-threshold slow scroll check: wait for motion to accumulate
        //    relative to `last_frame` instead of reporting Mismatch.
        if min_dy > 4 && has_small_shift_match(&ctx_last, min_dy) {
            return ScrollAppendOutcome::NoScroll;
        }

        // 4. Fallback to boundary frames (`bottom_frame` / `top_frame`) when
        //    `cursor_y` is not at that boundary (e.g. jumping back to an edge
        //    or recovering after a skipped frame).
        let mut best_boundary: Option<(bool, u32, f64, u32)> = None;

        if self.cursor_y != self.max_y {
            let region_bot = detect_dynamic_region(&self.bottom_frame, &next.rgba, w, h);
            let zero_mad_bot = zero_shift_mad(&self.bottom_frame, &next.rgba, w, &region_bot);
            if zero_mad_bot < ZERO_SCROLL_MAD {
                self.cursor_y = self.max_y;
                copy_slice_into(&mut self.last_frame, &next.rgba);
                return ScrollAppendOutcome::NoScroll;
            }
            let ctx_bot = AlignCtx {
                prev: &self.bottom_frame,
                next: &next.rgba,
                width: w,
                frame_h: h,
                region: &region_bot,
                zero_mad: zero_mad_bot,
            };
            if let Some((dy, mad)) = align_one_way(&ctx_bot, min_dy, max_dy) {
                best_boundary = Some((true, dy, mad, region_bot.sticky_footer_h));
            }
        }

        if self.cursor_y != self.min_y {
            let region_top = detect_dynamic_region(&self.top_frame, &next.rgba, w, h);
            let zero_mad_top = zero_shift_mad(&self.top_frame, &next.rgba, w, &region_top);
            if zero_mad_top < ZERO_SCROLL_MAD {
                self.cursor_y = self.min_y;
                copy_slice_into(&mut self.last_frame, &next.rgba);
                return ScrollAppendOutcome::NoScroll;
            }
            let ctx_top = AlignCtx {
                prev: &next.rgba,
                next: &self.top_frame,
                width: w,
                frame_h: h,
                region: &region_top,
                zero_mad: zero_mad_top,
            };
            if let Some((dy, mad)) = align_one_way(&ctx_top, min_dy, max_dy)
                && best_boundary.is_none_or(|(_, _, prev_mad, _)| mad < prev_mad)
            {
                best_boundary = Some((false, dy, mad, 0));
            }
        }

        if let Some((is_down, dy, _mad, footer_h)) = best_boundary {
            copy_slice_into(&mut self.last_frame, &next.rgba);
            if is_down {
                let new_y = self.max_y + i64::from(dy);
                self.cursor_y = new_y;
                return self.commit_downward(&next.rgba, dy, new_y, footer_h);
            }
            let new_y = self.min_y - i64::from(dy);
            self.cursor_y = new_y;
            return self.commit_upward(&next.rgba, dy, new_y);
        }

        self.mismatch_count += 1;
        ScrollAppendOutcome::Mismatch
    }

    fn commit_downward(
        &mut self,
        next_rgba: &[u8],
        requested_rows: u32,
        new_max_y: i64,
        detected_footer_h: u32,
    ) -> ScrollAppendOutcome {
        let remaining = MAX_SCROLL_HEIGHT_PX.saturating_sub(self.total_height);
        if remaining == 0 {
            return ScrollAppendOutcome::NoScroll;
        }
        let add_rows = requested_rows.min(remaining);
        let row_bytes = self.width as usize * 4;

        // Preserve the exact row-count invariant across consecutive downward
        // scrolls: `sum(strips_rows) + trailing_footer_rows == total_height`.
        if self.trailing_footer_rows > 0 {
            let locked_footer = self.trailing_footer_rows;
            if add_rows + locked_footer <= self.frame_height {
                // Keep the locked footer height consistent so consecutive scrolls
                // never desync `total_height` or stamp the footer into the body.
                let body_end = (self.frame_height - locked_footer) as usize * row_bytes;
                let body_start =
                    (self.frame_height - locked_footer - add_rows) as usize * row_bytes;
                self.strips
                    .push_back(next_rgba[body_start..body_end].to_vec());
                copy_slice_into(&mut self.trailing_footer, &next_rgba[body_end..]);
            } else {
                // Huge jump where `add_rows + locked_footer > frame_height`:
                // flush the previous footer and append only the remaining delta.
                let flushed_rows = self.trailing_footer_rows;
                self.strips
                    .push_back(std::mem::take(&mut self.trailing_footer));
                self.trailing_footer_rows = 0;
                let extra_rows = add_rows.saturating_sub(flushed_rows);
                if extra_rows > 0 {
                    let src_start = (self.frame_height - extra_rows) as usize * row_bytes;
                    self.strips.push_back(next_rgba[src_start..].to_vec());
                }
            }
        } else if detected_footer_h >= 8
            && detected_footer_h <= self.frame_height / 3
            && add_rows + detected_footer_h <= self.frame_height
            && self
                .strips
                .back()
                .is_some_and(|s| s.len() >= detected_footer_h as usize * row_bytes)
        {
            // First downward frame where a textured sticky footer is detected:
            // trim it off the previous strip and hold it as `trailing_footer`.
            let footer_bytes = detected_footer_h as usize * row_bytes;
            if let Some(last_strip) = self.strips.back_mut() {
                last_strip.truncate(last_strip.len() - footer_bytes);
            }
            let body_end = (self.frame_height - detected_footer_h) as usize * row_bytes;
            let body_start =
                (self.frame_height - detected_footer_h - add_rows) as usize * row_bytes;
            self.strips
                .push_back(next_rgba[body_start..body_end].to_vec());
            copy_slice_into(&mut self.trailing_footer, &next_rgba[body_end..]);
            self.trailing_footer_rows = detected_footer_h;
        } else {
            let src_start = (self.frame_height - add_rows) as usize * row_bytes;
            self.strips.push_back(next_rgba[src_start..].to_vec());
        }

        self.total_height += add_rows;
        self.max_y = new_max_y;
        copy_slice_into(&mut self.bottom_frame, next_rgba);
        self.frame_count += 1;

        debug_assert_eq!(
            self.strips.iter().map(Vec::len).sum::<usize>() + self.trailing_footer.len(),
            self.total_height as usize * row_bytes
        );

        ScrollAppendOutcome::Stitched {
            added_rows: add_rows,
            total_height: self.total_height,
        }
    }

    fn commit_upward(
        &mut self,
        next_rgba: &[u8],
        requested_rows: u32,
        new_min_y: i64,
    ) -> ScrollAppendOutcome {
        let remaining = MAX_SCROLL_HEIGHT_PX.saturating_sub(self.total_height);
        if remaining == 0 {
            return ScrollAppendOutcome::NoScroll;
        }
        let add_rows = requested_rows.min(remaining);
        let row_bytes = self.width as usize * 4;
        let new_top_bytes = add_rows as usize * row_bytes;
        self.strips.push_front(next_rgba[..new_top_bytes].to_vec());
        self.total_height += add_rows;
        self.min_y = new_min_y;
        copy_slice_into(&mut self.top_frame, next_rgba);
        self.frame_count += 1;

        debug_assert_eq!(
            self.strips.iter().map(Vec::len).sum::<usize>() + self.trailing_footer.len(),
            self.total_height as usize * row_bytes
        );

        ScrollAppendOutcome::Stitched {
            added_rows: add_rows,
            total_height: self.total_height,
        }
    }
}

/// Copies `src` into `dst` while reusing `dst`'s existing heap allocation.
#[inline]
fn copy_slice_into(dst: &mut Vec<u8>, src: &[u8]) {
    dst.clear();
    dst.extend_from_slice(src);
}
