//! Vector annotation models (Rectangle, Ellipse, Line, Arrow, Freehand Pen,
//! Highlighter, Numbered Step, Blur/Mosaic), undo/redo command stack, inline
//! toolbar placement math, and physical-pixel RGBA8 export compositing.

use crate::coords::{LogicalPoint, LogicalRect, LogicalSize};
use crate::image::{RgbaColor, RgbaImageData};
use std::sync::Arc;

/// Active inline annotation tool in the capture overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnotationTool {
    /// No annotation tool active (selection move/resize mode).
    #[default]
    Select,
    /// Outlined or filled rectangle annotation.
    Rectangle,
    /// Outlined or filled ellipse annotation.
    Ellipse,
    /// Straight line annotation.
    Line,
    /// Directional arrow annotation.
    Arrow,
    /// Freehand pen stroke.
    Pen,
    /// Semi-transparent non-accumulating highlighter stroke.
    Highlighter,
    /// Pixelated mosaic / blur redaction block.
    Mosaic,
    /// Auto-incrementing numbered step badge (with optional drag leader arrow).
    Numbered,
    /// Inline editable text annotation.
    Text,
    /// Spotlight cutout region that dims the surrounding selection.
    Spotlight,
}

/// Fill style for closed geometric shapes (`Rectangle`, `Ellipse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShapeFillMode {
    /// Stroke outline only.
    #[default]
    None,
    /// Semi-transparent interior fill plus solid outline.
    Translucent,
    /// Solid opaque fill.
    Solid,
}

impl ShapeFillMode {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Translucent => "translucent",
            Self::Solid => "solid",
        }
    }

    /// Parses a fill mode from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "translucent" => Some(Self::Translucent),
            "solid" => Some(Self::Solid),
            _ => None,
        }
    }

    /// Interior fill alpha (`0..=255`).
    #[must_use]
    pub const fn fill_alpha(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Translucent => 96,
            Self::Solid => 255,
        }
    }
}

/// Returns high-contrast foreground ink (pure white or deep charcoal) for text
/// or symbols rendered on top of `bg`.
#[must_use]
pub fn contrasting_ink(bg: RgbaColor) -> RgbaColor {
    let luma = 0.299 * f64::from(bg.r) + 0.587 * f64::from(bg.g) + 0.114 * f64::from(bg.b);
    if luma >= 165.0 {
        RgbaColor::new(24, 24, 27, 255)
    } else {
        RgbaColor::new(255, 255, 255, 255)
    }
}

/// Visual effect applied when [`AnnotationTool::Mosaic`] is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MosaicStyle {
    /// Classic pixelated mosaic blocks.
    #[default]
    Pixelate,
    /// Smooth Gaussian-style blur (WeChat / Feishu blur).
    GaussianBlur,
}

impl MosaicStyle {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Pixelate => "pixelate",
            Self::GaussianBlur => "gaussian_blur",
        }
    }

    /// Parses a mosaic style from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "pixelate" => Some(Self::Pixelate),
            "gaussian_blur" | "blur" => Some(Self::GaussianBlur),
            _ => None,
        }
    }
}

/// Drawing interaction mode when [`AnnotationTool::Mosaic`] is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MosaicDrawMode {
    /// Drag a rectangular region (box select).
    #[default]
    Area,
    /// Freehand brush stroke.
    Brush,
}

impl MosaicDrawMode {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Area => "area",
            Self::Brush => "brush",
        }
    }

    /// Parses a mosaic draw mode from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "area" => Some(Self::Area),
            "brush" => Some(Self::Brush),
            _ => None,
        }
    }
}

/// Visual style applied to newly created vector annotations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnnotationStyle {
    /// Stroke/fill color for vector tools.
    pub color: RgbaColor,
    /// Stroke thickness in logical points.
    pub stroke_width: f64,
    /// Fill mode for closed shapes (`Rectangle`, `Ellipse`).
    pub fill_mode: ShapeFillMode,
    /// Highlighter stroke width in logical points.
    pub highlighter_width: f64,
    /// Text annotation font size in logical points.
    pub font_size: f64,
    /// Active mosaic effect (pixelate blocks vs smooth Gaussian blur).
    pub mosaic_style: MosaicStyle,
    /// Active mosaic drawing mode (rectangular area vs freehand brush).
    pub mosaic_draw_mode: MosaicDrawMode,
    /// Mosaic cell size / blur strength in logical points.
    pub mosaic_block_size: u32,
    /// Freehand brush radius in logical points.
    pub brush_radius: f64,
    /// Background dim opacity (`0.15..=0.85`) outside [`AnnotationShape::Spotlight`] cutouts.
    pub spotlight_dim: f64,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: RgbaColor::new(239, 68, 68, 255), // Crisp red (#EF4444)
            stroke_width: 3.0,
            fill_mode: ShapeFillMode::None,
            highlighter_width: 16.0,
            font_size: 18.0,
            mosaic_style: MosaicStyle::Pixelate,
            mosaic_draw_mode: MosaicDrawMode::Area,
            mosaic_block_size: 10,
            brush_radius: 16.0,
            spotlight_dim: 0.55,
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
    /// Straight line segment from `start` to `end`.
    Line {
        /// Start point in display-local logical coordinates.
        start: LogicalPoint,
        /// End point in display-local logical coordinates.
        end: LogicalPoint,
        /// Line color.
        color: RgbaColor,
        /// Line width in logical points.
        stroke_width: f64,
    },
    /// Axis-aligned rectangle outline or filled shape.
    Rectangle {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Border/fill color.
        color: RgbaColor,
        /// Border width in logical points.
        stroke_width: f64,
        /// Interior fill mode.
        fill_mode: ShapeFillMode,
    },
    /// Axis-aligned ellipse outline or filled shape inscribed in `rect`.
    Ellipse {
        /// Display-local bounding rectangle.
        rect: LogicalRect,
        /// Border/fill color.
        color: RgbaColor,
        /// Border width in logical points.
        stroke_width: f64,
        /// Interior fill mode.
        fill_mode: ShapeFillMode,
    },
    /// Freehand opaque pen stroke.
    Freehand {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Stroke color.
        color: RgbaColor,
        /// Stroke width in logical points.
        stroke_width: f64,
    },
    /// Semi-transparent highlighter stroke (non-accumulating within a single stroke).
    Highlighter {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Base highlighter color (rendered at translucent alpha).
        color: RgbaColor,
        /// Stroke width in logical points.
        stroke_width: f64,
    },
    /// Auto-incrementing numbered step badge, optionally pointing to `target`.
    Numbered {
        /// Center of the numbered badge in display-local logical coordinates.
        center: LogicalPoint,
        /// Optional leader-arrow tip when the user drags from the badge.
        target: Option<LogicalPoint>,
        /// Step number (`1, 2, 3...`).
        number: u32,
        /// Badge fill & leader color.
        color: RgbaColor,
        /// Badge radius in logical points.
        radius: f64,
    },
    /// Inline text annotation anchored at its top-left `position`.
    Text {
        /// Top-left anchor in display-local logical coordinates.
        position: LogicalPoint,
        /// UTF-8 text content (may contain newlines).
        text: String,
        /// Text color.
        color: RgbaColor,
        /// Font size in logical points.
        font_size: f64,
    },
    /// Pixelated mosaic block over a rectangular region.
    Mosaic {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Mosaic cell size in logical points.
        block_size: u32,
    },
    /// Freehand pixelated mosaic brush snapped to a uniform pixel grid.
    MosaicBrush {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Mosaic cell size in logical points.
        block_size: u32,
        /// Brush radius in logical points.
        radius: f64,
    },
    /// Smooth Gaussian blur over a rectangular region.
    BlurRect {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Blur kernel radius in logical points.
        blur_radius: u32,
    },
    /// Freehand smooth Gaussian blur brush stroke.
    BlurBrush {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Brush radius in logical points.
        radius: f64,
    },
    /// Rectangular spotlight cutout that keeps its interior bright while dimming the rest.
    Spotlight {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Background dim opacity (`0.15..=0.85`).
        dim_opacity: f64,
    },
}

/// Interactive hit target on an existing committed [`AnnotationShape`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationHandle {
    /// Whole-shape body (dragging translates the entire annotation).
    Body,
    /// Start / tail endpoint (`Arrow`, `Line`) or badge center (`Numbered`).
    Start,
    /// End / tip endpoint (`Arrow`, `Line`, or `Numbered` leader tip).
    End,
}

impl AnnotationShape {
    /// Returns the corresponding [`AnnotationTool`] for this shape.
    #[must_use]
    pub const fn tool_kind(&self) -> AnnotationTool {
        match self {
            Self::Rectangle { .. } => AnnotationTool::Rectangle,
            Self::Ellipse { .. } => AnnotationTool::Ellipse,
            Self::Line { .. } => AnnotationTool::Line,
            Self::Arrow { .. } => AnnotationTool::Arrow,
            Self::Freehand { .. } => AnnotationTool::Pen,
            Self::Highlighter { .. } => AnnotationTool::Highlighter,
            Self::Numbered { .. } => AnnotationTool::Numbered,
            Self::Text { .. } => AnnotationTool::Text,
            Self::Mosaic { .. }
            | Self::MosaicBrush { .. }
            | Self::BlurRect { .. }
            | Self::BlurBrush { .. } => AnnotationTool::Mosaic,
            Self::Spotlight { .. } => AnnotationTool::Spotlight,
        }
    }

