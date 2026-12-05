//! Per-display GPUI capture overlay canvas: frozen Retina frame, dimmed mask
//! cutout, 120fps Smart Snap highlight, 8-way resize handles, pixel dimension
//! ruler, and circular pixel loupe with HEX/RGB color picker.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use captr_core::capture::{CapturePhase, CaptureSessionState};
use captr_core::coords::{LogicalPoint, LogicalRect};
use captr_core::image::{crop_rgba, extract_loupe_grid, rgba_to_bgra, sample_pixel};
use captr_core::window::WindowSnapshot;
use captr_platform::{CapturedFrame, ClipboardProvider};
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Render, RenderImage, Styled, Window, canvas, div, img, point, px, quad, rgba, size,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

#[cfg(target_os = "macos")]
use captr_platform::macos::{MacClipboardProvider, save_rgba_as_png};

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
    frame: CapturedFrame,
    render_image: Arc<RenderImage>,
    window_snapshot: Arc<WindowSnapshot>,
    own_pid: i32,
    session: CaptureSessionState,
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
            focus_handle,
            registry,
            status_toast: None,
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
        self.session.on_pointer_up(pos);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;

        match key {
            "escape" => {
                self.close_session(cx);
            }
            "enter" => {
                self.copy_selection_and_close(cx);
            }
            "c" if cmd => {
                self.copy_selection_and_close(cx);
            }
            "s" if cmd => {
                self.save_selection_and_close(cx);
            }
            "c" if !cmd => {
                self.copy_hovered_color(cx);
            }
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

    fn copy_selection_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(cropped) = crop_rgba(&self.frame.rgba, self.frame.size, phys_rect) else {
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
            "copied Retina screenshot to clipboard"
        );
        self.close_session(cx);
    }

    fn save_selection_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(cropped) = crop_rgba(&self.frame.rgba, self.frame.size, phys_rect) else {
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
        tracing::info!(path = %path.display(), "saved screenshot PNG");
        self.close_session(cx);
    }

    fn close_session(&self, cx: &mut Context<Self>) {
        let registry = self.registry.clone();
        cx.defer(move |cx| {
            registry.close_all(cx);
        });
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
        let highlight = self.session.active_highlight_rect();
        let is_selected = self.session.phase() == CapturePhase::Selected
            || matches!(
                self.session.phase(),
                CapturePhase::MovingSelection { .. } | CapturePhase::ResizingSelection { .. }
            );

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

        let mask_canvas = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                paint_dimmed_mask_and_guides(bounds, highlight, is_selected, window);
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
            // 2. Dimmed backdrop with cutout + Smart Snap / selection border + 8 handles.
            .child(mask_canvas);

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

            let swatch_u32 = ((u32::from(hovered_color.r)) << 24)
                | ((u32::from(hovered_color.g)) << 16)
                | ((u32::from(hovered_color.b)) << 8)
                | 0xFF;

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

        // 5. Lightweight bottom hint bar when a selection is locked (Stage 3 replaces
        // this with the full frosted-glass inline annotation/OCR/Pin toolbar).
        if is_selected {
            let hint = self
                .status_toast
                .as_deref()
                .unwrap_or("Enter / ⌘C Copy  •  ⌘S Save PNG  •  Esc Cancel");
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(24.0))
                    .left(px((display_w * 0.5 - 170.0).max(12.0)))
                    .px(px(14.0))
                    .py(px(7.0))
                    .rounded(px(999.0))
                    .bg(rgba(0x111827E0))
                    .text_color(rgba(0xF9FAFBFF))
                    .text_xs()
                    .child(hint.to_string()),
            );
        }

        root
    }
}

fn build_render_image(frame: &CapturedFrame) -> Arc<RenderImage> {
    let bgra = rgba_to_bgra(&frame.rgba);
    let buffer = RgbaImage::from_raw(frame.size.width, frame.size.height, bgra)
        .unwrap_or_else(|| RgbaImage::new(1, 1));
    let frames = SmallVec::from_elem(Frame::new(buffer), 1);
    Arc::new(RenderImage::new(frames))
}

fn paint_dimmed_mask_and_guides(
    bounds: Bounds<Pixels>,
    highlight: Option<LogicalRect>,
    is_selected: bool,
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

            // Top band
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
            // Bottom band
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
            // Left band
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
            // Right band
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

            // Highlight border (sky blue for Smart Snap, crisp white-blue for locked selection).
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

            // 8 resize handles when selection is locked.
            if is_selected {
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
    grid: &[captr_core::image::RgbaColor],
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
            let packed = ((u32::from(color.r)) << 24)
                | ((u32::from(color.g)) << 16)
                | ((u32::from(color.b)) << 8)
                | 0xFF;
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
                rgba(packed),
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
