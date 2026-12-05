//! Low-level GPUI `canvas` painters for the capture overlay: dimmed mask
//! cutout, Smart Snap / selection guides, vector annotations, and pixel loupe.

use std::sync::Arc;

use captr_core::annotation::{AnnotationShape, arrow_head_wings};
use captr_core::coords::{LogicalRect, PhysicalPoint, PhysicalSize};
use captr_core::image::{RgbaColor, rgba_to_bgra, sample_pixel};
use captr_core::ocr::OcrLayerState;
use captr_platform::CapturedFrame;
use gpui_kit::{
    BorderStyle, Bounds, PathBuilder, Pixels, RenderImage, Window, point, px, quad, rgba, size,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

/// Packs an [`RgbaColor`] into GPUI's `0xRRGGBBAA` `u32` format.
#[must_use]
pub const fn pack_rgba(c: RgbaColor) -> u32 {
    ((c.r as u32) << 24) | ((c.g as u32) << 16) | ((c.b as u32) << 8) | (c.a as u32)
}

/// Converts a captured RGBA8 frame into a BGRA [`RenderImage`] ready for Metal
/// upload. Designed to be called on a **background thread** so the main UI
/// thread performs zero heavy byte-swapping when opening overlay windows.
#[must_use]
pub fn build_render_image(rgba: &[u8], phys_size: PhysicalSize) -> Arc<RenderImage> {
    let bgra = rgba_to_bgra(rgba);
    let buffer = RgbaImage::from_raw(phys_size.width, phys_size.height, bgra)
        .unwrap_or_else(|| RgbaImage::new(1, 1));
    let frames = SmallVec::from_elem(Frame::new(buffer), 1);
    Arc::new(RenderImage::new(frames))
}

/// Paints committed and in-progress vector annotations (Mosaic, Rectangle, Arrow).
pub fn paint_annotations(
    bounds: Bounds<Pixels>,
    shapes: &[AnnotationShape],
    frame: &CapturedFrame,
    window: &mut Window,
) {
    let scale = frame.display.scale_factor;

    for shape in shapes {
        match *shape {
            AnnotationShape::Mosaic { rect, block_size } => {
                let step = f64::from(block_size.max(6));
                let mut y = rect.y;
                while y < rect.max_y() {
                    let h = step.min(rect.max_y() - y);
                    let mut x = rect.x;
                    while x < rect.max_x() {
                        let w = step.min(rect.max_x() - x);
                        let color =
                            sample_block_average(&frame.rgba, frame.size, x, y, w, h, scale);
                        let cell_bounds = Bounds::new(
                            point(
                                bounds.origin.x + px(x as f32),
                                bounds.origin.y + px(y as f32),
                            ),
                            size(px(w as f32 + 0.5), px(h as f32 + 0.5)),
                        );
                        window.paint_quad(quad(
                            cell_bounds,
                            0.0,
                            rgba(pack_rgba(color)),
                            0.0,
                            rgba(0x00000000),
                            BorderStyle::Solid,
                        ));
                        x += step;
                    }
                    y += step;
                }
            }
            AnnotationShape::Rectangle {
                rect,
                color,
                stroke_width,
            } => {
                let rect_bounds = Bounds::new(
                    point(
                        bounds.origin.x + px(rect.x as f32),
                        bounds.origin.y + px(rect.y as f32),
                    ),
                    size(px(rect.width as f32), px(rect.height as f32)),
                );
                window.paint_quad(quad(
                    rect_bounds,
                    0.0,
                    rgba(0x00000000),
                    stroke_width as f32,
                    rgba(pack_rgba(color)),
                    BorderStyle::Solid,
                ));
            }
            AnnotationShape::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => {
                let (w1, w2) = arrow_head_wings(start, end, stroke_width);
                let base_x = (w1.x + w2.x) * 0.5;
                let base_y = (w1.y + w2.y) * 0.5;
                let col = rgba(pack_rgba(color));

                let mut shaft = PathBuilder::stroke(px(stroke_width as f32));
                shaft.move_to(point(
                    bounds.origin.x + px(start.x as f32),
                    bounds.origin.y + px(start.y as f32),
                ));
                shaft.line_to(point(
                    bounds.origin.x + px(base_x as f32),
                    bounds.origin.y + px(base_y as f32),
                ));
                if let Ok(path) = shaft.build() {
                    window.paint_path(path, col);
                }

                let mut head = PathBuilder::fill();
                head.move_to(point(
                    bounds.origin.x + px(end.x as f32),
                    bounds.origin.y + px(end.y as f32),
                ));
                head.line_to(point(
                    bounds.origin.x + px(w1.x as f32),
                    bounds.origin.y + px(w1.y as f32),
                ));
                head.line_to(point(
                    bounds.origin.x + px(w2.x as f32),
                    bounds.origin.y + px(w2.y as f32),
                ));
                head.close();
                if let Ok(path) = head.build() {
                    window.paint_path(path, col);
                }
            }
        }
    }
}

/// Paints the dimmed backdrop with a 4-quadrant cutout around `highlight`,
/// Smart Snap / selection border, and 8 circular resize handles.
pub fn paint_dimmed_mask_and_guides(
    bounds: Bounds<Pixels>,
    highlight: Option<LogicalRect>,
    is_selected: bool,
    show_handles: bool,
    window: &mut Window,
) {
    let dim = rgba(0x00000073);
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);

    match highlight.filter(|r| !r.is_empty()) {
        None => {
            window.paint_quad(quad(
                bounds,
                0.0,
                dim,
                0.0,
                rgba(0x00000000),
                BorderStyle::Solid,
            ));
        }
        Some(rect) => {
            let x1 = (rect.x as f32).clamp(0.0, w);
            let y1 = (rect.y as f32).clamp(0.0, h);
            let x2 = (rect.max_x() as f32).clamp(0.0, w);
            let y2 = (rect.max_y() as f32).clamp(0.0, h);

            if y1 > 0.0 {
                window.paint_quad(quad(
                    Bounds::new(bounds.origin, size(px(w), px(y1))),
                    0.0,
                    dim,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
            if h > y2 {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x, bounds.origin.y + px(y2)),
                        size(px(w), px(h - y2)),
                    ),
                    0.0,
                    dim,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
            if x1 > 0.0 && y2 > y1 {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x, bounds.origin.y + px(y1)),
                        size(px(x1), px(y2 - y1)),
                    ),
                    0.0,
                    dim,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
            if w > x2 && y2 > y1 {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x + px(x2), bounds.origin.y + px(y1)),
                        size(px(w - x2), px(y2 - y1)),
                    ),
                    0.0,
                    dim,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }

            let border_color = if is_selected {
                rgba(0x38BDF8FF)
            } else {
                rgba(0x60A5FAEE)
            };
            let sel_bounds = Bounds::new(
                point(bounds.origin.x + px(x1), bounds.origin.y + px(y1)),
                size(px(x2 - x1), px(y2 - y1)),
            );
            window.paint_quad(quad(
                sel_bounds,
                0.0,
                rgba(0x00000000),
                2.0,
                border_color,
                BorderStyle::Solid,
            ));

            if show_handles {
                let cx_pt = (x1 + x2) * 0.5;
                let cy_pt = (y1 + y2) * 0.5;
                let handles = [
                    (x1, y1),
                    (cx_pt, y1),
                    (x2, y1),
                    (x2, cy_pt),
                    (x2, y2),
                    (cx_pt, y2),
                    (x1, y2),
                    (x1, cy_pt),
                ];
                const R: f32 = 4.5;
                for (hx, hy) in handles {
                    let handle_bounds = Bounds::new(
                        point(bounds.origin.x + px(hx - R), bounds.origin.y + px(hy - R)),
                        size(px(R * 2.0), px(R * 2.0)),
                    );
                    window.paint_quad(quad(
                        handle_bounds,
                        R,
                        rgba(0xFFFFFFFF),
                        1.5,
                        rgba(0x0284C7FF),
                        BorderStyle::Solid,
                    ));
                }
            }
        }
    }
}

