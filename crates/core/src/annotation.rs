//! Vector annotation models (Arrow, Rectangle, Blur/Mosaic), undo/redo command
//! stack, inline toolbar placement math, and physical-pixel RGBA8 export
//! compositing.

use crate::coords::{LogicalPoint, LogicalRect, LogicalSize};
use crate::image::{RgbaColor, RgbaImageData};

/// Active inline annotation tool in the capture overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnotationTool {
    /// No annotation tool active (selection move/resize mode).
    #[default]
    Select,
    /// Directional arrow annotation.
    Arrow,
    /// Outlined rectangle annotation.
    Rectangle,
    /// Pixelated mosaic / blur redaction block.
    Mosaic,
}

/// Visual style applied to newly created vector annotations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnnotationStyle {
    /// Stroke/fill color for Arrow and Rectangle tools.
    pub color: RgbaColor,
    /// Stroke thickness in logical points.
    pub stroke_width: f64,
    /// Mosaic cell size in logical points.
    pub mosaic_block_size: u32,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: RgbaColor::new(239, 68, 68, 255), // Crisp red (#EF4444)
            stroke_width: 3.0,
            mosaic_block_size: 10,
        }
    }
}

/// A committed vector annotation in display-local logical coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationShape {
    /// Straight vector arrow from `start` to `end`.
    Arrow {
        /// Tail point in display-local logical coordinates.
        start: LogicalPoint,
        /// Tip point in display-local logical coordinates.
        end: LogicalPoint,
        /// Arrow color.
        color: RgbaColor,
        /// Shaft width in logical points.
        stroke_width: f64,
    },
    /// Axis-aligned rectangle outline.
    Rectangle {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Border color.
        color: RgbaColor,
        /// Border width in logical points.
        stroke_width: f64,
    },
    /// Pixelated mosaic block over a rectangular region.
    Mosaic {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Mosaic cell size in logical points.
        block_size: u32,
    },
}

/// Command-pattern undo/redo stack for vector annotations.
#[derive(Debug, Clone, Default)]
pub struct AnnotationStack {
    committed: Vec<AnnotationShape>,
    redo_stack: Vec<AnnotationShape>,
}

impl AnnotationStack {
    /// Creates an empty annotation stack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Commits a new annotation and clears any redo history.
    pub fn push(&mut self, shape: AnnotationShape) {
        self.committed.push(shape);
        self.redo_stack.clear();
    }

    /// Undoes the most recent annotation, returning `true` if state changed.
    pub fn undo(&mut self) -> bool {
        if let Some(shape) = self.committed.pop() {
            self.redo_stack.push(shape);
            true
        } else {
            false
        }
    }

    /// Redoes the most recently undone annotation, returning `true` if state changed.
    pub fn redo(&mut self) -> bool {
        if let Some(shape) = self.redo_stack.pop() {
            self.committed.push(shape);
            true
        } else {
            false
        }
    }

    /// Returns `true` if at least one annotation can be undone.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.committed.is_empty()
    }

    /// Returns `true` if at least one undone annotation can be redone.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Returns all currently active annotations in draw order.
    #[must_use]
    pub fn items(&self) -> &[AnnotationShape] {
        &self.committed
    }

    /// Clears all annotations and redo history.
    pub fn clear(&mut self) {
        self.committed.clear();
        self.redo_stack.clear();
    }
}

/// Computes the display-local top-left origin for the inline frosted-glass
/// toolbar beneath `selection`, flipping above or inside the selection when
/// near screen edges so the toolbar is never clipped.
#[must_use]
pub fn compute_toolbar_origin(
    selection: LogicalRect,
    display_size: LogicalSize,
    toolbar_size: LogicalSize,
) -> LogicalPoint {
    const GAP: f64 = 10.0;
    const EDGE_MARGIN: f64 = 8.0;

    // Right-align toolbar to selection by default, clamped strictly inside display.
    let preferred_x = selection.max_x() - toolbar_size.width;
    let max_x = (display_size.width - toolbar_size.width - EDGE_MARGIN).max(EDGE_MARGIN);
    let x = preferred_x.clamp(EDGE_MARGIN, max_x);

    let below_y = selection.max_y() + GAP;
    let above_y = selection.y - toolbar_size.height - GAP;

    let y = if below_y + toolbar_size.height + EDGE_MARGIN <= display_size.height {
        below_y
    } else if above_y >= EDGE_MARGIN {
        above_y
    } else {
        // Full-height or bottom-touching selection fallback: dock comfortably
        // inside the bottom edge of the selection so it is never hidden off-screen.
        let inside_y = selection.max_y().min(display_size.height) - toolbar_size.height - 20.0;
        let max_y = (display_size.height - toolbar_size.height - 16.0).max(EDGE_MARGIN);
        inside_y.clamp(EDGE_MARGIN, max_y)
    };

    LogicalPoint::new(x, y)
}

