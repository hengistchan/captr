//! Floating Scroll Capture HUD window that samples incremental frames from
//! the underlying scrolling app and stitches them via `captr_core::scroll`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use captr_core::image::RgbaImageData;
use captr_core::scroll::{ScrollAppendOutcome, ScrollStitcher};
use captr_core::settings::ResolvedLanguage;
use captr_platform::{OverlayWindowMode, PlatformServices, save_rgba_as_png};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Context, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, point, px, rgba, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::i18n::strings;
use crate::overlay::canvas::{MAX_GPU_ATLAS_DIM, build_render_image_bounded};
use crate::overlay::default_save_path;
use crate::pin::registry::PinWindowRegistry;
use crate::pin::spawn_smart_pin;
use crate::settings::SharedSettings;
use crate::tokens::{SurfaceTheme, metrics};

const SCROLL_POLL_INTERVAL_MS: u64 = 90;
const HUD_WIDTH: f64 = 380.0;
const HUD_HEIGHT: f64 = 42.0;

/// Floating borderless Scroll Capture control HUD.
pub struct ScrollHudView {
    /// Stitcher owned by the background worker and consumed via `into_image()`
    /// on Copy / Save / Pin so the main thread never stitches or clones frames.
    stitcher: Arc<Mutex<Option<ScrollStitcher>>>,
    display_id: u32,
    phys_rect: PhysicalRect,
    scale_factor: f64,
    global_origin: LogicalPoint,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    surface_theme: SurfaceTheme,
    focus_handle: FocusHandle,
    guide_window: Option<AnyWindowHandle>,
    active: Arc<AtomicBool>,
    /// Cached stitched dimensions & frame count for lock-free UI rendering.
    stitched_size: PhysicalSize,
    frame_count: usize,
    /// `true` while the most recent frame could not be aligned.
    last_mismatch: bool,
}

static ACTIVE_SCROLL_HUD: OnceLock<Mutex<Option<AnyWindowHandle>>> = OnceLock::new();

fn active_scroll_slot() -> &'static Mutex<Option<AnyWindowHandle>> {
    ACTIVE_SCROLL_HUD.get_or_init(|| Mutex::new(None))
}

fn register_active_scroll_hud(handle: AnyWindowHandle) {
    if let Ok(mut guard) = active_scroll_slot().lock() {
        *guard = Some(handle);
    }
}

fn clear_active_scroll_hud() {
    if let Ok(mut guard) = active_scroll_slot().lock() {
        *guard = None;
    }
}

/// Closes any currently active Scroll Capture HUD + guide border so at most
/// one scroll capture session can run at a time.
pub fn cancel_active_scroll_capture(cx: &mut AsyncApp) {
    let prev = active_scroll_slot().lock().ok().and_then(|mut g| g.take());
    if let Some(handle) = prev {
        let _ = handle.update(cx, |root, window, cx| {
            if let Ok(hud) = root.downcast::<ScrollHudView>() {
                hud.update(cx, |view, cx| view.close_guide_and_hud(window, cx));
            } else {
                window.remove_window();
            }
        });
    }
}

impl Drop for ScrollHudView {
    fn drop(&mut self) {
        clear_active_scroll_hud();
        self.active.store(false, Ordering::SeqCst);
    }
}

struct ScrollGuideView;

impl Render for ScrollGuideView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .border_2()
            .border_color(rgba(0x0A84FFFF))
            .rounded(px(2.0))
    }
}

