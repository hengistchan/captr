//! Pure-Rust state machine for borderless Smart Pin windows (zoom, opacity,
//! click-through, and OCR toggle).

use crate::coords::{LogicalPoint, LogicalRect, LogicalSize};

/// Minimum allowed Smart Pin zoom scale (`25%`).
pub const MIN_PIN_SCALE: f64 = 0.25;
/// Maximum allowed Smart Pin zoom scale (`400%`).
pub const MAX_PIN_SCALE: f64 = 4.0;
/// Minimum allowed Smart Pin opacity (`20%`).
pub const MIN_PIN_OPACITY: f64 = 0.2;
/// Maximum allowed Smart Pin opacity (`100%`).
pub const MAX_PIN_OPACITY: f64 = 1.0;
/// Minimum logical side length for a zoomed Smart Pin window.
pub const MIN_PIN_DIMENSION: f64 = 48.0;

/// Transform and interaction state for a single floating Smart Pin window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinState {
    base_size: LogicalSize,
    scale: f64,
    opacity: f64,
    click_through: bool,
    ocr_active: bool,
}

impl PinState {
    /// Creates a new Smart Pin state at 100% scale, 100% opacity, and
    /// interactive (non-click-through) mode.
    #[must_use]
    pub fn new(base_size: LogicalSize) -> Self {
        Self {
            base_size: LogicalSize::new(base_size.width.max(1.0), base_size.height.max(1.0)),
            scale: 1.0,
            opacity: 1.0,
            click_through: false,
            ocr_active: false,
        }
    }

    /// Returns the unscaled logical size of the pinned image.
    #[must_use]
    pub const fn base_size(&self) -> LogicalSize {
        self.base_size
    }

    /// Returns the current zoom scale factor (`0.25..=4.0`).
    #[must_use]
    pub const fn scale(&self) -> f64 {
        self.scale
    }

    /// Returns the current window opacity (`0.2..=1.0`).
    #[must_use]
    pub const fn opacity(&self) -> f64 {
        self.opacity
    }

    /// Returns `true` if mouse events currently pass through this pin window.
    #[must_use]
    pub const fn is_click_through(&self) -> bool {
        self.click_through
    }

    /// Returns `true` if the OCR text-selection overlay is currently active.
    #[must_use]
    pub const fn is_ocr_active(&self) -> bool {
        self.ocr_active
    }

    /// Returns the current scaled logical window size.
    #[must_use]
    pub fn current_size(&self) -> LogicalSize {
        let min_w = MIN_PIN_DIMENSION.min(self.base_size.width);
        let min_h = MIN_PIN_DIMENSION.min(self.base_size.height);
        LogicalSize::new(
            (self.base_size.width * self.scale).max(min_w).round(),
            (self.base_size.height * self.scale).max(min_h).round(),
        )
    }

    /// Multiplies the current zoom scale by `factor`, clamping to
    /// `[MIN_PIN_SCALE, MAX_PIN_SCALE]`, and returns the resulting size.
    pub fn zoom_by_factor(&mut self, factor: f64) -> LogicalSize {
        if factor.is_finite() && factor > 0.0 {
            self.scale = (self.scale * factor).clamp(MIN_PIN_SCALE, MAX_PIN_SCALE);
        }
        self.current_size()
    }

    /// Applies a trackpad two-finger pinch magnification delta (`0.1` = +10%
    /// zoom in, `-0.1` = -10% zoom out) and returns the resulting logical size.
    pub fn zoom_by_pinch(&mut self, delta: f64) -> LogicalSize {
        if !delta.is_finite() || delta.abs() < 1e-6 {
            return self.current_size();
        }
        let factor = (1.0 + delta).clamp(0.5, 2.0);
        self.zoom_by_factor(factor)
    }

    /// Applies a scroll-wheel vertical delta (positive = zoom in, negative =
    /// zoom out) and returns the resulting logical size.
    pub fn zoom_by_scroll(&mut self, delta_y: f64) -> LogicalSize {
        if !delta_y.is_finite() || delta_y.abs() < 1e-6 {
            return self.current_size();
        }
        let step = (delta_y * 0.01).clamp(-0.25, 0.25);
        self.zoom_by_factor(1.0 + step)
    }

    /// Synchronizes [`Self::scale`] from an externally resized window size
    /// (e.g. native macOS corner/edge drag resize) so subsequent scroll zoom
    /// continues seamlessly from the new size.
    pub fn sync_scale_from_size(&mut self, actual_size: LogicalSize) {
        if actual_size.width > 1.0 && self.base_size.width > 1.0 {
            let ratio = actual_size.width / self.base_size.width;
            if ratio.is_finite() {
                self.scale = ratio.clamp(MIN_PIN_SCALE, MAX_PIN_SCALE);
            }
        }
    }