    /// Returns an axis-aligned display-local bounding box for selection chrome
    /// and coarse hit-testing.
    #[must_use]
    pub fn bounding_box(&self) -> Option<LogicalRect> {
        match self {
            Self::Arrow {
                start,
                end,
                stroke_width,
                ..
            }
            | Self::Line {
                start,
                end,
                stroke_width,
                ..
            } => {
                let pad = (*stroke_width * 0.5 + 4.0).max(5.0);
                let min_x = start.x.min(end.x) - pad;
                let min_y = start.y.min(end.y) - pad;
                let max_x = start.x.max(end.x) + pad;
                let max_y = start.y.max(end.y) + pad;
                Some(LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            }
            Self::Rectangle { rect, .. }
            | Self::Ellipse { rect, .. }
            | Self::Mosaic { rect, .. }
            | Self::BlurRect { rect, .. }
            | Self::Spotlight { rect, .. } => Some(*rect),
            Self::Freehand {
                points,
                stroke_width,
                ..
            }
            | Self::Highlighter {
                points,
                stroke_width,
                ..
            } => polyline_bounds(points, (*stroke_width * 0.5).max(3.0)),
            Self::MosaicBrush { points, radius, .. } | Self::BlurBrush { points, radius } => {
                polyline_bounds(points, (*radius).max(4.0))
            }
            Self::Numbered {
                center,
                target,
                radius,
                ..
            } => {
                let mut min_x = center.x - *radius;
                let mut min_y = center.y - *radius;
                let mut max_x = center.x + *radius;
                let mut max_y = center.y + *radius;
                if let Some(tip) = target {
                    min_x = min_x.min(tip.x - 4.0);
                    min_y = min_y.min(tip.y - 4.0);
                    max_x = max_x.max(tip.x + 4.0);
                    max_y = max_y.max(tip.y + 4.0);
                }
                Some(LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            }
            Self::Text {
                position,
                text,
                font_size,
                ..
            } => {
                let mut max_w = *font_size;
                let mut line_count = 0usize;
                for line in text.split('\n') {
                    line_count += 1;
                    let w: f64 = line
                        .chars()
                        .map(|ch| {
                            if ch.is_ascii() {
                                *font_size * 0.62
                            } else {
                                *font_size * 1.02
                            }
                        })
                        .sum();
                    max_w = max_w.max(w);
                }
                let lines = line_count.max(1) as f64;
                Some(LogicalRect::new(
                    position.x,
                    position.y,
                    max_w.max(20.0),
                    (lines * (*font_size) * 1.35).max(*font_size + 4.0),
                ))
            }
        }
    }

    /// Returns draggable endpoint handles (`Start` / `End`) for shapes that
    /// support endpoint repositioning (`Arrow`, `Line`, `Numbered` with leader).
    #[must_use]
    pub fn endpoint_handles(&self) -> Vec<(AnnotationHandle, LogicalPoint)> {
        match self {
            Self::Arrow { start, end, .. } | Self::Line { start, end, .. } => {
                vec![
                    (AnnotationHandle::Start, *start),
                    (AnnotationHandle::End, *end),
                ]
            }
            Self::Numbered {
                center,
                target: Some(tip),
                ..
            } => vec![
                (AnnotationHandle::Start, *center),
                (AnnotationHandle::End, *tip),
            ],
            Self::Spotlight { rect, .. } => vec![
                (AnnotationHandle::Start, LogicalPoint::new(rect.x, rect.y)),
                (
                    AnnotationHandle::End,
                    LogicalPoint::new(rect.max_x(), rect.max_y()),
                ),
            ],
            _ => Vec::new(),
        }
    }

    /// Hit-tests `pt` against this annotation within `tolerance` logical points.
    ///
    /// Endpoint handles take priority over whole-shape body hits.
    #[must_use]
    pub fn hit_test(&self, pt: LogicalPoint, tolerance: f64) -> Option<AnnotationHandle> {
        let handle_tol = tolerance.max(8.0);
        for (handle, anchor) in self.endpoint_handles() {
            if point_distance(pt, anchor) <= handle_tol {
                return Some(handle);
            }
        }

        match self {
            Self::Arrow {
                start,
                end,
                stroke_width,
                ..
            }
            | Self::Line {
                start,
                end,
                stroke_width,
                ..
            } => {
                let d = point_to_segment_distance(pt, *start, *end);
                (d <= (*stroke_width * 0.5 + tolerance).max(6.0)).then_some(AnnotationHandle::Body)
            }
            Self::Rectangle {
                rect,
                stroke_width,
                fill_mode,
                ..
            } => {
                let edge_tol = (*stroke_width * 0.5 + tolerance).max(6.0);
                let expanded = LogicalRect::new(
                    rect.x - edge_tol,
                    rect.y - edge_tol,
                    rect.width + edge_tol * 2.0,
                    rect.height + edge_tol * 2.0,
                );
                if !expanded.contains_point(pt) {
                    return None;
                }
                if *fill_mode != ShapeFillMode::None {
                    return Some(AnnotationHandle::Body);
                }
                let inner_w = rect.width - edge_tol * 2.0;
                let inner_h = rect.height - edge_tol * 2.0;
                if inner_w > 0.0 && inner_h > 0.0 {
                    let inner =
                        LogicalRect::new(rect.x + edge_tol, rect.y + edge_tol, inner_w, inner_h);
                    if inner.contains_point(pt) {
                        return None;
                    }
                }
                Some(AnnotationHandle::Body)
            }
            Self::Ellipse {
                rect,
                stroke_width,
                fill_mode,
                ..
            } => {
                let rx = rect.width * 0.5;
                let ry = rect.height * 0.5;
                if rx < 0.5 || ry < 0.5 {
                    return None;
                }
                let cx = rect.x + rx;
                let cy = rect.y + ry;
                let dx = pt.x - cx;
                let dy = pt.y - cy;
                let edge_tol = (*stroke_width * 0.5 + tolerance).max(6.0);
                let outer_norm =
                    ((dx / (rx + edge_tol)).powi(2) + (dy / (ry + edge_tol)).powi(2)).sqrt();
                if outer_norm > 1.0 {
                    return None;
                }
                if *fill_mode != ShapeFillMode::None {
                    return Some(AnnotationHandle::Body);
                }
                let inner_rx = rx - edge_tol;
                let inner_ry = ry - edge_tol;
                if inner_rx > 0.5 && inner_ry > 0.5 {
                    let inner_norm = ((dx / inner_rx).powi(2) + (dy / inner_ry).powi(2)).sqrt();
                    if inner_norm < 1.0 {
                        return None;
                    }
                }
                Some(AnnotationHandle::Body)
            }
            Self::Freehand {
                points,
                stroke_width,
                ..
            }
            | Self::Highlighter {
                points,
                stroke_width,
                ..
            } => {
                if points.is_empty() {
                    return None;
                }
                let pts: Vec<(f64, f64)> = points.iter().map(|p| (p.x, p.y)).collect();
                let d = min_distance_to_polyline(pt.x, pt.y, &pts);
                (d <= (*stroke_width * 0.5 + tolerance).max(6.0)).then_some(AnnotationHandle::Body)
            }
            Self::MosaicBrush { points, radius, .. } | Self::BlurBrush { points, radius } => {
                if points.is_empty() {
                    return None;
                }
                let pts: Vec<(f64, f64)> = points.iter().map(|p| (p.x, p.y)).collect();
                let d = min_distance_to_polyline(pt.x, pt.y, &pts);
                (d <= (*radius + tolerance * 0.5).max(6.0)).then_some(AnnotationHandle::Body)
            }
            Self::Numbered {
                center,
                target,
                radius,
                ..
            } => {
                if point_distance(pt, *center) <= *radius + tolerance.max(4.0) {
                    return Some(AnnotationHandle::Body);
                }
                if let Some(tip) = target
                    && point_to_segment_distance(pt, *center, *tip) <= tolerance.max(6.0)
                {
                    return Some(AnnotationHandle::Body);
                }
                None
            }
            Self::Text { .. } => {
                let b = self.bounding_box()?;
                let pad = tolerance.max(4.0);
                let hit = LogicalRect::new(
                    b.x - pad,
                    b.y - pad,
                    b.width + pad * 2.0,
                    b.height + pad * 2.0,
                );
                hit.contains_point(pt).then_some(AnnotationHandle::Body)
            }
            Self::Mosaic { rect, .. }
            | Self::BlurRect { rect, .. }
            | Self::Spotlight { rect, .. } => {
                let pad = tolerance.min(4.0);
                let hit = LogicalRect::new(
                    rect.x - pad,
                    rect.y - pad,
                    rect.width + pad * 2.0,
                    rect.height + pad * 2.0,
                );
                hit.contains_point(pt).then_some(AnnotationHandle::Body)
            }
        }
    }

    /// Translates this annotation by `(dx, dy)` in display-local logical points.
    pub fn translate(&mut self, dx: f64, dy: f64) {
        match self {
            Self::Arrow { start, end, .. } | Self::Line { start, end, .. } => {
                start.x += dx;
                start.y += dy;
                end.x += dx;
                end.y += dy;
            }
            Self::Rectangle { rect, .. }
            | Self::Ellipse { rect, .. }
            | Self::Mosaic { rect, .. }
            | Self::BlurRect { rect, .. }
            | Self::Spotlight { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
            Self::Freehand { points, .. }
            | Self::Highlighter { points, .. }
            | Self::MosaicBrush { points, .. }
            | Self::BlurBrush { points, .. } => {
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            Self::Numbered { center, target, .. } => {
                center.x += dx;
                center.y += dy;
                if let Some(tip) = target {
                    tip.x += dx;
                    tip.y += dy;
                }
            }
            Self::Text { position, .. } => {
                position.x += dx;
                position.y += dy;
            }
        }
    }

    /// Repositions a single endpoint handle (`Start` or `End`) to `pt`.
    pub fn set_endpoint(&mut self, handle: AnnotationHandle, pt: LogicalPoint) -> bool {
        match (self, handle) {
            (Self::Arrow { start, .. } | Self::Line { start, .. }, AnnotationHandle::Start) => {
                *start = pt;
                true
            }
            (Self::Arrow { end, .. } | Self::Line { end, .. }, AnnotationHandle::End) => {
                *end = pt;
                true
            }
            (Self::Numbered { center, .. }, AnnotationHandle::Start) => {
                *center = pt;
                true
            }
            (Self::Numbered { target, .. }, AnnotationHandle::End) => {
                *target = Some(pt);
                true
            }
            (Self::Spotlight { rect, .. }, AnnotationHandle::Start) => {
                let br = LogicalPoint::new(rect.max_x(), rect.max_y());
                let next = LogicalRect::from_points(pt, br);
                if next.width >= 4.0 && next.height >= 4.0 {
                    *rect = next;
                    true
                } else {
                    false
                }
            }
            (Self::Spotlight { rect, .. }, AnnotationHandle::End) => {
                let tl = LogicalPoint::new(rect.x, rect.y);
                let next = LogicalRect::from_points(tl, pt);
                if next.width >= 4.0 && next.height >= 4.0 {
                    *rect = next;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Updates this annotation's color, returning `true` if applicable.
    pub fn set_color(&mut self, new_color: RgbaColor) -> bool {
        match self {
            Self::Arrow { color, .. }
            | Self::Line { color, .. }
            | Self::Rectangle { color, .. }
            | Self::Ellipse { color, .. }
            | Self::Freehand { color, .. }
            | Self::Highlighter { color, .. }
            | Self::Numbered { color, .. }
            | Self::Text { color, .. } => {
                *color = new_color;
                true
            }
            Self::Mosaic { .. }
            | Self::MosaicBrush { .. }
            | Self::BlurRect { .. }
            | Self::BlurBrush { .. }
            | Self::Spotlight { .. } => false,
        }
    }

    /// Updates this annotation's stroke width (or numbered badge radius), returning `true` if applicable.
    pub fn set_stroke_width(&mut self, width: f64) -> bool {
        match self {
            Self::Arrow { stroke_width, .. }
            | Self::Line { stroke_width, .. }
            | Self::Rectangle { stroke_width, .. }
            | Self::Ellipse { stroke_width, .. }
            | Self::Freehand { stroke_width, .. } => {
                *stroke_width = width;
                true
            }
            Self::Numbered { radius, .. } => {
                *radius = if width < 2.5 {
                    11.0
                } else if width < 4.5 {
                    13.0
                } else {
                    16.0
                };
                true
            }
            _ => false,
        }
    }

    /// Updates a highlighter's stroke width, returning `true` if applicable.
    pub fn set_highlighter_width(&mut self, width: f64) -> bool {
        if let Self::Highlighter { stroke_width, .. } = self {
            *stroke_width = width;
            true
        } else {
            false
        }
    }

    /// Updates a text annotation's font size, returning `true` if applicable.
    pub fn set_font_size(&mut self, size: f64) -> bool {
        if let Self::Text { font_size, .. } = self {
            *font_size = size;
            true
        } else {
            false
        }
    }

    /// Updates a closed shape's fill mode, returning `true` if applicable.
    pub fn set_fill_mode(&mut self, mode: ShapeFillMode) -> bool {
        match self {
            Self::Rectangle { fill_mode, .. } | Self::Ellipse { fill_mode, .. } => {
                *fill_mode = mode;
                true
            }
            _ => false,
        }
    }

    /// Updates a spotlight annotation's background dim opacity, returning `true` if applicable.
    pub fn set_spotlight_dim(&mut self, dim: f64) -> bool {
        if let Self::Spotlight { dim_opacity, .. } = self {
            *dim_opacity = dim.clamp(0.15, 0.85);
            true
        } else {
            false
        }
    }

    /// Produces an [`AnnotationStyle`] overlaid with this shape's own visual
    /// attributes so the secondary toolbar reflects the selected shape.
    #[must_use]
    pub fn overlay_style(&self, base: AnnotationStyle) -> AnnotationStyle {
        let mut style = base;
        match self {
            Self::Arrow {
                color,
                stroke_width,
                ..
            }
            | Self::Line {
                color,
                stroke_width,
                ..
            }
            | Self::Freehand {
                color,
                stroke_width,
                ..
            } => {
                style.color = *color;
                style.stroke_width = *stroke_width;
            }
            Self::Rectangle {
                color,
                stroke_width,
                fill_mode,
                ..
            }
            | Self::Ellipse {
                color,
                stroke_width,
                fill_mode,
                ..
            } => {
                style.color = *color;
                style.stroke_width = *stroke_width;
                style.fill_mode = *fill_mode;
            }
            Self::Highlighter {
                color,
                stroke_width,
                ..
            } => {
                style.color = *color;
                style.highlighter_width = *stroke_width;
            }
            Self::Numbered { color, radius, .. } => {
                style.color = *color;
                style.stroke_width = if *radius < 12.0 {
                    2.0
                } else if *radius < 15.0 {
                    3.0
                } else {
                    5.0
                };
            }
            Self::Text {
                color, font_size, ..
            } => {
                style.color = *color;
                style.font_size = *font_size;
            }
            Self::Mosaic { block_size, .. } => {
                style.mosaic_style = MosaicStyle::Pixelate;
                style.mosaic_draw_mode = MosaicDrawMode::Area;
                style.mosaic_block_size = *block_size;
            }
            Self::MosaicBrush {
                block_size, radius, ..
            } => {
                style.mosaic_style = MosaicStyle::Pixelate;
                style.mosaic_draw_mode = MosaicDrawMode::Brush;
                style.mosaic_block_size = *block_size;
                style.brush_radius = *radius;
            }
            Self::BlurRect { blur_radius, .. } => {
                style.mosaic_style = MosaicStyle::GaussianBlur;
                style.mosaic_draw_mode = MosaicDrawMode::Area;
                style.mosaic_block_size = *blur_radius;
            }
            Self::BlurBrush { radius, .. } => {
                style.mosaic_style = MosaicStyle::GaussianBlur;
                style.mosaic_draw_mode = MosaicDrawMode::Brush;
                style.brush_radius = *radius;
            }
            Self::Spotlight { dim_opacity, .. } => {
                style.spotlight_dim = *dim_opacity;
            }
        }
        style
    }
}

fn polyline_bounds(points: &[LogicalPoint], pad: f64) -> Option<LogicalRect> {
    if points.is_empty() {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    Some(LogicalRect::new(
        min_x - pad,
        min_y - pad,
        (max_x - min_x) + pad * 2.0,
        (max_y - min_y) + pad * 2.0,
    ))
}

fn point_distance(a: LogicalPoint, b: LogicalPoint) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

fn point_to_segment_distance(p: LogicalPoint, a: LogicalPoint, b: LogicalPoint) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 1e-6 {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let proj = LogicalPoint::new(a.x + t * dx, a.y + t * dy);
    point_distance(p, proj)
}

/// Snapshot-backed undo/redo stack for committed vector & blur annotations.
///
/// Supports full undo/redo across creation, translation, endpoint dragging,
/// live property edits, text re-edits, and deletion.
#[derive(Debug, Clone, Default)]
pub struct AnnotationStack {
    committed: Arc<Vec<AnnotationShape>>,
    undo_stack: Vec<Arc<Vec<AnnotationShape>>>,
    redo_stack: Vec<Arc<Vec<AnnotationShape>>>,
}

impl AnnotationStack {
    /// Creates an empty annotation stack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Saves a snapshot of the current annotations prior to an in-place edit.
    pub fn snapshot_for_edit(&mut self) {
        self.undo_stack.push(Arc::clone(&self.committed));
        self.redo_stack.clear();
    }

    /// Commits a new annotation and clears any redo history.
    pub fn push(&mut self, shape: AnnotationShape) {
        self.snapshot_for_edit();
        Arc::make_mut(&mut self.committed).push(shape);
    }

    /// Returns a reference to the annotation at `index`, if present.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&AnnotationShape> {
        self.committed.get(index)
    }

    /// Returns a mutable reference to the annotation at `index`, if present.
    #[must_use]
    pub fn get_mut(&mut self, index: usize) -> Option<&mut AnnotationShape> {
        Arc::make_mut(&mut self.committed).get_mut(index)
    }

    /// Updates `dim_opacity` on all committed [`AnnotationShape::Spotlight`]
    /// shapes, recording an undo snapshot if any spotlight exists.
    pub fn set_all_spotlight_dim(&mut self, dim: f64) -> bool {
        let clamped = dim.clamp(0.15, 0.85);
        let has_spotlight = self
            .committed
            .iter()
            .any(|s| matches!(s, AnnotationShape::Spotlight { .. }));
        if !has_spotlight {
            return false;
        }
        self.snapshot_for_edit();
        for shape in Arc::make_mut(&mut self.committed).iter_mut() {
            shape.set_spotlight_dim(clamped);
        }
        true
    }

    /// Removes the annotation at `index`, recording an undo snapshot.
    pub fn remove(&mut self, index: usize) -> Option<AnnotationShape> {
        if index >= self.committed.len() {
            return None;
        }
        self.snapshot_for_edit();
        Some(Arc::make_mut(&mut self.committed).remove(index))
    }

    /// Hit-tests committed annotations from top-most (last drawn) to bottom-most.
    #[must_use]
    pub fn hit_test(&self, pt: LogicalPoint, tolerance: f64) -> Option<(usize, AnnotationHandle)> {
        for (idx, shape) in self.committed.iter().enumerate().rev() {
            if let Some(handle) = shape.hit_test(pt, tolerance) {
                return Some((idx, handle));
            }
        }
        None
    }

    /// Undoes the most recent annotation or edit, returning `true` if state changed.
    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            let current = std::mem::replace(&mut self.committed, prev);
            self.redo_stack.push(current);
            true
        } else {
            false
        }
    }

    /// Redoes the most recently undone annotation or edit, returning `true` if state changed.
    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            let current = std::mem::replace(&mut self.committed, next);
            self.undo_stack.push(current);
            true
        } else {
            false
        }
    }

    /// Returns `true` if at least one annotation or edit can be undone.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns `true` if at least one undone annotation or edit can be redone.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Returns a cheap shared snapshot of the active annotations (no deep copy).
    #[must_use]
    pub fn shared_items(&self) -> Arc<Vec<AnnotationShape>> {
        Arc::clone(&self.committed)
    }

    /// Returns all currently active annotations in draw order.
    #[must_use]
    pub fn items(&self) -> &[AnnotationShape] {
        &self.committed
    }

    /// Clears all annotations and undo/redo history.
    pub fn clear(&mut self) {
        self.committed = Arc::default();
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    /// Returns the next auto-incrementing step number (`1 + max existing`).
    #[must_use]
    pub fn next_number(&self) -> u32 {
        self.committed
            .iter()
            .filter_map(|shape| match shape {
                AnnotationShape::Numbered { number, .. } => Some(*number),
                _ => None,
            })
            .max()
            .map_or(1, |n| n.saturating_add(1))
    }
}

/// Vertical placement mode for the primary and secondary inline toolbars.
///
/// The secondary options bar always expands **away from the selection** so it
/// never covers the user's selected capture area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarPlacement {
    /// Default: `[Selection] -> gap(8) -> [Primary] -> gap(6) -> [Secondary]`.
    BelowSelection,
    /// Flipped above when near the bottom display edge:
    /// `[Secondary] -> gap(6) -> [Primary] -> gap(8) -> [Selection]`.
    AboveSelection,
    /// Fallback for full-screen or tall selections when neither below nor above
    /// fits: docked inside the bottom edge of the selection (`12px` inset) as
    /// `[Secondary] -> gap(6) -> [Primary]`.
    InsideBottom,
}

/// Computed display-local geometry for both the primary capture capsule and
/// its detached secondary options capsule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarLayout {
    /// Active vertical placement mode.
    pub placement: ToolbarPlacement,
    /// Bounding rectangle of the primary toolbar.
    pub primary: LogicalRect,
    /// Bounding rectangle of the secondary toolbar (left-aligned to `primary`,
    /// clamped within display bounds).
    pub secondary: LogicalRect,
}

/// Computes non-overlapping, anti-jump layout rectangles for the primary and
/// secondary toolbars relative to `selection` inside `display_size`.
///
/// Always reserves the combined height (`primary + 6px + secondary + gaps`)
/// when choosing [`ToolbarPlacement`] so expanding a secondary tool bar never
/// causes the primary bar to jump between below and above.
#[must_use]
pub fn compute_toolbar_layout(
    selection: LogicalRect,
    display_size: LogicalSize,
    primary_size: LogicalSize,
    secondary_size: LogicalSize,
) -> ToolbarLayout {
    const SELECTION_GAP: f64 = 8.0;
    const SUBBAR_GAP: f64 = 6.0;
    const SCREEN_MARGIN: f64 = 8.0;
    const INSIDE_BOTTOM_PAD: f64 = 12.0;

    // Right-align primary toolbar to selection by default, clamped strictly inside display.
    let preferred_primary_x = selection.max_x() - primary_size.width;
    let max_primary_x =
        (display_size.width - primary_size.width - SCREEN_MARGIN).max(SCREEN_MARGIN);
    let primary_x = preferred_primary_x.clamp(SCREEN_MARGIN, max_primary_x);

    // Left-align secondary toolbar to primary toolbar (where Arrow/Rect/Mosaic live),
    // clamped inside display bounds so it never clips off the right edge.
    let max_secondary_x =
        (display_size.width - secondary_size.width - SCREEN_MARGIN).max(SCREEN_MARGIN);
    let secondary_x = primary_x.clamp(SCREEN_MARGIN, max_secondary_x);

    let reserved_stack_h = primary_size.height + SUBBAR_GAP + secondary_size.height;

    let below_primary_y = selection.max_y() + SELECTION_GAP;
    let above_secondary_y = selection.y - SELECTION_GAP - reserved_stack_h;

    let (placement, primary_y, secondary_y) =
        if below_primary_y + reserved_stack_h + SCREEN_MARGIN <= display_size.height {
            let sec_y = below_primary_y + primary_size.height + SUBBAR_GAP;
            (ToolbarPlacement::BelowSelection, below_primary_y, sec_y)
        } else if above_secondary_y >= SCREEN_MARGIN {
            let pri_y = selection.y - SELECTION_GAP - primary_size.height;
            let sec_y = pri_y - SUBBAR_GAP - secondary_size.height;
            (ToolbarPlacement::AboveSelection, pri_y, sec_y)
        } else {
            let anchor_bottom = selection.max_y().min(display_size.height) - INSIDE_BOTTOM_PAD;
            let max_pri_y =
                (display_size.height - primary_size.height - SCREEN_MARGIN).max(SCREEN_MARGIN);
            let pri_y = (anchor_bottom - primary_size.height).clamp(SCREEN_MARGIN, max_pri_y);
            let sec_y = (pri_y - SUBBAR_GAP - secondary_size.height).max(SCREEN_MARGIN);
            (ToolbarPlacement::InsideBottom, pri_y, sec_y)
        };

    ToolbarLayout {
        placement,
        primary: LogicalRect::new(
            primary_x,
            primary_y,
            primary_size.width,
            primary_size.height,
        ),
        secondary: LogicalRect::new(
            secondary_x,
            secondary_y,
            secondary_size.width,
            secondary_size.height,
        ),
    }
}

/// Computes the display-local top-left origin for the primary inline toolbar
/// beneath `selection` (convenience wrapper around [`compute_toolbar_layout`]).
#[must_use]
pub fn compute_toolbar_origin(
    selection: LogicalRect,
    display_size: LogicalSize,
    toolbar_size: LogicalSize,
) -> LogicalPoint {
    let layout = compute_toolbar_layout(selection, display_size, toolbar_size, toolbar_size);
    LogicalPoint::new(layout.primary.x, layout.primary.y)
}

/// Which quadrant around the cursor the pixel magnifier (loupe) is placed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoupeQuadrant {
    /// Default: below-right of cursor.
    BottomRight,
    /// Flipped left when near the right display edge.
    BottomLeft,
    /// Flipped above when near the bottom display edge.
    TopRight,
    /// Flipped both left and above when near the bottom-right corner.
    TopLeft,
}

/// Computed display-local placement for the circular pixel loupe and its
/// attached HEX/coordinate pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoupeLayout {
    /// Active quadrant relative to the cursor.
    pub quadrant: LoupeQuadrant,
    /// Display-local bounding rectangle of the loupe + color pill widget.
    pub rect: LogicalRect,
}

/// Computes the four-quadrant anti-clipping placement for the pixel magnifier
/// widget around `cursor`, keeping a tight `16px` gap from the cursor center
/// to the outer edge of the widget.
#[must_use]
pub fn compute_loupe_layout(
    cursor: LogicalPoint,
    display_size: LogicalSize,
    widget_size: LogicalSize,
) -> LoupeLayout {
    const CURSOR_OFFSET: f64 = 16.0;
    const EDGE_MARGIN: f64 = 8.0;

    let flip_left = cursor.x + CURSOR_OFFSET + widget_size.width + EDGE_MARGIN > display_size.width;
    let flip_top =
        cursor.y + CURSOR_OFFSET + widget_size.height + EDGE_MARGIN > display_size.height;

    let raw_x = if flip_left {
        cursor.x - CURSOR_OFFSET - widget_size.width
    } else {
        cursor.x + CURSOR_OFFSET
    };
    let raw_y = if flip_top {
        cursor.y - CURSOR_OFFSET - widget_size.height
    } else {
        cursor.y + CURSOR_OFFSET
    };

    let max_x = (display_size.width - widget_size.width - EDGE_MARGIN).max(EDGE_MARGIN);
    let max_y = (display_size.height - widget_size.height - EDGE_MARGIN).max(EDGE_MARGIN);
    let x = raw_x.clamp(EDGE_MARGIN, max_x);
    let y = raw_y.clamp(EDGE_MARGIN, max_y);

    let quadrant = match (flip_left, flip_top) {
        (false, false) => LoupeQuadrant::BottomRight,
        (true, false) => LoupeQuadrant::BottomLeft,
        (false, true) => LoupeQuadrant::TopRight,
        (true, true) => LoupeQuadrant::TopLeft,
    };

    LoupeLayout {
        quadrant,
        rect: LogicalRect::new(x, y, widget_size.width, widget_size.height),
    }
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

    let mut spotlight_applied = false;
    for shape in annotations {
        match shape {
            AnnotationShape::Spotlight { .. } => {
                if !spotlight_applied {
                    spotlight_applied = true;
                    apply_spotlight_cutouts(image, selection_origin, scale_factor, annotations);
                }
            }
            AnnotationShape::Mosaic { rect, block_size } => {
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let phys_block = ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                apply_mosaic(image, x1, y1, x2, y2, phys_block);
            }
            AnnotationShape::MosaicBrush {
                points,
                block_size,
                radius,
            } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let phys_block = ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                let phys_radius = (*radius * scale_factor).max(4.0);
                apply_mosaic_brush(image, &phys_pts, phys_block, phys_radius);
            }
            AnnotationShape::BlurRect { rect, blur_radius } => {
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let phys_blur =
                    ((f64::from(*blur_radius) * scale_factor).round() as i32).clamp(10, 28);
                apply_blur_rect(image, x1, y1, x2, y2, phys_blur);
            }
            AnnotationShape::BlurBrush { points, radius } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let phys_radius = (*radius * scale_factor).max(4.0);
                apply_blur_brush(image, &phys_pts, phys_radius);
            }
            AnnotationShape::Rectangle {
                rect,
                color,
                stroke_width,
                fill_mode,
            } => {
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let thickness = ((*stroke_width * scale_factor).round() as i32).max(1);
                if *fill_mode != ShapeFillMode::None {
                    let fill_col =
                        RgbaColor::new(color.r, color.g, color.b, fill_mode.fill_alpha());
                    fill_rect(image, x1, y1, x2, y2, fill_col);
                }
                if *fill_mode != ShapeFillMode::Solid {
                    draw_rect_outline(image, x1, y1, x2, y2, thickness, *color);
                }
            }
            AnnotationShape::Ellipse {
                rect,
                color,
                stroke_width,
                fill_mode,
            } => {
                let cx = (rect.x + rect.width * 0.5 - selection_origin.x) * scale_factor;
                let cy = (rect.y + rect.height * 0.5 - selection_origin.y) * scale_factor;
                let rx = rect.width * 0.5 * scale_factor;
                let ry = rect.height * 0.5 * scale_factor;
                let thickness = (*stroke_width * scale_factor).max(1.0);
                draw_ellipse(image, cx, cy, rx, ry, thickness, *color, *fill_mode);
            }
            AnnotationShape::Line {
                start,
                end,
                color,
                stroke_width,
            } => {
                let sx = (start.x - selection_origin.x) * scale_factor;
                let sy = (start.y - selection_origin.y) * scale_factor;
                let ex = (end.x - selection_origin.x) * scale_factor;
                let ey = (end.y - selection_origin.y) * scale_factor;
                let radius = (*stroke_width * scale_factor * 0.5).max(1.0);
                draw_thick_segment(image, sx, sy, ex, ey, radius, *color);
            }
            AnnotationShape::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => {
                draw_arrow_phys(
                    image,
                    *start,
                    *end,
                    *color,
                    *stroke_width,
                    selection_origin,
                    scale_factor,
                );
            }
            AnnotationShape::Freehand {
                points,
                color,
                stroke_width,
            } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let radius = (*stroke_width * scale_factor * 0.5).max(1.0);
                draw_polyline(image, &phys_pts, radius, *color);
            }
            AnnotationShape::Highlighter {
                points,
                color,
                stroke_width,
            } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let radius = (*stroke_width * scale_factor * 0.5).max(3.0);
                let hl_color = RgbaColor::new(color.r, color.g, color.b, 92);
                draw_polyline(image, &phys_pts, radius, hl_color);
            }
            AnnotationShape::Numbered {
                center,
                target,
                number,
                color,
                radius,
            } => {
                if let Some(tip) = *target {
                    let leader_width = (*radius * 0.24).clamp(2.5, 4.0);
                    draw_arrow_phys(
                        image,
                        *center,
                        tip,
                        *color,
                        leader_width,
                        selection_origin,
                        scale_factor,
                    );
                }
                let cx = (center.x - selection_origin.x) * scale_factor;
                let cy = (center.y - selection_origin.y) * scale_factor;
                let phys_r = (*radius * scale_factor).max(6.0);
                let halo_r = phys_r + (1.5 * scale_factor).max(1.0);
                draw_filled_circle(image, cx, cy, halo_r, RgbaColor::new(255, 255, 255, 235));
                draw_filled_circle(image, cx, cy, phys_r, *color);
                draw_vector_number(image, cx, cy, phys_r, *number, contrasting_ink(*color));
            }
            AnnotationShape::Text { .. } => {
                // Rasterized via `captr-platform::TextRasterizer` for native OS
                // typography (full Unicode, CJK, and Emoji support).
            }
        }
    }
}