/// Computes the two wing points of an arrowhead at `end` pointing away from `start`.
#[must_use]
pub fn arrow_head_wings(
    start: LogicalPoint,
    end: LogicalPoint,
    stroke_width: f64,
) -> (LogicalPoint, LogicalPoint) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt().max(1e-6);
    let ux = dx / len;
    let uy = dy / len;

    let head_len = (stroke_width * 4.2).clamp(11.0, 28.0);
    let head_half_w = head_len * 0.48;

    let base_x = end.x - ux * head_len;
    let base_y = end.y - uy * head_len;

    // Perpendicular unit vector (-uy, ux)
    let left = LogicalPoint::new(base_x - uy * head_half_w, base_y + ux * head_half_w);
    let right = LogicalPoint::new(base_x + uy * head_half_w, base_y - ux * head_half_w);
    (left, right)
}

/// Composites `annotations` onto a cropped physical-pixel [`RgbaImageData`] buffer.
///
/// `selection_origin` is the display-local logical top-left of the cropped
/// selection, and `scale_factor` is the originating display's backing scale.
pub fn composite_annotations(
    image: &mut RgbaImageData,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    annotations: &[AnnotationShape],
) {
    if annotations.is_empty() || !scale_factor.is_finite() || scale_factor <= 0.0 {
        return;
    }

    for shape in annotations {
        match *shape {
            AnnotationShape::Mosaic { rect, block_size } => {
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let phys_block = ((f64::from(block_size) * scale_factor).round() as i32).max(2);
                apply_mosaic(image, x1, y1, x2, y2, phys_block);
            }
            AnnotationShape::Rectangle {
                rect,
                color,
                stroke_width,
            } => {
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let thickness = ((stroke_width * scale_factor).round() as i32).max(1);
                draw_rect_outline(image, x1, y1, x2, y2, thickness, color);
            }
            AnnotationShape::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => {
                let (w1, w2) = arrow_head_wings(start, end, stroke_width);
                let sx = (start.x - selection_origin.x) * scale_factor;
                let sy = (start.y - selection_origin.y) * scale_factor;
                let ex = (end.x - selection_origin.x) * scale_factor;
                let ey = (end.y - selection_origin.y) * scale_factor;
                let w1x = (w1.x - selection_origin.x) * scale_factor;
                let w1y = (w1.y - selection_origin.y) * scale_factor;
                let w2x = (w2.x - selection_origin.x) * scale_factor;
                let w2y = (w2.y - selection_origin.y) * scale_factor;

                let radius = (stroke_width * scale_factor * 0.5).max(1.0);
                // Shorten shaft slightly so it stops cleanly inside the arrowhead base.
                let base_x = (w1x + w2x) * 0.5;
                let base_y = (w1y + w2y) * 0.5;
                draw_thick_segment(image, sx, sy, base_x, base_y, radius, color);
                fill_triangle(image, (ex, ey), (w1x, w1y), (w2x, w2y), color);
            }
        }
    }
}