/// Paints the magnified NxN pixel grid clipped strictly inside a circular loupe
/// with subtle pixel gridlines and a highlighted center reticle.
pub fn paint_loupe_pixels(
    bounds: Bounds<Pixels>,
    grid: &[RgbaColor],
    side: usize,
    window: &mut Window,
) {
    if side == 0 || grid.len() < side * side {
        return;
    }
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let cell_w = w / (side as f32);
    let cell_h = h / (side as f32);
    let center = side / 2;
    let cx = w * 0.5;
    let cy = h * 0.5;
    // Clip pixel cells strictly inside the circular border radius (accounting for
    // half-cell diagonal) so no cell corner ever pokes outside the white loupe ring.
    let radius = (cx.min(cy) - cell_w.max(cell_h) * 0.55 - 1.5).max(0.0);
    let radius_sq = radius * radius;

    for row in 0..side {
        for col in 0..side {
            let cell_cx = (col as f32 + 0.5) * cell_w;
            let cell_cy = (row as f32 + 0.5) * cell_h;
            let dx = cell_cx - cx;
            let dy = cell_cy - cy;
            if dx * dx + dy * dy > radius_sq {
                continue;
            }

            let color = grid[row * side + col];
            let cell_bounds = Bounds::new(
                point(
                    bounds.origin.x + px((col as f32) * cell_w),
                    bounds.origin.y + px((row as f32) * cell_h),
                ),
                size(px(cell_w + 0.5), px(cell_h + 0.5)),
            );
            let (border_w, border_col) = if row == center && col == center {
                (1.5, rgba(0x38BDF8FF))
            } else {
                (0.5, rgba(0x00000028))
            };
            window.paint_quad(quad(
                cell_bounds,
                0.0,
                rgba(pack_rgba(color)),
                border_w,
                border_col,
                BorderStyle::Solid,
            ));
        }
    }
}

