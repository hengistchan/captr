//! Captr desktop application entry point.
//!
//! 100% platform-agnostic GPUI orchestration:
//! - Boots the native menu-bar shell via [`captr_platform::init_platform_shell`]
//!   using an event-driven channel (0% idle CPU, sub-millisecond trigger latency).
//! - Acquires an atomic re-entrancy guard before snapshotting displays & windows
//!   in parallel on a background thread (including off-main-thread RGBA→BGRA
//!   conversion for GPUI `RenderImage`).
//! - Spawns one borderless per-display overlay window per active monitor.

use std::sync::Arc;
use std::time::{Duration, Instant};

use captr_platform::{
    OverlayWindowMode, PermissionStatus, PlatformServices, ShellEvent, default_services,
    init_platform_shell,
};
use gpui_kit::{
    App, AppContext, Bounds, DisplayId, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, point, px, size,
};
use raw_window_handle::HasWindowHandle;
use tracing_subscriber::EnvFilter;

use captr_app::i18n::resolve_language;
use captr_app::overlay::CaptureOverlayView;
use captr_app::overlay::canvas::build_render_image;
use captr_app::overlay::registry::OverlayWindowRegistry;
use captr_app::pin::registry::PinWindowRegistry;
use captr_app::settings::{PreferencesWindowRegistry, SharedSettings, apply_theme_preference};

fn main() {
    init_tracing();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            bootstrap_app(cx);
        });
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn bootstrap_app(cx: &mut App) {
    let services = match default_services() {
        Ok(services) => services,
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize platform services");
            return;
        }
    };

    let settings = SharedSettings::load_default();
    apply_theme_preference(settings.get().theme, None, cx);

    let (tx, rx) = async_channel::unbounded::<ShellEvent>();
    let active_overlays = OverlayWindowRegistry::default();
    let active_pins = PinWindowRegistry::default();
    let prefs_window = PreferencesWindowRegistry::default();
    let initial_hotkey = settings.get().capture_hotkey;
    let initial_lang = resolve_language(settings.get().language);

    cx.spawn(async move |cx| {
        // Wait one brief tick after `applicationDidFinishLaunching` so macOS
        // finishes status-bar layout before inserting `NSStatusItem`, preventing
        // first-click menu anchor drift next to dynamic status-bar widgets.
        cx.background_executor()
            .timer(Duration::from_millis(120))
            .await;

        let shell_handle = cx.update(|_| {
            init_platform_shell(initial_hotkey, initial_lang, move |event| {
                let _ = tx.try_send(event);
            })
        });
        let _keep_shell = match shell_handle {
            Ok(handle) => handle,
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize native menu-bar shell");
                return;
            }
        };

        tracing::info!(
            hotkey = initial_hotkey.display_label(),
            "Captr menu-bar shell ready (event-driven)"
        );

        while let Ok(event) = rx.recv().await {
            match event {
                ShellEvent::Capture => {
                    let services = services.clone();
                    let registry = active_overlays.clone();
                    let pins = active_pins.clone();
                    let settings = settings.clone();
                    cx.update(|cx| start_capture_session(services, registry, pins, settings, cx));
                }
                ShellEvent::CancelCapture => {
                    let services = services.clone();
                    let registry = active_overlays.clone();
                    cx.update(|cx| registry.handle_escape(services.overlay.as_ref(), cx));
                }
                ShellEvent::UnlockClickThroughPins => {
                    let services = services.clone();
                    let pins = active_pins.clone();
                    cx.update(|cx| pins.unlock_all_click_through(services.overlay.as_ref(), cx));
                }
                ShellEvent::OpenPreferences => {
                    let services = services.clone();
                    let settings = settings.clone();
                    let prefs = prefs_window.clone();
                    cx.update(|cx| prefs.open_or_focus(settings, services, cx));
                }
                ShellEvent::Quit => {
                    tracing::info!("tray Quit clicked, shutting down Captr");
                    cx.update(|cx| cx.quit());
                    break;
                }
            }
        }
    })
    .detach();
}