/// Dims all pixels outside the union of every [`AnnotationShape::Spotlight`]
/// rectangle in `annotations`.
fn apply_spotlight_cutouts(
    image: &mut RgbaImageData,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    annotations: &[AnnotationShape],
) {
    let mut cutouts: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut dim_opacity = 0.55_f64;
    for shape in annotations {
        if let AnnotationShape::Spotlight {
            rect,
            dim_opacity: d,
        } = shape
        {
            let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
            let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
            let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
            let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
            cutouts.push((x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)));
            dim_opacity = (*d).clamp(0.15, 0.85);
        }
    }
    if cutouts.is_empty() {
        return;
    }

    let keep = 1.0 - dim_opacity;
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    for y in 0..h {
        let row_base = (y as usize) * (w as usize) * 4;
        for x in 0..w {
            let inside_cutout = cutouts
                .iter()
                .any(|&(x1, y1, x2, y2)| x >= x1 && x < x2 && y >= y1 && y < y2);
            if !inside_cutout {
                let idx = row_base + (x as usize) * 4;
                image.rgba[idx] = (f64::from(image.rgba[idx]) * keep).round() as u8;
                image.rgba[idx + 1] = (f64::from(image.rgba[idx + 1]) * keep).round() as u8;
                image.rgba[idx + 2] = (f64::from(image.rgba[idx + 2]) * keep).round() as u8;
            }
        }
    }
}

