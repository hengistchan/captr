//! Active overlay window registry, per-display reusable window pool,
//! multi-monitor active-display coordination, and capture re-entrancy guard.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use captr_core::coords::{DisplayInfo, LogicalRect, PhysicalSize};
use captr_core::window::WindowSnapshot;
use captr_platform::WindowOverlayExt;
use gpui_kit::{AnyWindowHandle, App, RenderImage, WeakEntity};
use raw_window_handle::RawWindowHandle;

use super::{CaptureOverlayView, OverlayMode};

#[derive(Clone)]
pub struct RegisteredOverlay {
    display_id: u32,
    bounds: LogicalRect,
    window: AnyWindowHandle,
    view: Option<WeakEntity<CaptureOverlayView>>,
    raw: Option<RawWindowHandle>,
    active: bool,
}

impl RegisteredOverlay {
    /// Returns the native `RawWindowHandle` if present so callers can dismiss
    /// it on the main thread **before** GPUI removes the window.
    #[must_use]
    pub const fn raw_handle(&self) -> Option<RawWindowHandle> {
        self.raw
    }
}

/// Idle timeout after which hidden pooled overlay windows are destroyed via
/// `window.remove_window()` so macOS reclaims their `CAMetalLayer` swapchain
/// and GPUI `SpriteAtlas` (~64–128 MB) while Captr sits idle in the menu bar.
pub const OVERLAY_POOL_IDLE_TTL: Duration = Duration::from_secs(20);

/// Shared coordinator for all per-display overlay windows in an active capture
/// session, backed by a reusable window pool with debounced idle eviction.
///
/// Responsibilities:
/// - Reuses per-display `NSWindow` + Metal swapchain across rapid consecutive
///   captures so triggering capture avoids the 30–70ms cold window-creation cost.
/// - Hides all active native windows in one tight atomic pass (`orderOut:`) and
///   releases all 4K/5K GPU textures & pixel buffers immediately on close.
/// - Evicts hidden pooled windows after [`OVERLAY_POOL_IDLE_TTL`] (20s) of
///   inactivity so their `CAMetalLayer` swapchain & `SpriteAtlas` are returned
///   to macOS.
/// - Tracks which single display currently owns the hovered cursor
///   (`active_display_id`) and locked selection (`locked_display_id`).
/// - Guards against overlapping ScreenCaptureKit snapshots via an atomic RAII lock.
#[derive(Clone, Default)]
pub struct OverlayWindowRegistry {
    handles: Arc<Mutex<Vec<RegisteredOverlay>>>,
    snapshot_in_flight: Arc<AtomicBool>,
    active_display_id: Arc<AtomicU32>,
    locked_display_id: Arc<AtomicU32>,
    /// Monotonic generation counter used to debounce idle pool eviction timers.
    eviction_gen: Arc<AtomicU64>,
    /// Optional platform overlay helper used to dismiss native handles after
    /// idle eviction runs outside `cx.update`.
    overlay_ext: Arc<Mutex<Option<Arc<dyn WindowOverlayExt>>>>,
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
    /// Stores the platform [`WindowOverlayExt`] so debounced idle eviction can
    /// cleanly dismiss native window handles outside GPUI's `App` borrow.
    pub fn set_overlay_ext(&self, ext: Arc<dyn WindowOverlayExt>) {
        if let Ok(mut slot) = self.overlay_ext.lock() {
            *slot = Some(ext);
        }
    }

    /// Cancels any pending idle pool eviction timer.
    fn cancel_idle_eviction(&self) {
        self.eviction_gen.fetch_add(1, Ordering::AcqRel);
    }

