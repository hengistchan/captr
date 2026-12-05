//! Native `NSWindow` overlay and Smart Pin configuration via `raw-window-handle`.

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSColor, NSFloatingWindowLevel, NSScreenSaverWindowLevel, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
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
        let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

        let RawWindowHandle::AppKit(appkit) = handle else {
            return Err(PlatformError::InvalidWindowHandle);
        };

        // SAFETY: `RawWindowHandle::AppKit.ns_view` is a valid non-null `NSView`
        // pointer for the live GPUI window, and we verified execution on the main thread.
        let ns_view = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
        let window = ns_view.window().ok_or(PlatformError::InvalidWindowHandle)?;

        let clear = NSColor::clearColor();
        window.setStyleMask(NSWindowStyleMask::Borderless);
        window.setOpaque(false);
        window.setBackgroundColor(Some(&clear));

        match mode {
            OverlayWindowMode::CaptureOverlay => {
                window.setHasShadow(false);
                window.setLevel(NSScreenSaverWindowLevel);
                window.setCollectionBehavior(
                    NSWindowCollectionBehavior::CanJoinAllSpaces
                        | NSWindowCollectionBehavior::FullScreenAuxiliary
                        | NSWindowCollectionBehavior::Stationary
                        | NSWindowCollectionBehavior::IgnoresCycle,
                );
                window.setIgnoresMouseEvents(false);
                window.makeKeyAndOrderFront(None);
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
}
