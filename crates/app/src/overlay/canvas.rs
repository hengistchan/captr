//! Low-level GPUI `canvas` painters for the capture overlay: dimmed mask
//! cutout, Smart Snap / selection guides, vector annotations, GPU pixel loupe,
//! and OCR text-box overlay.

use std::sync::Arc;

use captr_core::annotation::{AnnotationShape, ShapeFillMode, arrow_head_wings};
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

/// Safe upper bound per edge for a single GPUI Metal Texture Atlas image tile
/// (GPUI's Metal polychrome atlas page is 4096×4096; keeping tiles <= 3840px
/// prevents `ERROR : allocating atlas tile` on tall scroll captures or 5K/6K pins).
pub const MAX_GPU_ATLAS_DIM: u32 = 3_840;

/// Converts a tightly packed **RGBA8** buffer into a BGRA [`RenderImage`] ready
/// for Metal upload. Designed for background-thread use (Smart Pins, blur
/// previews, and offscreen tests).
#[must_use]
pub fn build_render_image(rgba: &[u8], phys_size: PhysicalSize) -> Arc<RenderImage> {
    build_render_image_owned_bgra(rgba_to_bgra(rgba), phys_size)
}

/// Fast zero-clone streaming bilinear downsampler for tightly packed 4-channel
/// (`RGBA8` or `BGRA8`) pixel buffers.
///
/// Reads directly from `src` without cloning the 60–80 MB 5K/6K source buffer,
/// precomputes horizontal fixed-point weights once per image, and optionally
/// swaps R/B channels on the fly so RGBA→BGRA conversion happens in the same pass.
#[must_use]
fn downsample_4ch_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    swap_rb: bool,
) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let expected = sw.saturating_mul(sh).saturating_mul(4);
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 || src.len() < expected {
        return Vec::new();
    }

    let src_row_bytes = sw * 4;
    let mut dst = vec![0_u8; dw * dh * 4];

    // Precompute horizontal source pixel indices and 8-bit fractional weights (0..=256).
    let scale_x = sw as f64 / dw as f64;
    let mut x_lut: Vec<(usize, usize, u32)> = Vec::with_capacity(dw);
    for dx in 0..dw {
        let sx_f = ((dx as f64 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f64);
        let x0 = sx_f.floor() as usize;
        let x1 = (x0 + 1).min(sw - 1);
        let fx = ((sx_f - x0 as f64) * 256.0).round() as u32;
        x_lut.push((x0 * 4, x1 * 4, fx));
    }

    let scale_y = sh as f64 / dh as f64;
    let (c0_out, c2_out) = if swap_rb { (2, 0) } else { (0, 2) };

    for dy in 0..dh {
        let sy_f = ((dy as f64 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = sy_f.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = ((sy_f - y0 as f64) * 256.0).round() as u32;
        let inv_fy = 256 - fy;

        let row0 = &src[y0 * src_row_bytes..(y0 + 1) * src_row_bytes];
        let row1 = &src[y1 * src_row_bytes..(y1 + 1) * src_row_bytes];
        let dst_row = &mut dst[dy * dw * 4..(dy + 1) * dw * 4];

        for (dx, &(x0_off, x1_off, fx)) in x_lut.iter().enumerate() {
            let inv_fx = 256 - fx;
            let w00 = inv_fx * inv_fy;
            let w10 = fx * inv_fy;
            let w01 = inv_fx * fy;
            let w11 = fx * fy;

            let out_off = dx * 4;
            let ch0 = (u32::from(row0[x0_off]) * w00
                + u32::from(row0[x1_off]) * w10
                + u32::from(row1[x0_off]) * w01
                + u32::from(row1[x1_off]) * w11
                + 32_768)
                >> 16;
            let ch1 = (u32::from(row0[x0_off + 1]) * w00
                + u32::from(row0[x1_off + 1]) * w10
                + u32::from(row1[x0_off + 1]) * w01
                + u32::from(row1[x1_off + 1]) * w11
                + 32_768)
                >> 16;
            let ch2 = (u32::from(row0[x0_off + 2]) * w00
                + u32::from(row0[x1_off + 2]) * w10
                + u32::from(row1[x0_off + 2]) * w01
                + u32::from(row1[x1_off + 2]) * w11
                + 32_768)
                >> 16;
            let ch3 = (u32::from(row0[x0_off + 3]) * w00
                + u32::from(row0[x1_off + 3]) * w10
                + u32::from(row1[x0_off + 3]) * w01
                + u32::from(row1[x1_off + 3]) * w11
                + 32_768)
                >> 16;

            dst_row[out_off + c0_out] = ch0 as u8;
            dst_row[out_off + 1] = ch1 as u8;
            dst_row[out_off + c2_out] = ch2 as u8;
            dst_row[out_off + 3] = ch3 as u8;
        }
    }

    dst
}

/// Like [`build_render_image`], but proportionally downsamples the GPU display
/// texture when either dimension exceeds `max_dim` so tall scroll captures or
/// 5K/6K pins never exceed GPUI's Metal Texture Atlas page limit.
///
/// Callers should still retain the original full-resolution RGBA buffer for
/// lossless Save, Copy, and OCR.
#[must_use]
pub fn build_render_image_bounded(
    rgba: &[u8],
    phys_size: PhysicalSize,
    max_dim: u32,
) -> Arc<RenderImage> {
    let limit = max_dim.max(64);
    if phys_size.width <= limit && phys_size.height <= limit {
        return build_render_image(rgba, phys_size);
    }
    let scale = (f64::from(limit) / f64::from(phys_size.width.max(phys_size.height))).min(1.0);
    let dst_w = ((f64::from(phys_size.width) * scale).round() as u32).clamp(1, limit);
    let dst_h = ((f64::from(phys_size.height) * scale).round() as u32).clamp(1, limit);
    let bgra = downsample_4ch_bilinear(rgba, phys_size.width, phys_size.height, dst_w, dst_h, true);
    if !bgra.is_empty() {
        return build_render_image_owned_bgra(bgra, PhysicalSize::new(dst_w, dst_h));
    }
    build_render_image(rgba, phys_size)
}

/// Returns `Some(bounded_bgra_render_image)` only when `phys_size` exceeds
/// `max_dim` (e.g. 5K Studio Display / 6K Pro Display XDR), so normal displays
/// incur zero extra allocation while 5K/6K displays stay safely within GPUI's
/// 4096×4096 Metal Texture Atlas page limit.
#[must_use]
pub fn build_render_image_bounded_bgra(
    bgra: &[u8],
    phys_size: PhysicalSize,
    max_dim: u32,
) -> Option<Arc<RenderImage>> {
    let limit = max_dim.max(64);
    if phys_size.width <= limit && phys_size.height <= limit {
        return None;
    }
    let scale = (f64::from(limit) / f64::from(phys_size.width.max(phys_size.height))).min(1.0);
    let dst_w = ((f64::from(phys_size.width) * scale).round() as u32).clamp(1, limit);
    let dst_h = ((f64::from(phys_size.height) * scale).round() as u32).clamp(1, limit);
    let resized =
        downsample_4ch_bilinear(bgra, phys_size.width, phys_size.height, dst_w, dst_h, false);
    if resized.is_empty() {
        return None;
    }
    Some(build_render_image_owned_bgra(
        resized,
        PhysicalSize::new(dst_w, dst_h),
    ))
}

/// Paints the unified dimmed overlay inside `selection` outside all
/// [`AnnotationShape::Spotlight`] cutouts using exact 2D cell decomposition.
///
/// When `active_spotlight_dim` is `Some(dim)`, the selection dims immediately
/// even before the first cutout rectangle is drawn.
pub fn paint_spotlight_cutouts(
    bounds: Bounds<Pixels>,
    selection: LogicalRect,
    shapes: &[Arc<AnnotationShape>],
    draft: Option<&AnnotationShape>,
    active_spotlight_dim: Option<f64>,
    window: &mut Window,
) {
    let mut cutouts: SmallVec<[LogicalRect; 4]> = SmallVec::new();
    let mut shape_dim: Option<f64> = None;
    for shape in shapes.iter().map(Arc::as_ref).chain(draft) {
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

    let mut xs: SmallVec<[f64; 10]> = SmallVec::new();
    let mut ys: SmallVec<[f64; 10]> = SmallVec::new();
    xs.push(selection.x);
    xs.push(selection.max_x());
    ys.push(selection.y);
    ys.push(selection.max_y());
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
pub fn paint_annotations(
    bounds: Bounds<Pixels>,
    shapes: &[Arc<AnnotationShape>],
    draft: Option<&AnnotationShape>,
    window: &mut Window,
) {
    for shape in shapes.iter().map(Arc::as_ref).chain(draft) {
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
