//! Native `NSWindow` overlay and Smart Pin configuration via `raw-window-handle`.

use captr_core::coords::top_left_rect_to_appkit;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSColor, NSFloatingWindowLevel, NSScreen, NSScreenSaverWindowLevel, NSView,
    NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::RawWindowHandle;

use crate::error::PlatformError;
use crate::traits::{OverlayWindowMode, WindowOverlayExt};

/// macOS [`WindowOverlayExt`] implementation operating on GPUI's underlying `NSWindow`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacWindowOverlayExt;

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
        // Preserve `NonactivatingPanel` on GPUI's `NSPanel` so interacting with
        // the capture overlay never activates Captr or steals Space/app focus
        // from underlying apps on other monitors (eliminating cross-monitor
        // focus-change flashes on dismiss).
        window.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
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
                let screens = NSScreen::screens(mtm);
                if let Some(primary) = screens.firstObject() {
                    let primary_height = primary.frame().size.height;
                    let appkit_rect = top_left_rect_to_appkit(display_bounds, primary_height);
                    let ns_frame = NSRect::new(
                        NSPoint::new(appkit_rect.x, appkit_rect.y),
                        NSSize::new(appkit_rect.width, appkit_rect.height),
                    );
                    window.setFrame_display(ns_frame, true);
                }

                // Changing styleMask to Borderless resigns first responder on macOS;
                // restore GPUI's NSView as first responder so Esc / Cmd+C / Cmd+Z work.
                window.makeFirstResponder(Some(ns_view));
                if make_key {
                    window.makeKeyAndOrderFront(None);
                } else {
                    window.orderFrontRegardless();
                }
            }
            OverlayWindowMode::SmartPin { click_through } => {
                window.setHasShadow(true);
                window.setLevel(NSFloatingWindowLevel);
                window.setCollectionBehavior(
                    NSWindowCollectionBehavior::CanJoinAllSpaces
                        | NSWindowCollectionBehavior::FullScreenAuxiliary,
                );
                window.setIgnoresMouseEvents(click_through);
            }
        }

        Ok(())
    }

    fn dismiss_window(&self, handle: RawWindowHandle) -> Result<(), PlatformError> {
        let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };
        // SAFETY: `ns_view` is a valid live `NSView` on the main thread before GPUI removes it.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        if let Some(window) = ns_view.window() {
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.orderOut(None);
        }
        Ok(())
    }
}
