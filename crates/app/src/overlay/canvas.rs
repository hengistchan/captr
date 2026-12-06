//! Low-level GPUI `canvas` painters for the capture overlay: dimmed mask
//! cutout, Smart Snap / selection guides, vector annotations, GPU pixel loupe,
//! and OCR text-box overlay.

use std::sync::Arc;

use captr_core::annotation::{AnnotationShape, ShapeFillMode, arrow_head_wings};
use captr_core::beautify::BeautifyConfig;
use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalSize};
use captr_core::image::{RgbaColor, rasterize_loupe_bgra_220, rgba_to_bgra};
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

/// Wraps an already tightly packed **BGRA8** pixel buffer into a GPUI
/// [`RenderImage`] with **zero extra allocation and zero byte-swapping**.
#[must_use]
pub fn build_render_image_owned_bgra(bgra: Vec<u8>, phys_size: PhysicalSize) -> Arc<RenderImage> {
    let buffer = RgbaImage::from_raw(phys_size.width, phys_size.height, bgra)
        .unwrap_or_else(|| RgbaImage::new(1, 1));
    let frames = SmallVec::from_elem(Frame::new(buffer), 1);
    Arc::new(RenderImage::new(frames))
}

/// Converts a tightly packed **RGBA8** buffer into a BGRA [`RenderImage`] ready
/// for Metal upload. Designed for background-thread use (Smart Pins, blur
/// previews, and offscreen tests).
#[must_use]
pub fn build_render_image(rgba: &[u8], phys_size: PhysicalSize) -> Arc<RenderImage> {
    build_render_image_owned_bgra(rgba_to_bgra(rgba), phys_size)
}