    /// Schedules a debounced idle eviction that destroys all inactive pooled
    /// overlay windows if no new capture starts within `delay`.
    fn schedule_idle_eviction(&self, delay: Duration, cx: &mut App) {
        let my_gen = self.eviction_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let registry = self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(delay).await;

            if registry.eviction_gen.load(Ordering::Acquire) != my_gen
                || registry.is_open()
                || registry.snapshot_in_flight.load(Ordering::Acquire)
            {
                return;
            }

            let stale = {
                if registry.eviction_gen.load(Ordering::Acquire) != my_gen
                    || registry.is_open()
                    || registry.snapshot_in_flight.load(Ordering::Acquire)
                {
                    return;
                }
                registry.take_inactive()
            };

            if stale.is_empty() {
                return;
            }
            let evicted_count = stale.len();

            // Dismiss native windows BEFORE `window.remove_window()` so the
            // `NSView*` raw handle is guaranteed live and outside `cx.update`.
            let ext = registry.overlay_ext.lock().ok().and_then(|g| g.clone());
            if let Some(ext) = ext {
                for entry in &stale {
                    if let Some(raw) = entry.raw_handle() {
                        let _ = ext.dismiss_window(raw);
                    }
                }
            }

            cx.update(|cx| {
                registry.remove_inactive(stale, cx);
            });

            tracing::info!(
                evicted = evicted_count,
                idle_secs = delay.as_secs(),
                "evicted idle pooled overlay windows to reclaim Metal swapchain & SpriteAtlas"
            );
        })
        .detach();
    }

    /// Attempts to acquire the capture-in-flight lock. Returns `None` if a
    /// capture snapshot is already running.
    #[must_use]
    pub fn try_begin_snapshot(&self) -> Option<CaptureInFlightGuard> {
        self.snapshot_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| {
                self.cancel_idle_eviction();
                CaptureInFlightGuard {
                    flag: Arc::clone(&self.snapshot_in_flight),
                }
            })
    }

    /// Registers an opened overlay window handle for `display_id` (used by tests).
    pub fn register(&self, display_id: u32, window: AnyWindowHandle, raw: Option<RawWindowHandle>) {
        self.register_with_view(
            display_id,
            LogicalRect::new(0.0, 0.0, 0.0, 0.0),
            window,
            None,
            raw,
        );
    }

    /// Registers an opened overlay window handle along with its view entity and
    /// logical display bounds for pooled reuse across capture sessions.
    pub fn register_with_view(
        &self,
        display_id: u32,
        bounds: LogicalRect,
        window: AnyWindowHandle,
        view: Option<WeakEntity<CaptureOverlayView>>,
        raw: Option<RawWindowHandle>,
    ) {
        self.cancel_idle_eviction();
        self.register_entry(display_id, bounds, window, view, raw, true);
    }

    /// Registers a silently prewarmed hidden overlay window into the reusable
    /// pool (`active = false`) so the very first capture hits the warm path.
    pub fn register_prewarmed(
        &self,
        display_id: u32,
        bounds: LogicalRect,
        window: AnyWindowHandle,
        view: Option<WeakEntity<CaptureOverlayView>>,
        raw: Option<RawWindowHandle>,
    ) {
        self.register_entry(display_id, bounds, window, view, raw, false);
    }

    /// Returns `true` if a window for `display_id` is already registered
    /// (active or pooled).
    #[must_use]
    pub fn has_window_for_display(&self, display_id: u32) -> bool {
        self.handles
            .lock()
            .is_ok_and(|list| list.iter().any(|e| e.display_id == display_id))
    }

    fn register_entry(
        &self,
        display_id: u32,
        bounds: LogicalRect,
        window: AnyWindowHandle,
        view: Option<WeakEntity<CaptureOverlayView>>,
        raw: Option<RawWindowHandle>,
        active: bool,
    ) {
        if let Ok(mut list) = self.handles.lock() {
            list.push(RegisteredOverlay {
                display_id,
                bounds,
                window,
                view,
                raw,
                active,
            });
        }
    }

    /// Attempts to reuse an existing pooled overlay window for `display` whose
    /// logical dimensions still match, resetting its view with the fresh frame.
    ///
    /// Returns the window's [`RawWindowHandle`] on a pool hit so the caller can
    /// immediately configure and `orderFront` it without recreating Metal/NSWindow.
    #[allow(clippy::too_many_arguments)]
    pub fn try_reuse_window(
        &self,
        display: DisplayInfo,
        frame_size: PhysicalSize,
        render_image: &Arc<RenderImage>,
        display_backdrop: Option<&Arc<RenderImage>>,
        window_snapshot: &Arc<WindowSnapshot>,
        mode: OverlayMode,
        cx: &mut App,
    ) -> Option<RawWindowHandle> {
        let candidate = {
            let mut list = self.handles.lock().ok()?;
            let entry = list.iter_mut().find(|e| {
                !e.active
                    && e.display_id == display.id
                    && e.raw.is_some()
                    && (e.bounds.width - display.bounds.width).abs() < 0.5
                    && (e.bounds.height - display.bounds.height).abs() < 0.5
            })?;
            let view = entry.view.as_ref()?.upgrade()?;
            let raw = entry.raw?;
            entry.bounds = display.bounds;
            entry.active = true;
            (entry.window, view, raw)
        };

        let (window_handle, view, raw) = candidate;
        let reset_ok = window_handle
            .update(cx, |_, window, cx| {
                view.update(cx, |overlay, cx| {
                    overlay.reset_for_capture(
                        display,
                        frame_size,
                        Arc::clone(render_image),
                        display_backdrop.cloned(),
                        Arc::clone(window_snapshot),
                        mode,
                        window,
                        cx,
                    );
                });
            })
            .is_ok();

        if reset_ok {
            self.cancel_idle_eviction();
            Some(raw)
        } else {
            // Stale handle (window was externally closed); remove from pool.
            if let Ok(mut list) = self.handles.lock() {
                list.retain(|e| e.window != window_handle);
            }
            None
        }
    }

    /// Extracts all inactive pooled overlay entries from the registry without
    /// removing their GPUI windows yet.
    ///
    /// Callers MUST invoke `WindowOverlayExt::dismiss_window` on each entry's
    /// [`RegisteredOverlay::raw_handle`] **before** calling [`Self::remove_inactive`]
    /// so the `NSView*` pointer is guaranteed live and outside `cx.update`.
    #[must_use]
    pub fn take_inactive(&self) -> Vec<RegisteredOverlay> {
        match self.handles.lock() {
            Ok(mut list) => {
                let mut removed = Vec::new();
                let mut idx = 0;
                while idx < list.len() {
                    if !list[idx].active {
                        removed.push(list.swap_remove(idx));
                    } else {
                        idx += 1;
                    }
                }
                removed
            }
            Err(_) => Vec::new(),
        }
    }

    /// Releases session resources and removes the GPUI windows for previously
    /// extracted inactive entries (see [`Self::take_inactive`]).
    pub fn remove_inactive(&self, stale: Vec<RegisteredOverlay>, cx: &mut App) {
        for entry in stale {
            let _ = entry.window.update(cx, |_, window, cx| {
                if let Some(view) = entry.view.and_then(|w| w.upgrade()) {
                    view.update(cx, |overlay, cx| {
                        overlay.clear_session_resources(window, cx);
                    });
                }
                window.remove_window();
            });
        }
    }

    /// Returns `true` if any capture overlay window is currently active.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.handles
            .lock()
            .is_ok_and(|list| list.iter().any(|e| e.active))
    }

    /// Handles a system-wide `Esc` event while a capture session is active.
    ///
    /// First lets the active/locked overlay view exit any sub-mode (OCR or
    /// annotation tool); if no sub-mode was active, closes all overlays.
    pub fn handle_escape(&self, overlay_ext: &dyn WindowOverlayExt, cx: &mut App) {
        let views: Vec<WeakEntity<CaptureOverlayView>> = match self.handles.lock() {
            Ok(list) => list
                .iter()
                .filter(|e| e.active)
                .filter_map(|e| e.view.clone())
                .collect(),
            Err(_) => Vec::new(),
        };

        for weak in views {
            if let Some(view) = weak.upgrade() {
                let consumed = view.update(cx, |overlay, cx| overlay.handle_escape_submode(cx));
                if consumed {
                    return;
                }
            }
        }

        self.close_all(overlay_ext, cx);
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
                .filter(|entry| entry.active && entry.display_id != display_id)
                .map(|entry| entry.window)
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

    /// Closes every active overlay window belonging to this capture session.
    ///
    /// Native windows with a valid `RawWindowHandle` and live view are hidden
    /// instantaneously (`orderOut:` with `AnimationBehavior::None`), stripped
    /// of their large GPU textures/pixel buffers, and parked in the reusable
    /// window pool for sub-3ms reuse on the next capture. Offscreen/test windows
    /// without a native handle are removed cleanly.
    pub fn close_all(&self, overlay_ext: &dyn WindowOverlayExt, cx: &mut App) {
        self.active_display_id.store(0, Ordering::Release);
        self.locked_display_id.store(0, Ordering::Release);

        let mut to_hide = Vec::new();
        let mut to_remove = Vec::new();

        if let Ok(mut list) = self.handles.lock() {
            let mut idx = 0;
            while idx < list.len() {
                if !list[idx].active {
                    idx += 1;
                    continue;
                }
                let can_pool = list[idx].raw.is_some()
                    && list[idx]
                        .view
                        .as_ref()
                        .is_some_and(|w| w.upgrade().is_some());
                if can_pool {
                    list[idx].active = false;
                    to_hide.push(list[idx].clone());
                    idx += 1;
                } else {
                    to_remove.push(list.swap_remove(idx));
                }
            }
        }

        if to_hide.is_empty() && to_remove.is_empty() {
            return;
        }

        let _ = overlay_ext.set_capture_escape_enabled(false);

        // Pass 1: hide all native windows in one tight atomic loop so every
        // monitor clears on the same VSync frame with zero flash.
        for entry in &to_hide {
            if let Some(raw) = entry.raw {
                let _ = overlay_ext.hide_window(raw);
            }
        }
        for entry in &to_remove {
            if let Some(raw) = entry.raw {
                let _ = overlay_ext.dismiss_window(raw);
            }
        }

        let had_pooled = !to_hide.is_empty();

        // Pass 2: release large 4K/5K GPU textures and pixel buffers on pooled
        // windows, and remove non-pooled windows.
        for entry in to_hide {
            if let Some(view) = entry.view.and_then(|w| w.upgrade()) {
                let _ = entry.window.update(cx, |_, window, cx| {
                    view.update(cx, |overlay, cx| {
                        overlay.clear_session_resources(window, cx);
                    });
                });
            }
        }
        for entry in to_remove {
            let _ = entry.window.update(cx, |_, window, cx| {
                if let Some(view) = entry.view.and_then(|w| w.upgrade()) {
                    view.update(cx, |overlay, cx| {
                        overlay.clear_session_resources(window, cx);
                    });
                }
                window.remove_window();
            });
        }

        // Start (or reset) the 60s idle eviction timer so pooled windows stay
        // hot for back-to-back captures but return their Metal swapchain &
        // SpriteAtlas to macOS when Captr sits idle in the menu bar.
        if had_pooled {
            self.schedule_idle_eviction(OVERLAY_POOL_IDLE_TTL, cx);
        }
    }

    fn refresh_display(&self, display_id: u32, cx: &mut App) {
        let target = match self.handles.lock() {
            Ok(list) => list
                .iter()
                .find(|entry| entry.active && entry.display_id == display_id)
                .map(|entry| entry.window),
            Err(_) => None,
        };
        if let Some(handle) = target {
            let _ = handle.update(cx, |_, window, _| window.refresh());
        }
    }
}
