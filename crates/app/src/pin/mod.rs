//! Borderless always-on-top Smart Pin floating window view.
//!
//! Features:
//! - Drag anywhere on the pinned image to reposition smoothly.
//! - Scroll wheel to zoom (`25%..=400%`), `Cmd+Scroll` or `[` / `]` to adjust opacity.
//! - Click-through toggle (`Cmd+T` or hover toolbar) unlockable via the menu bar.
//! - Direct offline Apple Vision OCR text selection right on top of the pinned image.

pub mod registry;

use std::sync::Arc;
use std::time::{Duration, Instant};

use captr_core::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use captr_core::ocr::{NormalizedTextBlock, OcrLayerState};
use captr_core::pin::PinState;
use captr_core::settings::ResolvedLanguage;
use captr_platform::{OverlayWindowMode, PlatformServices};
use gpui_kit::{
    AnimationExt, App, AppContext, AsyncApp, Bounds, ClickEvent, Context, DisplayId, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Render, RenderImage, ScrollEvent,
    StatefulInteractiveElement, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, canvas as gpui_canvas, div, img, point, px, rgba, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use self::registry::PinWindowRegistry;
use crate::i18n::{fmt_copied_text, fmt_pin_ocr_ready, fmt_pin_opacity, strings};
use crate::overlay::canvas::paint_ocr_layer;
use crate::tokens::{fast_out_animation, metrics, motion, surface};

const TOAST_AUTO_DISMISS_MS: u64 = 1_600;
const WINDOW_DRAG_THRESHOLD_PX: f64 = 3.0;

/// Floating borderless Smart Pin view mounted in its own always-on-top window.
pub struct SmartPinView {
    pin_id: u64,
    rgba: Arc<Vec<u8>>,
    phys_size: PhysicalSize,
    render_image: Arc<RenderImage>,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    lang: ResolvedLanguage,
    raw_handle: Option<RawWindowHandle>,
    state: PinState,
    ocr_layer: Option<OcrLayerState>,
    ocr_loading: bool,
    drag_pending_origin: Option<LogicalPoint>,
    last_viewport_size: Option<LogicalSize>,
    hovered: bool,
    menu_open: bool,
    focus_handle: FocusHandle,
    status_toast: Option<String>,
    toast_seq: u64,
}

impl Drop for SmartPinView {
    fn drop(&mut self) {
        self.pin_registry.unregister(self.pin_id);
    }
}

impl SmartPinView {
    /// Creates a new [`SmartPinView`] from a composited RGBA buffer and its
    /// pre-built BGRA [`RenderImage`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pin_id: u64,
        rgba: Arc<Vec<u8>>,
        phys_size: PhysicalSize,
        render_image: Arc<RenderImage>,
        base_size: LogicalSize,
        services: PlatformServices,
        pin_registry: PinWindowRegistry,
        lang: ResolvedLanguage,
        raw_handle: Option<RawWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        Self {
            pin_id,
            rgba,
            phys_size,
            render_image,
            services,
            pin_registry,
            lang,
            raw_handle,
            state: PinState::new(base_size),
            ocr_layer: None,
            ocr_loading: false,
            drag_pending_origin: None,
            last_viewport_size: None,
            hovered: false,
            menu_open: false,
            focus_handle,
            status_toast: None,
            toast_seq: 0,
        }
    }

    /// Returns the pure-Rust [`PinState`] for inspection and testing.
    #[must_use]
    pub const fn state(&self) -> &PinState {
        &self.state
    }

    /// Updates click-through state from external controllers (e.g. menu bar unlock).
    pub fn set_click_through_state(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.state.set_click_through(enabled);
        if !enabled {
            self.show_toast(strings(self.lang).pin_unlocked, cx);
        } else {
            cx.notify();
        }
    }

    fn show_persistent_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.status_toast = Some(message.into());
        cx.notify();
    }

    fn show_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.status_toast = Some(message.into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOAST_AUTO_DISMISS_MS))
                .await;
            let _ = this.update(cx, |pin, cx| {
                if pin.toast_seq == seq && pin.status_toast.is_some() {
                    pin.status_toast = None;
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

    fn apply_native_pin_config(
        &self,
        bounds: Option<LogicalRect>,
        make_key: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(raw) = self.raw_handle else {
            return;
        };
        let overlay = Arc::clone(&self.services.overlay);
        let opacity = self.state.opacity();
        let click_through = self.state.is_click_through();

        // Apply native `NSWindow` frame/alpha/click-through changes outside any
        // GPUI `App` RefCell borrow so AppKit resize callbacks never collide.
        cx.spawn(async move |_, _cx| {
            if let Err(err) = overlay.configure_window(
                raw,
                OverlayWindowMode::SmartPin {
                    bounds,
                    opacity,
                    click_through,
                    make_key,
                },
            ) {
                tracing::error!(error = %err, "failed to update native Smart Pin window");
            }
        })
        .detach();
    }

    fn apply_zoom(
        &mut self,
        zoom_fn: impl FnOnce(&mut PinState) -> LogicalSize,
        cx: &mut Context<Self>,
    ) {
        let new_size = zoom_fn(&mut self.state);
        if let Some(layer) = &mut self.ocr_layer {
            layer.reproject(LogicalRect::new(0.0, 0.0, new_size.width, new_size.height));
        }
        self.show_toast(format!("{}%", self.state.scale_percent()), cx);

        if let Some(raw) = self.raw_handle {
            let overlay = Arc::clone(&self.services.overlay);
            let state_copy = self.state;
            cx.spawn(async move |_, _cx| {
                let target_bounds = overlay
                    .window_bounds(raw)
                    .ok()
                    .flatten()
                    .map(|prev| state_copy.centered_bounds_from(prev));
                let _ = overlay.configure_window(
                    raw,
                    OverlayWindowMode::SmartPin {
                        bounds: target_bounds,
                        opacity: state_copy.opacity(),
                        click_through: state_copy.is_click_through(),
                        make_key: false,
                    },
                );
            })
            .detach();
        }
        cx.notify();
    }

    fn adjust_opacity(&mut self, delta: f64, cx: &mut Context<Self>) {
        self.state.adjust_opacity(delta);
        self.show_toast(fmt_pin_opacity(self.lang, self.state.opacity_percent()), cx);
        self.apply_native_pin_config(None, false, cx);
    }

    fn toggle_click_through(&mut self, cx: &mut Context<Self>) {
        let enabled = self.state.toggle_click_through();
        let t = strings(self.lang);
        if enabled {
            self.hovered = false;
            self.menu_open = false;
            self.show_toast(t.pin_pass_on, cx);
        } else {
            self.show_toast(t.pin_pass_off, cx);
        }
        self.apply_native_pin_config(None, !enabled, cx);
    }

    /// Toggles the in-pin Apple Vision OCR text-selection layer.
    pub fn toggle_ocr(&mut self, cx: &mut Context<Self>) {
        if self.state.is_ocr_active() {
            self.state.set_ocr_active(false);
            if let Some(layer) = &mut self.ocr_layer {
                layer.clear_selection();
            }
            self.clear_toast();
            cx.notify();
            return;
        }

        // Reuse cached OCR results if already recognized for this pin.
        if let Some(layer) = &mut self.ocr_layer {
            let cur = self.state.current_size();
            layer.reproject(LogicalRect::new(0.0, 0.0, cur.width, cur.height));
            let count = layer.len();
            self.state.set_ocr_active(true);
            self.show_toast(fmt_pin_ocr_ready(self.lang, count), cx);
            return;
        }

        if self.ocr_loading {
            return;
        }

        self.ocr_loading = true;
        self.state.set_ocr_active(true);
        self.show_persistent_toast(strings(self.lang).pin_ocr_loading, cx);

        let rgba = Arc::clone(&self.rgba);
        let phys_size = self.phys_size;
        let ocr_engine = Arc::clone(&self.services.ocr);

        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let result = cx
                .background_executor()
                .spawn(async move { ocr_engine.recognize_rgba(&rgba, phys_size) })
                .await;

            let _ = this.update(cx, |pin, cx| {
                pin.ocr_loading = false;
                let t = strings(pin.lang);
                match result {
                    Ok(blocks) if blocks.is_empty() => {
                        pin.state.set_ocr_active(false);
                        pin.show_toast(t.pin_no_text, cx);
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
                        let cur = pin.state.current_size();
                        let layer = OcrLayerState::from_blocks(
                            &normalized,
                            LogicalRect::new(0.0, 0.0, cur.width, cur.height),
                        );
                        let count = layer.len();
                        pin.ocr_layer = Some(layer);
                        tracing::info!(
                            blocks = count,
                            elapsed_ms = started.elapsed().as_millis(),
                            "Smart Pin Vision OCR complete"
                        );
                        pin.show_toast(fmt_pin_ocr_ready(pin.lang, count), cx);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "Smart Pin Vision OCR failed");
                        pin.state.set_ocr_active(false);
                        pin.show_toast(t.toast_ocr_failed, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn copy_action(&mut self, cx: &mut Context<Self>) {
        if self.state.is_ocr_active()
            && let Some(layer) = &self.ocr_layer
            && !layer.is_empty()
        {
            let text = layer.copy_text();
            if !text.is_empty() {
                match self.services.clipboard.write_text(&text) {
                    Ok(()) => {
                        let count = if layer.has_selection() {
                            layer.selected_count()
                        } else {
                            layer.len()
                        };
                        self.show_toast(fmt_copied_text(self.lang, count), cx);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to copy OCR text from Smart Pin");
                    }
                }
                return;
            }
        }

        let rgba = Arc::clone(&self.rgba);
        let phys_size = self.phys_size;
        let clipboard = Arc::clone(&self.services.clipboard);
        self.show_toast(strings(self.lang).pin_copied_image, cx);

        cx.background_executor()
            .spawn(async move {
                if let Err(err) = clipboard.write_image_rgba(&rgba, phys_size) {
                    tracing::error!(error = %err, "failed to copy Smart Pin image to clipboard");
                }
            })
            .detach();
    }

    fn close_pin(&self, cx: &mut Context<Self>) {
        let pin_id = self.pin_id;
        let registry = self.pin_registry.clone();
        let overlay = Arc::clone(&self.services.overlay);
        cx.defer(move |cx| {
            registry.close_pin(pin_id, overlay.as_ref(), cx);
        });
    }

    fn on_right_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        if !self.state.is_click_through() {
            self.menu_open = !self.menu_open;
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
        self.focus_handle.focus(window, cx);
        self.clear_toast();
        if self.menu_open {
            self.menu_open = false;
            cx.notify();
        }

        if self.state.is_ocr_active()
            && let Some(layer) = &mut self.ocr_layer
        {
            let pos = LogicalPoint::new(
                f64::from(f32::from(event.position.x)),
                f64::from(f32::from(event.position.y)),
            );
            layer.on_pointer_down(pos);
            cx.notify();
            return;
        }

        if event.click_count >= 2 {
            self.drag_pending_origin = None;
            self.close_pin(cx);
            return;
        }

        // Defer `window.start_window_move()` until the pointer actually drags
        // past `WINDOW_DRAG_THRESHOLD_PX` so simple clicks / double-clicks
        // never trigger AppKit's "Window move completed without beginning".
        self.drag_pending_origin = Some(LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        ));
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        if let Some(origin) = self.drag_pending_origin {
            if event.pressed_button != Some(MouseButton::Left) {
                self.drag_pending_origin = None;
            } else {
                let dist = ((pos.x - origin.x).powi(2) + (pos.y - origin.y).powi(2)).sqrt();
                if dist >= WINDOW_DRAG_THRESHOLD_PX {
                    self.drag_pending_origin = None;
                    window.start_window_move();
                }
            }
            return;
        }

        if !self.state.is_ocr_active() {
            return;
        }
        let Some(layer) = &mut self.ocr_layer else {
            return;
        };
        if layer.on_pointer_move(pos) {
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        self.drag_pending_origin = None;
        if !self.state.is_ocr_active() {
            return;
        }
        let Some(layer) = &mut self.ocr_layer else {
            return;
        };
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );
        if layer.on_pointer_up(pos) {
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let delta_y = f64::from(f32::from(event.delta.pixel_delta(px(20.0)).y));
        if delta_y.abs() < 1e-4 {
            return;
        }
        if event.modifiers.platform || event.modifiers.alt {
            let opacity_delta = (delta_y * 0.002).clamp(-0.15, 0.15);
            self.adjust_opacity(opacity_delta, cx);
        } else {
            self.apply_zoom(|pin| pin.zoom_by_scroll(delta_y), cx);
        }
    }

    fn on_pinch(&mut self, event: &PinchEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let delta = f64::from(event.delta);
        if delta.abs() < 1e-4 {
            return;
        }
        self.apply_zoom(|pin| pin.zoom_by_pinch(delta), cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;

        match key {
            "escape" => {
                if self.menu_open {
                    self.menu_open = false;
                    cx.notify();
                } else if self.state.is_ocr_active() {
                    self.toggle_ocr(cx);
                } else {
                    self.close_pin(cx);
                }
            }
            "w" if cmd => self.close_pin(cx),
            "c" if cmd => self.copy_action(cx),
            "a" if cmd && self.state.is_ocr_active() => {
                if let Some(layer) = &mut self.ocr_layer {
                    layer.select_all();
                    cx.notify();
                }
            }
            "o" => self.toggle_ocr(cx),
            "t" if cmd => self.toggle_click_through(cx),
            "0" => {
                self.apply_zoom(PinState::reset_transform, cx);
                self.apply_native_pin_config(None, false, cx);
            }
            "[" => self.adjust_opacity(-0.1, cx),
            "]" => self.adjust_opacity(0.1, cx),
            "-" => self.apply_zoom(|pin| pin.zoom_by_factor(0.85), cx),
            "=" | "+" => self.apply_zoom(|pin| pin.zoom_by_factor(1.15), cx),
            _ => {}
        }
    }
}

impl Focusable for SmartPinView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SmartPinView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let viewport_w = f64::from(f32::from(viewport.width));
        let viewport_h = f64::from(f32::from(viewport.height));
        let cur_size = if viewport_w > 1.0 && viewport_h > 1.0 {
            let live = LogicalSize::new(viewport_w, viewport_h);
            let viewport_changed = self.last_viewport_size.is_some_and(|prev| {
                (prev.width - live.width).abs() > 0.5 || (prev.height - live.height).abs() > 0.5
            });
            self.last_viewport_size = Some(live);
            if viewport_changed {
                self.state.sync_scale_from_size(live);
                if let Some(layer) = &mut self.ocr_layer {
                    layer.reproject(LogicalRect::new(0.0, 0.0, live.width, live.height));
                }
            }
            live
        } else {
            self.state.current_size()
        };
        let w = cur_size.width as f32;
        let h = cur_size.height as f32;
        let ocr_active = self.state.is_ocr_active();
        let ocr_snapshot = if ocr_active {
            self.ocr_layer.clone()
        } else {
            None
        };

        let mut root = div()
            .id(("captr-smart-pin", self.pin_id as usize))
            .track_focus(&self.focus_handle)
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(px(metrics::PIN_WINDOW_RADIUS))
            .overflow_hidden();
        if ocr_active {
            root = root.cursor_text();
        }
        root = root
            .on_hover(cx.listener(|this, hovered, _, cx| {
                let mut changed = false;
                if this.hovered != *hovered {
                    this.hovered = *hovered;
                    changed = true;
                }
                if !*hovered && this.menu_open {
                    this.menu_open = false;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(Self::on_pinch))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                img(self.render_image.clone())
                    .absolute()
                    .inset_0()
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(metrics::PIN_WINDOW_RADIUS)),
            )
            // Paint the 1px hairline border ON TOP of the edge-to-edge rounded image
            // so `border_1()` never insets the image or exposes a dark 1px gap.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(metrics::PIN_WINDOW_RADIUS))
                    .border_1()
                    .border_color(if self.state.is_click_through() {
                        rgba(surface::PIN_PASS_THROUGH_BORDER)
                    } else {
                        rgba(surface::PIN_BORDER)
                    }),
            );

        if let Some(ocr) = ocr_snapshot {
            let ocr_canvas = gpui_canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint_ocr_layer(bounds, &ocr, window);
                },
            )
            .absolute()
            .inset_0()
            .size_full();
            root = root.child(ocr_canvas);
        }

        if !self.state.is_click_through() {
            if self.menu_open {
                let is_transformed =
                    self.state.scale_percent() != 100 || self.state.opacity_percent() != 100;
                let mut bar = div()
                    .id("pin-micro-toolbar")
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .p(px(metrics::PIN_BAR_PAD))
                    .rounded(px(metrics::PIN_BAR_OUTER_RADIUS))
                    .bg(rgba(surface::BG))
                    .border_1()
                    .border_color(rgba(surface::HAIRLINE))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(pin_icon_btn(
                        "pin-ocr",
                        "icons/scan-text.svg",
                        ocr_active,
                        cx.listener(|this, _, _, cx| {
                            this.menu_open = false;
                            this.toggle_ocr(cx);
                        }),
                    ))
                    .child(pin_icon_btn(
                        "pin-pass",
                        "icons/ghost.svg",
                        self.state.is_click_through(),
                        cx.listener(|this, _, _, cx| {
                            this.menu_open = false;
                            this.toggle_click_through(cx);
                        }),
                    ))
                    .child(pin_icon_btn(
                        "pin-copy",
                        "icons/copy.svg",
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.menu_open = false;
                            this.copy_action(cx);
                        }),
                    ));

                if is_transformed {
                    bar = bar.child(pin_icon_btn(
                        "pin-reset",
                        "icons/rotate-ccw.svg",
                        false,
                        cx.listener(|this, _, _, cx| {
                            this.menu_open = false;
                            this.apply_zoom(PinState::reset_transform, cx);
                            this.apply_native_pin_config(None, false, cx);
                        }),
                    ));
                }

                let bar = bar.child(pin_icon_btn(
                    "pin-close",
                    "icons/x.svg",
                    false,
                    cx.listener(|this, _, _, cx| this.close_pin(cx)),
                ));

                root = root.child(div().absolute().top(px(6.0)).right(px(6.0)).child(
                    bar.with_animation(
                        "captr-pin-menu-enter",
                        fast_out_animation(motion::PIN_MENU_ENTER_MS),
                        |el, delta| el.opacity(0.2 + 0.8 * delta).mt(px((1.0 - delta) * 2.0)),
                    ),
                ));
            } else if self.hovered {
                // Keep the pinned image unobstructed on hover: show only a tiny,
                // low-profile trigger dot (right-click anywhere also opens actions).
                let trigger = div()
                    .id("pin-menu-trigger")
                    .w(px(metrics::PIN_TRIGGER_SIZE))
                    .h(px(metrics::PIN_TRIGGER_SIZE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(metrics::PIN_TRIGGER_SIZE * 0.5))
                    .bg(rgba(surface::BG_SUBTLE))
                    .hover(|s| s.bg(rgba(surface::BG)))
                    .active(|s| s.bg(rgba(surface::PRESS_BG)))
                    .border_1()
                    .border_color(rgba(surface::HAIRLINE))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu_open = true;
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path("icons/ellipsis.svg")
                            .size(px(13.0))
                            .text_color(rgba(surface::INK_PRIMARY)),
                    );

                root = root.child(div().absolute().top(px(6.0)).right(px(6.0)).child(
                    trigger.with_animation(
                        "captr-pin-trigger-enter",
                        fast_out_animation(motion::PIN_MENU_ENTER_MS),
                        |el, delta| el.opacity(0.2 + 0.8 * delta),
                    ),
                ));
            }
        }

        if let Some(toast) = &self.status_toast {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(8.0))
                    .left(px(8.0))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
                    .bg(rgba(surface::BG))
                    .border_1()
                    .border_color(rgba(surface::HAIRLINE))
                    .text_color(rgba(surface::INK_PRIMARY))
                    .text_xs()
                    .child(toast.clone()),
            );
        }

        root
    }
}

