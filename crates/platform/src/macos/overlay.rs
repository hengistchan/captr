//! Native `NSWindow` overlay and Smart Pin configuration via `raw-window-handle`.

use captr_core::coords::{LogicalRect, appkit_rect_to_top_left, top_left_rect_to_appkit};
use captr_core::settings::{Hotkey, ResolvedLanguage};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSApplication, NSColor, NSFloatingWindowLevel, NSPanel, NSScreen, NSScreenSaverWindowLevel,
    NSStatusWindowLevel, NSView, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

/// Title assigned to the click-through presentation overlay window so
/// `ScreenCaptureKit` includes click highlights & keystrokes in recordings.
pub(crate) const RECORDING_EFFECTS_WINDOW_TITLE: &str = "CaptrRecordingEffects";
use raw_window_handle::RawWindowHandle;

use crate::error::PlatformError;
use crate::traits::{OverlayWindowMode, WindowOverlayExt};

/// macOS [`WindowOverlayExt`] implementation operating on GPUI's underlying `NSWindow`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacWindowOverlayExt;

/// Wrapper allowing a retained `NSWindow` to be moved into a
/// `DispatchQueue::main().exec_async(...)` closure without losing its retain count.
struct MainThreadWindow(Retained<NSWindow>);

// SAFETY: `MainThreadWindow` is only ever constructed on the macOS main thread
// (verified by `MainThreadMarker`) and is exclusively moved into
// `dispatch2::DispatchQueue::main().exec_async`, which always executes and drops
// the closure on the macOS main thread.
unsafe impl Send for MainThreadWindow {}

/// Defers an AppKit window-ordering call (`orderOut:`, `makeKeyAndOrderFront:`,
/// `orderFrontRegardless`) to the next main RunLoop turn so it never runs while
/// GPUI holds a mutable `RefCell<App>` borrow (e.g. inside `on_input` or
/// `AsyncApp::update`), preventing synchronous `CAMetalLayer displayLayer:`
/// re-entrancy (`RefCell already borrowed`).
fn defer_window_op(
    window: Retained<NSWindow>,
    op: impl FnOnce(&NSWindow, MainThreadMarker) + Send + 'static,
) {
    let wrapped = MainThreadWindow(window);
    dispatch2::DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let wrapped = wrapped;
        op(&wrapped.0, mtm);
    });
}