fn apply_mosaic(image: &mut RgbaImageData, x1: i32, y1: i32, x2: i32, y2: i32, block_size: i32) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = x1.clamp(0, w);
    let min_y = y1.clamp(0, h);
    let max_x = x2.clamp(0, w);
    let max_y = y2.clamp(0, h);
    if max_x <= min_x || max_y <= min_y {
        return;
    }

    let stride = image.size.width as usize * 4;
    let mut by = min_y;
    while by < max_y {
        let cell_y_end = (by + block_size).min(max_y);
        let mut bx = min_x;
        while bx < max_x {
            let cell_x_end = (bx + block_size).min(max_x);
            let mut sum_r: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_b: u64 = 0;
            let mut sum_a: u64 = 0;
            let mut count: u64 = 0;

            for y in by..cell_y_end {
                let row_off = (y as usize) * stride;
                for x in bx..cell_x_end {
                    let idx = row_off + (x as usize) * 4;
                    if let Some(px) = image.rgba.get(idx..idx + 4) {
                        sum_r += u64::from(px[0]);
                        sum_g += u64::from(px[1]);
                        sum_b += u64::from(px[2]);
                        sum_a += u64::from(px[3]);
                        count += 1;
                    }
                }
            }

            if let Some(nz_count) = std::num::NonZeroU64::new(count) {
                let avg = [
                    (sum_r / nz_count) as u8,
                    (sum_g / nz_count) as u8,
                    (sum_b / nz_count) as u8,
                    (sum_a / nz_count) as u8,
                ];
                for y in by..cell_y_end {
                    let row_off = (y as usize) * stride;
                    for x in bx..cell_x_end {
                        let idx = row_off + (x as usize) * 4;
                        if let Some(px) = image.rgba.get_mut(idx..idx + 4) {
                            px.copy_from_slice(&avg);
                        }
                    }
                }
            }

            bx += block_size;
        }
        by += block_size;
    }
}

fn draw_rect_outline(
    image: &mut RgbaImageData,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    thickness: i32,
    color: RgbaColor,
) {
    if x2 <= x1 || y2 <= y1 {
        return;
    }
    fill_rect(image, x1, y1, x2, y1 + thickness, color);
    fill_rect(image, x1, y2 - thickness, x2, y2, color);
    fill_rect(image, x1, y1, x1 + thickness, y2, color);
    fill_rect(image, x2 - thickness, y1, x2, y2, color);
}

fn fill_rect(image: &mut RgbaImageData, x1: i32, y1: i32, x2: i32, y2: i32, color: RgbaColor) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = x1.clamp(0, w);
    let min_y = y1.clamp(0, h);
    let max_x = x2.clamp(0, w);
    let max_y = y2.clamp(0, h);
    for y in min_y..max_y {
        for x in min_x..max_x {
            blend_pixel(image, x, y, color);
        }
    }
}

fn draw_thick_segment(
    image: &mut RgbaImageData,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    radius: f64,
    color: RgbaColor,
) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = (x0.min(x1) - radius - 1.0).floor().clamp(0.0, f64::from(w)) as i32;
    let max_x = (x0.max(x1) + radius + 1.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let min_y = (y0.min(y1) - radius - 1.0).floor().clamp(0.0, f64::from(h)) as i32;
    let max_y = (y0.max(y1) + radius + 1.0).ceil().clamp(0.0, f64::from(h)) as i32;

    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    let r_sq = radius * radius;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let px = f64::from(x) + 0.5;
            let py = f64::from(y) + 0.5;
            let t = if len_sq > 1e-6 {
                (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * dx;
            let cy = y0 + t * dy;
            let dist_sq = (px - cx) * (px - cx) + (py - cy) * (py - cy);
            if dist_sq <= r_sq {
                blend_pixel(image, x, y, color);
            }
        }
    }
}

fn fill_triangle(
    image: &mut RgbaImageData,
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    color: RgbaColor,
) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = p0.0.min(p1.0).min(p2.0).floor().clamp(0.0, f64::from(w)) as i32;
    let max_x = p0.0.max(p1.0).max(p2.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let min_y = p0.1.min(p1.1).min(p2.1).floor().clamp(0.0, f64::from(h)) as i32;
    let max_y = p0.1.max(p1.1).max(p2.1).ceil().clamp(0.0, f64::from(h)) as i32;

    let edge = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| -> f64 {
        (c.0 - a.0) * (b.1 - a.1) - (c.1 - a.1) * (b.0 - a.0)
    };

    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let e0 = edge(p0, p1, p);
            let e1 = edge(p1, p2, p);
            let e2 = edge(p2, p0, p);
            let all_pos = e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0;
            let all_neg = e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0;
            if all_pos || all_neg {
                blend_pixel(image, x, y, color);
            }
        }
    }
}

