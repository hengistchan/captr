//! Low-level GPUI `canvas` painters for the capture overlay: dimmed mask
//! cutout, Smart Snap / selection guides, vector annotations, and pixel loupe.

use std::sync::Arc;

use captr_core::annotation::{AnnotationShape, arrow_head_wings};
use captr_core::coords::{LogicalRect, PhysicalSize};
use captr_core::image::{RgbaColor, rgba_to_bgra};
use captr_core::ocr::OcrLayerState;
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

/// Paints committed and in-progress vector annotations (`Rectangle`, `Arrow`).
///
/// Pixelate and Gaussian blur annotations are rendered directly through the
/// real `captr-core` RGBA compositor (`blur_preview` `RenderImage`) so live
/// previews match exported PNGs pixel-for-pixel.
pub fn paint_annotations(bounds: Bounds<Pixels>, shapes: &[AnnotationShape], window: &mut Window) {
    for shape in shapes {
        match shape {
            AnnotationShape::Mosaic { .. }
            | AnnotationShape::MosaicBrush { .. }
            | AnnotationShape::BlurRect { .. }
            | AnnotationShape::BlurBrush { .. } => {}
            AnnotationShape::Rectangle {
                rect,
                color,
                stroke_width,
            } => {
                let rect = *rect;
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
                    *stroke_width as f32,
                    rgba(pack_rgba(*color)),
                    BorderStyle::Solid,
                ));
            }
            AnnotationShape::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => {
                let (w1, w2) = arrow_head_wings(*start, *end, *stroke_width);
                let base_x = (w1.x + w2.x) * 0.5;
                let base_y = (w1.y + w2.y) * 0.5;
                let col = rgba(pack_rgba(*color));

                let mut shaft = PathBuilder::stroke(px(*stroke_width as f32));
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
                1.0,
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
                const R: f32 = 3.5;
                for (hx, hy) in handles {
                    // Subtle drop shadow halo behind each anchor dot.
                    let shadow_bounds = Bounds::new(
                        point(
                            bounds.origin.x + px(hx - R - 0.5),
                            bounds.origin.y + px(hy - R + 0.75),
                        ),
                        size(px((R + 0.5) * 2.0), px((R + 0.5) * 2.0)),
                    );
                    window.paint_quad(quad(
                        shadow_bounds,
                        R + 0.5,
                        rgba(0x0000004D),
                        0.0,
                        rgba(0x00000000),
                        BorderStyle::Solid,
                    ));

                    let handle_bounds = Bounds::new(
                        point(bounds.origin.x + px(hx - R), bounds.origin.y + px(hy - R)),
                        size(px(R * 2.0), px(R * 2.0)),
                    );
                    window.paint_quad(quad(
                        handle_bounds,
                        R,
                        rgba(0xFFFFFFFF),
                        1.0,
                        rgba(0x0284C7FF),
                        BorderStyle::Solid,
                    ));
                }
            }
        }
    }
}

/// Builds a Retina-sharp, analytically circular-clipped BGRA [`RenderImage`]
/// for the pixel magnifier (loupe), completely eliminating staircase octagon
/// gaps and baking in subtle pixel gridlines plus a dual-ring (`1pt` outer
/// black + `1pt` inner white) center reticle visible on any background.
#[must_use]
pub fn build_loupe_render_image(
    grid: &[RgbaColor],
    side: usize,
    diameter_px: u32,
) -> Arc<RenderImage> {
    let dim = diameter_px.max(side as u32);
    let mut bgra = vec![0u8; (dim * dim * 4) as usize];
    if side == 0 || grid.len() < side * side {
        let buffer = RgbaImage::from_raw(dim, dim, bgra).unwrap_or_else(|| RgbaImage::new(1, 1));
        return Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(buffer), 1)));
    }

    let dim_f = dim as f32;
    let center_f = dim_f * 0.5;
    let radius = center_f - 0.5;
    let cell_px = dim_f / (side as f32);
    let center_cell = side / 2;
    // 2px at 220px diameter == 1pt on 2x Retina displays.
    let ring_w = (cell_px / 10.0).round().max(1.0);

    for py in 0..dim {
        let dy = (py as f32 + 0.5) - center_f;
        let row = (((py as f32) / cell_px).floor() as usize).min(side - 1);
        let local_y = (py as f32) - (row as f32) * cell_px;

        for px_x in 0..dim {
            let dx = (px_x as f32 + 0.5) - center_f;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist >= radius + 0.75 {
                continue;
            }
            let circle_alpha = if dist <= radius - 0.75 {
                255u8
            } else {
                let t = (radius + 0.75 - dist) / 1.5;
                (t.clamp(0.0, 1.0) * 255.0).round() as u8
            };

            let col = (((px_x as f32) / cell_px).floor() as usize).min(side - 1);
            let local_x = (px_x as f32) - (col as f32) * cell_px;

            let c = grid[row * side + col];
            let mut r = c.r;
            let mut g = c.g;
            let mut b = c.b;

            if row == center_cell && col == center_cell {
                let edge_dist = local_x
                    .min(cell_px - 1.0 - local_x)
                    .min(local_y)
                    .min(cell_px - 1.0 - local_y);
                if edge_dist < ring_w {
                    // 1pt outer black frame
                    r = 0;
                    g = 0;
                    b = 0;
                } else if edge_dist < ring_w * 2.0 {
                    // 1pt inner white frame
                    r = 255;
                    g = 255;
                    b = 255;
                }
            } else if local_x < 1.0 || local_y < 1.0 {
                // Subtle 1px pixel gridline blended softly over cell color
                r = ((u16::from(r) * 212) / 255) as u8;
                g = ((u16::from(g) * 212) / 255) as u8;
                b = ((u16::from(b) * 212) / 255) as u8;
            }

            let idx = ((py * dim + px_x) * 4) as usize;
            // GPUI RenderImage expects BGRA byte order.
            bgra[idx] = b;
            bgra[idx + 1] = g;
            bgra[idx + 2] = r;
            bgra[idx + 3] = circle_alpha;
        }
    }

    let buffer = RgbaImage::from_raw(dim, dim, bgra).unwrap_or_else(|| RgbaImage::new(1, 1));
    Arc::new(RenderImage::new(SmallVec::from_elem(Frame::new(buffer), 1)))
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
