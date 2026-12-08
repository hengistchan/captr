//! Registry of active floating Smart Pin windows (both pure native
//! `NSPanel` + `CALayer` pins on macOS and GPUI `SmartPinView` fallback pins).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use captr_platform::{NativePinWindow, WindowOverlayExt};
use gpui_kit::{AnyWindowHandle, App, WeakEntity};
use raw_window_handle::RawWindowHandle;

use super::SmartPinView;

enum PinBackendEntry {
    Native(Box<dyn NativePinWindow>),
    Gpui {
        window: AnyWindowHandle,
        _view: WeakEntity<SmartPinView>,
        raw: Option<RawWindowHandle>,
    },
}

struct RegisteredPin {
    id: u64,
    backend: PinBackendEntry,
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

    /// Registers a live GPUI Smart Pin window and its view entity.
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
                backend: PinBackendEntry::Gpui {
                    window,
                    _view: view,
                    raw,
                },
            });
        }
    }

    /// Registers a live pure native Smart Pin window (`NSPanel` + `CALayer`).
    pub fn register_native(&self, id: u64, handle: Box<dyn NativePinWindow>) {
        if let Ok(mut list) = self.entries.lock() {
            list.push(RegisteredPin {
                id,
                backend: PinBackendEntry::Native(handle),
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
            match entry.backend {
                PinBackendEntry::Native(handle) => {
                    handle.close();
                }
                PinBackendEntry::Gpui { window, raw, .. } => {
                    if let Some(raw) = raw {
                        let _ = overlay_ext.dismiss_window(raw);
                    }
                    let _ = window.update(cx, |root, window, cx| {
                        if let Ok(pin) = root.downcast::<SmartPinView>() {
                            pin.update(cx, |view, _| view.evict_gpu_images(window));
                        }
                        window.remove_window();
                    });
                }
            }
        }
    }
}
