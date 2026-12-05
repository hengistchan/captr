//! Pure Rust RGBA8 pixel buffer operations: cropping, sampling, loupe grid, and
//! color formatting.

use crate::coords::{PhysicalPoint, PhysicalRect, PhysicalSize};

/// An 8-bit RGBA color sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RgbaColor {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`).
    pub a: u8,
}

impl RgbaColor {
    /// Creates a new RGBA color.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Formats the color as an uppercase `#RRGGBB` hex string.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Formats the color as `rgb(R, G, B)`.
    #[must_use]
    pub fn to_rgb_string(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }
}

/// A tightly packed RGBA8 image buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImageData {
    /// Dimensions in physical pixels.
    pub size: PhysicalSize,
    /// Tightly packed RGBA8 bytes (`size.width * size.height * 4`).
    pub rgba: Vec<u8>,
}

/// Samples a single pixel from an RGBA8 buffer, returning `None` if out of bounds.
#[must_use]
pub fn sample_pixel(rgba: &[u8], size: PhysicalSize, point: PhysicalPoint) -> Option<RgbaColor> {
    if point.x < 0 || point.y < 0 {
        return None;
    }
    let x = point.x as u32;
    let y = point.y as u32;
    if x >= size.width || y >= size.height {
        return None;
    }
    let idx = ((y as usize) * (size.width as usize) + (x as usize)) * 4;
    let slice = rgba.get(idx..idx + 4)?;
    Some(RgbaColor::new(slice[0], slice[1], slice[2], slice[3]))
}

/// Crops `rect` out of an RGBA8 frame buffer, clamping cleanly to `[0, size]`.
///
/// Returns `None` if the clamped region has zero width or height, or if `rgba`
/// is smaller than `size.width * size.height * 4`.
#[must_use]
pub fn crop_rgba(rgba: &[u8], size: PhysicalSize, rect: PhysicalRect) -> Option<RgbaImageData> {
    let expected_len = (size.width as usize)
        .checked_mul(size.height as usize)?
        .checked_mul(4)?;
    if rgba.len() < expected_len {
        return None;
    }

    let x1 = rect.x.clamp(0, size.width as i32) as u32;
    let y1 = rect.y.clamp(0, size.height as i32) as u32;
    let x2 = rect
        .x
        .saturating_add(rect.width as i32)
        .clamp(0, size.width as i32) as u32;
    let y2 = rect
        .y
        .saturating_add(rect.height as i32)
        .clamp(0, size.height as i32) as u32;

    if x2 <= x1 || y2 <= y1 {
        return None;
    }

    let out_w = x2 - x1;
    let out_h = y2 - y1;
    let mut out = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);
    let src_stride = (size.width as usize) * 4;
    let row_bytes = (out_w as usize) * 4;

    for row in y1..y2 {
        let start = (row as usize) * src_stride + (x1 as usize) * 4;
        out.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    Some(RgbaImageData {
        size: PhysicalSize::new(out_w, out_h),
        rgba: out,
    })
}

/// Extracts a `(2 * radius + 1) x (2 * radius + 1)` grid of pixel colors centered
/// on `center` for rendering the circular pixel loupe.
///
/// Pixels outside the image bounds are filled with opaque black.
#[must_use]
pub fn extract_loupe_grid(
    rgba: &[u8],
    size: PhysicalSize,
    center: PhysicalPoint,
    radius: i32,
) -> Vec<RgbaColor> {
    let radius = radius.max(0);
    let side = (radius * 2 + 1) as usize;
    let mut grid = Vec::with_capacity(side * side);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let color = sample_pixel(rgba, size, PhysicalPoint::new(center.x + dx, center.y + dy))
                .unwrap_or(RgbaColor::new(0, 0, 0, 255));
            grid.push(color);
        }
    }
    grid
}

/// Converts a tightly packed RGBA8 buffer into BGRA8 (as required by GPUI's
/// `RenderImage` texture upload on Metal).
#[must_use]
pub fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = rgba.to_vec();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    bgra
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_buffer_4x4() -> (PhysicalSize, Vec<u8>) {
        let size = PhysicalSize::new(4, 4);
        let mut rgba = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..4u8 {
                rgba.extend_from_slice(&[x * 50, y * 50, 128, 255]);
            }
        }
        (size, rgba)
    }

    #[test]
    fn sample_and_format_color() {
        let (size, rgba) = test_buffer_4x4();
        let c = sample_pixel(&rgba, size, PhysicalPoint::new(2, 3)).unwrap();
        assert_eq!(c, RgbaColor::new(100, 150, 128, 255));
        assert_eq!(c.to_hex(), "#649680");
        assert_eq!(c.to_rgb_string(), "rgb(100, 150, 128)");
        assert!(sample_pixel(&rgba, size, PhysicalPoint::new(-1, 0)).is_none());
        assert!(sample_pixel(&rgba, size, PhysicalPoint::new(4, 0)).is_none());
    }

    #[test]
    fn crop_clamps_and_copies_expected_pixels() {
        let (size, rgba) = test_buffer_4x4();
        let cropped = crop_rgba(&rgba, size, PhysicalRect::new(1, 1, 10, 2)).unwrap();
        assert_eq!(cropped.size, PhysicalSize::new(3, 2));
        // Top-left of crop corresponds to (1, 1) -> [50, 50, 128, 255]
        assert_eq!(
            sample_pixel(&cropped.rgba, cropped.size, PhysicalPoint::new(0, 0)),
            Some(RgbaColor::new(50, 50, 128, 255))
        );
        // Bottom-right of crop corresponds to (3, 2) -> [150, 100, 128, 255]
        assert_eq!(
            sample_pixel(&cropped.rgba, cropped.size, PhysicalPoint::new(2, 1)),
            Some(RgbaColor::new(150, 100, 128, 255))
        );
    }

    #[test]
    fn loupe_grid_extracts_centered_patch_with_edge_padding() {
        let (size, rgba) = test_buffer_4x4();
        let grid = extract_loupe_grid(&rgba, size, PhysicalPoint::new(0, 0), 1);
        assert_eq!(grid.len(), 9);
        // (-1, -1) out of bounds -> opaque black
        assert_eq!(grid[0], RgbaColor::new(0, 0, 0, 255));
        // (0, 0) center -> [0, 0, 128, 255]
        assert_eq!(grid[4], RgbaColor::new(0, 0, 128, 255));
        // (1, 1) -> [50, 50, 128, 255]
        assert_eq!(grid[8], RgbaColor::new(50, 50, 128, 255));
    }

    #[test]
    fn rgba_to_bgra_swaps_red_and_blue() {
        let bgra = rgba_to_bgra(&[10, 20, 30, 255, 1, 2, 3, 128]);
        assert_eq!(bgra, vec![30, 20, 10, 255, 3, 2, 1, 128]);
    }
}