/// Paints the unified dimmed overlay inside `selection` outside all
/// [`AnnotationShape::Spotlight`] cutouts using exact 2D cell decomposition.
///
/// When `active_spotlight_dim` is `Some(dim)`, the selection dims immediately
/// even before the first cutout rectangle is drawn.
pub fn paint_spotlight_cutouts(
    bounds: Bounds<Pixels>,
    selection: LogicalRect,
    shapes: &[AnnotationShape],
    active_spotlight_dim: Option<f64>,
    window: &mut Window,
) {
    let mut cutouts: Vec<LogicalRect> = Vec::new();
    let mut shape_dim: Option<f64> = None;
    for shape in shapes {
        if let AnnotationShape::Spotlight {
            rect,
            dim_opacity: d,
        } = shape
        {
            if let Some(clipped) = rect.intersect(&selection)
                && !clipped.is_empty()
            {
                cutouts.push(clipped);
            }
            shape_dim = Some((*d).clamp(0.15, 0.85));
        }
    }
    let Some(dim_opacity) = shape_dim
        .or(active_spotlight_dim)
        .map(|d| d.clamp(0.15, 0.85))
    else {
        return;
    };

    let alpha = (dim_opacity * 255.0).round().clamp(0.0, 255.0) as u32;
    let dim_color = rgba(alpha);

    let mut xs = vec![selection.x, selection.max_x()];
    let mut ys = vec![selection.y, selection.max_y()];
    for c in &cutouts {
        xs.push(c.x);
        xs.push(c.max_x());
        ys.push(c.y);
        ys.push(c.max_y());
    }
    xs.sort_by(|a, b| a.total_cmp(b));
    xs.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.5);

    for row in ys.windows(2) {
        let (y0, y1) = (row[0], row[1]);
        if y1 - y0 < 0.5 {
            continue;
        }
        let cy = (y0 + y1) * 0.5;
        let mut span_start: Option<f64> = None;
        for col in xs.windows(2) {
            let (x0, x1) = (col[0], col[1]);
            if x1 - x0 < 0.5 {
                continue;
            }
            let cx = (x0 + x1) * 0.5;
            let inside = cutouts
                .iter()
                .any(|c| c.contains_point(LogicalPoint::new(cx, cy)));
            if !inside {
                if span_start.is_none() {
                    span_start = Some(x0);
                }
            } else if let Some(sx) = span_start.take() {
                window.paint_quad(quad(
                    Bounds::new(
                        point(
                            bounds.origin.x + px(sx as f32),
                            bounds.origin.y + px(y0 as f32),
                        ),
                        size(px((x0 - sx) as f32), px((y1 - y0) as f32)),
                    ),
                    px(0.0),
                    dim_color,
                    px(0.0),
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
        }
        if let Some(sx) = span_start {
            let ex = *xs.last().unwrap_or(&sx);
            if ex > sx {
                window.paint_quad(quad(
                    Bounds::new(
                        point(
                            bounds.origin.x + px(sx as f32),
                            bounds.origin.y + px(y0 as f32),
                        ),
                        size(px((ex - sx) as f32), px((y1 - y0) as f32)),
                    ),
                    px(0.0),
                    dim_color,
                    px(0.0),
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
        }
    }
}

/// Paints committed and in-progress vector annotations (`Rectangle`, `Ellipse`,
/// `Line`, `Arrow`, `Freehand`, `Highlighter`, `Numbered`).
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
            | AnnotationShape::BlurBrush { .. }
            | AnnotationShape::Text { .. }
            | AnnotationShape::Spotlight { .. } => {}
            AnnotationShape::Rectangle {
                rect,
                color,
                stroke_width,
                fill_mode,
            } => {
                let rect = *rect;
                let rect_bounds = Bounds::new(
                    point(
                        bounds.origin.x + px(rect.x as f32),
                        bounds.origin.y + px(rect.y as f32),
                    ),
                    size(px(rect.width as f32), px(rect.height as f32)),
                );
                let fill_col = match fill_mode {
                    ShapeFillMode::None => rgba(0x00000000),
                    ShapeFillMode::Translucent => rgba(pack_rgba(RgbaColor::new(
                        color.r,
                        color.g,
                        color.b,
                        fill_mode.fill_alpha(),
                    ))),
                    ShapeFillMode::Solid => rgba(pack_rgba(*color)),
                };
                let border_w = if *fill_mode == ShapeFillMode::Solid {
                    0.0
                } else {
                    *stroke_width as f32
                };
                window.paint_quad(quad(
                    rect_bounds,
                    0.0,
                    fill_col,
                    border_w,
                    rgba(pack_rgba(*color)),
                    BorderStyle::Solid,
                ));
            }
            AnnotationShape::Ellipse {
                rect,
                color,
                stroke_width,
                fill_mode,
            } => {
                paint_ellipse(bounds, *rect, *color, *stroke_width, *fill_mode, window);
            }
            AnnotationShape::Line {
                start,
                end,
                color,
                stroke_width,
            } => {
                let mut seg = PathBuilder::stroke(px(*stroke_width as f32));
                seg.move_to(point(
                    bounds.origin.x + px(start.x as f32),
                    bounds.origin.y + px(start.y as f32),
                ));
                seg.line_to(point(
                    bounds.origin.x + px(end.x as f32),
                    bounds.origin.y + px(end.y as f32),
                ));
                if let Ok(path) = seg.build() {
                    window.paint_path(path, rgba(pack_rgba(*color)));
                }
            }
            AnnotationShape::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => {
                paint_arrow(bounds, *start, *end, *color, *stroke_width, window);
            }
            AnnotationShape::Freehand {
                points,
                color,
                stroke_width,
            } => {
                paint_polyline(bounds, points, *color, *stroke_width, window);
            }
            AnnotationShape::Highlighter {
                points,
                color,
                stroke_width,
            } => {
                let hl_col = RgbaColor::new(color.r, color.g, color.b, 92);
                paint_polyline(bounds, points, hl_col, *stroke_width, window);
            }
            AnnotationShape::Numbered {
                center,
                target,
                color,
                radius,
                ..
            } => {
                if let Some(tip) = *target {
                    let leader_w = (*radius * 0.24).clamp(2.5, 4.0);
                    paint_arrow(bounds, *center, tip, *color, leader_w, window);
                }
                let r = *radius as f32;
                let halo_r = r + 1.5;
                let halo_bounds = Bounds::new(
                    point(
                        bounds.origin.x + px(center.x as f32 - halo_r),
                        bounds.origin.y + px(center.y as f32 - halo_r),
                    ),
                    size(px(halo_r * 2.0), px(halo_r * 2.0)),
                );
                window.paint_quad(quad(
                    halo_bounds,
                    halo_r,
                    rgba(0xFFFFFFEB),
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
                let badge_bounds = Bounds::new(
                    point(
                        bounds.origin.x + px(center.x as f32 - r),
                        bounds.origin.y + px(center.y as f32 - r),
                    ),
                    size(px(r * 2.0), px(r * 2.0)),
                );
                window.paint_quad(quad(
                    badge_bounds,
                    r,
                    rgba(pack_rgba(*color)),
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
        }
    }
}

fn paint_arrow(
    bounds: Bounds<Pixels>,
    start: LogicalPoint,
    end: LogicalPoint,
    color: RgbaColor,
    stroke_width: f64,
    window: &mut Window,
) {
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

fn paint_ellipse(
    bounds: Bounds<Pixels>,
    rect: LogicalRect,
    color: RgbaColor,
    stroke_width: f64,
    fill_mode: ShapeFillMode,
    window: &mut Window,
) {
    let rx = (rect.width * 0.5) as f32;
    let ry = (rect.height * 0.5) as f32;
    if rx < 0.5 || ry < 0.5 {
        return;
    }
    let cx = rect.x as f32 + rx;
    let cy = rect.y as f32 + ry;
    const SEGMENTS: usize = 48;

    let build_ring = |mut builder: PathBuilder| -> Option<gpui_kit::Path> {
        for i in 0..=SEGMENTS {
            let theta = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
            let pt = point(
                bounds.origin.x + px(cx + rx * theta.cos()),
                bounds.origin.y + px(cy + ry * theta.sin()),
            );
            if i == 0 {
                builder.move_to(pt);
            } else {
                builder.line_to(pt);
            }
        }
        builder.close();
        builder.build().ok()
    };

    if fill_mode != ShapeFillMode::None
        && let Some(path) = build_ring(PathBuilder::fill())
    {
        let fill_col = RgbaColor::new(color.r, color.g, color.b, fill_mode.fill_alpha());
        window.paint_path(path, rgba(pack_rgba(fill_col)));
    }
    if fill_mode != ShapeFillMode::Solid
        && let Some(path) = build_ring(PathBuilder::stroke(px(stroke_width as f32)))
    {
        window.paint_path(path, rgba(pack_rgba(color)));
    }
}

fn paint_polyline(
    bounds: Bounds<Pixels>,
    points: &[LogicalPoint],
    color: RgbaColor,
    stroke_width: f64,
    window: &mut Window,
) {
    let Some(first) = points.first() else {
        return;
    };
    if points.len() == 1 {
        let r = (stroke_width * 0.5).max(1.0) as f32;
        let dot = Bounds::new(
            point(
                bounds.origin.x + px(first.x as f32 - r),
                bounds.origin.y + px(first.y as f32 - r),
            ),
            size(px(r * 2.0), px(r * 2.0)),
        );
        window.paint_quad(quad(
            dot,
            r,
            rgba(pack_rgba(color)),
            0.0,
            rgba(0x00000000),
            BorderStyle::Solid,
        ));
        return;
    }

    let mut path = PathBuilder::stroke(px(stroke_width as f32));
    path.move_to(point(
        bounds.origin.x + px(first.x as f32),
        bounds.origin.y + px(first.y as f32),
    ));
    for pt in &points[1..] {
        path.line_to(point(
            bounds.origin.x + px(pt.x as f32),
            bounds.origin.y + px(pt.y as f32),
        ));
    }
    if let Ok(built) = path.build() {
        window.paint_path(built, rgba(pack_rgba(color)));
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

/// Builds a Retina-sharp, analytically circular-clipped `220 × 220` BGRA
/// [`RenderImage`] for the `11 × 11` pixel loupe using the precomputed LUT in
/// `captr-core` (zero per-frame `sqrt`/float math).
#[must_use]
pub fn build_loupe_render_image(grid: &[RgbaColor]) -> Arc<RenderImage> {
    let bgra = rasterize_loupe_bgra_220(grid);
    build_render_image_owned_bgra(bgra, PhysicalSize::new(220, 220))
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

/// Paints a crisp selection bounding outline and draggable endpoint handles
/// around the currently selected committed annotation in `Select` mode.
pub fn paint_selected_annotation_overlay(
    bounds: Bounds<Pixels>,
    shape: &AnnotationShape,
    window: &mut Window,
) {
    if let Some(bbox) = shape.bounding_box() {
        const PAD: f32 = 4.0;
        let outline = Bounds::new(
            point(
                bounds.origin.x + px(bbox.x as f32 - PAD),
                bounds.origin.y + px(bbox.y as f32 - PAD),
            ),
            size(
                px((bbox.width as f32).max(4.0) + PAD * 2.0),
                px((bbox.height as f32).max(4.0) + PAD * 2.0),
            ),
        );
        window.paint_quad(quad(
            outline,
            3.0,
            rgba(0x38BDF814),
            1.0,
            rgba(0x38BDF8D9),
            BorderStyle::Solid,
        ));
    }

    const HANDLE_R: f32 = 4.5;
    for (_, anchor) in shape.endpoint_handles() {
        let shadow = Bounds::new(
            point(
                bounds.origin.x + px(anchor.x as f32 - HANDLE_R - 0.5),
                bounds.origin.y + px(anchor.y as f32 - HANDLE_R + 0.75),
            ),
            size(px((HANDLE_R + 0.5) * 2.0), px((HANDLE_R + 0.5) * 2.0)),
        );
        window.paint_quad(quad(
            shadow,
            HANDLE_R + 0.5,
            rgba(0x00000059),
            0.0,
            rgba(0x00000000),
            BorderStyle::Solid,
        ));
        let dot = Bounds::new(
            point(
                bounds.origin.x + px(anchor.x as f32 - HANDLE_R),
                bounds.origin.y + px(anchor.y as f32 - HANDLE_R),
            ),
            size(px(HANDLE_R * 2.0), px(HANDLE_R * 2.0)),
        );
        window.paint_quad(quad(
            dot,
            HANDLE_R,
            rgba(0xFFFFFFFF),
            1.5,
            rgba(0x0284C7FF),
            BorderStyle::Solid,
        ));
    }
}

/// Paints a live WYSIWYG Beautify padding/backdrop frame around `selection`,
/// including a smooth opaque gradient, rounded-corner corner-cap masking, and
/// soft multi-layer drop shadow.
pub fn paint_beautify_frame(
    bounds: Bounds<Pixels>,
    selection: LogicalRect,
    config: &BeautifyConfig,
    window: &mut Window,
) {
    if !config.enabled {
        return;
    }
    let pad = config.padding as f32;
    let disp_w: f32 = bounds.size.width.into();
    let disp_h: f32 = bounds.size.height.into();

    let sx = selection.x as f32;
    let sy = selection.y as f32;
    let sw = selection.width as f32;
    let sh = selection.height as f32;

    let ox = (sx - pad).max(0.0);
    let oy = (sy - pad).max(0.0);
    let ox2 = (sx + sw + pad).min(disp_w);
    let oy2 = (sy + sh + pad).min(disp_h);

    let sample_bg = |t: f64| -> gpui_kit::Rgba {
        match config.preset.gradient_colors() {
            Some((c0, c1)) => {
                let inv = 1.0 - t.clamp(0.0, 1.0);
                let c = RgbaColor::new(
                    (f64::from(c0.r) * inv + f64::from(c1.r) * t).round() as u8,
                    (f64::from(c0.g) * inv + f64::from(c1.g) * t).round() as u8,
                    (f64::from(c0.b) * inv + f64::from(c1.b) * t).round() as u8,
                    255,
                );
                rgba(pack_rgba(c))
            }
            None => rgba(0x00000040),
        }
    };

    // Paint 48-band smooth opaque gradient across the 4 margin strips around `selection`.
    const BANDS: usize = 48;
    let total_h = (oy2 - oy).max(1.0);
    let band_h = total_h / BANDS as f32;
    for i in 0..BANDS {
        let by0 = oy + band_h * i as f32;
        let by1 = (by0 + band_h + 0.5).min(oy2);
        let t = (i as f64 + 0.5) / BANDS as f64;
        let band_color = sample_bg(t);

        if by0 < sy {
            let h = sy.min(by1) - by0;
            if h > 0.25 && ox2 > ox {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x + px(ox), bounds.origin.y + px(by0)),
                        size(px(ox2 - ox), px(h)),
                    ),
                    0.0,
                    band_color,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
        }
        if by1 > sy + sh {
            let y_start = by0.max(sy + sh);
            let h = by1 - y_start;
            if h > 0.25 && ox2 > ox {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x + px(ox), bounds.origin.y + px(y_start)),
                        size(px(ox2 - ox), px(h)),
                    ),
                    0.0,
                    band_color,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
        }
        let mid_y0 = by0.max(sy);
        let mid_y1 = by1.min(sy + sh);
        if mid_y1 > mid_y0 + 0.25 {
            let mh = mid_y1 - mid_y0;
            if sx > ox + 0.25 {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x + px(ox), bounds.origin.y + px(mid_y0)),
                        size(px(sx - ox), px(mh)),
                    ),
                    0.0,
                    band_color,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
            if ox2 > sx + sw + 0.25 {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x + px(sx + sw), bounds.origin.y + px(mid_y0)),
                        size(px(ox2 - (sx + sw)), px(mh)),
                    ),
                    0.0,
                    band_color,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
        }
    }

    // Mask the 4 sharp corners of `selection` so the screenshot appears genuinely rounded.
    let r = (config.corner_radius as f32).min(sw * 0.5).min(sh * 0.5);
    if r > 0.5 {
        let steps = (r.ceil() as usize).max(1);
        for row in 0..steps {
            let dy = (row as f32 + 0.5).min(r);
            let inset = (r - (r * r - (r - dy).powi(2)).max(0.0).sqrt()).max(0.0);
            if inset < 0.25 {
                continue;
            }
            let top_y = sy + row as f32;
            let bot_y = sy + sh - 1.0 - row as f32;
            let top_t = f64::from((top_y - oy) / total_h);
            let bot_t = f64::from((bot_y - oy) / total_h);
            let top_col = sample_bg(top_t);
            let bot_col = sample_bg(bot_t);

            for (cx, cy, col) in [
                (sx, top_y, top_col),
                (sx + sw - inset, top_y, top_col),
                (sx, bot_y, bot_col),
                (sx + sw - inset, bot_y, bot_col),
            ] {
                window.paint_quad(quad(
                    Bounds::new(
                        point(bounds.origin.x + px(cx), bounds.origin.y + px(cy)),
                        size(px(inset), px(1.2)),
                    ),
                    0.0,
                    col,
                    0.0,
                    rgba(0x00000000),
                    BorderStyle::Solid,
                ));
            }
        }
    }

    // Soft multi-layer drop shadow around the rounded screenshot.
    if config.shadow {
        for (spread, y_off, alpha) in [
            (2.0_f32, 2.0_f32, 0x00000028_u32),
            (5.0, 5.0, 0x00000018),
            (9.0, 8.0, 0x0000000C),
        ] {
            window.paint_quad(quad(
                Bounds::new(
                    point(
                        bounds.origin.x + px(sx - spread),
                        bounds.origin.y + px(sy - spread + y_off),
                    ),
                    size(px(sw + spread * 2.0), px(sh + spread * 2.0)),
                ),
                r + spread,
                rgba(0x00000000),
                spread,
                rgba(alpha),
                BorderStyle::Solid,
            ));
        }
    }
}
