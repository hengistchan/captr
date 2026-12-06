//! Cross-platform OS trait abstractions and native backends for Captr.
//!
//! This crate owns all operating-system integrations behind platform-agnostic
//! traits and the [`PlatformServices`] dependency-injection container. It
//! intentionally has **zero** dependency on GPUI or `gpui-kit`.
//!
//! - macOS 15+ implementation lives under [`macos`] (`#[cfg(target_os = "macos")]`).
//! - Future Windows and Linux backends can implement the exact same traits under
//!   `src/windows/` and `src/linux/` without modifying `captr-core` or `captr-app`.

pub mod error;
pub mod export;
pub mod services;
pub mod traits;

#[cfg(target_os = "macos")]
pub mod macos;

pub use error::PlatformError;
pub use export::{encode_rgba_to_png, save_rgba_as_png};
pub use services::{
    PlatformServices, PlatformShellHandle, ShellEvent, default_services, init_platform_shell,
    system_locale,
};
pub use traits::{
    CapturedFrame, ClipboardProvider, GlobalHotkeyManager, HotkeySpec, OcrBlock, OcrEngine,
    OverlayWindowMode, PermissionChecker, PermissionStatus, RegionFrameStream, ScreenCapturer,
    TextRasterizer, TrayAction, TrayManager, UiElementDetector, WindowDetector, WindowOverlayExt,
};

/// Returns `true` when the user enabled the system "Reduce motion" preference.
///
/// Must be cheap enough to call while building animations. Returns `false` on
/// platforms without a backend and when called off the main thread.
#[must_use]
pub fn prefers_reduced_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::prefers_reduced_motion()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Returns `true` if registering the initial global capture hotkey failed at startup.
#[must_use]
pub fn startup_hotkey_failed() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::startup_hotkey_failed()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}
