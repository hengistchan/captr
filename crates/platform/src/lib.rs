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
    ActiveRecording, CapturedFrame, ClipboardProvider, GlobalHotkeyManager, HotkeySpec, OcrBlock,
    OcrEngine, OverlayWindowMode, PermissionChecker, PermissionStatus, PreviewFrame,
    RecordingRequest, RegionFrameStream, ScreenCapturer, ScreenRecorder, TextRasterizer,
    TrayAction, TrayManager, UiElementDetector, WindowDetector, WindowOverlayExt,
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

/// Streams up to `max_frames` decoded preview frames from a recorded `.mp4` or
/// `.gif` file via `on_frame` so Frame 0 displays immediately (< 100ms).
pub fn load_recording_preview_stream(
    path: &std::path::Path,
    max_width: u32,
    max_frames: usize,
    on_frame: impl FnMut(PreviewFrame) -> bool,
) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::load_recording_preview_stream(path, max_width, max_frames, on_frame)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max_width, max_frames, on_frame);
        Err(PlatformError::Unimplemented("recording preview decoding"))
    }
}

/// Decodes up to `max_frames` preview frames from a recorded `.mp4` or `.gif`
/// file so the post-recording preview window can play it smoothly.
pub fn load_recording_preview_frames(
    path: &std::path::Path,
    max_width: u32,
    max_frames: usize,
) -> Result<Vec<PreviewFrame>, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::load_recording_preview_frames(path, max_width, max_frames)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max_width, max_frames);
        Err(PlatformError::Unimplemented("recording preview decoding"))
    }
}

/// Opens a recorded file in the OS default viewer (e.g. QuickTime / Preview on macOS).
pub fn open_file_in_default_app(path: &std::path::Path) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("failed to open file: {e}")))?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err(PlatformError::Unimplemented("open file in default app"))
    }
}