fn blend_pixel(image: &mut RgbaImageData, x: i32, y: i32, src: RgbaColor) {
    if x < 0 || y < 0 || x >= image.size.width as i32 || y >= image.size.height as i32 {
        return;
    }
    let idx = ((y as usize) * (image.size.width as usize) + (x as usize)) * 4;
    let Some(dst) = image.rgba.get_mut(idx..idx + 4) else {
        return;
    };
    if src.a == 255 {
        dst[0] = src.r;
        dst[1] = src.g;
        dst[2] = src.b;
        dst[3] = 255;
        return;
    }
    let sa = u32::from(src.a);
    let inv = 255 - sa;
    dst[0] = ((u32::from(src.r) * sa + u32::from(dst[0]) * inv) / 255) as u8;
    dst[1] = ((u32::from(src.g) * sa + u32::from(dst[1]) * inv) / 255) as u8;
    dst[2] = ((u32::from(src.b) * sa + u32::from(dst[2]) * inv) / 255) as u8;
    dst[3] = 255;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::{PhysicalPoint, PhysicalSize};
    use crate::image::sample_pixel;

    #[test]
    fn undo_redo_stack_clears_redo_on_new_push() {
        let mut stack = AnnotationStack::new();
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());

        let r1 = AnnotationShape::Rectangle {
            rect: LogicalRect::new(10.0, 10.0, 50.0, 50.0),
            color: RgbaColor::new(255, 0, 0, 255),
            stroke_width: 2.0,
        };
        let r2 = AnnotationShape::Mosaic {
            rect: LogicalRect::new(20.0, 20.0, 40.0, 40.0),
            block_size: 8,
        };

        stack.push(r1.clone());
        stack.push(r2.clone());
        assert_eq!(stack.items().len(), 2);

        assert!(stack.undo());
        assert_eq!(stack.items().len(), 1);
        assert!(stack.can_redo());

        assert!(stack.redo());
        assert_eq!(stack.items().len(), 2);
        assert!(!stack.can_redo());

        assert!(stack.undo());
        stack.push(r1);
        assert!(!stack.can_redo());
        assert_eq!(stack.items().len(), 2);
    }

    #[test]
    fn toolbar_placement_flips_above_when_near_bottom_edge() {
        let display = LogicalSize::new(1440.0, 900.0);
        let toolbar = LogicalSize::new(360.0, 40.0);

        // Plenty of space below
        let normal = compute_toolbar_origin(
            LogicalRect::new(200.0, 200.0, 400.0, 300.0),
            display,
            toolbar,
        );
        assert_eq!(normal, LogicalPoint::new(240.0, 510.0));

        // Near bottom edge -> flips above selection
        let flipped = compute_toolbar_origin(
            LogicalRect::new(200.0, 600.0, 400.0, 280.0),
            display,
            toolbar,
        );
        assert_eq!(flipped, LogicalPoint::new(240.0, 550.0));

        // Full-screen selection -> docks cleanly inside bottom
        let fullscreen =
            compute_toolbar_origin(LogicalRect::new(0.0, 0.0, 1440.0, 900.0), display, toolbar);
        assert!(fullscreen.y >= 8.0 && fullscreen.y + toolbar.height <= display.height - 8.0);
        assert!(fullscreen.x >= 8.0 && fullscreen.x + toolbar.width <= display.width - 8.0);
    }

    #[test]
    fn composite_annotations_draws_mosaic_rect_and_arrow() {
        let size = PhysicalSize::new(40, 40);
        let mut rgba = Vec::with_capacity(40 * 40 * 4);
        for y in 0..40u32 {
            for x in 0..40u32 {
                // Checkerboard pattern so mosaic averaging visibly changes pixels
                let v = if (x + y) % 2 == 0 { 200u8 } else { 100u8 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let mut img = RgbaImageData { size, rgba };
        let red = RgbaColor::new(255, 0, 0, 255);
        let blue = RgbaColor::new(0, 0, 255, 255);

        let shapes = vec![
            AnnotationShape::Mosaic {
                rect: LogicalRect::new(0.0, 0.0, 10.0, 10.0),
                block_size: 10,
            },
            AnnotationShape::Rectangle {
                rect: LogicalRect::new(10.0, 10.0, 20.0, 20.0),
                color: red,
                stroke_width: 2.0,
            },
            AnnotationShape::Arrow {
                start: LogicalPoint::new(5.0, 35.0),
                end: LogicalPoint::new(35.0, 35.0),
                color: blue,
                stroke_width: 2.0,
            },
        ];

        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &shapes);

        // Mosaic cell averages 200 and 100 -> 150
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(2, 2)),
            Some(RgbaColor::new(150, 150, 150, 255))
        );
        // Rectangle top border at (15, 10) -> red
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(15, 10)),
            Some(red)
        );
        // Arrow shaft midpoint at (15, 35) -> blue
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(15, 35)),
            Some(blue)
        );
    }
}
