//! Per-display GPUI capture overlay view and submodules.
//!
//! This module is 100% platform-agnostic: all OS interactions flow through the
//! injected [`PlatformServices`] bundle.

pub mod canvas;
pub mod registry;
mod toolbar;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::annotation::{
    AnnotationShape, AnnotationStack, AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle,
    composite_annotations, compute_loupe_layout,
};
use captr_core::capture::{CapturePhase, CaptureSessionState};
use captr_core::coords::{LogicalPoint, LogicalRect, LogicalSize};
use captr_core::image::{RgbaColor, crop_rgba, extract_loupe_grid, sample_pixel};
use captr_core::ocr::{NormalizedTextBlock, OcrLayerState};
use captr_core::window::WindowSnapshot;
use captr_platform::{CapturedFrame, PlatformServices, save_rgba_as_png};
use gpui_kit::{
    App, Context, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render, RenderImage,
    Styled, Window, canvas as gpui_canvas, div, img, px, rgba,
};

use self::canvas::{
    build_loupe_render_image, build_render_image, pack_rgba, paint_annotations,
    paint_dimmed_mask_and_guides, paint_ocr_layer,
};
use self::registry::OverlayWindowRegistry;
use self::toolbar::render_inline_toolbar;
use crate::i18n::{fmt_copied_hex, fmt_copied_text, fmt_ocr_ready, resolve_language, strings};
use crate::pin::registry::PinWindowRegistry;
use crate::pin::spawn_smart_pin;
use crate::settings::SharedSettings;
use crate::tokens::{floating_capsule_shadow, surface};

const TOAST_AUTO_DISMISS_MS: u64 = 1_800;
const UI_ELEMENT_PROBE_INTERVAL: Duration = Duration::from_millis(32);

/// Interactive capture overlay view mounted inside a single display's borderless window.
pub struct CaptureOverlayView {
    frame: Arc<CapturedFrame>,
    render_image: Arc<RenderImage>,
    window_snapshot: Arc<WindowSnapshot>,
    services: PlatformServices,
    own_pid: i32,
    session: CaptureSessionState,
    active_tool: AnnotationTool,
    style: AnnotationStyle,
    annotations: AnnotationStack,
    draft_origin: Option<LogicalPoint>,
    draft_brush_points: Vec<LogicalPoint>,
    draft_shape: Option<AnnotationShape>,
    blur_preview: Option<(LogicalRect, Arc<RenderImage>)>,
    last_blur_preview_at: Option<Instant>,
    ocr_active: bool,
    ocr_loading: bool,
    ocr_layer: Option<OcrLayerState>,
    focus_handle: FocusHandle,
    registry: OverlayWindowRegistry,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    last_ui_probe: Option<Instant>,
    cached_ui_rect: Option<LogicalRect>,
    pointer_seen: bool,
    status_toast: Option<String>,
    toast_seq: u64,
}