fn apply_blur_rect(image: &mut RgbaImageData, x1: i32, y1: i32, x2: i32, y2: i32, blur_k: i32) {
    let img_w = image.size.width as i32;
    let img_h = image.size.height as i32;
    let cx1 = x1.clamp(0, img_w);
    let cy1 = y1.clamp(0, img_h);
    let cx2 = x2.clamp(0, img_w);
    let cy2 = y2.clamp(0, img_h);
    if cx2 <= cx1 || cy2 <= cy1 {
        return;
    }

    // Three H+V box passes spread up to `3 * blur_k` pixels, so pad the ROI by
    // that much; otherwise edge-clamping tints the blurred rectangle borders.
    let pad = blur_k * 3 + 2;
    let rx1 = (cx1 - pad).clamp(0, img_w);
    let ry1 = (cy1 - pad).clamp(0, img_h);
    let rx2 = (cx2 + pad).clamp(0, img_w);
    let ry2 = (cy2 + pad).clamp(0, img_h);
    let roi_w = (rx2 - rx1) as usize;
    let roi_h = (ry2 - ry1) as usize;
    let stride = image.size.width as usize * 4;

    let mut blurred = vec![0u8; roi_w * roi_h * 4];
    for y in 0..roi_h {
        let src_start = ((ry1 as usize) + y) * stride + (rx1 as usize) * 4;
        let dst_start = y * roi_w * 4;
        if let (Some(src), Some(dst)) = (
            image.rgba.get(src_start..src_start + roi_w * 4),
            blurred.get_mut(dst_start..dst_start + roi_w * 4),
        ) {
            dst.copy_from_slice(src);
        }
    }

    let mut temp = vec![0u8; blurred.len()];
    // 3-pass separable box blur closely approximates a true Gaussian kernel.
    for _ in 0..3 {
        box_blur_horizontal(&blurred, &mut temp, roi_w, roi_h, blur_k as usize);
        box_blur_vertical(&temp, &mut blurred, roi_w, roi_h, blur_k as usize);
    }

    for y in cy1..cy2 {
        let ry = (y - ry1) as usize;
        let dst_row = (y as usize) * stride;
        let src_row = ry * roi_w * 4;
        for x in cx1..cx2 {
            let rx = (x - rx1) as usize;
            let src_idx = src_row + rx * 4;
            let dst_idx = dst_row + (x as usize) * 4;
            if let (Some(src), Some(dst)) = (
                blurred.get(src_idx..src_idx + 4),
                image.rgba.get_mut(dst_idx..dst_idx + 4),
            ) {
                dst.copy_from_slice(src);
            }
        }
    }
}

