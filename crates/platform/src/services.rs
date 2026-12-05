//! Dependency-injected platform service bundle and event-driven OS shell handle.
//!
//! `captr-app` interacts with the host OS exclusively through [`PlatformServices`]
//! and [`ShellEvent`], keeping UI code 100% free of `#[cfg(target_os = ...)]`
//! imports and concrete OS backend types.

use std::sync::Arc;

use crate::error::PlatformError;
use crate::traits::{
    ClipboardProvider, OcrEngine, PermissionChecker, ScreenCapturer, UiElementDetector,
    WindowDetector, WindowOverlayExt,
};

/// High-level events pushed immediately by native OS hotkey and tray callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    /// Global capture shortcut or tray "Capture" item triggered.
    Capture,
    /// System-wide `Esc` pressed while a capture overlay session is active.
    CancelCapture,
    /// Tray item triggered to disable click-through on all floating Smart Pins.
    UnlockClickThroughPins,
    /// Tray "Preferences" item clicked.
    OpenPreferences,
    /// Tray "Quit" item clicked.
    Quit,
}

/// Opaque RAII guard that keeps the native tray icon and global hotkeys alive
/// for the lifetime of the application.
pub struct PlatformShellHandle {
    #[cfg(target_os = "macos")]
    _macos_shell: crate::macos::MacShellGuard,
}

/// Dependency-injected bundle of cross-platform OS capability trait objects.
#[derive(Clone)]
pub struct PlatformServices {
    /// Captures frozen display frames at native physical resolution.
    pub capturer: Arc<dyn ScreenCapturer>,
    /// Snapshots Z-ordered desktop windows into memory.
    pub windows: Arc<dyn WindowDetector>,
    /// Optional UI-element detector (gracefully degrades when unauthorized).
    pub ui_elements: Arc<dyn UiElementDetector>,
    /// Offline OCR engine (e.g. Apple Vision on macOS).
    pub ocr: Arc<dyn OcrEngine>,
    /// System clipboard image & text writer.
    pub clipboard: Arc<dyn ClipboardProvider>,
    /// Native overlay & Smart Pin window configurator.
    pub overlay: Arc<dyn WindowOverlayExt>,
    /// Progressive OS privacy permission checker.
    pub permissions: Arc<dyn PermissionChecker>,
}

/// Constructs the default [`PlatformServices`] implementation for the current OS.
pub fn default_services() -> Result<PlatformServices, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        Ok(PlatformServices {
            capturer: Arc::new(crate::macos::MacScreenCapturer),
            windows: Arc::new(crate::macos::MacWindowDetector),
            ui_elements: Arc::new(crate::macos::MacUiElementDetector),
            ocr: Arc::new(crate::macos::MacVisionOcrEngine),
            clipboard: Arc::new(crate::macos::MacClipboardProvider),
            overlay: Arc::new(crate::macos::MacWindowOverlayExt),
            permissions: Arc::new(crate::macos::MacPermissionChecker),
        })
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unimplemented(
            "platform backend not yet implemented for this OS",
        ))
    }
}

/// Initializes the menu-bar-only app policy, system tray, and event-driven
/// global hotkey listener, pushing [`ShellEvent`]s immediately to `on_event`.
pub fn init_platform_shell(
    on_event: impl Fn(ShellEvent) + Send + Sync + 'static,
) -> Result<PlatformShellHandle, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let _macos_shell = crate::macos::init_macos_shell(Arc::new(on_event))?;
        Ok(PlatformShellHandle { _macos_shell })
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = on_event;
        Err(PlatformError::Unimplemented(
            "platform shell not yet implemented for this OS",
        ))
    }
}