impl CaptureOverlayView {
    /// Constructs a new per-display overlay view from a frozen frame and its
    /// pre-built BGRA [`RenderImage`] (converted off the main thread).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        frame: CapturedFrame,
        render_image: Arc<RenderImage>,
        window_snapshot: Arc<WindowSnapshot>,
        services: PlatformServices,
        registry: OverlayWindowRegistry,
        pin_registry: PinWindowRegistry,
        settings: SharedSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let frame = Arc::new(frame);
        let session = CaptureSessionState::new(frame.display);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        Self {
            frame,
            render_image,
            window_snapshot,
            services,
            own_pid: std::process::id() as i32,
            session,
            active_tool: AnnotationTool::Select,
            style: AnnotationStyle::default(),
            annotations: AnnotationStack::new(),
            draft_origin: None,
            draft_brush_points: Vec::new(),
            draft_shape: None,
            blur_preview: None,
            last_blur_preview_at: None,
            ocr_active: false,
            ocr_loading: false,
            ocr_layer: None,
            focus_handle,
            registry,
            pin_registry,
            settings,
            last_ui_probe: None,
            cached_ui_rect: None,
            pointer_seen: false,
            status_toast: None,
            toast_seq: 0,
        }
    }

    /// Toggles an inline annotation tool on or off (returns to `Select` when clicked again).
    pub fn toggle_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        if self.active_tool == tool {
            self.active_tool = AnnotationTool::Select;
        } else {
            self.active_tool = tool;
            self.ocr_active = false;
        }
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        cx.notify();
    }

    pub(super) fn set_mosaic_style(&mut self, mosaic_style: MosaicStyle, cx: &mut Context<Self>) {
        self.style.mosaic_style = mosaic_style;
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        cx.notify();
    }

    pub(super) fn set_mosaic_draw_mode(
        &mut self,
        draw_mode: MosaicDrawMode,
        cx: &mut Context<Self>,
    ) {
        self.style.mosaic_draw_mode = draw_mode;
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        cx.notify();
    }

    pub(super) fn cycle_mosaic_size(&mut self, cx: &mut Context<Self>) {
        match self.style.mosaic_draw_mode {
            MosaicDrawMode::Area => {
                self.style.mosaic_block_size = if self.style.mosaic_block_size < 12 {
                    14
                } else if self.style.mosaic_block_size < 18 {
                    20
                } else {
                    10
                };
            }
            MosaicDrawMode::Brush => {
                self.style.brush_radius = if self.style.brush_radius < 14.0 {
                    16.0
                } else if self.style.brush_radius < 22.0 {
                    26.0
                } else {
                    11.0
                };
            }
        }
        cx.notify();
    }

    fn is_mosaic_or_blur(shape: &AnnotationShape) -> bool {
        matches!(
            shape,
            AnnotationShape::Mosaic { .. }
                | AnnotationShape::MosaicBrush { .. }
                | AnnotationShape::BlurRect { .. }
                | AnnotationShape::BlurBrush { .. }
        )
    }

    /// Rebuilds the real RGBA-composited selection preview for Pixelate /
    /// Gaussian Blur annotations so live editing matches WeChat/Feishu quality
    /// and exported PNGs pixel-for-pixel.
    fn rebuild_blur_preview(&mut self, force: bool) {
        let Some(sel) = self.session.selection() else {
            self.blur_preview = None;
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            self.blur_preview = None;
            return;
        };

        let mut shapes: Vec<AnnotationShape> = self
            .annotations
            .items()
            .iter()
            .filter(|s| Self::is_mosaic_or_blur(s))
            .cloned()
            .collect();
        if let Some(draft) = &self.draft_shape
            && Self::is_mosaic_or_blur(draft)
        {
            shapes.push(draft.clone());
        }

        if shapes.is_empty() {
            self.blur_preview = None;
            return;
        }

        let now = Instant::now();
        if !force
            && self
                .last_blur_preview_at
                .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(18))
        {
            return;
        }
        self.last_blur_preview_at = Some(now);

        let Some(mut cropped) = crop_rgba(&self.frame.rgba, self.frame.size, phys_rect) else {
            self.blur_preview = None;
            return;
        };
        let sel_rect = sel.rect();
        composite_annotations(
            &mut cropped,
            LogicalPoint::new(sel_rect.x, sel_rect.y),
            self.frame.display.scale_factor,
            &shapes,
        );
        let img = build_render_image(&cropped.rgba, cropped.size);
        self.blur_preview = Some((sel_rect, img));
    }

    pub(super) fn set_color(&mut self, color: RgbaColor, cx: &mut Context<Self>) {
        self.style.color = color;
        cx.notify();
    }

    pub(super) fn cycle_stroke_width(&mut self, cx: &mut Context<Self>) {
        self.style.stroke_width = if self.style.stroke_width < 2.5 {
            3.0
        } else if self.style.stroke_width < 4.5 {
            5.0
        } else {
            2.0
        };
        cx.notify();
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        if self.annotations.undo() {
            self.ocr_layer = None;
            self.rebuild_blur_preview(true);
            cx.notify();
        }
    }

    pub(super) fn redo(&mut self, cx: &mut Context<Self>) {
        if self.annotations.redo() {
            self.ocr_layer = None;
            self.rebuild_blur_preview(true);
            cx.notify();
        }
    }

    /// Toggles in-selection offline Apple Vision OCR text recognition.
    pub fn toggle_ocr(&mut self, cx: &mut Context<Self>) {
        if self.ocr_active {
            self.ocr_active = false;
            if let Some(layer) = &mut self.ocr_layer {
                layer.clear_selection();
            }
            self.clear_toast();
            cx.notify();
            return;
        }

        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };

        self.active_tool = AnnotationTool::Select;
        self.draft_origin = None;
        self.draft_shape = None;

        if let Some(layer) = &mut self.ocr_layer {
            layer.reproject(sel.rect());
            let count = layer.len();
            let lang = resolve_language(self.settings.get().language);
            self.ocr_active = true;
            self.show_toast(fmt_ocr_ready(lang, count), cx);
            return;
        }

        if self.ocr_loading {
            return;
        }

        let lang = resolve_language(self.settings.get().language);
        self.ocr_active = true;
        self.ocr_loading = true;
        self.show_persistent_toast(strings(lang).toast_recognizing, cx);

        let frame = Arc::clone(&self.frame);
        let annotations = self.annotations.items().to_vec();
        let selection_rect = sel.rect();
        let selection_origin = LogicalPoint::new(selection_rect.x, selection_rect.y);
        let scale_factor = self.frame.display.scale_factor;
        let ocr_engine = Arc::clone(&self.services.ocr);

        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(mut cropped) = crop_rgba(&frame.rgba, frame.size, phys_rect) else {
                        return Ok(Vec::new());
                    };
                    composite_annotations(
                        &mut cropped,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    ocr_engine.recognize_rgba(&cropped.rgba, cropped.size)
                })
                .await;

            let _ = this.update(cx, |overlay, cx| {
                overlay.ocr_loading = false;
                let lang = resolve_language(overlay.settings.get().language);
                let t = strings(lang);
                match result {
                    Ok(blocks) if blocks.is_empty() => {
                        overlay.ocr_active = false;
                        overlay.show_toast(t.toast_no_text, cx);
                    }
                    Ok(blocks) => {
                        let normalized: Vec<NormalizedTextBlock> = blocks
                            .into_iter()
                            .map(|b| NormalizedTextBlock {
                                text: b.text,
                                normalized_bounds: b.normalized_bounds,
                                confidence: b.confidence,
                            })
                            .collect();
                        let container = overlay
                            .session
                            .selection()
                            .map_or(selection_rect, |s| s.rect());
                        let layer = OcrLayerState::from_blocks(&normalized, container);
                        let count = layer.len();
                        overlay.ocr_layer = Some(layer);
                        tracing::info!(
                            blocks = count,
                            elapsed_ms = started.elapsed().as_millis(),
                            "in-selection Vision OCR complete"
                        );
                        overlay.show_toast(fmt_ocr_ready(lang, count), cx);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "in-selection Vision OCR failed");
                        overlay.ocr_active = false;
                        overlay.show_toast(t.toast_ocr_failed, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn copy_ocr_text(&mut self, close_after: bool, cx: &mut Context<Self>) {
        let Some(layer) = &self.ocr_layer else {
            return;
        };
        let text = layer.copy_text();
        if text.is_empty() {
            return;
        }
        if let Err(err) = self.services.clipboard.write_text(&text) {
            tracing::error!(error = %err, "failed to copy OCR text to clipboard");
            return;
        }
        let count = if layer.has_selection() {
            layer.selected_count()
        } else {
            layer.len()
        };
        tracing::info!(
            blocks = count,
            chars = text.len(),
            "copied OCR text to clipboard"
        );
        if close_after {
            self.close_session(cx);
        } else {
            let lang = resolve_language(self.settings.get().language);
            self.show_toast(fmt_copied_text(lang, count), cx);
        }
    }

    /// Composites the active selection and spawns a borderless always-on-top
    /// Smart Pin floating window at the exact screen position of the selection.
    pub fn pin_selection_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };

        let frame = Arc::clone(&self.frame);
        let annotations = self.annotations.items().to_vec();
        let sel_rect = sel.rect();
        let selection_origin = LogicalPoint::new(sel_rect.x, sel_rect.y);
        let scale_factor = self.frame.display.scale_factor;
        let display_id = self.frame.display.id;
        let global_bounds = LogicalRect::new(
            self.frame.display.bounds.x + sel_rect.x,
            self.frame.display.bounds.y + sel_rect.y,
            sel_rect.width,
            sel_rect.height,
        );
        let services = self.services.clone();
        let pin_registry = self.pin_registry.clone();
        let lang = resolve_language(self.settings.get().language);

        self.close_session(cx);

        cx.spawn(async move |_, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let mut cropped = crop_rgba(&frame.rgba, frame.size, phys_rect)?;
                    composite_annotations(
                        &mut cropped,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    let render_image = build_render_image(&cropped.rgba, cropped.size);
                    Some((cropped.rgba, cropped.size, render_image))
                })
                .await;

            if let Some((rgba, phys_size, render_image)) = prepared {
                spawn_smart_pin(
                    rgba,
                    phys_size,
                    render_image,
                    display_id,
                    global_bounds,
                    services,
                    pin_registry,
                    lang,
                    cx,
                );
            }
        })
        .detach();
    }

    fn show_persistent_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.status_toast = Some(message.into());
        cx.notify();
    }

    pub(super) fn show_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.status_toast = Some(message.into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOAST_AUTO_DISMISS_MS))
                .await;
            let _ = this.update(cx, |overlay, cx| {
                if overlay.toast_seq == seq && overlay.status_toast.is_some() {
                    overlay.status_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn clear_toast(&mut self) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.status_toast = None;
    }

    fn build_draft(&self, start: LogicalPoint, end: LogicalPoint) -> Option<AnnotationShape> {
        match self.active_tool {
            AnnotationTool::Select => None,
            AnnotationTool::Arrow => Some(AnnotationShape::Arrow {
                start,
                end,
                color: self.style.color,
                stroke_width: self.style.stroke_width,
            }),
            AnnotationTool::Rectangle => {
                let rect = LogicalRect::from_points(start, end);
                (!rect.is_empty()).then_some(AnnotationShape::Rectangle {
                    rect,
                    color: self.style.color,
                    stroke_width: self.style.stroke_width,
                })
            }
            AnnotationTool::Mosaic => {
                let rect = LogicalRect::from_points(start, end);
                if rect.is_empty() {
                    None
                } else {
                    match self.style.mosaic_style {
                        MosaicStyle::Pixelate => Some(AnnotationShape::Mosaic {
                            rect,
                            block_size: self.style.mosaic_block_size,
                        }),
                        MosaicStyle::GaussianBlur => Some(AnnotationShape::BlurRect {
                            rect,
                            blur_radius: self.style.mosaic_block_size,
                        }),
                    }
                }
            }
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        let display_id = self.frame.display.id;
        let newly_active = !self.pointer_seen || !self.registry.is_active_display(display_id);
        self.pointer_seen = true;
        if newly_active {
            let registry = self.registry.clone();
            cx.defer(move |cx| {
                registry.set_active_display(display_id, cx);
            });
        }

        if self.ocr_active
            && let Some(layer) = &mut self.ocr_layer
        {
            if layer.on_pointer_move(pos) {
                cx.notify();
            }
            return;
        }

        if !self.draft_brush_points.is_empty() {
            if let Some(last) = self.draft_brush_points.last() {
                let dist = ((pos.x - last.x).powi(2) + (pos.y - last.y).powi(2)).sqrt();
                if dist >= 3.0 {
                    self.draft_brush_points.push(pos);
                    self.draft_shape = Some(match self.style.mosaic_style {
                        MosaicStyle::Pixelate => AnnotationShape::MosaicBrush {
                            points: self.draft_brush_points.clone(),
                            block_size: self.style.mosaic_block_size,
                            radius: self.style.brush_radius,
                        },
                        MosaicStyle::GaussianBlur => AnnotationShape::BlurBrush {
                            points: self.draft_brush_points.clone(),
                            radius: self.style.brush_radius,
                        },
                    });
                    self.rebuild_blur_preview(false);
                    cx.notify();
                }
            }
            return;
        }

        if let Some(origin) = self.draft_origin {
            self.draft_shape = self.build_draft(origin, pos);
            if self.active_tool == AnnotationTool::Mosaic {
                self.rebuild_blur_preview(false);
            }
            cx.notify();
            return;
        }

        // If another display owns a locked selection, stay quietly dimmed.
        if self
            .registry
            .locked_display()
            .is_some_and(|locked| locked != display_id)
        {
            return;
        }

        // Fast path: when selection is locked and user is merely moving the
        // pointer without dragging, avoid triggering redundant full-screen repaints.
        if self.session.phase() == CapturePhase::Selected {
            return;
        }

        let prev_phys = self.session.cursor_physical();
        let prev_snap = self.session.hovered_snap();
        let prev_sel = self.session.selection();

        let ui_element_rect = if self.session.phase() == CapturePhase::HoverSnap
            && self.settings.get().ui_element_snap
        {
            let now = Instant::now();
            let should_probe = self
                .last_ui_probe
                .is_none_or(|prev| now.duration_since(prev) >= UI_ELEMENT_PROBE_INTERVAL);
            if should_probe {
                self.last_ui_probe = Some(now);
                let global_pt = LogicalPoint::new(
                    self.frame.display.bounds.x + pos.x,
                    self.frame.display.bounds.y + pos.y,
                );
                self.cached_ui_rect = self
                    .services
                    .ui_elements
                    .hit_test_element(global_pt)
                    .ok()
                    .flatten()
                    .map(|rect| {
                        LogicalRect::new(
                            rect.x - self.frame.display.bounds.x,
                            rect.y - self.frame.display.bounds.y,
                            rect.width,
                            rect.height,
                        )
                    });
            }
            self.cached_ui_rect
        } else {
            None
        };

        self.session.on_pointer_move(
            pos,
            &self.window_snapshot,
            Some(self.own_pid),
            ui_element_rect,
        );

        if newly_active
            || self.session.cursor_physical() != prev_phys
            || self.session.hovered_snap() != prev_snap
            || self.session.selection() != prev_sel
        {
            cx.notify();
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        self.clear_toast();
        self.focus_handle.focus(window, cx);
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        if self.session.phase() == CapturePhase::Selected
            && self.ocr_active
            && self
                .session
                .selection()
                .is_some_and(|sel| sel.rect().contains_point(pos))
            && let Some(layer) = &mut self.ocr_layer
        {
            layer.on_pointer_down(pos);
            cx.notify();
            return;
        }

        if self.session.phase() == CapturePhase::Selected
            && self.active_tool != AnnotationTool::Select
        {
            if self.active_tool == AnnotationTool::Mosaic
                && self.style.mosaic_draw_mode == MosaicDrawMode::Brush
            {
                self.draft_brush_points.clear();
                self.draft_brush_points.push(pos);
                self.draft_shape = Some(match self.style.mosaic_style {
                    MosaicStyle::Pixelate => AnnotationShape::MosaicBrush {
                        points: self.draft_brush_points.clone(),
                        block_size: self.style.mosaic_block_size,
                        radius: self.style.brush_radius,
                    },
                    MosaicStyle::GaussianBlur => AnnotationShape::BlurBrush {
                        points: self.draft_brush_points.clone(),
                        radius: self.style.brush_radius,
                    },
                });
                self.rebuild_blur_preview(true);
            } else {
                self.draft_origin = Some(pos);
                self.draft_shape = None;
            }
            cx.notify();
            return;
        }

        self.ocr_layer = None;
        self.ocr_active = false;
        self.blur_preview = None;
        self.session.on_pointer_down(pos);
        cx.notify();
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        if self.ocr_active
            && let Some(layer) = &mut self.ocr_layer
            && layer.on_pointer_up(pos)
        {
            cx.notify();
            return;
        }

        if !self.draft_brush_points.is_empty() {
            let points = std::mem::take(&mut self.draft_brush_points);
            let shape = match self.style.mosaic_style {
                MosaicStyle::Pixelate => AnnotationShape::MosaicBrush {
                    points,
                    block_size: self.style.mosaic_block_size,
                    radius: self.style.brush_radius,
                },
                MosaicStyle::GaussianBlur => AnnotationShape::BlurBrush {
                    points,
                    radius: self.style.brush_radius,
                },
            };
            self.annotations.push(shape);
            self.ocr_layer = None;
            self.draft_shape = None;
            self.rebuild_blur_preview(true);
            cx.notify();
            return;
        }

        if let Some(origin) = self.draft_origin.take() {
            if let Some(shape) = self.build_draft(origin, pos) {
                self.annotations.push(shape);
                self.ocr_layer = None;
            }
            self.draft_shape = None;
            self.rebuild_blur_preview(true);
            cx.notify();
            return;
        }

        self.session.on_pointer_up(pos);
        if self.session.phase() == CapturePhase::Selected {
            let display_id = self.frame.display.id;
            let registry = self.registry.clone();
            cx.defer(move |cx| {
                registry.set_locked_display(display_id, cx);
            });
        }
        cx.notify();
    }

    /// Handles `Esc` when a sub-mode (OCR or an annotation tool) is active.
    ///
    /// Returns `true` if `Esc` exited a sub-mode, or `false` when the capture
    /// overlay session itself should be dismissed.
    pub fn handle_escape_submode(&mut self, cx: &mut Context<Self>) -> bool {
        if self.ocr_active {
            self.toggle_ocr(cx);
            return true;
        }
        if self.active_tool != AnnotationTool::Select {
            self.active_tool = AnnotationTool::Select;
            self.draft_origin = None;
            self.draft_shape = None;
            cx.notify();
            return true;
        }
        false
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;

        match key {
            "escape" => {
                if !self.handle_escape_submode(cx) {
                    self.close_session(cx);
                }
            }
            "z" if cmd && shift => self.redo(cx),
            "z" if cmd => self.undo(cx),
            "a" if cmd && self.ocr_active => {
                if let Some(layer) = &mut self.ocr_layer {
                    layer.select_all();
                    cx.notify();
                }
            }
            "o" if self.session.phase() == CapturePhase::Selected => self.toggle_ocr(cx),
            "p" if self.session.phase() == CapturePhase::Selected => {
                self.pin_selection_and_close(cx);
            }
            "enter" => {
                if self.ocr_active && self.ocr_layer.as_ref().is_some_and(|l| !l.is_empty()) {
                    self.copy_ocr_text(true, cx);
                } else {
                    self.copy_selection_and_close(cx);
                }
            }
            "c" if cmd => {
                if self.ocr_active && self.ocr_layer.as_ref().is_some_and(|l| !l.is_empty()) {
                    self.copy_ocr_text(false, cx);
                } else {
                    self.copy_selection_and_close(cx);
                }
            }
            "s" if cmd => self.save_selection_and_close(cx),
            "c" if !cmd => self.copy_hovered_color(cx),
            _ => {}
        }
    }

    fn copy_hovered_color(&mut self, cx: &mut Context<Self>) {
        let phys = self.session.cursor_physical();
        let Some(color) = sample_pixel(&self.frame.rgba, self.frame.size, phys) else {
            return;
        };
        let hex = color.to_hex();
        if let Err(err) = self.services.clipboard.write_text(&hex) {
            tracing::error!(error = %err, "failed to copy hex color to clipboard");
            return;
        }
        tracing::info!(hex = %hex, "copied pixel hex color to clipboard");
        let lang = resolve_language(self.settings.get().language);
        self.show_toast(fmt_copied_hex(lang, &hex), cx);
    }

    pub(super) fn copy_selection_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };

        let frame = Arc::clone(&self.frame);
        let annotations = self.annotations.items().to_vec();
        let selection_origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
        let scale_factor = self.frame.display.scale_factor;
        let clipboard = Arc::clone(&self.services.clipboard);

        // Dismiss all overlay windows immediately (<2ms perceived latency) and
        // finish crop + composite + PNG clipboard write on a background thread.
        self.close_session(cx);

        cx.background_executor()
            .spawn(async move {
                let started = Instant::now();
                let Some(mut cropped) = crop_rgba(&frame.rgba, frame.size, phys_rect) else {
                    tracing::warn!("selected region was empty after clamping");
                    return;
                };
                composite_annotations(&mut cropped, selection_origin, scale_factor, &annotations);
                let crop_ms = started.elapsed().as_millis();

                if let Err(err) = clipboard.write_image_rgba(&cropped.rgba, cropped.size) {
                    tracing::error!(error = %err, "failed to copy cropped screenshot to clipboard");
                    return;
                }
                tracing::info!(
                    width = cropped.size.width,
                    height = cropped.size.height,
                    annotations = annotations.len(),
                    crop_ms,
                    total_ms = started.elapsed().as_millis(),
                    "copied composited Retina screenshot to clipboard"
                );
            })
            .detach();
    }

    pub(super) fn save_selection_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };

        let frame = Arc::clone(&self.frame);
        let annotations = self.annotations.items().to_vec();
        let selection_origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
        let scale_factor = self.frame.display.scale_factor;
        let path = default_save_path(&self.settings);

        // Dismiss all overlay windows immediately and write PNG off the main thread.
        self.close_session(cx);

        cx.background_executor()
            .spawn(async move {
                let started = Instant::now();
                let Some(mut cropped) = crop_rgba(&frame.rgba, frame.size, phys_rect) else {
                    return;
                };
                composite_annotations(&mut cropped, selection_origin, scale_factor, &annotations);
                if let Err(err) = save_rgba_as_png(&cropped.rgba, cropped.size, &path) {
                    tracing::error!(error = %err, path = %path.display(), "failed to save PNG");
                    return;
                }
                tracing::info!(
                    path = %path.display(),
                    total_ms = started.elapsed().as_millis(),
                    "saved composited screenshot PNG"
                );
            })
            .detach();
    }

    fn close_session(&self, cx: &mut Context<Self>) {
        let registry = self.registry.clone();
        let overlay_ext = Arc::clone(&self.services.overlay);
        cx.defer(move |cx| {
            registry.close_all(overlay_ext.as_ref(), cx);
        });
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CaptureOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let viewport_w = f64::from(f32::from(viewport.width));
        let viewport_h = f64::from(f32::from(viewport.height));
        let display_w = if viewport_w > 1.0 {
            viewport_w.min(self.frame.display.bounds.width) as f32
        } else {
            self.frame.display.bounds.width as f32
        };
        let display_h = if viewport_h > 1.0 {
            viewport_h.min(self.frame.display.bounds.height) as f32
        } else {
            self.frame.display.bounds.height as f32
        };
        let display_size = LogicalSize::new(f64::from(display_w), f64::from(display_h));

        let display_id = self.frame.display.id;
        let another_display_locked = self
            .registry
            .locked_display()
            .is_some_and(|locked| locked != display_id);
        let is_active_hover = !another_display_locked
            && self.pointer_seen
            && self.registry.is_active_display(display_id);

        let is_selected = self.session.phase() == CapturePhase::Selected
            || matches!(
                self.session.phase(),
                CapturePhase::MovingSelection { .. } | CapturePhase::ResizingSelection { .. }
            );
        let highlight =
            if is_selected || matches!(self.session.phase(), CapturePhase::DraggingNew { .. }) {
                self.session.active_highlight_rect()
            } else if is_active_hover {
                self.session.hovered_snap()
            } else {
                None
            };
        let show_handles =
            is_selected && self.active_tool == AnnotationTool::Select && !self.ocr_active;

        // Only render the circular pixel loupe on the single monitor currently
        // under the cursor (never on idle secondary displays).
        let show_loupe = !another_display_locked
            && ((self.session.phase() == CapturePhase::HoverSnap && is_active_hover)
                || matches!(self.session.phase(), CapturePhase::DraggingNew { .. }));
        let cursor = self.session.cursor();
        let cursor_phys = self.session.cursor_physical();
        let hovered_color =
            sample_pixel(&self.frame.rgba, self.frame.size, cursor_phys).unwrap_or_default();
        let loupe_grid = if show_loupe {
            extract_loupe_grid(&self.frame.rgba, self.frame.size, cursor_phys, 5)
        } else {
            Vec::new()
        };

        let committed_empty = self.annotations.items().is_empty();
        let mut all_shapes: Vec<AnnotationShape> = if committed_empty {
            Vec::new()
        } else {
            self.annotations.items().to_vec()
        };
        if let Some(draft) = self.draft_shape.clone() {
            all_shapes.push(draft);
        }
        let ocr_for_canvas = if self.ocr_active {
            self.ocr_layer.clone()
        } else {
            None
        };

        let overlay_canvas = gpui_canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if !all_shapes.is_empty() {
                    paint_annotations(bounds, &all_shapes, window);
                }
                paint_dimmed_mask_and_guides(bounds, highlight, is_selected, show_handles, window);
                if let Some(ocr) = &ocr_for_canvas {
                    paint_ocr_layer(bounds, ocr, window);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let mut root = div()
            .id("captr-overlay-root")
            .track_focus(&self.focus_handle)
            .relative()
            .w(px(display_w))
            .h(px(display_h))
            .overflow_hidden();
        if self.ocr_active {
            root = root.cursor_text();
        }
        root = root
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                img(self.render_image.clone())
                    .absolute()
                    .inset_0()
                    .w(px(display_w))
                    .h(px(display_h)),
            );

        if let Some((blur_rect, blur_img)) = &self.blur_preview {
            root = root.child(
                img(blur_img.clone())
                    .absolute()
                    .left(px(blur_rect.x as f32))
                    .top(px(blur_rect.y as f32))
                    .w(px(blur_rect.width as f32))
                    .h(px(blur_rect.height as f32)),
            );
        }

        root = root.child(overlay_canvas);

        // Pixel dimension ruler badge with breathing room above top-left handle.
        if let Some(rect) = highlight
            && !rect.is_empty()
        {
            let phys_w = (rect.width * self.frame.display.scale_factor).round() as u32;
            let phys_h = (rect.height * self.frame.display.scale_factor).round() as u32;
            let badge_y = if rect.y >= 36.0 {
                rect.y as f32 - 32.0
            } else {
                rect.y as f32 + 10.0
            };
            let badge_x = (rect.x as f32).clamp(8.0, (display_w - 130.0).max(8.0));

            root = root.child(
                div()
                    .absolute()
                    .left(px(badge_x))
                    .top(px(badge_y))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(rgba(surface::BG))
                    .border_1()
                    .border_color(rgba(surface::HAIRLINE))
                    .text_color(rgba(surface::INK_PRIMARY))
                    .text_xs()
                    .child(format!("{phys_w} × {phys_h} px")),
            );
        }

        // Circular pixel loupe + monospace HEX/coordinate pill while hovering or dragging.
        if show_loupe && !loupe_grid.is_empty() {
            const LOUPE_SIZE: f32 = 110.0;
            const PILL_GAP: f32 = 5.0;
            const WIDGET_W: f64 = 148.0;
            const WIDGET_H: f64 = 110.0 + 5.0 + 24.0;

            let loupe_layout =
                compute_loupe_layout(cursor, display_size, LogicalSize::new(WIDGET_W, WIDGET_H));
            let loupe_img = build_loupe_render_image(&loupe_grid, 11, 220);

            root = root.child(
                div()
                    .absolute()
                    .left(px(loupe_layout.rect.x as f32))
                    .top(px(loupe_layout.rect.y as f32))
                    .w(px(WIDGET_W as f32))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(PILL_GAP))
                    .child(
                        div()
                            .w(px(LOUPE_SIZE))
                            .h(px(LOUPE_SIZE))
                            .rounded_full()
                            .overflow_hidden()
                            .border_2()
                            .border_color(rgba(0xFFFFFFEB))
                            .shadow(floating_capsule_shadow())
                            .child(
                                img(loupe_img)
                                    .w(px(LOUPE_SIZE - 4.0))
                                    .h(px(LOUPE_SIZE - 4.0))
                                    .rounded_full(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(rgba(surface::BG))
                            .border_1()
                            .border_color(rgba(surface::HAIRLINE))
                            .shadow(floating_capsule_shadow())
                            .font_family("Menlo")
                            .text_color(rgba(surface::INK_PRIMARY))
                            .text_size(px(11.0))
                            .child(
                                div()
                                    .w(px(9.0))
                                    .h(px(9.0))
                                    .rounded(px(2.0))
                                    .bg(rgba(pack_rgba(hovered_color)))
                                    .border_1()
                                    .border_color(rgba(0xFFFFFF2E)),
                            )
                            .child(format!(
                                "{} ({}, {})",
                                hovered_color.to_hex(),
                                cursor_phys.x,
                                cursor_phys.y
                            )),
                    ),
            );
        }

        // Inline frosted-glass capsule toolbar docked beneath the selection.
        if self.session.phase() == CapturePhase::Selected
            && let Some(sel) = self.session.selection()
        {
            let ocr_has_results = self.ocr_layer.as_ref().is_some_and(|l| !l.is_empty());
            let ocr_selected_count = self
                .ocr_layer
                .as_ref()
                .map_or(0, OcrLayerState::selected_count);
            let lang = resolve_language(self.settings.get().language);
            root = root.child(render_inline_toolbar(
                sel.rect(),
                display_size,
                self.active_tool,
                self.style,
                self.annotations.can_undo(),
                self.annotations.can_redo(),
                self.ocr_active,
                ocr_has_results,
                ocr_selected_count,
                lang,
                cx,
            ));
        }

        if let Some(toast) = &self.status_toast {
            root = root.child(
                div()
                    .absolute()
                    .top(px(18.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(6.0))
                            .rounded(px(999.0))
                            .bg(rgba(surface::BG))
                            .border_1()
                            .border_color(rgba(surface::HAIRLINE))
                            .text_color(rgba(surface::INK_PRIMARY))
                            .text_xs()
                            .child(toast.clone()),
                    ),
            );
        }

        root
    }
}

fn default_save_path(settings: &SharedSettings) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let filename = format!("Captr-{ts}.png");
    settings.save_directory().join(filename)
}
