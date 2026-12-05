//! Per-display GPUI capture overlay canvas: frozen Retina frame, dimmed mask
//! cutout, 120fps Smart Snap highlight, 8-way resize handles, pixel dimension
//! ruler, circular pixel loupe with HEX/RGB color picker, live vector
//! annotations (Arrow, Rectangle, Mosaic), undo/redo, and inline frosted-glass
//! capsule toolbar.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use captr_core::annotation::{
    AnnotationShape, AnnotationStack, AnnotationStyle, AnnotationTool, arrow_head_wings,
    composite_annotations, compute_toolbar_origin,
};
use captr_core::capture::{CapturePhase, CaptureSessionState};
use captr_core::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint};
use captr_core::image::{
    RgbaColor, RgbaImageData, crop_rgba, extract_loupe_grid, rgba_to_bgra, sample_pixel,
};
use captr_core::window::WindowSnapshot;
use captr_platform::{CapturedFrame, ClipboardProvider};
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement,
    PathBuilder, Pixels, Render, RenderImage, StatefulInteractiveElement, Styled, Window, canvas,
    div, img, point, px, quad, rgba, size,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

#[cfg(target_os = "macos")]
use captr_platform::macos::{MacClipboardProvider, save_rgba_as_png};

const PRESET_COLORS: [RgbaColor; 5] = [
    RgbaColor::new(239, 68, 68, 255),   // Red
    RgbaColor::new(245, 158, 11, 255),  // Amber
    RgbaColor::new(56, 189, 248, 255),  // Sky
    RgbaColor::new(34, 197, 94, 255),   // Emerald
    RgbaColor::new(248, 250, 252, 255), // White
];

/// Shared handle registry for all per-display overlay windows in an active
/// capture session, so confirming or cancelling on any display closes all of them.
#[derive(Clone, Default)]
pub struct OverlayWindowRegistry {
    handles: Arc<Mutex<Vec<AnyWindowHandle>>>,
}

impl OverlayWindowRegistry {
    /// Registers an opened overlay window handle.
    pub fn register(&self, handle: AnyWindowHandle) {
        if let Ok(mut list) = self.handles.lock() {
            list.push(handle);
        }
    }

    /// Closes every overlay window belonging to this capture session.
    pub fn close_all(&self, cx: &mut App) {
        let handles: Vec<AnyWindowHandle> = match self.handles.lock() {
            Ok(mut list) => std::mem::take(&mut *list),
            Err(_) => return,
        };
        for handle in handles {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
    }
}

/// Interactive capture overlay view mounted inside a single display's borderless window.
pub struct CaptureOverlayView {
    frame: Arc<CapturedFrame>,
    render_image: Arc<RenderImage>,
    window_snapshot: Arc<WindowSnapshot>,
    own_pid: i32,
    session: CaptureSessionState,
    active_tool: AnnotationTool,
    style: AnnotationStyle,
    annotations: AnnotationStack,
    draft_origin: Option<LogicalPoint>,
    draft_shape: Option<AnnotationShape>,
    focus_handle: FocusHandle,
    registry: OverlayWindowRegistry,
    status_toast: Option<String>,
}

impl CaptureOverlayView {
    /// Constructs a new per-display overlay view from a frozen [`CapturedFrame`].
    pub fn new(
        frame: CapturedFrame,
        window_snapshot: Arc<WindowSnapshot>,
        registry: OverlayWindowRegistry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let frame = Arc::new(frame);
        let render_image = build_render_image(&frame);
        let session = CaptureSessionState::new(frame.display);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        Self {
            frame,
            render_image,
            window_snapshot,
            own_pid: std::process::id() as i32,
            session,
            active_tool: AnnotationTool::Select,
            style: AnnotationStyle::default(),
            annotations: AnnotationStack::new(),
            draft_origin: None,
            draft_shape: None,
            focus_handle,
            registry,
            status_toast: None,
        }
    }

    fn toggle_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        if self.active_tool == tool {
            self.active_tool = AnnotationTool::Select;
        } else {
            self.active_tool = tool;
        }
        self.draft_origin = None;
        self.draft_shape = None;
        cx.notify();
    }

    fn set_color(&mut self, color: RgbaColor, cx: &mut Context<Self>) {
        self.style.color = color;
        cx.notify();
    }