fn start_capture_session(
    services: PlatformServices,
    registry: OverlayWindowRegistry,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    cx: &mut App,
) {
    // Prevent overlapping ScreenCaptureKit snapshots on rapid double-presses.
    let Some(in_flight_guard) = registry.try_begin_snapshot() else {
        tracing::debug!("capture snapshot already in flight; ignoring duplicate trigger");
        return;
    };

    // Dismiss any existing capture overlay before taking a fresh snapshot.
    registry.close_all(services.overlay.as_ref(), cx);

    if services.permissions.screen_recording_status() != PermissionStatus::Granted {
        tracing::warn!("Screen Recording permission not granted; requesting access");
        let _ = services.permissions.request_screen_recording();
        drop(in_flight_guard);
        return;
    }

    // Snapshot frames, convert RGBA->BGRA RenderImages, and snapshot desktop
    // windows on a background thread BEFORE opening any overlay window.
    cx.spawn(async move |cx| {
        let _guard = in_flight_guard;
        let bg_services = services.clone();

        let snapshot_result = cx
            .background_executor()
            .spawn(async move {
                let started = Instant::now();
                // Snapshot desktop windows concurrently with ScreenCaptureKit display
                // capture, then build per-display BGRA RenderImages in parallel.
                let (frames, windows) = std::thread::scope(|scope| {
                    let win_handle = scope.spawn(|| bg_services.windows.snapshot_windows());
                    let frames_res = bg_services.capturer.capture_all_displays();
                    let win_res = win_handle.join().map_err(|_| {
                        captr_platform::PlatformError::Backend(
                            "window snapshot thread panicked".to_string(),
                        )
                    })?;
                    Ok::<_, captr_platform::PlatformError>((frames_res?, win_res?))
                })?;
                let capture_ms = started.elapsed().as_millis();

                let bgra_started = Instant::now();
                let prepared: Vec<_> = std::thread::scope(|scope| {
                    let handles: Vec<_> = frames
                        .into_iter()
                        .map(|frame| {
                            scope.spawn(move || {
                                let render_image = build_render_image(&frame.rgba, frame.size);
                                (frame, render_image)
                            })
                        })
                        .collect();
                    handles.into_iter().filter_map(|h| h.join().ok()).collect()
                });
                let bgra_ms = bgra_started.elapsed().as_millis();

                tracing::info!(
                    displays = prepared.len(),
                    capture_ms,
                    bgra_ms,
                    total_ms = started.elapsed().as_millis(),
                    "prepared multi-display snapshot"
                );
                Ok::<_, captr_platform::PlatformError>((prepared, windows))
            })
            .await;

        let (prepared_frames, windows) = match snapshot_result {
            Ok(data) => data,
            Err(err) => {
                tracing::error!(error = %err, "failed to snapshot displays before overlay");
                return;
            }
        };

        let window_snapshot = Arc::new(windows);

        // Open all per-display GPUI windows first while `App` is borrowed, then
        // apply native `NSWindow` frame/level configuration OUTSIDE `cx.update`
        // so synchronous AppKit `windowDidResize:` / `windowDidMove:` callbacks
        // never collide with GPUI's `App` RefCell borrow.
        let mut pending_native_configs = Vec::with_capacity(prepared_frames.len());
        cx.update(|cx| {
            for (frame, render_image) in prepared_frames {
                let display_id = frame.display.id;
                let display_bounds = frame.display.bounds;
                let make_key = frame.display.is_primary;

                // Configure GPUI cleanly up front for macOS per-display overlays:
                // - `display_id` + display-local origin `(0, 0)` (gpui-pre-macos adds screen_frame.origin)
                // - `show: false, focus: false` so the window never flashes with initial Titled/PopUp defaults
                // - `inactive_frame_interval: None` so secondary/tertiary monitors stay 120fps (not 30fps)
                // - `Transparent` background so no opaque white/black frame flashes on open or teardown
                let bounds = Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(
                        px(display_bounds.width as f32),
                        px(display_bounds.height as f32),
                    ),
                );
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    display_id: Some(DisplayId::new(u64::from(display_id))),
                    titlebar: None,
                    focus: false,
                    show: false,
                    kind: WindowKind::PopUp,
                    is_movable: false,
                    is_resizable: false,
                    is_minimizable: false,
                    inactive_frame_interval: None,
                    low_power_frame_interval: None,
                    thermal_frame_interval: None,
                    window_background: WindowBackgroundAppearance::Transparent,
                    use_display_p3: false,
                    ..WindowOptions::default()
                };

                let reg = registry.clone();
                let pins = pin_registry.clone();
                let cfg = settings.clone();
                let snap = Arc::clone(&window_snapshot);
                let svc = services.clone();
                let mut raw_handle = None;
                let mut weak_view = None;

                match cx.open_window(options, |window, cx| {
                    if let Ok(handle) = HasWindowHandle::window_handle(window) {
                        raw_handle = Some(handle.as_raw());
                    }
                    let view = cx.new(|cx| {
                        CaptureOverlayView::new(
                            frame,
                            render_image,
                            snap,
                            svc,
                            reg,
                            pins,
                            cfg,
                            window,
                            cx,
                        )
                    });
                    weak_view = Some(view.downgrade());
                    view
                }) {
                    Ok(handle) => {
                        registry.register_with_view(
                            display_id,
                            handle.into(),
                            weak_view,
                            raw_handle,
                        );
                        if let Some(raw) = raw_handle {
                            pending_native_configs.push((raw, display_bounds, make_key));
                        }
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to open per-display overlay window");
                    }
                }
            }
        });

        for (raw_handle, display_bounds, make_key) in pending_native_configs {
            if let Err(err) = services.overlay.configure_window(
                raw_handle,
                OverlayWindowMode::CaptureOverlay {
                    display_bounds,
                    make_key,
                },
            ) {
                tracing::error!(error = %err, "failed to configure native overlay window");
            }
        }

        if registry.is_open()
            && let Err(err) = services.overlay.set_capture_escape_enabled(true)
        {
            tracing::warn!(error = %err, "failed to enable system-wide Esc capture cancel");
        }
    })
    .detach();
}
