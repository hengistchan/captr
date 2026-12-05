//! Registry of active floating Smart Pin windows.
//!
//! Ensures click-through Smart Pins (which receive zero mouse events on macOS)
//! can always be unlocked from the menu bar or global shortcuts.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use captr_platform::{OverlayWindowMode, WindowOverlayExt};
use gpui_kit::{AnyWindowHandle, App, WeakEntity};
use raw_window_handle::RawWindowHandle;

use super::SmartPinView;

#[derive(Clone)]
struct RegisteredPin {
    id: u64,
    window: AnyWindowHandle,
    view: WeakEntity<SmartPinView>,
    raw: Option<RawWindowHandle>,
}

/// Shared registry of all currently open Smart Pin windows.
#[derive(Clone, Default)]
pub struct PinWindowRegistry {
    next_id: Arc<AtomicU64>,
    entries: Arc<Mutex<Vec<RegisteredPin>>>,
}

impl PinWindowRegistry {
    /// Allocates a unique identifier for a new Smart Pin window.
    #[must_use]
    pub fn allocate_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Registers a live Smart Pin window and its view entity.
    pub fn register(
        &self,
        id: u64,
        window: AnyWindowHandle,
        view: WeakEntity<SmartPinView>,
        raw: Option<RawWindowHandle>,
    ) {
        if let Ok(mut list) = self.entries.lock() {
            list.push(RegisteredPin {
                id,
                window,
                view,
                raw,
            });
        }
    }

    /// Removes a Smart Pin entry when its window closes.
    pub fn unregister(&self, id: u64) {
        if let Ok(mut list) = self.entries.lock() {
            list.retain(|entry| entry.id != id);
        }
    }

    /// Returns the number of currently registered Smart Pin windows.
    #[must_use]
    pub fn count(&self) -> usize {
        self.entries.lock().map_or(0, |list| list.len())
    }

    /// Disables click-through on every active Smart Pin window so it can be
    /// dragged, zoomed, or closed again.
    pub fn unlock_all_click_through(&self, overlay_ext: &dyn WindowOverlayExt, cx: &mut App) {
        let entries: Vec<RegisteredPin> = match self.entries.lock() {
            Ok(list) => list.clone(),
            Err(_) => return,
        };

        let mut unlocked = 0usize;
        for entry in entries {
            let mut opacity = 1.0;
            let mut was_click_through = false;
            if let Some(view) = entry.view.upgrade() {
                view.update(cx, |pin, cx| {
                    opacity = pin.state().opacity();
                    if pin.state().is_click_through() {
                        was_click_through = true;
                        pin.set_click_through_state(false, cx);
                    }
                });
            }
            if was_click_through {
                unlocked += 1;
                if let Some(raw) = entry.raw {
                    let _ = overlay_ext.configure_window(
                        raw,
                        OverlayWindowMode::SmartPin {
                            bounds: None,
                            opacity,
                            click_through: false,
                            make_key: false,
                        },
                    );
                }
                let _ = entry.window.update(cx, |_, window, _| window.refresh());
            }
        }

        if unlocked > 0 {
            tracing::info!(
                unlocked,
                "disabled click-through on floating Smart Pin windows"
            );
        }
    }

    /// Closes a specific Smart Pin window cleanly without OS animation flash.
    pub fn close_pin(&self, id: u64, overlay_ext: &dyn WindowOverlayExt, cx: &mut App) {
        let removed = match self.entries.lock() {
            Ok(mut list) => list
                .iter()
                .position(|e| e.id == id)
                .map(|pos| list.remove(pos)),
            Err(_) => None,
        };

        if let Some(entry) = removed {
            if let Some(raw) = entry.raw {
                let _ = overlay_ext.dismiss_window(raw);
            }
            let _ = entry
                .window
                .update(cx, |_, window, _| window.remove_window());
        }
    }
}
