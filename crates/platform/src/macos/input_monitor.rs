//! Global mouse-click and keystroke activity monitor for Screen Recording
//! presentation overlays (click highlight ripples + Keystroke HUD).

use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSScreen};

use crate::error::PlatformError;
use crate::traits::{InputActivityEvent, InputActivityMonitor, InputMonitorGuard};

/// RAII guard that removes the registered AppKit `NSEvent` global monitor on drop.
pub struct MacInputMonitorGuard {
    monitor: Option<usize>,
}

// SAFETY: `monitor` stores the retained Objective-C token pointer address only
// so `Drop` can release it back on the macOS main thread.
unsafe impl Send for MacInputMonitorGuard {}

impl InputMonitorGuard for MacInputMonitorGuard {}

impl Drop for MacInputMonitorGuard {
    fn drop(&mut self) {
        let Some(raw_addr) = self.monitor.take() else {
            return;
        };
        let remove = move || {
            if let Some(ptr) = NonNull::new(raw_addr as *mut AnyObject) {
                // SAFETY: `ptr` was returned by `Retained::into_raw` from
                // `NSEvent::addGlobalMonitorForEventsMatchingMask_handler` and
                // is removed exactly once on the macOS main thread.
                unsafe {
                    let retained = Retained::from_raw(ptr.as_ptr());
                    if let Some(obj) = retained {
                        NSEvent::removeMonitor(&obj);
                    }
                }
            }
        };
        if MainThreadMarker::new().is_some() {
            remove();
        } else {
            dispatch2::DispatchQueue::main().exec_async(remove);
        }
    }
}

/// macOS `NSEvent` global monitor implementation of [`InputActivityMonitor`].
#[derive(Debug, Default)]
pub struct MacInputActivityMonitor;

impl InputActivityMonitor for MacInputActivityMonitor {
    fn start(
        &self,
        capture_clicks: bool,
        capture_keys: bool,
        on_event: Arc<dyn Fn(InputActivityEvent) + Send + Sync>,
    ) -> Result<Box<dyn InputMonitorGuard>, PlatformError> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
        let mut mask = NSEventMask::empty();
        if capture_clicks {
            mask |= NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
        }
        if capture_keys {
            mask |= NSEventMask::KeyDown;
        }
        if mask.is_empty() {
            return Ok(Box::new(MacInputMonitorGuard { monitor: None }));
        }

        let primary_height = NSScreen::screens(mtm)
            .firstObject()
            .map_or(0.0, |s| s.frame().size.height);

        let block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| {
            // SAFETY: AppKit guarantees `event_ptr` is a valid `NSEvent` for
            // the duration of the monitor callback.
            let event = unsafe { event_ptr.as_ref() };
            let ev_type = event.r#type();
            match ev_type {
                NSEventType::LeftMouseDown | NSEventType::RightMouseDown if capture_clicks => {
                    let loc = NSEvent::mouseLocation();
                    let global_y = if primary_height > 0.0 {
                        primary_height - loc.y
                    } else {
                        loc.y
                    };
                    on_event(InputActivityEvent::MouseDown {
                        global_x: loc.x,
                        global_y,
                        is_right: ev_type == NSEventType::RightMouseDown,
                    });
                }
                NSEventType::KeyDown if capture_keys => {
                    if event.isARepeat() {
                        return;
                    }
                    if let Some(label) = format_key_event(event) {
                        on_event(InputActivityEvent::KeyDown { label });
                    }
                }
                _ => {}
            }
        });

        let monitor_opt = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block);
        let monitor = monitor_opt.map(|m| Retained::into_raw(m) as usize);
        Ok(Box::new(MacInputMonitorGuard { monitor }))
    }
}

fn format_key_event(event: &NSEvent) -> Option<String> {
    let flags = event.modifierFlags();
    let mut prefix = String::new();
    if flags.contains(NSEventModifierFlags::Control) {
        prefix.push('⌃');
    }
    if flags.contains(NSEventModifierFlags::Option) {
        prefix.push('⌥');
    }
    if flags.contains(NSEventModifierFlags::Shift) {
        prefix.push('⇧');
    }
    if flags.contains(NSEventModifierFlags::Command) {
        prefix.push('⌘');
    }

    let key_code = event.keyCode();
    let key_name: Option<String> = match key_code {
        36 | 76 => Some("↩".to_string()),
        48 => Some("⇥".to_string()),
        49 => Some("Space".to_string()),
        51 => Some("⌫".to_string()),
        53 => Some("Esc".to_string()),
        117 => Some("⌦".to_string()),
        123 => Some("←".to_string()),
        124 => Some("→".to_string()),
        125 => Some("↓".to_string()),
        126 => Some("↑".to_string()),
        _ => event.charactersIgnoringModifiers().and_then(|ns| {
            let s = ns.to_string();
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
                None
            } else {
                Some(trimmed.to_uppercase())
            }
        }),
    };

    let key = key_name?;
    if prefix.is_empty() {
        Some(key)
    } else {
        Some(format!("{prefix}{key}"))
    }
}