fn pin_icon_btn(
    id: &'static str,
    icon_path: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(metrics::PIN_BAR_BTN_SIZE))
        .h(px(metrics::PIN_BAR_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
        .bg(if active {
            rgba(surface::ACTIVE_BG)
        } else {
            rgba(0x00000000)
        })
        .border_1()
        .border_color(if active {
            rgba(surface::HAIRLINE_ACTIVE)
        } else {
            rgba(0x00000000)
        })
        .hover(|s| s.bg(rgba(surface::HOVER_BG)))
        .active(|s| s.bg(rgba(surface::PRESS_BG)))
        .cursor_pointer()
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(14.0)).text_color(if active {
            rgba(surface::INK_STRONG)
        } else {
            rgba(surface::INK_PRIMARY)
        }))
}

/// Spawns a new borderless always-on-top Smart Pin window positioned at
/// `global_bounds` on `display_id`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_smart_pin(
    rgba: Vec<u8>,
    phys_size: PhysicalSize,
    render_image: Arc<RenderImage>,
    display_id: u32,
    global_bounds: LogicalRect,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let base_size = LogicalSize::new(global_bounds.width, global_bounds.height);
    let pin_id = pin_registry.allocate_id();
    let rgba = Arc::new(rgba);
    let mut raw_handle = None;

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(base_size.width as f32), px(base_size.height as f32)),
        ))),
        display_id: Some(DisplayId::new(u64::from(display_id))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: true,
        is_minimizable: false,
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        thermal_frame_interval: None,
        window_background: WindowBackgroundAppearance::Transparent,
        use_display_p3: false,
        ..WindowOptions::default()
    };

    let reg = pin_registry.clone();
    let svc = services.clone();
    let mut weak_view = None;
    let opened = cx.update(|cx| {
        cx.open_window(options, |window, cx| {
            if let Ok(handle) = HasWindowHandle::window_handle(window) {
                raw_handle = Some(handle.as_raw());
            }
            let view = cx.new(|cx| {
                SmartPinView::new(
                    pin_id,
                    rgba,
                    phys_size,
                    render_image,
                    base_size,
                    svc,
                    reg.clone(),
                    lang,
                    raw_handle,
                    window,
                    cx,
                )
            });
            weak_view = Some(view.downgrade());
            view
        })
    });

    match opened {
        Ok(window_handle) => {
            if let Some(weak) = weak_view {
                pin_registry.register(pin_id, window_handle.into(), weak, raw_handle);
            }
        }
        Err(err) => {
            tracing::error!(error = %err, "failed to open Smart Pin window");
            return;
        }
    }

    // Configure native NSWindow frame, floating level, shadow, and first responder
    // OUTSIDE `cx.update` so synchronous AppKit resize/move callbacks never collide
    // with GPUI's `App` RefCell borrow.
    if let Some(raw) = raw_handle
        && let Err(err) = services.overlay.configure_window(
            raw,
            OverlayWindowMode::SmartPin {
                bounds: Some(global_bounds),
                opacity: 1.0,
                click_through: false,
                make_key: true,
            },
        )
    {
        tracing::error!(error = %err, "failed to configure native Smart Pin window");
    }
}