    fn cycle_stroke_width(&mut self, cx: &mut Context<Self>) {
        self.style.stroke_width = if self.style.stroke_width < 2.5 {
            3.0
        } else if self.style.stroke_width < 4.5 {
            5.0
        } else {
            2.0
        };
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if self.annotations.undo() {
            cx.notify();
        }
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        if self.annotations.redo() {
            cx.notify();
        }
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
                (!rect.is_empty()).then_some(AnnotationShape::Mosaic {
                    rect,
                    block_size: self.style.mosaic_block_size,
                })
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

        if let Some(origin) = self.draft_origin {
            self.draft_shape = self.build_draft(origin, pos);
            cx.notify();
            return;
        }

        self.session
            .on_pointer_move(pos, &self.window_snapshot, Some(self.own_pid), None);
        cx.notify();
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
        self.focus_handle.focus(window, cx);
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        if self.session.phase() == CapturePhase::Selected
            && self.active_tool != AnnotationTool::Select
        {
            self.draft_origin = Some(pos);
            self.draft_shape = None;
            cx.notify();
            return;
        }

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

        if let Some(origin) = self.draft_origin.take() {
            if let Some(shape) = self.build_draft(origin, pos) {
                self.annotations.push(shape);
            }
            self.draft_shape = None;
            cx.notify();
            return;
        }

        self.session.on_pointer_up(pos);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;

        match key {
            "escape" => {
                if self.active_tool != AnnotationTool::Select {
                    self.active_tool = AnnotationTool::Select;
                    self.draft_origin = None;
                    self.draft_shape = None;
                    cx.notify();
                } else {
                    self.close_session(cx);
                }
            }
            "z" if cmd && shift => self.redo(cx),
            "z" if cmd => self.undo(cx),
            "enter" => self.copy_selection_and_close(cx),
            "c" if cmd => self.copy_selection_and_close(cx),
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
        #[cfg(target_os = "macos")]
        {
            if let Err(err) = MacClipboardProvider.write_text(&hex) {
                tracing::error!(error = %err, "failed to copy hex color to clipboard");
                return;
            }
        }
        tracing::info!(hex = %hex, "copied pixel hex color to clipboard");
        self.status_toast = Some(format!("Copied {hex}"));
        cx.notify();
    }

    fn render_composited_crop(&self) -> Option<RgbaImageData> {
        let sel = self.session.selection()?;
        let phys_rect = self.session.selection_physical_rect()?;
        let mut cropped = crop_rgba(&self.frame.rgba, self.frame.size, phys_rect)?;
        composite_annotations(
            &mut cropped,
            LogicalPoint::new(sel.rect().x, sel.rect().y),
            self.frame.display.scale_factor,
            self.annotations.items(),
        );
        Some(cropped)
    }

    fn copy_selection_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(cropped) = self.render_composited_crop() else {
            tracing::warn!("selected region was empty after clamping");
            return;
        };

        #[cfg(target_os = "macos")]
        {
            if let Err(err) = MacClipboardProvider.write_image_rgba(&cropped.rgba, cropped.size) {
                tracing::error!(error = %err, "failed to copy cropped screenshot to clipboard");
                return;
            }
        }
        tracing::info!(
            width = cropped.size.width,
            height = cropped.size.height,
            annotations = self.annotations.items().len(),
            "copied composited Retina screenshot to clipboard"
        );
        self.close_session(cx);
    }

    fn save_selection_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(cropped) = self.render_composited_crop() else {
            return;
        };

