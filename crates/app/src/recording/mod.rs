//! Floating borderless Screen Recording HUD and region guide frame.
//!
//! Spawns a lightweight red-accent region guide border + floating control
//! capsule (live timer, format/audio indicators, Stop & Save, Cancel) while
//! recording via `captr_platform::ScreenRecorder` (hardware MP4 or GIF).
//! Both windows belong to Captr's PID and are automatically excluded from
//! `SCStream` output.

pub mod preview;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalRect};
use captr_core::recording::{RecordingOptions, format_recording_duration};
use captr_core::settings::ResolvedLanguage;
use captr_platform::{ActiveRecording, OverlayWindowMode, PlatformServices, RecordingRequest};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Context, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, point, px, rgba, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use self::preview::open_recording_preview;
use crate::i18n::strings;
use crate::settings::SharedSettings;
use crate::tokens::{SurfaceTheme, metrics};

const HUD_WIDTH: f64 = 356.0;
const HUD_HEIGHT: f64 = 42.0;

struct RecordingGuideView;

impl Render for RecordingGuideView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .border_2()
            .border_color(rgba(0xEF4444FF))
            .rounded(px(2.0))
    }
}

/// Floating borderless Screen Recording control HUD.
pub struct RecordingHudView {
    active_recording: Arc<Mutex<Option<Box<dyn ActiveRecording>>>>,
    options: RecordingOptions,
    services: PlatformServices,
    settings: SharedSettings,
    started_at: Instant,
    elapsed_secs: u64,
    finalizing: bool,
    error_message: Option<String>,
    lang: ResolvedLanguage,
    surface_theme: SurfaceTheme,
    focus_handle: FocusHandle,
    guide_window: Option<AnyWindowHandle>,
    active: Arc<AtomicBool>,
}

impl Drop for RecordingHudView {
    fn drop(&mut self) {
        self.active.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.active_recording.lock()
            && let Some(rec) = guard.take()
        {
            rec.cancel();
        }
    }
}