impl ScrollHudView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        first_frame: RgbaImageData,
        display_id: u32,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        global_origin: LogicalPoint,
        services: PlatformServices,
        pin_registry: PinWindowRegistry,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        guide_window: Option<AnyWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let surface_theme = SurfaceTheme::resolve(settings.get().theme);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak_close.update(cx, |hud, cx| {
                hud.active.store(false, Ordering::SeqCst);
                clear_active_scroll_hud();
                if let Some(guide) = hud.guide_window.take() {
                    let _ = guide.update(cx, |_, win, _| win.remove_window());
                }
            });
            true
        });

        let initial_size = first_frame.size;
        let view = Self {
            stitcher: Arc::new(Mutex::new(Some(ScrollStitcher::new(&first_frame)))),
            display_id,
            phys_rect,
            scale_factor,
            global_origin,
            services,
            pin_registry,
            settings,
            lang,
            surface_theme,
            focus_handle,
            guide_window,
            active: Arc::new(AtomicBool::new(true)),
            stitched_size: initial_size,
            frame_count: 1,
            last_mismatch: false,
        };
        view.start_sampling_loop(cx);
        view
    }

    fn start_sampling_loop(&self, cx: &mut Context<Self>) {
        let capturer = Arc::clone(&self.services.capturer);
        let stitcher = Arc::clone(&self.stitcher);
        let active = Arc::clone(&self.active);
        let display_id = self.display_id;
        let phys_rect = self.phys_rect;
        let (status_tx, status_rx) = async_channel::bounded::<(PhysicalSize, usize, bool)>(8);

        // Background worker: prefers push-based `SCStream` (zero idle polling,
        // ~30fps event-driven, excludes Captr's own HUD/guide windows), falling
        // back to `capture_display_region` if streaming is unavailable. All
        // `ScrollStitcher::append_frame` work runs off the main thread.
        cx.background_executor()
            .spawn(async move {
                let own_pid = Some(std::process::id() as i32);
                let stream = match capturer.start_region_stream(display_id, phys_rect, own_pid) {
                    Ok(stream) => {
                        tracing::info!(
                            target: "captr::scroll",
                            display_id,
                            w = phys_rect.width,
                            h = phys_rect.height,
                            "scroll capture using SCStream push delivery"
                        );
                        Some(stream)
                    }
                    Err(err) => {
                        tracing::warn!(
                            target: "captr::scroll",
                            error = %err,
                            "SCStream unavailable, falling back to region polling"
                        );
                        None
                    }
                };

                while active.load(Ordering::Relaxed) {
                    let frame = if let Some(ref s) = stream {
                        s.recv_timeout(Duration::from_millis(80))
                    } else {
                        std::thread::sleep(Duration::from_millis(SCROLL_POLL_INTERVAL_MS));
                        if !active.load(Ordering::Relaxed) {
                            break;
                        }
                        capturer.capture_display_region(display_id, phys_rect).ok()
                    };

                    let Some(frame) = frame else {
                        continue;
                    };
                    if !active.load(Ordering::Relaxed) {
                        break;
                    }

                    let update = {
                        let Ok(mut guard) = stitcher.lock() else {
                            break;
                        };
                        let Some(st) = guard.as_mut() else {
                            break;
                        };
                        let outcome = st.append_frame(&frame);
                        let mismatch = outcome == ScrollAppendOutcome::Mismatch;
                        let stitched = matches!(outcome, ScrollAppendOutcome::Stitched { .. });
                        (st.size(), st.frame_count(), mismatch, stitched)
                    };
                    let (sz, frames, mismatch, stitched) = update;
                    if stitched || mismatch {
                        let _ = status_tx.try_send((sz, frames, mismatch));
                    }
                }

                if let Some(s) = stream {
                    s.stop();
                }
            })
            .detach();

        cx.spawn(async move |weak, cx| {
            while let Ok((sz, frames, mismatch)) = status_rx.recv().await {
                let keep_going = weak
                    .update(cx, |hud, cx| {
                        if !hud.active.load(Ordering::Relaxed) {
                            return false;
                        }
                        let changed = hud.stitched_size != sz
                            || hud.frame_count != frames
                            || hud.last_mismatch != mismatch;
                        hud.stitched_size = sz;
                        hud.frame_count = frames;
                        hud.last_mismatch = mismatch;
                        if changed {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn close_guide_and_hud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active.store(false, Ordering::SeqCst);
        if let Some(guide) = self.guide_window.take() {
            let _ = guide.update(cx, |_, win, _| win.remove_window());
        }
        window.remove_window();
    }

    fn copy_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stitcher = Arc::clone(&self.stitcher);
        let clipboard = Arc::clone(&self.services.clipboard);
        self.close_guide_and_hud(window, cx);
        cx.background_executor()
            .spawn(async move {
                let image = stitcher
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .map(ScrollStitcher::into_image);
                if let Some(image) = image
                    && let Err(err) = clipboard.write_image_rgba(&image.rgba, image.size)
                {
                    tracing::error!(error = %err, "failed to copy scroll capture to clipboard");
                }
            })
            .detach();
    }

    fn save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stitcher = Arc::clone(&self.stitcher);
        let path = default_save_path(&self.settings);
        self.close_guide_and_hud(window, cx);
        cx.background_executor()
            .spawn(async move {
                let image = stitcher
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .map(ScrollStitcher::into_image);
                if let Some(image) = image
                    && let Err(err) = save_rgba_as_png(&image.rgba, image.size, &path)
                {
                    tracing::error!(
                        error = %err,
                        path = %path.display(),
                        "failed to save scroll capture PNG"
                    );
                }
            })
            .detach();
    }

    fn pin_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stitcher = Arc::clone(&self.stitcher);
        let display_id = self.display_id;
        let scale = self.scale_factor.max(1.0);
        let global_origin = self.global_origin;
        let services = self.services.clone();
        let pin_registry = self.pin_registry.clone();
        let lang = self.lang;
        self.close_guide_and_hud(window, cx);

        cx.spawn(async move |_, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let image = stitcher
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                        .map(ScrollStitcher::into_image)?;
                    let render_image =
                        build_render_image_bounded(&image.rgba, image.size, MAX_GPU_ATLAS_DIM);
                    Some((image, render_image))
                })
                .await;
            let Some((image, render_image)) = prepared else {
                return;
            };
            let logical_w = f64::from(image.size.width) / scale;
            let logical_h = f64::from(image.size.height) / scale;
            let fit_scale = if logical_h > 720.0 {
                720.0 / logical_h
            } else {
                1.0
            };
            let bounds = LogicalRect::new(
                global_origin.x,
                global_origin.y,
                (logical_w * fit_scale).max(48.0),
                (logical_h * fit_scale).max(48.0),
            );
            spawn_smart_pin(
                image.rgba,
                image.size,
                render_image,
                display_id,
                bounds,
                services,
                pin_registry,
                lang,
                cx,
            );
        })
        .detach();
    }

    fn cancel_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_guide_and_hud(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = event.keystroke.modifiers.platform;
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_and_close(window, cx),
            "enter" => self.copy_and_close(window, cx),
            "s" if cmd => self.save_and_close(window, cx),
            "p" if !cmd => self.pin_and_close(window, cx),
            _ => {}
        }
    }
}