        let path = default_save_path();
        #[cfg(target_os = "macos")]
        {
            if let Err(err) = save_rgba_as_png(&cropped.rgba, cropped.size, &path) {
                tracing::error!(error = %err, path = %path.display(), "failed to save PNG");
                return;
            }
        }
        tracing::info!(path = %path.display(), "saved composited screenshot PNG");
        self.close_session(cx);
    }

    fn close_session(&self, cx: &mut Context<Self>) {
        let registry = self.registry.clone();
        cx.defer(move |cx| {
            registry.close_all(cx);
        });
    }

    fn render_inline_toolbar(
        &self,
        selection: LogicalRect,
        display_size: LogicalSize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let show_style_row = matches!(
            self.active_tool,
            AnnotationTool::Arrow | AnnotationTool::Rectangle
        );
        let toolbar_size = LogicalSize::new(if show_style_row { 560.0 } else { 420.0 }, 40.0);
        let origin = compute_toolbar_origin(selection, display_size, toolbar_size);
        let can_undo = self.annotations.can_undo();
        let can_redo = self.annotations.can_redo();

        let stroke_label = if self.style.stroke_width < 2.5 {
            "S"
        } else if self.style.stroke_width < 4.5 {
            "M"
        } else {
            "L"
        };

        let mut capsule = div()
            .id("captr-inline-toolbar")
            .absolute()
            .left(px(origin.x as f32))
            .top(px(origin.y as f32))
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(12.0))
            .bg(rgba(0x111827D9))
            .border_1()
            .border_color(rgba(0xFFFFFF2E))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            // Vector annotation tools
            .child(toolbar_btn(
                "tool-arrow",
                "↗",
                self.active_tool == AnnotationTool::Arrow,
                true,
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Arrow, cx)),
            ))
            .child(toolbar_btn(
                "tool-rect",
                "□",
                self.active_tool == AnnotationTool::Rectangle,
                true,
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Rectangle, cx)),
            ))
            .child(toolbar_btn(
                "tool-mosaic",
                "▦",
                self.active_tool == AnnotationTool::Mosaic,
                true,
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Mosaic, cx)),
            ));

        if show_style_row {
            capsule = capsule.child(toolbar_divider());
            for (idx, preset) in PRESET_COLORS.iter().copied().enumerate() {
                let active = self.style.color == preset;
                let packed = pack_rgba(preset);
                capsule = capsule.child(
                    div()
                        .id(("color-swatch", idx))
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(8.0))
                        .bg(rgba(packed))
                        .border_2()
                        .border_color(if active {
                            rgba(0xFFFFFFFF)
                        } else {
                            rgba(0xFFFFFF33)
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.set_color(preset, cx))),
                );
            }
            capsule = capsule.child(toolbar_btn(
                "tool-stroke",
                stroke_label,
                false,
                true,
                cx.listener(|this, _, _, cx| this.cycle_stroke_width(cx)),
            ));
        }

        capsule = capsule
            .child(toolbar_divider())
            .child(toolbar_btn(
                "action-undo",
                "↶",
                false,
                can_undo,
                cx.listener(|this, _, _, cx| this.undo(cx)),
            ))
            .child(toolbar_btn(
                "action-redo",
                "↷",
                false,
                can_redo,
                cx.listener(|this, _, _, cx| this.redo(cx)),
            ))
            .child(toolbar_divider())
            .child(toolbar_btn(
                "action-ocr",
                "OCR",
                false,
                true,
                cx.listener(|this, _, _, cx| {
                    this.status_toast =
                        Some("In-selection Apple Vision OCR lands in Stage 4".to_string());
                    cx.notify();
                }),
            ))
            .child(toolbar_btn(
                "action-pin",
                "Pin",
                false,
                true,
                cx.listener(|this, _, _, cx| {
                    this.status_toast = Some("Smart Pin window lands in Stage 4".to_string());
                    cx.notify();
                }),
            ))
            .child(toolbar_btn(
                "action-save",
                "Save",
                false,
                true,
                cx.listener(|this, _, _, cx| this.save_selection_and_close(cx)),
            ))
            .child(
                div()
                    .id("action-copy")
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(rgba(0x0284C7FF))
                    .text_color(rgba(0xFFFFFFFF))
                    .text_xs()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.copy_selection_and_close(cx)))
                    .child("Copy"),
            );

        capsule
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CaptureOverlayView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let display_w = self.frame.display.bounds.width as f32;
        let display_h = self.frame.display.bounds.height as f32;
        let display_size = LogicalSize::new(
            self.frame.display.bounds.width,
            self.frame.display.bounds.height,
        );
        let highlight = self.session.active_highlight_rect();
        let is_selected = self.session.phase() == CapturePhase::Selected
            || matches!(
                self.session.phase(),
                CapturePhase::MovingSelection { .. } | CapturePhase::ResizingSelection { .. }
            );
        let show_handles = is_selected && self.active_tool == AnnotationTool::Select;

        let show_loupe = matches!(
            self.session.phase(),
            CapturePhase::HoverSnap | CapturePhase::DraggingNew { .. }
        );
        let cursor = self.session.cursor();
        let cursor_phys = self.session.cursor_physical();
        let hovered_color =
            sample_pixel(&self.frame.rgba, self.frame.size, cursor_phys).unwrap_or_default();
        let loupe_grid = if show_loupe {
            extract_loupe_grid(&self.frame.rgba, self.frame.size, cursor_phys, 5)
        } else {
            Vec::new()
        };

        let mut all_shapes: Vec<AnnotationShape> = self.annotations.items().to_vec();
        if let Some(draft) = self.draft_shape.clone() {
            all_shapes.push(draft);
        }
        let frame_for_canvas = Arc::clone(&self.frame);

        let overlay_canvas = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                // Draw vector annotations & live mosaic inside the overlay before guides.
                paint_annotations(bounds, &all_shapes, &frame_for_canvas, window);
                paint_dimmed_mask_and_guides(bounds, highlight, is_selected, show_handles, window);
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
            .overflow_hidden()
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_key_down(cx.listener(Self::on_key_down))
            // 1. Frozen display image at native Retina resolution.
            .child(
                img(self.render_image.clone())
                    .absolute()
                    .inset_0()
                    .w(px(display_w))
                    .h(px(display_h)),
            )
            // 2. Vector annotations + dimmed backdrop with cutout + Smart Snap / handles.
            .child(overlay_canvas);

        // 3. Pixel dimension ruler badge.
        if let Some(rect) = highlight
            && !rect.is_empty()
        {
            let phys_w = (rect.width * self.frame.display.scale_factor).round() as u32;
            let phys_h = (rect.height * self.frame.display.scale_factor).round() as u32;
            let badge_y = if rect.y >= 30.0 {
                rect.y as f32 - 26.0
            } else {
                rect.y as f32 + 8.0
            };
            let badge_x = (rect.x as f32).clamp(8.0, (display_w - 130.0).max(8.0));
            let label = format!("{phys_w} × {phys_h} px");

            root = root.child(
                div()
                    .absolute()
                    .left(px(badge_x))
                    .top(px(badge_y))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(rgba(0x111827D9))
                    .text_color(rgba(0xF9FAFBFF))
                    .text_xs()
                    .child(label),
            );
        }

        // 4. Circular pixel loupe + HEX/RGB readout while hovering or dragging.
        if show_loupe && !loupe_grid.is_empty() {
            const LOUPE_SIZE: f32 = 110.0;
            const OFFSET: f32 = 22.0;
            let loupe_x = if cursor.x as f32 + OFFSET + LOUPE_SIZE + 16.0 > display_w {
                (cursor.x as f32 - OFFSET - LOUPE_SIZE).max(8.0)
            } else {
                cursor.x as f32 + OFFSET
            };
            let loupe_y = if cursor.y as f32 + OFFSET + LOUPE_SIZE + 52.0 > display_h {
                (cursor.y as f32 - OFFSET - LOUPE_SIZE - 44.0).max(8.0)
            } else {
                cursor.y as f32 + OFFSET
            };

            let swatch_u32 = pack_rgba(hovered_color);
            let loupe_canvas = canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint_loupe_pixels(bounds, &loupe_grid, 11, window);
                },
            )
            .w(px(LOUPE_SIZE))
            .h(px(LOUPE_SIZE));

            root = root.child(
                div()
                    .absolute()
                    .left(px(loupe_x))
                    .top(px(loupe_y))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w(px(LOUPE_SIZE))
                            .h(px(LOUPE_SIZE))
                            .rounded(px(LOUPE_SIZE * 0.5))
                            .overflow_hidden()
                            .border_2()
                            .border_color(rgba(0xFFFFFFFF))
                            .bg(rgba(0x000000FF))
                            .child(loupe_canvas),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(rgba(0x111827E6))
                            .text_color(rgba(0xF9FAFBFF))
                            .text_xs()
                            .child(
                                div()
                                    .w(px(10.0))
                                    .h(px(10.0))
                                    .rounded(px(2.0))
                                    .bg(rgba(swatch_u32)),
                            )
                            .child(format!(
                                "{}  ({}, {})",
                                hovered_color.to_hex(),
                                cursor_phys.x,
                                cursor_phys.y
                            )),
                    ),
            );
        }

        // 5. Inline frosted-glass capsule toolbar docked beneath the selection.
        if self.session.phase() == CapturePhase::Selected
            && let Some(sel) = self.session.selection()
        {
            root = root.child(self.render_inline_toolbar(sel.rect(), display_size, cx));
        }

        // 6. Optional transient toast banner (e.g. copied hex color or Stage 4 hint).
        if let Some(toast) = &self.status_toast {
            root = root.child(
                div()
                    .absolute()
                    .top(px(18.0))
                    .left(px((display_w * 0.5 - 120.0).max(12.0)))
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(999.0))
                    .bg(rgba(0x111827E6))
                    .text_color(rgba(0xF9FAFBFF))
                    .text_xs()
                    .child(toast.clone()),
            );
        }

        root
    }
}