/// Paints recognized OCR text boxes and any active drag-selection marquee.
///
/// Reused by both [`super::CaptureOverlayView`] (in-selection OCR) and
/// [`crate::pin::SmartPinView`] (direct text selection on floating pins).
pub fn paint_ocr_layer(bounds: Bounds<Pixels>, ocr: &OcrLayerState, window: &mut Window) {
    let hovered_idx = ocr.hovered_index();
    for (idx, item) in ocr.boxes().iter().enumerate() {
        let selected = ocr.is_selected(idx);
        let hovered = hovered_idx == Some(idx);
        let (fill, border) = if selected {
            (rgba(0x38BDF866), rgba(0x38BDF8FF))
        } else if hovered {
            (rgba(0x38BDF833), rgba(0x7DD3FCFF))
        } else {
            (rgba(0xFACC152E), rgba(0xFACC1599))
        };
        let rect_bounds = Bounds::new(
            point(
                bounds.origin.x + px(item.bounds.x as f32),
                bounds.origin.y + px(item.bounds.y as f32),
            ),
            size(
                px(item.bounds.width.max(2.0) as f32),
                px(item.bounds.height.max(2.0) as f32),
            ),
        );
        window.paint_quad(quad(
            rect_bounds,
            3.0,
            fill,
            1.0,
            border,
            BorderStyle::Solid,
        ));
    }

    if let Some(marquee) = ocr.marquee()
        && !marquee.is_empty()
    {
        let marquee_bounds = Bounds::new(
            point(
                bounds.origin.x + px(marquee.x as f32),
                bounds.origin.y + px(marquee.y as f32),
            ),
            size(px(marquee.width as f32), px(marquee.height as f32)),
        );
        window.paint_quad(quad(
            marquee_bounds,
            2.0,
            rgba(0x38BDF826),
            1.0,
            rgba(0x38BDF8CC),
            BorderStyle::Solid,
        ));
    }
}

fn sample_block_average(
    rgba: &[u8],
    size: PhysicalSize,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    scale: f64,
) -> RgbaColor {
    let mut sum_r: u32 = 0;
    let mut sum_g: u32 = 0;
    let mut sum_b: u32 = 0;
    let mut count: u32 = 0;

    // 3x3 stratified sample inside each mosaic block for accurate live blur preview.
    for sy in [0.18, 0.5, 0.82] {
        for sx in [0.18, 0.5, 0.82] {
            let pt = PhysicalPoint::new(
                ((x + w * sx) * scale).round() as i32,
                ((y + h * sy) * scale).round() as i32,
            );
            if let Some(c) = sample_pixel(rgba, size, pt) {
                sum_r += u32::from(c.r);
                sum_g += u32::from(c.g);
                sum_b += u32::from(c.b);
                count += 1;
            }
        }
    }

    if let Some(nz) = std::num::NonZeroU32::new(count) {
        RgbaColor::new(
            (sum_r / nz) as u8,
            (sum_g / nz) as u8,
            (sum_b / nz) as u8,
            255,
        )
    } else {
        RgbaColor::new(30, 30, 30, 255)
    }
}