impl WindowOverlayExt for MacWindowOverlayExt {
    fn configure_window(
        &self,
        handle: RawWindowHandle,
        mode: OverlayWindowMode,
    ) -> Result<(), PlatformError> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };

        // SAFETY: `RawWindowHandle::AppKit.ns_view` is a valid non-null `NSView`
        // pointer for the live GPUI window, and we verified execution on the main thread.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        let window = ns_view.window().ok_or(PlatformError::InvalidWindowHandle)?;

        let clear = NSColor::clearColor();
        let desired_mask = match mode {
            OverlayWindowMode::CaptureOverlay { .. }
            | OverlayWindowMode::ScrollGuide { .. }
            | OverlayWindowMode::RecordingEffects { .. } => {
                // Preserve `NonactivatingPanel` on GPUI's `NSPanel` so interacting with
                // the capture overlay never activates Captr or steals Space/app focus
                // from underlying apps on other monitors.
                NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel
            }
            OverlayWindowMode::SmartPin { .. } => {
                // Include `Resizable` so users can drag any edge or corner of a
                // borderless Smart Pin to resize it smoothly while keeping aspect ratio.
                // Omit `NonactivatingPanel` so macOS delivers trackpad `Magnify`
                // (two-finger pinch) events to the focused Smart Pin.
                NSWindowStyleMask::Borderless | NSWindowStyleMask::Resizable
            }
        };
        if window.styleMask() != desired_mask {
            window.setStyleMask(desired_mask);
        }
        if let Some(panel) = window.downcast_ref::<NSPanel>() {
            // Allow borderless `NonactivatingPanel` overlays and Smart Pins to
            // become key immediately on `makeKeyAndOrderFront` or click so
            // keyboard shortcuts (`Esc`, `Cmd+C`, `Cmd+Z`, etc.) are never dropped.
            panel.setBecomesKeyOnlyIfNeeded(false);
        }
        window.setOpaque(false);
        window.setBackgroundColor(Some(&clear));

        match mode {
            OverlayWindowMode::CaptureOverlay {
                display_bounds,
                make_key,
            } => {
                window.setHasShadow(false);
                window.setHidesOnDeactivate(false);
                // Disable AppKit UtilityWindow fade/pop animations so opening
                // and closing multi-monitor overlays never flashes other screens.
                window.setAnimationBehavior(NSWindowAnimationBehavior::None);
                // Restore full opacity in case this window was previously hidden
                // in the reusable overlay window pool.
                window.setAlphaValue(1.0);
                // Set level BEFORE `setFrame_display` so AppKit does not constrain
                // the top edge below the system menu bar (preventing double menu bars).
                window.setLevel(NSScreenSaverWindowLevel);
                window.setCollectionBehavior(
                    NSWindowCollectionBehavior::CanJoinAllSpaces
                        | NSWindowCollectionBehavior::FullScreenAuxiliary
                        | NSWindowCollectionBehavior::Stationary
                        | NSWindowCollectionBehavior::IgnoresCycle,
                );
                window.setIgnoresMouseEvents(false);

                // Snap the NSWindow frame to 100% of the physical display bounds
                // (covering menu bar & notch) in AppKit bottom-left coordinates.
                // Pass `display = false` so AppKit does not force an extra
                // synchronous redraw before `orderFront`.
                let screens = NSScreen::screens(mtm);
                if let Some(primary) = screens.firstObject() {
                    let primary_height = primary.frame().size.height;
                    let appkit_rect = top_left_rect_to_appkit(display_bounds, primary_height);
                    let ns_frame = NSRect::new(
                        NSPoint::new(appkit_rect.x, appkit_rect.y),
                        NSSize::new(appkit_rect.width, appkit_rect.height),
                    );
                    window.setFrame_display(ns_frame, false);
                }

                // Changing styleMask to Borderless resigns first responder on macOS;
                // restore GPUI's NSView as first responder so Esc / Cmd+C / Cmd+Z work.
                window.makeFirstResponder(Some(ns_view));
                defer_window_op(window, move |win, _| {
                    if win.alphaValue() > 0.0 {
                        if make_key {
                            win.makeKeyAndOrderFront(None);
                        } else {
                            win.orderFrontRegardless();
                        }
                    }
                });
            }
            OverlayWindowMode::SmartPin {
                bounds,
                opacity,
                make_key,
            } => {
                window.setOpaque(false);
                window.setBackgroundColor(Some(&NSColor::clearColor()));
                window.setHasShadow(true);
                window.setHidesOnDeactivate(false);
                window.setAnimationBehavior(NSWindowAnimationBehavior::None);
                window.setLevel(NSFloatingWindowLevel);
                window.setCollectionBehavior(
                    NSWindowCollectionBehavior::CanJoinAllSpaces
                        | NSWindowCollectionBehavior::FullScreenAuxiliary,
                );
                window.setMinSize(NSSize::new(48.0, 48.0));
                window.setAlphaValue(opacity.clamp(0.2, 1.0));
                window.setIgnoresMouseEvents(false);

                if let Some(target_bounds) = bounds {
                    if target_bounds.width > 1.0 && target_bounds.height > 1.0 {
                        window.setContentAspectRatio(NSSize::new(
                            target_bounds.width,
                            target_bounds.height,
                        ));
                    }
                    let screens = NSScreen::screens(mtm);
                    if let Some(primary) = screens.firstObject() {
                        let primary_height = primary.frame().size.height;
                        let appkit_rect = top_left_rect_to_appkit(target_bounds, primary_height);
                        let ns_frame = NSRect::new(
                            NSPoint::new(appkit_rect.x, appkit_rect.y),
                            NSSize::new(appkit_rect.width, appkit_rect.height),
                        );
                        window.setFrame_display(ns_frame, false);
                    }
                }
                window.invalidateShadow();

                window.makeFirstResponder(Some(ns_view));
                defer_window_op(window, move |win, mtm| {
                    if win.alphaValue() > 0.0 {
                        if make_key {
                            NSApplication::sharedApplication(mtm).activate();
                            win.makeKeyAndOrderFront(None);
                        } else {
                            win.orderFrontRegardless();
                        }
                    }
                });
            }
            OverlayWindowMode::ScrollGuide { bounds }
            | OverlayWindowMode::RecordingEffects { bounds } => {
                if matches!(mode, OverlayWindowMode::RecordingEffects { .. }) {
                    let title = NSString::from_str(RECORDING_EFFECTS_WINDOW_TITLE);
                    window.setTitle(&title);
                }
                window.setHasShadow(false);
                window.setHidesOnDeactivate(false);
                window.setAnimationBehavior(NSWindowAnimationBehavior::None);
                window.setLevel(NSFloatingWindowLevel);
                window.setCollectionBehavior(
                    NSWindowCollectionBehavior::CanJoinAllSpaces
                        | NSWindowCollectionBehavior::FullScreenAuxiliary,
                );
                window.setAlphaValue(1.0);
                window.setIgnoresMouseEvents(true);
                let screens = NSScreen::screens(mtm);
                if let Some(primary) = screens.firstObject() {
                    let primary_height = primary.frame().size.height;
                    let appkit_rect = top_left_rect_to_appkit(bounds, primary_height);
                    let ns_frame = NSRect::new(
                        NSPoint::new(appkit_rect.x, appkit_rect.y),
                        NSSize::new(appkit_rect.width, appkit_rect.height),
                    );
                    window.setFrame_display(ns_frame, false);
                }
                defer_window_op(window, |win, _| {
                    if win.alphaValue() > 0.0 {
                        win.orderFrontRegardless();
                    }
                });
            }
        }

        Ok(())
    }

    fn resize_pin_window(
        &self,
        handle: RawWindowHandle,
        bounds: LogicalRect,
    ) -> Result<(), PlatformError> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };
        // SAFETY: `ns_view` is a valid live `NSView` on the main thread.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        let Some(window) = ns_view.window() else {
            return Ok(());
        };
        let screens = NSScreen::screens(mtm);
        if let Some(primary) = screens.firstObject() {
            let primary_height = primary.frame().size.height;
            let appkit_rect = top_left_rect_to_appkit(bounds, primary_height);
            let ns_frame = NSRect::new(
                NSPoint::new(appkit_rect.x, appkit_rect.y),
                NSSize::new(appkit_rect.width, appkit_rect.height),
            );
            // Temporarily disable native shadow during live zoom so WindowServer
            // does not re-rasterize the transparent-window shadow on every tick.
            if window.hasShadow() {
                window.setHasShadow(false);
            }
            let t0 = std::time::Instant::now();
            window.setFrame_display(ns_frame, false);
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            if elapsed_ms >= 8.0 {
                tracing::warn!(
                    target: "captr::pin",
                    elapsed_ms,
                    w = bounds.width,
                    h = bounds.height,
                    "slow NSWindow setFrame_display during pin zoom"
                );
            } else {
                tracing::debug!(
                    target: "captr::pin",
                    elapsed_ms,
                    w = bounds.width,
                    h = bounds.height,
                    "pin setFrame_display"
                );
            }
        }
        Ok(())
    }

    fn restore_pin_shadow(&self, handle: RawWindowHandle) -> Result<(), PlatformError> {
        let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };
        // SAFETY: `ns_view` is a valid live `NSView` on the main thread.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        if let Some(window) = ns_view.window() {
            window.setHasShadow(true);
            window.invalidateShadow();
        }
        Ok(())
    }

    fn window_bounds(&self, handle: RawWindowHandle) -> Result<Option<LogicalRect>, PlatformError> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };
        // SAFETY: `ns_view` is a valid live `NSView` on the main thread.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        let Some(window) = ns_view.window() else {
            return Ok(None);
        };
        let screens = NSScreen::screens(mtm);
        let Some(primary) = screens.firstObject() else {
            return Ok(None);
        };
        let primary_height = primary.frame().size.height;
        let frame = window.frame();
        let appkit_rect = LogicalRect::new(
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        );
        Ok(Some(appkit_rect_to_top_left(appkit_rect, primary_height)))
    }

    fn dismiss_window(&self, handle: RawWindowHandle) -> Result<(), PlatformError> {
        let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };
        // SAFETY: `ns_view` is a valid live `NSView` on the main thread before GPUI removes it.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        if let Some(window) = ns_view.window() {
            // Hide instantaneously with zero animation and pass-through clicks
            // without calling `orderOut:` ahead of GPUI's `remove_window()`,
            // preventing late `windowDidResignKey:` callbacks from logging
            // "window not found" after GPUI removes the `WindowId`.
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.setIgnoresMouseEvents(true);
            window.setAlphaValue(0.0);
        }
        Ok(())
    }

    fn hide_window(&self, handle: RawWindowHandle) -> Result<(), PlatformError> {
        let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };
        // SAFETY: `ns_view` is a valid live `NSView` on the main thread; this
        // pooled window stays alive in GPUI so `orderOut:` is completely safe
        // and removes the window from WindowServer compositing (0% idle cost).
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        if let Some(window) = ns_view.window() {
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.setIgnoresMouseEvents(true);
            window.setAlphaValue(0.0);
            defer_window_op(window, |win, _| {
                if win.alphaValue() == 0.0 {
                    win.orderOut(None);
                }
            });
        }
        Ok(())
    }

    fn set_capture_escape_enabled(&self, enabled: bool) -> Result<(), PlatformError> {
        crate::macos::set_capture_escape_hotkey_enabled(enabled)
    }

    fn set_text_input_mode(
        &self,
        handle: RawWindowHandle,
        enabled: bool,
    ) -> Result<(), PlatformError> {
        let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };
        // SAFETY: `ns_view` is a valid live `NSView` on the main thread.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        let Some(window) = ns_view.window() else {
            return Ok(());
        };

        // Defer AppKit styleMask / level / firstResponder mutations off the
        // current GPUI `App` borrow so synchronous delegate callbacks never
        // re-enter GPUI with `RefCell already borrowed`.
        if enabled {
            defer_window_op(window, |win, mtm| {
                if win.alphaValue() <= 0.0 {
                    return;
                }
                // Temporarily drop `NonactivatingPanel` and activate Captr so macOS
                // routes input-source switches (Caps Lock / Ctrl+Space / Globe) to
                // this overlay's `NSTextInputContext`. Lower the level to just above
                // the menu bar / status bar (`NSStatusWindowLevel + 1`) so the system
                // IME candidate bar and input-source HUD render above the overlay.
                let desired_mask = NSWindowStyleMask::Borderless;
                if win.styleMask() != desired_mask {
                    win.setStyleMask(desired_mask);
                }
                win.setLevel(NSStatusWindowLevel + 1);
                if let Some(content) = win.contentView() {
                    win.makeFirstResponder(Some(&content));
                }
                let app = NSApplication::sharedApplication(mtm);
                app.activate();
                win.makeKeyAndOrderFront(None);
            });
        } else {
            defer_window_op(window, |win, _| {
                let desired_mask =
                    NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
                if win.styleMask() != desired_mask {
                    win.setStyleMask(desired_mask);
                }
                if let Some(panel) = win.downcast_ref::<NSPanel>() {
                    panel.setBecomesKeyOnlyIfNeeded(false);
                }
                win.setLevel(NSScreenSaverWindowLevel);
                if win.isVisible() && win.alphaValue() > 0.0 {
                    if let Some(content) = win.contentView() {
                        win.makeFirstResponder(Some(&content));
                    }
                    win.makeKeyAndOrderFront(None);
                }
            });
        }

        Ok(())
    }

    fn set_capture_hotkey(&self, hotkey: Hotkey) -> Result<(), PlatformError> {
        crate::macos::set_capture_hotkey(hotkey)
    }

    fn set_record_hotkey(&self, hotkey: Hotkey) -> Result<(), PlatformError> {
        crate::macos::set_record_hotkey(hotkey)
    }

    fn set_hotkeys_suspended(&self, suspended: bool) -> Result<(), PlatformError> {
        crate::macos::set_hotkeys_suspended(suspended)
    }

    fn set_shell_language(&self, lang: ResolvedLanguage) -> Result<(), PlatformError> {
        crate::macos::set_shell_language(lang)
    }

    fn window_safe_area_top(&self, handle: RawWindowHandle) -> f64 {
        if MainThreadMarker::new().is_none() {
            return 0.0;
        }
        let RawWindowHandle::AppKit(appkit) = handle else {
            return 0.0;
        };
        // SAFETY: `ns_view` is a live AppKit `NSView` queried on the main thread.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        ns_view
            .window()
            .and_then(|win| win.screen())
            .map_or(0.0, |screen| screen.safeAreaInsets().top.max(0.0))
    }
}