fn toolbar_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(0x38BDF840)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(0x9CA3AF66)
    } else if active {
        rgba(0x7DD3FCFF)
    } else {
        rgba(0xF3F4F6FF)
    };

    let mut el = div()
        .id(id)
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(8.0))
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .child(label);

    if enabled {
        el = el.cursor_pointer().on_click(on_click);
    }
    el
}

fn toolbar_divider() -> impl IntoElement {
    div()
        .w(px(1.0))
        .h(px(18.0))
        .mx(px(2.0))
        .bg(rgba(0xFFFFFF24))
}

fn pack_rgba(c: RgbaColor) -> u32 {
    (u32::from(c.r) << 24) | (u32::from(c.g) << 16) | (u32::from(c.b) << 8) | u32::from(c.a)
}

fn build_render_image(frame: &CapturedFrame) -> Arc<RenderImage> {
    let bgra = rgba_to_bgra(&frame.rgba);
    let buffer = RgbaImage::from_raw(frame.size.width, frame.size.height, bgra)
        .unwrap_or_else(|| RgbaImage::new(1, 1));
    let frames = SmallVec::from_elem(Frame::new(buffer), 1);
    Arc::new(RenderImage::new(frames))
}

fn paint_annotations(
    bounds: Bounds<Pixels>,
    shapes: &[AnnotationShape],
    frame: &CapturedFrame,
    window: &mut Window,
) {
    let scale = frame.display.scale_factor;

    for shape in shapes {
        match *shape {
            AnnotationShape::Mosaic { rect, block_size } => {
                let step = f64::from(block_size.max(4));
                let mut y = rect.y;
                while y < rect.max_y() {
                    let h = step.min(rect.max_y() - y);
                    let mut x = rect.x;
                    while x < rect.max_x() {
                        let w = step.min(rect.max_x() - x);
                        let sample_pt = PhysicalPoint::new(
                            ((x + w * 0.5) * scale).round() as i32,
                            ((y + h * 0.5) * scale).round() as i32,
                        );
                        let color = sample_pixel(&frame.rgba, frame.size, sample_pt)
                            .unwrap_or(RgbaColor::new(30, 30, 30, 255));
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
                            gpui_kit::BorderStyle::Solid,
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
                    gpui_kit::BorderStyle::Solid,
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

fn paint_dimmed_mask_and_guides(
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
                gpui_kit::BorderStyle::Solid,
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
                    gpui_kit::BorderStyle::Solid,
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
                    gpui_kit::BorderStyle::Solid,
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
                    gpui_kit::BorderStyle::Solid,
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
                    gpui_kit::BorderStyle::Solid,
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
                gpui_kit::BorderStyle::Solid,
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
                        gpui_kit::BorderStyle::Solid,
                    ));
                }
            }
        }
    }
}

fn paint_loupe_pixels(
    bounds: Bounds<Pixels>,
    grid: &[RgbaColor],
    side: usize,
    window: &mut Window,
) {
    if side == 0 || grid.len() < side * side {
        return;
    }
    let cell_w = f32::from(bounds.size.width) / (side as f32);
    let cell_h = f32::from(bounds.size.height) / (side as f32);
    let center = side / 2;

    for row in 0..side {
        for col in 0..side {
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
                (0.0, rgba(0x00000000))
            };
            window.paint_quad(quad(
                cell_bounds,
                0.0,
                rgba(pack_rgba(color)),
                border_w,
                border_col,
                gpui_kit::BorderStyle::Solid,
            ));
        }
    }
}

fn default_save_path() -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let filename = format!("Captr-{ts}.png");
    if let Ok(home) = std::env::var("HOME") {
        let desktop = PathBuf::from(home).join("Desktop");
        if desktop.is_dir() {
            return desktop.join(filename);
        }
    }
    PathBuf::from(filename)
}
