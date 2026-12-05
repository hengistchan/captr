//! Captr desktop application entry point.
//!
//! Boots Captr as a menu-bar-only GPUI application (no Dock icon on macOS),
//! listens for the global capture hotkey or tray menu actions, snapshots all
//! displays & desktop windows **before** showing any UI, and spawns one
//! borderless per-display overlay window per active monitor.

mod overlay;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{App, AppContext, Bounds, WindowBounds, WindowKind, WindowOptions, point, px, size};
use tracing_subscriber::EnvFilter;

#[cfg(target_os = "macos")]
use captr_platform::{
    GlobalHotkeyManager, OverlayWindowMode, PermissionChecker, PermissionStatus, ScreenCapturer,
    TrayAction, TrayManager, WindowDetector, WindowOverlayExt,
    macos::{
        MacGlobalHotkeyManager, MacPermissionChecker, MacScreenCapturer, MacTrayManager,
        MacWindowDetector, MacWindowOverlayExt, configure_menu_bar_only_app,
    },
};
#[cfg(target_os = "macos")]
use raw_window_handle::HasWindowHandle;

#[cfg(target_os = "macos")]
use crate::overlay::{CaptureOverlayView, OverlayWindowRegistry};

fn main() {
    init_tracing();

    gpui_kit::application().run(|cx: &mut App| {
        gpui_kit::init(cx);
        bootstrap_platform_shell(cx);
    });
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

#[cfg(target_os = "macos")]
fn bootstrap_platform_shell(cx: &mut App) {
    if let Err(err) = configure_menu_bar_only_app() {
        tracing::error!(error = %err, "failed to configure macOS menu-bar-only mode");
    }

    let tray = match MacTrayManager::new() {
        Ok(tray) => tray,
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize macOS tray icon");
            return;
        }
    };

    let mut hotkeys = match MacGlobalHotkeyManager::new() {
        Ok(hotkeys) => hotkeys,
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize global hotkey manager");
            return;
        }
    };

    if let Err(err) = hotkeys.register_capture_hotkey() {
        tracing::warn!(error = %err, "could not register default capture hotkey");
    }

    tracing::info!("Captr menu-bar shell ready (Cmd+Shift+X to capture)");

    let active_overlays = OverlayWindowRegistry::default();

    cx.spawn(async move |cx| {
        let _keep_hotkeys = hotkeys;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;

            let mut trigger_capture = _keep_hotkeys.poll_capture_triggered();

            if let Some(action) = tray.poll_action() {
                match action {
                    TrayAction::Capture => trigger_capture = true,
                    TrayAction::OpenPreferences => {
                        tracing::info!(
                            "tray Preferences clicked (Stage 5 will open gpui-component settings)"
                        );
                    }
                    TrayAction::Quit => {
                        tracing::info!("tray Quit clicked, shutting down Captr");
                        cx.update(|cx| cx.quit());
                        break;
                    }
                }
            }

            if trigger_capture {
                let registry = active_overlays.clone();
                cx.update(|cx| start_capture_session(registry, cx));
            }
        }
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn start_capture_session(registry: OverlayWindowRegistry, cx: &mut App) {
    // Dismiss any existing capture overlay before taking a fresh snapshot.
    registry.close_all(cx);

    if MacPermissionChecker.screen_recording_status() != PermissionStatus::Granted {
        tracing::warn!("Screen Recording permission not granted; requesting access");
        let _ = MacPermissionChecker.request_screen_recording();
        return;
    }

    // Snapshot frames and desktop windows on a background thread BEFORE opening
    // any overlay window so Captr never pollutes the captured screen or window list.
    cx.spawn(async move |cx| {
        let snapshot_result = cx
            .background_executor()
            .spawn(async move {
                let frames = MacScreenCapturer.capture_all_displays()?;
                let windows = MacWindowDetector.snapshot_windows()?;
                Ok::<_, captr_platform::PlatformError>((frames, windows))
            })
            .await;

        let (frames, windows) = match snapshot_result {
            Ok(data) => data,
            Err(err) => {
                tracing::error!(error = %err, "failed to snapshot displays before overlay");
                return;
            }
        };

        let window_snapshot = Arc::new(windows);

        cx.update(|cx| {
            for frame in frames {
                let bounds = Bounds::new(
                    point(
                        px(frame.display.bounds.x as f32),
                        px(frame.display.bounds.y as f32),
                    ),
                    size(
                        px(frame.display.bounds.width as f32),
                        px(frame.display.bounds.height as f32),
                    ),
                );
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: None,
                    focus: frame.display.is_primary,
                    show: true,
                    kind: WindowKind::PopUp,
                    is_movable: false,
                    ..WindowOptions::default()
                };

                let reg = registry.clone();
                let snap = Arc::clone(&window_snapshot);
                match cx.open_window(options, |window, cx| {
                    if let Ok(handle) = HasWindowHandle::window_handle(window)
                        && let Err(err) = MacWindowOverlayExt
                            .configure_window(handle.as_raw(), OverlayWindowMode::CaptureOverlay)
                    {
                        tracing::error!(error = %err, "failed to configure NSWindow overlay mode");
                    }
                    cx.new(|cx| CaptureOverlayView::new(frame, snap, reg, window, cx))
                }) {
                    Ok(handle) => registry.register(handle.into()),
                    Err(err) => {
                        tracing::error!(error = %err, "failed to open per-display overlay window");
                    }
                }
            }
        });
    })
    .detach();
}

#[cfg(not(target_os = "macos"))]
fn bootstrap_platform_shell(_cx: &mut App) {
    tracing::warn!("Captr Stage 2 capture overlay is currently implemented for macOS only");
}