impl RecordingHudView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        display_id: u32,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        options: RecordingOptions,
        output_path: PathBuf,
        services: PlatformServices,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        guide_window: Option<AnyWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let surface_theme = SurfaceTheme::resolve(settings.get().theme);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let active_recording = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicBool::new(true));

        let view = Self {
            active_recording: Arc::clone(&active_recording),
            options,
            services: services.clone(),
            settings,
            started_at: Instant::now(),
            elapsed_secs: 0,
            finalizing: false,
            error_message: None,
            lang,
            surface_theme,
            focus_handle,
            guide_window,
            active: Arc::clone(&active),
        };

        // Start native recording off the main thread right after HUD + guide exist
        // so `excluding_windows` reliably excludes both Captr windows.
        let recorder = Arc::clone(&services.recorder);
        let rec_slot = Arc::clone(&active_recording);
        let active_bg = Arc::clone(&active);
        let request = RecordingRequest {
            display_id,
            phys_rect,
            scale_factor,
            options,
            output_path,
            exclude_pid: Some(std::process::id() as i32),
        };
        cx.spawn(async move |weak, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { recorder.start_recording(request) })
                .await;
            match started {
                Ok(handle) => {
                    if active_bg.load(Ordering::Relaxed) {
                        if let Ok(mut guard) = rec_slot.lock() {
                            *guard = Some(handle);
                        }
                    } else {
                        handle.cancel();
                    }
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to start screen recording");
                    let msg = err.to_string();
                    let _ = weak.update(cx, |hud, cx| {
                        hud.error_message = Some(msg);
                        cx.notify();
                    });
                }
            }
        })
        .detach();

        // 1-second UI duration ticker (0% wasted redraws between seconds).
        let active_timer = Arc::clone(&active);
        cx.spawn(async move |weak, cx| {
            while active_timer.load(Ordering::Relaxed) {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = weak
                    .update(cx, |hud, cx| {
                        if !hud.active.load(Ordering::Relaxed) || hud.finalizing {
                            return false;
                        }
                        hud.elapsed_secs = hud.started_at.elapsed().as_secs();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        view
    }

    fn close_guide_and_hud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active.store(false, Ordering::SeqCst);
        if let Some(guide) = self.guide_window.take() {
            let _ = guide.update(cx, |_, win, _| win.remove_window());
        }
        window.remove_window();
    }

    fn stop_and_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finalizing {
            return;
        }
        self.finalizing = true;
        self.active.store(false, Ordering::SeqCst);
        if let Some(guide) = self.guide_window.take() {
            let _ = guide.update(cx, |_, win, _| win.remove_window());
        }
        cx.notify();

        let rec_slot = Arc::clone(&self.active_recording);
        let hud_window = Window::window_handle(window);
        let format = self.options.format;
        let duration_secs = self.started_at.elapsed().as_secs().max(1);
        let services = self.services.clone();
        let settings = self.settings.clone();
        let lang = self.lang;
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let handle = rec_slot.lock().ok().and_then(|mut g| g.take());
                    match handle {
                        Some(rec) => rec.stop(),
                        None => Ok(PathBuf::new()),
                    }
                })
                .await;
            let _ = hud_window.update(cx, |_, win, _| win.remove_window());
            match result {
                Ok(path) if !path.as_os_str().is_empty() => {
                    tracing::info!(path = %path.display(), "screen recording finalized, opening preview");
                    open_recording_preview(path, format, duration_secs, services, settings, lang, cx);
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(error = %err, "failed to finalize screen recording");
                }
            }
        })
        .detach();
    }

    fn cancel_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rec_slot = Arc::clone(&self.active_recording);
        self.close_guide_and_hud(window, cx);
        cx.background_executor()
            .spawn(async move {
                if let Ok(mut guard) = rec_slot.lock()
                    && let Some(rec) = guard.take()
                {
                    rec.cancel();
                }
            })
            .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = event.keystroke.modifiers.platform;
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_and_close(window, cx),
            "enter" => self.stop_and_save(window, cx),
            "s" if cmd => self.stop_and_save(window, cx),
            _ => {}
        }
    }
}

impl Focusable for RecordingHudView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RecordingHudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = strings(self.lang);
        let theme = self.surface_theme;
        let audio = self.options.effective_audio();

        let status_label = if self.finalizing {
            t.rec_saving.to_string()
        } else if self.error_message.is_some() {
            "Error".to_string()
        } else {
            format!(
                "{} · {} · {}fps",
                format_recording_duration(self.elapsed_secs),
                self.options.format.label(),
                self.options.fps
            )
        };

        let mut left = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .w(px(8.0))
                    .h(px(8.0))
                    .rounded_full()
                    .bg(rgba(0xEF4444FF)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgba(theme.ink_primary))
                    .whitespace_nowrap()
                    .child(status_label),
            );

        if audio.capture_system_audio {
            left = left.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(rgba(theme.hover_bg))
                    .text_size(px(10.0))
                    .text_color(rgba(theme.ink_muted))
                    .child("SYS"),
            );
        }
        if audio.capture_microphone {
            left = left.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(rgba(theme.hover_bg))
                    .text_size(px(10.0))
                    .text_color(rgba(theme.ink_muted))
                    .child("MIC"),
            );
        }

        div()
            .id("captr-recording-hud")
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
            .child(left)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("rec-cancel")
                            .w(px(metrics::CAPSULE_BTN_SIZE))
                            .h(px(metrics::CAPSULE_BTN_SIZE))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                            .cursor_pointer()
                            .hover(move |s| s.bg(rgba(theme.hover_bg)))
                            .active(move |s| s.bg(rgba(theme.press_bg)))
                            .tooltip(move |window, cx| Tooltip::new(t.rec_cancel).build(window, cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_and_close(window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/x.svg")
                                    .size(px(14.0))
                                    .text_color(rgba(theme.ink_primary)),
                            ),
                    )
                    .child(
                        div()
                            .id("rec-stop")
                            .h(px(metrics::CAPSULE_BTN_SIZE))
                            .px(px(10.0))
                            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                            .bg(rgba(0xDC2626FF))
                            .hover(|s| s.bg(rgba(0xEF4444FF)))
                            .active(|s| s.bg(rgba(0xB91C1CFF)))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_xs()
                            .text_color(rgba(0xFFFFFFFF))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.stop_and_save(window, cx);
                            }))
                            .child(
                                div()
                                    .w(px(7.0))
                                    .h(px(7.0))
                                    .rounded(px(1.5))
                                    .bg(rgba(0xFFFFFFFF)),
                            )
                            .child(t.rec_stop),
                    ),
            )
    }
}