    /// Adjusts opacity by `delta` (clamped to `[MIN_PIN_OPACITY, MAX_PIN_OPACITY]`).
    pub fn adjust_opacity(&mut self, delta: f64) -> f64 {
        if delta.is_finite() {
            self.opacity = (self.opacity + delta).clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
        }
        self.opacity
    }

    /// Sets opacity directly (clamped to `[MIN_PIN_OPACITY, MAX_PIN_OPACITY]`).
    pub fn set_opacity(&mut self, opacity: f64) -> f64 {
        if opacity.is_finite() {
            self.opacity = opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
        }
        self.opacity
    }

    /// Toggles click-through mode and returns the new state.
    pub fn toggle_click_through(&mut self) -> bool {
        self.click_through = !self.click_through;
        if self.click_through {
            self.ocr_active = false;
        }
        self.click_through
    }

    /// Explicitly sets click-through mode (e.g. when unlocked from the menu bar).
    pub fn set_click_through(&mut self, enabled: bool) {
        self.click_through = enabled;
        if enabled {
            self.ocr_active = false;
        }
    }

    /// Toggles the OCR text-selection layer and returns the new state.
    pub fn toggle_ocr(&mut self) -> bool {
        self.ocr_active = !self.ocr_active;
        self.ocr_active
    }

    /// Sets whether the OCR text-selection layer is active.
    pub fn set_ocr_active(&mut self, active: bool) {
        self.ocr_active = active;
    }

    /// Resets scale to `1.0` and opacity to `1.0`, returning the base size.
    pub fn reset_transform(&mut self) -> LogicalSize {
        self.scale = 1.0;
        self.opacity = 1.0;
        self.current_size()
    }

    /// Returns the rounded zoom percentage (e.g. `100` for `1.0`).
    #[must_use]
    pub fn scale_percent(&self) -> u32 {
        (self.scale * 100.0).round() as u32
    }

    /// Returns the rounded opacity percentage (e.g. `80` for `0.8`).
    #[must_use]
    pub fn opacity_percent(&self) -> u32 {
        (self.opacity * 100.0).round() as u32
    }

    /// Computes a new top-left window rectangle for [`Self::current_size`] that
    /// stays centered around `previous_bounds`.
    #[must_use]
    pub fn centered_bounds_from(&self, previous_bounds: LogicalRect) -> LogicalRect {
        let new_size = self.current_size();
        let cx = previous_bounds.x + previous_bounds.width * 0.5;
        let cy = previous_bounds.y + previous_bounds.height * 0.5;
        let origin = LogicalPoint::new(
            (cx - new_size.width * 0.5).round(),
            (cy - new_size.height * 0.5).round(),
        );
        LogicalRect::new(origin.x, origin.y, new_size.width, new_size.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_clamps_to_valid_range_and_preserves_center() {
        let mut pin = PinState::new(LogicalSize::new(200.0, 100.0));
        assert_eq!(pin.current_size(), LogicalSize::new(200.0, 100.0));

        let prev = LogicalRect::new(100.0, 100.0, 200.0, 100.0);
        pin.zoom_by_factor(2.0);
        assert_eq!(pin.scale_percent(), 200);
        assert_eq!(pin.current_size(), LogicalSize::new(400.0, 200.0));

        let next = pin.centered_bounds_from(prev);
        assert_eq!(next, LogicalRect::new(0.0, 50.0, 400.0, 200.0));

        pin.zoom_by_factor(100.0);
        assert!((pin.scale() - MAX_PIN_SCALE).abs() < 1e-9);

        pin.zoom_by_factor(0.001);
        assert!((pin.scale() - MIN_PIN_SCALE).abs() < 1e-9);

        pin.reset_transform();
        assert_eq!(pin.scale_percent(), 100);
        pin.zoom_by_pinch(0.25);
        assert_eq!(pin.scale_percent(), 125);
        pin.zoom_by_pinch(-0.2);
        assert_eq!(pin.scale_percent(), 100);
    }

    #[test]
    fn opacity_and_click_through_behave_cleanly() {
        let mut pin = PinState::new(LogicalSize::new(300.0, 200.0));
        pin.adjust_opacity(-0.3);
        assert_eq!(pin.opacity_percent(), 70);

        pin.adjust_opacity(-2.0);
        assert!((pin.opacity() - MIN_PIN_OPACITY).abs() < 1e-9);

        pin.set_ocr_active(true);
        assert!(pin.is_ocr_active());

        // Enabling click-through automatically disables interactive OCR overlay.
        assert!(pin.toggle_click_through());
        assert!(pin.is_click_through());
        assert!(!pin.is_ocr_active());

        pin.set_click_through(false);
        assert!(!pin.is_click_through());
    }
}