fn apply_mosaic_brush(
    image: &mut RgbaImageData,
    points: &[(f64, f64)],
    block_size: i32,
    radius: f64,
) {
    let img_w = image.size.width as i32;
    let img_h = image.size.height as i32;
    if img_w <= 0 || img_h <= 0 || points.is_empty() || block_size <= 0 {
        return;
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in points {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }

    let cell_x1 = (((min_x - radius).floor() as i32).max(0) / block_size) * block_size;
    let cell_y1 = (((min_y - radius).floor() as i32).max(0) / block_size) * block_size;
    let cell_x2 = ((max_x + radius).ceil() as i32).min(img_w);
    let cell_y2 = ((max_y + radius).ceil() as i32).min(img_h);

    let half_block = f64::from(block_size) * 0.5;
    let mut by = cell_y1;
    while by < cell_y2 {
        let mut bx = cell_x1;
        while bx < cell_x2 {
            let cx = f64::from(bx) + half_block;
            let cy = f64::from(by) + half_block;
            if min_distance_to_polyline(cx, cy, points) <= radius + half_block * 0.5 {
                apply_mosaic(image, bx, by, bx + block_size, by + block_size, block_size);
            }
            bx += block_size;
        }
        by += block_size;
    }
}

fn apply_blur_brush(image: &mut RgbaImageData, points: &[(f64, f64)], radius: f64) {
    let img_w = image.size.width as i32;
    let img_h = image.size.height as i32;
    if img_w <= 0 || img_h <= 0 || points.is_empty() {
        return;
    }

    let blur_k = ((radius * 0.55).round() as i32).clamp(6, 26);
    let pad = (radius.ceil() as i32) + blur_k + 2;

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in points {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }

    let rx1 = ((min_x.floor() as i32) - pad).clamp(0, img_w);
    let ry1 = ((min_y.floor() as i32) - pad).clamp(0, img_h);
    let rx2 = ((max_x.ceil() as i32) + pad).clamp(0, img_w);
    let ry2 = ((max_y.ceil() as i32) + pad).clamp(0, img_h);
    if rx2 <= rx1 || ry2 <= ry1 {
        return;
    }

    let roi_w = (rx2 - rx1) as usize;
    let roi_h = (ry2 - ry1) as usize;
    let stride = image.size.width as usize * 4;

    // Extract ROI into a tight RGBA buffer and run 3-pass separable box blur
    // (true Gaussian approximation) for clean WeChat/Feishu-style blur.
    let mut roi = vec![0u8; roi_w * roi_h * 4];
    for y in 0..roi_h {
        let src_start = ((ry1 as usize) + y) * stride + (rx1 as usize) * 4;
        let dst_start = y * roi_w * 4;
        if let (Some(src), Some(dst)) = (
            image.rgba.get(src_start..src_start + roi_w * 4),
            roi.get_mut(dst_start..dst_start + roi_w * 4),
        ) {
            dst.copy_from_slice(src);
        }
    }

    let mut blurred = roi.clone();
    let mut temp = vec![0u8; roi.len()];
    for _ in 0..3 {
        box_blur_horizontal(&blurred, &mut temp, roi_w, roi_h, blur_k as usize);
        box_blur_vertical(&temp, &mut blurred, roi_w, roi_h, blur_k as usize);
    }

    // Tight, crisp feathered edge (inner 78% fully blurred, outer 22% smoothstep).
    let inner_r = radius * 0.78;
    let feather = (radius - inner_r).max(1.0);
    for y in 0..roi_h {
        let py = f64::from(ry1 + y as i32) + 0.5;
        for x in 0..roi_w {
            let px = f64::from(rx1 + x as i32) + 0.5;
            let dist = min_distance_to_polyline(px, py, points);
            if dist >= radius {
                continue;
            }
            let alpha = if dist <= inner_r {
                1.0
            } else {
                let u = ((radius - dist) / feather).clamp(0.0, 1.0);
                // Smoothstep falloff for soft finger-smudge edges.
                u * u * (3.0 - 2.0 * u)
            };

            let roi_idx = (y * roi_w + x) * 4;
            let img_idx = ((ry1 as usize) + y) * stride + ((rx1 as usize) + x) * 4;
            if let (Some(blur_px), Some(dst_px)) = (
                blurred.get(roi_idx..roi_idx + 4),
                image.rgba.get_mut(img_idx..img_idx + 4),
            ) {
                for c in 0..4 {
                    let orig = f64::from(dst_px[c]);
                    let blur = f64::from(blur_px[c]);
                    dst_px[c] = (orig + (blur - orig) * alpha).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

fn min_distance_to_polyline(px: f64, py: f64, points: &[(f64, f64)]) -> f64 {
    if points.len() == 1 {
        let (ax, ay) = points[0];
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let mut best_sq = f64::INFINITY;
    for seg in points.windows(2) {
        let (ax, ay) = seg[0];
        let (bx, by) = seg[1];
        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq > 1e-6 {
            (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let proj_x = ax + t * dx;
        let proj_y = ay + t * dy;
        let d_sq = (px - proj_x).powi(2) + (py - proj_y).powi(2);
        if d_sq < best_sq {
            best_sq = d_sq;
        }
    }
    best_sq.sqrt()
}

/// Fixed-point reciprocal for dividing by `win` (`u32`) in `box_blur_*`:
/// `((sum * inv + (1 << 23)) >> 24)` equals `(sum + win / 2) / win` for
/// all `sum <= 255 * (2 * 28 + 1) = 14_535`.
#[inline]
const fn box_blur_inv(win: u32) -> u32 {
    ((1_u64 << 24) / win as u64) as u32 + 1
}

#[inline]
const fn div_win_fast(sum: u32, inv: u32) -> u8 {
    ((sum.saturating_mul(inv) + (1 << 23)) >> 24) as u8
}

fn box_blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let k = radius.min(w.saturating_sub(1));
    if k == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let win = (2 * k + 1) as u32;
    let inv = box_blur_inv(win);
    let left_end = k.min(w);
    let right_start = w.saturating_sub(k + 1).max(left_end);

    for y in 0..h {
        let row = y * w * 4;
        let mut sums = [0u32; 4];
        for i in -(k as isize)..=(k as isize) {
            let sx = i.clamp(0, (w - 1) as isize) as usize;
            let idx = row + sx * 4;
            for c in 0..4 {
                sums[c] += u32::from(src[idx + c]);
            }
        }
        // Left edge (clamped remove_x = 0).
        for x in 0..left_end {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = div_win_fast(sums[c], inv);
            }
            let remove_x = (x as isize - k as isize).max(0) as usize;
            let add_x = (x + k + 1).min(w - 1);
            let r_idx = row + remove_x * 4;
            let a_idx = row + add_x * 4;
            for c in 0..4 {
                sums[c] = sums[c] + u32::from(src[a_idx + c]) - u32::from(src[r_idx + c]);
            }
        }
        // Interior (zero bounds clamping).
        for x in left_end..right_start {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = div_win_fast(sums[c], inv);
            }
            let r_idx = row + (x - k) * 4;
            let a_idx = row + (x + k + 1) * 4;
            for c in 0..4 {
                sums[c] = sums[c] + u32::from(src[a_idx + c]) - u32::from(src[r_idx + c]);
            }
        }
        // Right edge (clamped add_x = w - 1).
        for x in right_start..w {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = div_win_fast(sums[c], inv);
            }
            let remove_x = (x as isize - k as isize).clamp(0, (w - 1) as isize) as usize;
            let add_x = (x + k + 1).min(w - 1);
            let r_idx = row + remove_x * 4;
            let a_idx = row + add_x * 4;
            for c in 0..4 {
                sums[c] = sums[c] + u32::from(src[a_idx + c]) - u32::from(src[r_idx + c]);
            }
        }
    }
}

fn box_blur_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let k = radius.min(h.saturating_sub(1));
    if k == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let win = (2 * k + 1) as u32;
    let inv = box_blur_inv(win);
    let row_bytes = w * 4;

    // Row-major traversal with a 1-row accumulator keeps all reads and writes
    // sequential in L1 cache instead of striding by `w * 4` per pixel.
    let mut sums = vec![0u32; row_bytes];
    for i in -(k as isize)..=(k as isize) {
        let sy = i.clamp(0, (h - 1) as isize) as usize;
        let src_row = &src[sy * row_bytes..(sy + 1) * row_bytes];
        for (sum, &px) in sums.iter_mut().zip(src_row.iter()) {
            *sum += u32::from(px);
        }
    }

    for y in 0..h {
        let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
        for (out, &sum) in dst_row.iter_mut().zip(sums.iter()) {
            *out = div_win_fast(sum, inv);
        }
        let remove_y = (y as isize - k as isize).clamp(0, (h - 1) as isize) as usize;
        let add_y = (y + k + 1).min(h - 1);
        let rem_row = &src[remove_y * row_bytes..(remove_y + 1) * row_bytes];
        let add_row = &src[add_y * row_bytes..(add_y + 1) * row_bytes];
        for ((sum, &add), &rem) in sums.iter_mut().zip(add_row.iter()).zip(rem_row.iter()) {
            *sum = *sum + u32::from(add) - u32::from(rem);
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

fn draw_arrow_phys(
    image: &mut RgbaImageData,
    start: LogicalPoint,
    end: LogicalPoint,
    color: RgbaColor,
    stroke_width: f64,
    selection_origin: LogicalPoint,
    scale_factor: f64,
) {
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

#[allow(clippy::too_many_arguments)]
fn draw_ellipse(
    image: &mut RgbaImageData,
    cx: f64,
    cy: f64,
    rx: f64,
    ry: f64,
    thickness: f64,
    color: RgbaColor,
    fill_mode: ShapeFillMode,
) {
    if rx < 0.5 || ry < 0.5 {
        return;
    }
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let pad = thickness * 0.5 + 2.0;
    let min_x = (cx - rx - pad).floor().clamp(0.0, f64::from(w)) as i32;
    let max_x = (cx + rx + pad).ceil().clamp(0.0, f64::from(w)) as i32;
    let min_y = (cy - ry - pad).floor().clamp(0.0, f64::from(h)) as i32;
    let max_y = (cy + ry + pad).ceil().clamp(0.0, f64::from(h)) as i32;

    let inner_rx = (rx - thickness).max(0.0);
    let inner_ry = (ry - thickness).max(0.0);
    let fill_col = RgbaColor::new(color.r, color.g, color.b, fill_mode.fill_alpha());

    for y in min_y..max_y {
        let dy = f64::from(y) + 0.5 - cy;
        for x in min_x..max_x {
            let dx = f64::from(x) + 0.5 - cx;
            let outer_norm = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
            if outer_norm > 1.0 {
                continue;
            }
            let inside_inner = inner_rx > 0.5
                && inner_ry > 0.5
                && ((dx / inner_rx).powi(2) + (dy / inner_ry).powi(2)) < 1.0;

            if fill_mode == ShapeFillMode::Solid || !inside_inner {
                blend_pixel(image, x, y, color);
            } else if fill_mode == ShapeFillMode::Translucent {
                blend_pixel(image, x, y, fill_col);
            }
        }
    }
}

fn draw_polyline(image: &mut RgbaImageData, points: &[(f64, f64)], radius: f64, color: RgbaColor) {
    if points.is_empty() {
        return;
    }
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in points {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    let x1 = (min_x - radius - 1.0).floor().clamp(0.0, f64::from(w)) as i32;
    let y1 = (min_y - radius - 1.0).floor().clamp(0.0, f64::from(h)) as i32;
    let x2 = (max_x + radius + 1.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let y2 = (max_y + radius + 1.0).ceil().clamp(0.0, f64::from(h)) as i32;

    // Single-pass distance field blend ensures translucent highlighter strokes
    // never double-blend where a stroke overlaps itself.
    for y in y1..y2 {
        let py = f64::from(y) + 0.5;
        for x in x1..x2 {
            let px = f64::from(x) + 0.5;
            let d = min_distance_to_polyline(px, py, points);
            if d <= radius + 0.5 {
                let coverage = (radius + 0.5 - d).clamp(0.0, 1.0);
                let a = (f64::from(color.a) * coverage).round().clamp(0.0, 255.0) as u8;
                if a > 0 {
                    blend_pixel(image, x, y, RgbaColor::new(color.r, color.g, color.b, a));
                }
            }
        }
    }
}

fn draw_filled_circle(image: &mut RgbaImageData, cx: f64, cy: f64, radius: f64, color: RgbaColor) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let x1 = (cx - radius - 1.0).floor().clamp(0.0, f64::from(w)) as i32;
    let y1 = (cy - radius - 1.0).floor().clamp(0.0, f64::from(h)) as i32;
    let x2 = (cx + radius + 1.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let y2 = (cy + radius + 1.0).ceil().clamp(0.0, f64::from(h)) as i32;

    for y in y1..y2 {
        let dy = f64::from(y) + 0.5 - cy;
        for x in x1..x2 {
            let dx = f64::from(x) + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= radius + 0.5 {
                let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
                let a = (f64::from(color.a) * coverage).round().clamp(0.0, 255.0) as u8;
                if a > 0 {
                    blend_pixel(image, x, y, RgbaColor::new(color.r, color.g, color.b, a));
                }
            }
        }
    }
}

/// Draws a centered multi-digit number (`1..=999`) inside a numbered badge
/// using crisp anti-aliased vector polyline strokes.
fn draw_vector_number(
    image: &mut RgbaImageData,
    cx: f64,
    cy: f64,
    badge_radius: f64,
    number: u32,
    color: RgbaColor,
) {
    let text = number.to_string();
    let count = text.len() as f64;
    let digit_h = if text.len() == 1 {
        badge_radius * 0.96
    } else if text.len() == 2 {
        badge_radius * 0.80
    } else {
        badge_radius * 0.62
    };
    let digit_w = digit_h * 0.58;
    let gap = digit_w * 0.32;
    let total_w = count * digit_w + (count - 1.0).max(0.0) * gap;
    let stroke_r = (digit_h * 0.11).max(1.0);
    let start_x = cx - total_w * 0.5;
    let top_y = cy - digit_h * 0.5;

    for (idx, ch) in text.chars().enumerate() {
        let ox = start_x + (idx as f64) * (digit_w + gap);
        let strokes = digit_polylines(ch);
        for poly in strokes {
            let pts: Vec<(f64, f64)> = poly
                .iter()
                .map(|&(nx, ny)| (ox + nx * digit_w, top_y + ny * digit_h))
                .collect();
            draw_polyline(image, &pts, stroke_r, color);
        }
    }
}

fn digit_polylines(ch: char) -> &'static [&'static [(f64, f64)]] {
    match ch {
        '0' => &[&[
            (0.15, 0.05),
            (0.85, 0.05),
            (0.85, 0.95),
            (0.15, 0.95),
            (0.15, 0.05),
        ]],
        '1' => &[
            &[(0.28, 0.22), (0.55, 0.05), (0.55, 0.95)],
            &[(0.22, 0.95), (0.85, 0.95)],
        ],
        '2' => &[&[
            (0.12, 0.24),
            (0.30, 0.05),
            (0.75, 0.05),
            (0.88, 0.22),
            (0.88, 0.38),
            (0.12, 0.95),
            (0.90, 0.95),
        ]],
        '3' => &[
            &[
                (0.14, 0.15),
                (0.35, 0.05),
                (0.76, 0.05),
                (0.88, 0.24),
                (0.75, 0.46),
                (0.38, 0.48),
            ],
            &[
                (0.75, 0.48),
                (0.90, 0.68),
                (0.76, 0.95),
                (0.30, 0.95),
                (0.12, 0.82),
            ],
        ],
        '4' => &[&[(0.72, 0.95), (0.72, 0.05), (0.10, 0.66), (0.92, 0.66)]],
        '5' => &[&[
            (0.85, 0.05),
            (0.16, 0.05),
            (0.14, 0.46),
            (0.72, 0.46),
            (0.88, 0.62),
            (0.88, 0.78),
            (0.72, 0.95),
            (0.24, 0.95),
            (0.12, 0.84),
        ]],
        '6' => &[&[
            (0.80, 0.12),
            (0.60, 0.05),
            (0.24, 0.08),
            (0.12, 0.35),
            (0.12, 0.78),
            (0.28, 0.95),
            (0.74, 0.95),
            (0.88, 0.78),
            (0.88, 0.58),
            (0.72, 0.45),
            (0.14, 0.45),
        ]],
        '7' => &[&[(0.12, 0.05), (0.88, 0.05), (0.36, 0.95)]],
        '8' => &[
            &[
                (0.22, 0.46),
                (0.14, 0.26),
                (0.26, 0.05),
                (0.74, 0.05),
                (0.86, 0.26),
                (0.78, 0.46),
                (0.22, 0.46),
            ],
            &[
                (0.22, 0.48),
                (0.12, 0.72),
                (0.26, 0.95),
                (0.74, 0.95),
                (0.88, 0.72),
                (0.78, 0.48),
            ],
        ],
        '9' => &[&[
            (0.86, 0.52),
            (0.28, 0.52),
            (0.12, 0.38),
            (0.12, 0.20),
            (0.28, 0.05),
            (0.72, 0.05),
            (0.88, 0.22),
            (0.88, 0.72),
            (0.70, 0.95),
            (0.26, 0.95),
            (0.16, 0.88),
        ]],
        _ => &[],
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
            fill_mode: ShapeFillMode::None,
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

    fn rects_overlap(a: LogicalRect, b: LogicalRect) -> bool {
        a.x < b.max_x() && a.max_x() > b.x && a.y < b.max_y() && a.max_y() > b.y
    }

    #[test]
    fn toolbar_placement_all_three_modes_and_zero_selection_overlap() {
        let display = LogicalSize::new(1440.0, 900.0);
        let primary = LogicalSize::new(380.0, 40.0);
        let secondary = LogicalSize::new(260.0, 40.0);

        // 1. Normal position -> BelowSelection: [Selection] -> 8 -> [Primary] -> 6 -> [Secondary]
        let normal_sel = LogicalRect::new(200.0, 200.0, 400.0, 300.0);
        let below = compute_toolbar_layout(normal_sel, display, primary, secondary);
        assert_eq!(below.placement, ToolbarPlacement::BelowSelection);
        assert_eq!(below.primary.y, normal_sel.max_y() + 8.0);
        assert_eq!(below.secondary.y, below.primary.max_y() + 6.0);
        assert_eq!(below.secondary.x, below.primary.x);
        assert!(!rects_overlap(below.primary, normal_sel));
        assert!(!rects_overlap(below.secondary, normal_sel));

        // 2. Near bottom edge -> AboveSelection: [Secondary] -> 6 -> [Primary] -> 8 -> [Selection]
        let bottom_sel = LogicalRect::new(200.0, 560.0, 400.0, 300.0);
        let above = compute_toolbar_layout(bottom_sel, display, primary, secondary);
        assert_eq!(above.placement, ToolbarPlacement::AboveSelection);
        assert_eq!(above.primary.max_y(), bottom_sel.y - 8.0);
        assert_eq!(above.secondary.max_y(), above.primary.y - 6.0);
        assert_eq!(above.secondary.x, above.primary.x);
        assert!(!rects_overlap(above.primary, bottom_sel));
        assert!(!rects_overlap(above.secondary, bottom_sel));

        // 3. Full-screen selection -> InsideBottom: [Secondary] -> 6 -> [Primary], 12px bottom inset
        let full_sel = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);
        let inside = compute_toolbar_layout(full_sel, display, primary, secondary);
        assert_eq!(inside.placement, ToolbarPlacement::InsideBottom);
        assert_eq!(inside.primary.max_y(), display.height - 12.0);
        assert_eq!(inside.secondary.max_y(), inside.primary.y - 6.0);
        assert_eq!(inside.secondary.x, inside.primary.x);
        assert!(inside.primary.x >= 8.0 && inside.primary.max_x() <= display.width - 8.0);
        assert!(inside.secondary.x >= 8.0 && inside.secondary.max_x() <= display.width - 8.0);
    }

    #[test]
    fn loupe_layout_flips_across_all_four_quadrants_without_clipping() {
        let display = LogicalSize::new(1440.0, 900.0);
        let widget = LogicalSize::new(144.0, 140.0);

        // Center -> BottomRight with exact 16px cursor offset
        let br = compute_loupe_layout(LogicalPoint::new(400.0, 300.0), display, widget);
        assert_eq!(br.quadrant, LoupeQuadrant::BottomRight);
        assert_eq!(br.rect.x, 416.0);
        assert_eq!(br.rect.y, 316.0);

        // Near right edge -> BottomLeft
        let bl = compute_loupe_layout(LogicalPoint::new(1380.0, 300.0), display, widget);
        assert_eq!(bl.quadrant, LoupeQuadrant::BottomLeft);
        assert_eq!(bl.rect.max_x(), 1380.0 - 16.0);
        assert!(bl.rect.x >= 8.0 && bl.rect.max_x() <= display.width - 8.0);

        // Near bottom edge -> TopRight
        let tr = compute_loupe_layout(LogicalPoint::new(400.0, 840.0), display, widget);
        assert_eq!(tr.quadrant, LoupeQuadrant::TopRight);
        assert_eq!(tr.rect.max_y(), 840.0 - 16.0);
        assert!(tr.rect.y >= 8.0 && tr.rect.max_y() <= display.height - 8.0);

        // Near bottom-right corner -> TopLeft
        let tl = compute_loupe_layout(LogicalPoint::new(1400.0, 860.0), display, widget);
        assert_eq!(tl.quadrant, LoupeQuadrant::TopLeft);
        assert!(tl.rect.x >= 8.0 && tl.rect.max_x() <= display.width - 8.0);
        assert!(tl.rect.y >= 8.0 && tl.rect.max_y() <= display.height - 8.0);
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
                fill_mode: ShapeFillMode::None,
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

    #[test]
    fn composite_new_p0_shapes_ellipse_line_pen_highlighter_and_numbered() {
        let size = PhysicalSize::new(80, 80);
        let rgba = vec![255u8; 80 * 80 * 4];
        let mut img = RgbaImageData { size, rgba };
        let red = RgbaColor::new(239, 68, 68, 255);
        let green = RgbaColor::new(34, 197, 94, 255);
        let yellow = RgbaColor::new(234, 179, 8, 255);

        let mut stack = AnnotationStack::new();
        assert_eq!(stack.next_number(), 1);
        stack.push(AnnotationShape::Numbered {
            center: LogicalPoint::new(60.0, 60.0),
            target: Some(LogicalPoint::new(40.0, 60.0)),
            number: 1,
            color: red,
            radius: 12.0,
        });
        assert_eq!(stack.next_number(), 2);

        let shapes = vec![
            AnnotationShape::Ellipse {
                rect: LogicalRect::new(4.0, 4.0, 24.0, 24.0),
                color: green,
                stroke_width: 3.0,
                fill_mode: ShapeFillMode::Solid,
            },
            AnnotationShape::Line {
                start: LogicalPoint::new(4.0, 40.0),
                end: LogicalPoint::new(30.0, 40.0),
                color: red,
                stroke_width: 3.0,
            },
            AnnotationShape::Highlighter {
                points: vec![
                    LogicalPoint::new(40.0, 16.0),
                    LogicalPoint::new(70.0, 16.0),
                    LogicalPoint::new(40.0, 16.0),
                ],
                color: yellow,
                stroke_width: 12.0,
            },
            stack.items()[0].clone(),
        ];

        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &shapes);

        // Solid ellipse center -> green
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(16, 16)),
            Some(green)
        );
        // Line midpoint -> red
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(16, 40)),
            Some(red)
        );
        // Highlighter blends once over white (not darkened by overlapping back-and-forth)
        let hl = sample_pixel(&img.rgba, img.size, PhysicalPoint::new(55, 16)).unwrap();
        assert!(hl.r > 230 && hl.b < 200 && hl.b > 120);
        // Numbered badge edge -> red (non-white)
        let badge = sample_pixel(&img.rgba, img.size, PhysicalPoint::new(68, 60)).unwrap();
        assert_eq!(badge, red);
    }

    #[test]
    fn blur_brush_blurs_stroke_and_leaves_distant_pixels_untouched() {
        let mut rgba = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 0..64 {
                let idx = (y * 64 + x) * 4;
                let v = if x < 32 { 20 } else { 235 };
                rgba[idx] = v;
                rgba[idx + 1] = v;
                rgba[idx + 2] = v;
                rgba[idx + 3] = 255;
            }
        }
        let mut img = RgbaImageData {
            size: PhysicalSize::new(64, 64),
            rgba,
        };

        let shapes = vec![AnnotationShape::BlurBrush {
            points: vec![LogicalPoint::new(32.0, 20.0), LogicalPoint::new(32.0, 44.0)],
            radius: 10.0,
        }];
        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &shapes);

        // Along the sharp vertical edge at (32, 32), blur should soften 235 toward ~128.
        let mid = sample_pixel(&img.rgba, img.size, PhysicalPoint::new(32, 32)).unwrap();
        assert!(
            mid.r > 60 && mid.r < 200,
            "expected blurred edge pixel, got {mid:?}"
        );

        // Far outside the brush radius, pixels remain untouched.
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(4, 4)),
            Some(RgbaColor::new(20, 20, 20, 255))
        );
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(60, 60)),
            Some(RgbaColor::new(235, 235, 235, 255))
        );
    }

    #[test]
    fn annotation_secondary_editing_hit_test_translate_endpoint_and_undo() {
        let mut stack = AnnotationStack::new();
        let red = RgbaColor::new(239, 68, 68, 255);
        let blue = RgbaColor::new(59, 130, 246, 255);

        stack.push(AnnotationShape::Rectangle {
            rect: LogicalRect::new(20.0, 20.0, 80.0, 60.0),
            color: red,
            stroke_width: 3.0,
            fill_mode: ShapeFillMode::None,
        });
        stack.push(AnnotationShape::Arrow {
            start: LogicalPoint::new(10.0, 120.0),
            end: LogicalPoint::new(90.0, 120.0),
            color: red,
            stroke_width: 3.0,
        });

        // Endpoint hit takes priority over body hit on Arrow.
        assert_eq!(
            stack.hit_test(LogicalPoint::new(90.0, 120.0), 7.0),
            Some((1, AnnotationHandle::End))
        );
        assert_eq!(
            stack.hit_test(LogicalPoint::new(50.0, 120.0), 7.0),
            Some((1, AnnotationHandle::Body))
        );
        // Outlined rectangle hits on border, misses hollow center.
        assert_eq!(
            stack.hit_test(LogicalPoint::new(20.0, 50.0), 7.0),
            Some((0, AnnotationHandle::Body))
        );
        assert_eq!(stack.hit_test(LogicalPoint::new(60.0, 50.0), 7.0), None);

        // Snapshot, edit endpoint + color, then undo/redo cleanly.
        stack.snapshot_for_edit();
        if let Some(shape) = stack.get_mut(1) {
            assert!(shape.set_endpoint(AnnotationHandle::End, LogicalPoint::new(130.0, 140.0)));
            assert!(shape.set_color(blue));
        }
        assert_eq!(
            stack.get(1),
            Some(&AnnotationShape::Arrow {
                start: LogicalPoint::new(10.0, 120.0),
                end: LogicalPoint::new(130.0, 140.0),
                color: blue,
                stroke_width: 3.0,
            })
        );
        assert!(stack.undo());
        assert_eq!(
            stack.get(1),
            Some(&AnnotationShape::Arrow {
                start: LogicalPoint::new(10.0, 120.0),
                end: LogicalPoint::new(90.0, 120.0),
                color: red,
                stroke_width: 3.0,
            })
        );
        assert!(stack.redo());

        // Delete and undo restores removed shape.
        assert!(stack.remove(0).is_some());
        assert_eq!(stack.items().len(), 1);
        assert!(stack.undo());
        assert_eq!(stack.items().len(), 2);
    }

    #[test]
    fn spotlight_unions_cutouts_and_supports_resize() {
        let mut img = RgbaImageData {
            size: crate::coords::PhysicalSize::new(80, 80),
            rgba: vec![200; 80 * 80 * 4],
        };
        let mut s1 = AnnotationShape::Spotlight {
            rect: LogicalRect::new(4.0, 4.0, 30.0, 30.0),
            dim_opacity: 0.5,
        };
        let s2 = AnnotationShape::Spotlight {
            rect: LogicalRect::new(44.0, 44.0, 20.0, 20.0),
            dim_opacity: 0.5,
        };
        assert_eq!(s1.tool_kind(), AnnotationTool::Spotlight);
        assert_eq!(
            s1.hit_test(LogicalPoint::new(34.0, 34.0), 4.0),
            Some(AnnotationHandle::End)
        );
        assert_eq!(
            s1.hit_test(LogicalPoint::new(19.0, 19.0), 4.0),
            Some(AnnotationHandle::Body)
        );
        assert!(s1.set_endpoint(AnnotationHandle::End, LogicalPoint::new(36.0, 36.0)));

        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &[s1, s2]);

        // Inside spotlight 1 -> untouched (200).
        let idx_in1 = (19 * 80 + 19) * 4;
        assert_eq!(img.rgba[idx_in1], 200);
        // Inside spotlight 2 -> untouched (200).
        let idx_in2 = (54 * 80 + 54) * 4;
        assert_eq!(img.rgba[idx_in2], 200);
        // Outside both spotlights -> dimmed by 0.5 (~100).
        let idx_out = (2 * 80 + 2) * 4;
        assert!((98..=102).contains(&img.rgba[idx_out]));
    }
}
