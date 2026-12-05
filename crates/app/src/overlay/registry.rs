//! Active overlay window registry, multi-monitor active-display coordination,
//! and capture re-entrancy guard.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use gpui_kit::{AnyWindowHandle, App};

/// Shared coordinator for all per-display overlay windows in an active capture
/// session.
///
/// Responsibilities:
/// - Tracks every opened overlay window so confirming or cancelling on any
///   monitor closes all monitors cleanly.
/// - Tracks which single display currently owns the hovered cursor (`active_display_id`)
///   so the circular pixel loupe and Smart Snap highlight NEVER appear on
///   multiple monitors simultaneously.
/// - Tracks which display owns a locked selection (`locked_display_id`) so
///   inactive monitors stay quietly dimmed.
/// - Guards against overlapping ScreenCaptureKit snapshots via an atomic RAII lock.
#[derive(Clone, Default)]
pub struct OverlayWindowRegistry {
    handles: Arc<Mutex<Vec<(u32, AnyWindowHandle)>>>,
    snapshot_in_flight: Arc<AtomicBool>,
    active_display_id: Arc<AtomicU32>,
    locked_display_id: Arc<AtomicU32>,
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

    /// Registers an opened overlay window handle for `display_id`.
    pub fn register(&self, display_id: u32, handle: AnyWindowHandle) {
        if let Ok(mut list) = self.handles.lock() {
            list.push((display_id, handle));
        }
    }

    /// Marks `display_id` as the single display currently under the cursor and
    /// refreshes the previously active display so its loupe/highlight clears
    /// immediately.
    pub fn set_active_display(&self, display_id: u32, cx: &mut App) {
        let prev = self.active_display_id.swap(display_id, Ordering::AcqRel);
        if prev != 0 && prev != display_id {
            self.refresh_display(prev, cx);
        }
    }

    /// Returns `true` if `display_id` is currently the active hovered display.
    #[must_use]
    pub fn is_active_display(&self, display_id: u32) -> bool {
        self.active_display_id.load(Ordering::Acquire) == display_id
    }

    /// Marks `display_id` as owning the locked selection and refreshes all other
    /// displays so they clear any residual hover state.
    pub fn set_locked_display(&self, display_id: u32, cx: &mut App) {
        self.locked_display_id.store(display_id, Ordering::Release);
        let other_handles: Vec<AnyWindowHandle> = match self.handles.lock() {
            Ok(list) => list
                .iter()
                .filter(|(id, _)| *id != display_id)
                .map(|(_, h)| *h)
                .collect(),
            Err(_) => return,
        };
        for handle in other_handles {
            let _ = handle.update(cx, |_, window, _| window.refresh());
        }
    }

    /// Clears the locked display ownership (e.g. when returning to hover mode).
    pub fn clear_locked_display(&self) {
        self.locked_display_id.store(0, Ordering::Release);
    }

    /// Returns the display ID that currently owns a locked selection, if any.
    #[must_use]
    pub fn locked_display(&self) -> Option<u32> {
        let id = self.locked_display_id.load(Ordering::Acquire);
        (id != 0).then_some(id)
    }

    /// Closes every overlay window belonging to this capture session and resets
    /// active/locked display state.
    pub fn close_all(&self, cx: &mut App) {
        self.active_display_id.store(0, Ordering::Release);
        self.locked_display_id.store(0, Ordering::Release);
        let handles: Vec<(u32, AnyWindowHandle)> = match self.handles.lock() {
            Ok(mut list) => std::mem::take(&mut *list),
            Err(_) => return,
        };
        for (_, handle) in handles {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
    }

    fn refresh_display(&self, display_id: u32, cx: &mut App) {
        let target = match self.handles.lock() {
            Ok(list) => list
                .iter()
                .find(|(id, _)| *id == display_id)
                .map(|(_, h)| *h),
            Err(_) => None,
        };
        if let Some(handle) = target {
            let _ = handle.update(cx, |_, window, _| window.refresh());
        }
    }
}
