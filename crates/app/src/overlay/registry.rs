//! Active overlay window registry and capture re-entrancy guard.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui_kit::{AnyWindowHandle, App};

/// Shared handle registry for all per-display overlay windows in an active
/// capture session, plus an atomic re-entrancy guard preventing overlapping
/// ScreenCaptureKit snapshots on rapid double-presses.
#[derive(Clone, Default)]
pub struct OverlayWindowRegistry {
    handles: Arc<Mutex<Vec<AnyWindowHandle>>>,
    snapshot_in_flight: Arc<AtomicBool>,
}

/// RAII guard that resets `snapshot_in_flight` even if capture fails or unwinds.
pub struct CaptureInFlightGuard {
    flag: Arc<AtomicBool>,
}

impl Drop for CaptureInFlightGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

impl OverlayWindowRegistry {
    /// Attempts to acquire the capture-in-flight lock. Returns `None` if a
    /// capture snapshot is already running.
    #[must_use]
    pub fn try_begin_snapshot(&self) -> Option<CaptureInFlightGuard> {
        self.snapshot_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| CaptureInFlightGuard {
                flag: Arc::clone(&self.snapshot_in_flight),
            })
    }

    /// Registers an opened overlay window handle.
    pub fn register(&self, handle: AnyWindowHandle) {
        if let Ok(mut list) = self.handles.lock() {
            list.push(handle);
        }
    }

    /// Closes every overlay window belonging to this capture session.
    pub fn close_all(&self, cx: &mut App) {
        let handles: Vec<AnyWindowHandle> = match self.handles.lock() {
            Ok(mut list) => std::mem::take(&mut *list),
            Err(_) => return,
        };
        for handle in handles {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
    }
}
