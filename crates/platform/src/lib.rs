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
    ActiveRecording, CapturedFrame, ClipboardProvider, GlobalHotkeyManager, HotkeySpec,
    InputActivityEvent, InputActivityMonitor, InputMonitorGuard, LaunchAtLoginProvider, OcrBlock,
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

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]` and writes
/// the result to `dst_path`.
pub fn trim_recording(
    src_path: &std::path::Path,
    dst_path: &std::path::Path,
    format: captr_core::recording::RecordingFormat,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::trim_recording(src_path, dst_path, format, start_ms, end_ms)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (src_path, dst_path, format, start_ms, end_ms);
        Err(PlatformError::Unimplemented("recording trimming"))
    }
}

/// Information about a newer published GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUpdateInfo {
    /// Release tag name (e.g. `"v0.0.5"`).
    pub tag_name: String,
    /// Human-readable release page URL.
    pub html_url: String,
}

/// Queries GitHub's latest release endpoint for `repo` (e.g. `"hengistchan/captr"`)
/// and returns `Ok(Some(info))` when a strictly newer version than
/// `current_version` is available, or `Ok(None)` when already up to date.
///
/// Must be called off the UI thread.
pub fn check_for_update(
    repo: &str,
    current_version: &str,
) -> Result<Option<ReleaseUpdateInfo>, PlatformError> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let output = std::process::Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--max-time",
            "8",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: Captr",
            &url,
        ])
        .output()
        .map_err(|e| PlatformError::Backend(format!("update check failed to run curl: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PlatformError::Backend(format!(
            "update check HTTP error: {}",
            stderr.trim()
        )));
    }

    let body = String::from_utf8_lossy(&output.stdout);
    let Some(tag_name) = extract_json_string_field(&body, "tag_name") else {
        return Err(PlatformError::Backend(
            "update check response missing tag_name".into(),
        ));
    };
    let html_url = extract_json_string_field(&body, "html_url")
        .unwrap_or_else(|| format!("https://github.com/{repo}/releases/tag/{tag_name}"));

    if captr_core::update::is_newer_version(current_version, &tag_name) {
        Ok(Some(ReleaseUpdateInfo { tag_name, html_url }))
    } else {
        Ok(None)
    }
}

fn extract_json_string_field(json: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let start = json.find(&needle)? + needle.len();
    let rest = &json[start..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    let after_quote = after_colon.strip_prefix('"')?;
    let mut out = String::new();
    let mut escaped = false;
    for ch in after_quote.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

/// Opens an HTTP(S) URL in the user's default browser.
pub fn open_url_in_browser(url: &str) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("failed to open URL: {e}")))?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = url;
        Err(PlatformError::Unimplemented("open URL in browser"))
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