impl Focusable for ScrollHudView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ScrollHudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = strings(self.lang);
        let theme = self.surface_theme;
        let sz = self.stitched_size;
        let mut status = format!("{} × {} px · {}", sz.width, sz.height, self.frame_count);
        if self.last_mismatch {
            status.push_str(" · ");
            status.push_str(t.scroll_too_fast);
        }

        div()
            .id("captr-scroll-hud")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .gap(px(8.0))
            .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
            .overflow_hidden()
            .bg(rgba(theme.bg))
            .border_1()
            .border_color(rgba(theme.hairline))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded_full()
                            .bg(rgba(0xEF4444FF)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgba(theme.ink_primary))
                            .whitespace_nowrap()
                            .child(status),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(hud_icon_btn(
                        "scroll-pin",
                        "icons/pin.svg",
                        t.tip_pin,
                        theme,
                        cx.listener(|this, _, window, cx| this.pin_and_close(window, cx)),
                    ))
                    .child(hud_icon_btn(
                        "scroll-save",
                        "icons/download.svg",
                        t.tip_save,
                        theme,
                        cx.listener(|this, _, window, cx| this.save_and_close(window, cx)),
                    ))
                    .child(hud_icon_btn(
                        "scroll-cancel",
                        "icons/x.svg",
                        t.sc_exit,
                        theme,
                        cx.listener(|this, _, window, cx| this.cancel_and_close(window, cx)),
                    ))
                    .child(
                        div()
                            .id("scroll-copy")
                            .h(px(metrics::CAPSULE_BTN_SIZE))
                            .px(px(10.0))
                            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                            .bg(rgba(theme.cta_bg))
                            .hover(move |s| s.bg(rgba(theme.cta_hover_bg)))
                            .active(move |s| s.bg(rgba(theme.cta_press_bg)))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_xs()
                            .text_color(rgba(theme.cta_ink))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.copy_and_close(window, cx);
                            }))
                            .child(t.tb_copy),
                    ),
            )
    }
}

