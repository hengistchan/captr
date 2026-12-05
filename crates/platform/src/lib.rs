//! Cross-platform OS trait abstractions and native backends for Captr.
//!
//! This crate owns all operating-system integrations behind platform-agnostic
//! traits. It intentionally has **zero** dependency on GPUI or `gpui-kit`.
//!
//! - macOS 15+ implementation lives under [`macos`] (`#[cfg(target_os = "macos")]`).
//! - Future Windows and Linux backends can implement the exact same traits under
//!   `src/windows/` and `src/linux/` without modifying `captr-core` or `captr-app`.

pub mod error;
pub mod traits;

#[cfg(target_os = "macos")]
pub mod macos;

pub use error::PlatformError;
pub use traits::{
    CapturedFrame, ClipboardProvider, GlobalHotkeyManager, HotkeySpec, OcrBlock, OcrEngine,
    OverlayWindowMode, PermissionChecker, PermissionStatus, ScreenCapturer, TrayAction,
    TrayManager, UiElementDetector, WindowDetector, WindowOverlayExt,
};