/// Computes the global top-left rectangle for the floating Recording HUD
/// positioned cleanly beneath (or above) the recorded selection.
#[must_use]
pub fn compute_recording_hud_bounds(
    display_bounds: LogicalRect,
    sel_rect: LogicalRect,
) -> LogicalRect {
    let local_x = (sel_rect.x + sel_rect.width * 0.5 - HUD_WIDTH * 0.5)
        .clamp(8.0, (display_bounds.width - HUD_WIDTH - 8.0).max(8.0));
    let below_y = sel_rect.max_y() + 10.0;
    let local_y = if below_y + HUD_HEIGHT + 8.0 <= display_bounds.height {
        below_y
    } else if sel_rect.y - HUD_HEIGHT - 10.0 >= 8.0 {
        sel_rect.y - HUD_HEIGHT - 10.0
    } else {
        (display_bounds.height - HUD_HEIGHT - 16.0).max(8.0)
    };
    LogicalRect::new(
        display_bounds.x + local_x,
        display_bounds.y + local_y,
        HUD_WIDTH,
        HUD_HEIGHT,
    )
}

/// Spawns the recording region guide border + floating Recording HUD and starts
/// hardware-accelerated MP4 or GIF recording.
#[allow(clippy::too_many_arguments)]
pub fn spawn_recording_hud(
    display_id: u32,
    phys_rect: PhysicalRect,
    scale_factor: f64,
    global_origin: LogicalPoint,
    hud_bounds: LogicalRect,
    options: RecordingOptions,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let scale = scale_factor.max(1.0);
    let guide_bounds = LogicalRect::new(
        global_origin.x - 2.0,
        global_origin.y - 2.0,
        f64::from(phys_rect.width) / scale + 4.0,
        f64::from(phys_rect.height) / scale + 4.0,
    );
    let guide_opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(0.0), px(0.0)),
            size(
                px(guide_bounds.width as f32),
                px(guide_bounds.height as f32),
            ),
        ))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..WindowOptions::default()
    };
    let overlay_ext = Arc::clone(&services.overlay);
    let mut guide_raw: Option<RawWindowHandle> = None;
    let guide_window: Option<AnyWindowHandle> = cx
        .open_window(guide_opts, |window, cx| {
            if let Ok(handle) = HasWindowHandle::window_handle(window) {
                guide_raw = Some(handle.as_raw());
            }
            cx.new(|_| RecordingGuideView)
        })
        .ok()
        .map(Into::into);
    if let Some(raw) = guide_raw {
        let _ = overlay_ext.configure_window(
            raw,
            OverlayWindowMode::ScrollGuide {
                bounds: guide_bounds,
            },
        );
    }

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let output_path = std::env::temp_dir().join(format!(
        "captr-recording-{ts}.{}",
        options.format.extension()
    ));

    let hud_opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(hud_bounds.width as f32), px(hud_bounds.height as f32)),
        ))),
        titlebar: None,
        focus: true,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..WindowOptions::default()
    };
    let mut hud_raw: Option<RawWindowHandle> = None;
    let _ = cx.open_window(hud_opts, |window, cx| {
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            hud_raw = Some(handle.as_raw());
        }
        cx.new(|cx| {
            RecordingHudView::new(
                display_id,
                phys_rect,
                scale_factor,
                options,
                output_path,
                services,
                settings,
                lang,
                guide_window,
                window,
                cx,
            )
        })
    });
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
