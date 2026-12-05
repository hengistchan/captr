//! Structured error types for `captr-platform`.

use thiserror::Error;

/// Errors returned by OS platform backends.
#[derive(Debug, Error)]
pub enum PlatformError {
    /// Required OS permission (e.g. Screen Recording) has not been granted.
    #[error("missing required OS permission: {0}")]
    PermissionDenied(&'static str),

    /// An operation required execution on the OS main/UI thread.
    #[error("operation must be called on the main thread")]
    NotMainThread,

    /// The supplied window handle does not match the current platform.
    #[error("unsupported or invalid raw window handle")]
    InvalidWindowHandle,

    /// Failed to register or manage a global hotkey.
    #[error("global hotkey error: {0}")]
    Hotkey(String),

    /// Failed to initialize or update the system tray / menu-bar icon.
    #[error("system tray error: {0}")]
    Tray(String),

    /// Feature is not yet implemented on this platform or stage.
    #[error("unimplemented platform capability: {0}")]
    Unimplemented(&'static str),

    /// Generic OS backend failure.
    #[error("platform backend error: {0}")]
    Backend(String),
}