fn hud_icon_btn(
    id: &'static str,
    icon_path: &'static str,
    tip: &'static str,
    theme: SurfaceTheme,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .cursor_pointer()
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(on_click)
        .child(
            svg()
                .path(icon_path)
                .size(px(14.0))
                .text_color(rgba(theme.ink_primary)),
        )
}

/// Computes a HUD position strictly outside `sel_rect` on `display_bounds`.
#[must_use]
pub fn compute_scroll_hud_bounds(
    display_bounds: LogicalRect,
    sel_rect: LogicalRect,
) -> LogicalRect {
    let x = (display_bounds.x + sel_rect.x + (sel_rect.width - HUD_WIDTH) * 0.5).clamp(
        display_bounds.x + 8.0,
        display_bounds.max_x() - HUD_WIDTH - 8.0,
    );
    let below_y = display_bounds.y + sel_rect.max_y() + 10.0;
    let y = if below_y + HUD_HEIGHT + 8.0 <= display_bounds.max_y() {
        below_y
    } else {
        (display_bounds.y + sel_rect.y - HUD_HEIGHT - 10.0).max(display_bounds.y + 8.0)
    };
    LogicalRect::new(x, y, HUD_WIDTH, HUD_HEIGHT)
}

/// Spawns the floating borderless Scroll Capture HUD window.
#[allow(clippy::too_many_arguments)]
pub fn spawn_scroll_hud(
    first_frame: RgbaImageData,
    display_id: u32,
    phys_rect: PhysicalRect,
    scale_factor: f64,
    global_origin: LogicalPoint,
    hud_bounds: LogicalRect,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let scale = scale_factor.max(1.0);
    cancel_active_scroll_capture(cx);
    let guide_bounds = LogicalRect::new(
        global_origin.x - 2.0,
        global_origin.y - 2.0,
        f64::from(phys_rect.width) / scale + 4.0,
        f64::from(phys_rect.height) / scale + 4.0,
    );
    let guide_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(guide_bounds.x as f32), px(guide_bounds.y as f32)),
            size(
                px(guide_bounds.width as f32),
                px(guide_bounds.height as f32),
            ),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };
    let mut guide_raw: Option<RawWindowHandle> = None;
    let guide_window: Option<AnyWindowHandle> = cx
        .open_window(guide_options, |window, cx| {
            if let Ok(handle) = HasWindowHandle::window_handle(window) {
                guide_raw = Some(handle.as_raw());
            }
            cx.new(|_| ScrollGuideView)
        })
        .ok()
        .map(Into::into);
    // Configure native NSWindow OUTSIDE `cx.open_window` so synchronous AppKit
    // resize/display callbacks never collide with GPUI's `App` RefCell borrow.
    if let Some(raw) = guide_raw {
        let _ = services.overlay.configure_window(
            raw,
            OverlayWindowMode::ScrollGuide {
                bounds: guide_bounds,
            },
        );
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(hud_bounds.x as f32), px(hud_bounds.y as f32)),
            size(px(hud_bounds.width as f32), px(hud_bounds.height as f32)),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: true,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        ..Default::default()
    };

    let overlay_ext = Arc::clone(&services.overlay);
    let mut hud_raw: Option<RawWindowHandle> = None;
    if let Ok(hud_handle) = cx.open_window(options, |window, cx| {
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            hud_raw = Some(handle.as_raw());
        }
        cx.new(|cx| {
            ScrollHudView::new(
                first_frame,
                display_id,
                phys_rect,
                scale_factor,
                global_origin,
                services,
                pin_registry,
                settings,
                lang,
                guide_window,
                window,
                cx,
            )
        })
    }) {
        register_active_scroll_hud(hud_handle.into());
    }
    if let Some(raw) = hud_raw {
        let _ = overlay_ext.configure_window(
            raw,
            OverlayWindowMode::SmartPin {
                bounds: Some(hud_bounds),
                opacity: 1.0,
                make_key: true,
            },
        );
    }
}
