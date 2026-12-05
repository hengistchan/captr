//! macOS 15+ native backend for `captr-platform`.
//!
//! Implements:
//! - Menu-bar-only activation policy (`NSApplicationActivationPolicy::Accessory`)
//! - Global capture hotkey registration (`Cmd+Shift+X`, configurable in Stage 5)
//! - Native AppKit `NSStatusBar` menu-bar icon & context menu
//! - `ScreenCaptureKit` parallel multi-display capture, `CGWindowList` window
//!   snapshots, progressive `AXUIElement` UI-element detection, `NSWindow`
//!   overlay/Smart Pin configuration, and offline Apple Vision OCR.

pub mod accessibility;
pub mod capture;
pub mod clipboard;
pub mod ocr;
pub mod overlay;
pub mod permissions;
pub mod windows;

pub use accessibility::MacUiElementDetector;
pub use capture::MacScreenCapturer;
pub use clipboard::MacClipboardProvider;
pub use ocr::MacVisionOcrEngine;
pub use overlay::MacWindowOverlayExt;
pub use permissions::MacPermissionChecker;
pub use windows::MacWindowDetector;

use std::cell::RefCell;
use std::sync::Arc;

use captr_core::coords::PhysicalSize;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager as NativeHotKeyManager, HotKeyState};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSSquareStatusItemLength,
    NSStatusBar, NSStatusBarButton, NSStatusItem, NSView,
};
use objc2_foundation::{NSData, NSObject, NSPoint, NSSize, NSString};
use tray_icon::menu::{ContextMenu, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};

use crate::error::PlatformError;
use crate::export::encode_rgba_to_png;
use crate::services::ShellEvent;
use crate::traits::{GlobalHotkeyManager, TrayAction, TrayManager};

/// Keeps the macOS menu-bar tray icon and global hotkey manager alive.
pub struct MacShellGuard {
    _tray: MacTrayManager,
    _hotkeys: MacGlobalHotkeyManager,
}

thread_local! {
    static ESCAPE_HOTKEY_MANAGER: RefCell<Option<(NativeHotKeyManager, bool)>> =
        const { RefCell::new(None) };
}

fn capture_escape_hotkey() -> HotKey {
    HotKey::new(None, Code::Escape)
}

/// Temporarily registers or unregisters the global `Esc` hotkey on the macOS
/// main thread so pressing `Esc` exits a `NonactivatingPanel` capture overlay
/// reliably even when another app remains active.
pub(crate) fn set_capture_escape_hotkey_enabled(enabled: bool) -> Result<(), PlatformError> {
    let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let hotkey = capture_escape_hotkey();

    ESCAPE_HOTKEY_MANAGER.with(|cell| {
        let mut guard = cell.borrow_mut();
        if enabled {
            if guard.is_none() {
                let manager = NativeHotKeyManager::new()
                    .map_err(|err| PlatformError::Hotkey(err.to_string()))?;
                *guard = Some((manager, false));
            }
            if let Some((manager, registered)) = guard.as_mut()
                && !*registered
            {
                manager
                    .register(hotkey)
                    .map_err(|err| PlatformError::Hotkey(err.to_string()))?;
                *registered = true;
            }
        } else if let Some((manager, registered)) = guard.as_mut()
            && *registered
        {
            let _ = manager.unregister(hotkey);
            *registered = false;
        }
        Ok(())
    })
}

/// Initializes macOS menu-bar-only mode, tray icon, and event-driven hotkey +
/// menu callbacks (0% idle CPU, sub-millisecond trigger latency).
pub fn init_macos_shell(
    on_event: Arc<dyn Fn(ShellEvent) + Send + Sync>,
) -> Result<MacShellGuard, PlatformError> {
    configure_menu_bar_only_app()?;

    let tray = MacTrayManager::new()?;
    let mut hotkeys = MacGlobalHotkeyManager::new()?;
    let capture_hotkey_id = hotkeys.register_capture_hotkey().ok();
    let escape_hotkey_id = capture_escape_hotkey().id();

    let hotkey_cb = Arc::clone(&on_event);
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state() != HotKeyState::Pressed {
            return;
        }
        if capture_hotkey_id.is_some_and(|id| event.id() == id) {
            hotkey_cb(ShellEvent::Capture);
        } else if event.id() == escape_hotkey_id {
            hotkey_cb(ShellEvent::CancelCapture);
        }
    }));

    let capture_id = tray.capture_id.clone();
    let unlock_pins_id = tray.unlock_pins_id.clone();
    let preferences_id = tray.preferences_id.clone();
    let quit_id = tray.quit_id.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == capture_id {
            on_event(ShellEvent::Capture);
        } else if event.id == unlock_pins_id {
            on_event(ShellEvent::UnlockClickThroughPins);
        } else if event.id == preferences_id {
            on_event(ShellEvent::OpenPreferences);
        } else if event.id == quit_id {
            on_event(ShellEvent::Quit);
        }
    })));

    Ok(MacShellGuard {
        _tray: tray,
        _hotkeys: hotkeys,
    })
}

/// Switches the current macOS process to menu-bar-only (`Accessory`) mode so
/// no Dock icon appears even when running locally via `cargo run`.
///
/// Must be invoked on the macOS main thread.
pub fn configure_menu_bar_only_app() -> Result<(), PlatformError> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let app = NSApplication::sharedApplication(mtm);
    let applied = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    if !applied {
        tracing::warn!("macOS refused NSApplicationActivationPolicy::Accessory");
    }
    Ok(())
}

/// macOS global hotkey manager backed by `global-hotkey`.
pub struct MacGlobalHotkeyManager {
    manager: NativeHotKeyManager,
    capture_hotkey_id: Option<u32>,
}

impl MacGlobalHotkeyManager {
    /// Creates a new macOS global hotkey manager (must be created on the main thread).
    pub fn new() -> Result<Self, PlatformError> {
        let manager =
            NativeHotKeyManager::new().map_err(|err| PlatformError::Hotkey(err.to_string()))?;
        Ok(Self {
            manager,
            capture_hotkey_id: None,
        })
    }
}

impl GlobalHotkeyManager for MacGlobalHotkeyManager {
    fn register_capture_hotkey(&mut self) -> Result<u32, PlatformError> {
        // Default development capture shortcut: Cmd + Shift + X (avoids conflicting
        // with macOS system Cmd + Shift + 4 during development; configurable in Stage 5).
        let hotkey = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyX);
        self.manager
            .register(hotkey)
            .map_err(|err| PlatformError::Hotkey(err.to_string()))?;
        let id = hotkey.id();
        self.capture_hotkey_id = Some(id);
        tracing::info!(
            hotkey_id = id,
            "registered default capture hotkey Cmd+Shift+X"
        );
        Ok(id)
    }

    fn poll_capture_triggered(&self) -> bool {
        let Some(expected_id) = self.capture_hotkey_id else {
            return false;
        };
        let receiver = GlobalHotKeyEvent::receiver();
        let mut triggered = false;
        while let Ok(event) = receiver.try_recv() {
            if event.id() == expected_id && event.state() == global_hotkey::HotKeyState::Pressed {
                triggered = true;
            }
        }
        triggered
    }
}

struct StatusItemTargetIvars {
    menu: Retained<NSMenu>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusItemTargetIvars]
    struct StatusItemClickTarget;

    impl StatusItemClickTarget {
        /// Intercepts clicks on `NSStatusBarButton` and opens the `NSMenu`
        /// explicitly anchored to the button's live `NSView` bounds via
        /// `popUpMenuPositioningItem:atLocation:inView:`.
        ///
        /// This bypasses a known macOS 15+ / Tahoe bug where `NSStatusItem::setMenu`
        /// uses a stale cached X coordinate on the very first click after launch.
        #[unsafe(method(onStatusButtonClick:))]
        fn on_status_button_click(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else {
                return;
            };
            let Some(button) = sender.downcast_ref::<NSStatusBarButton>() else {
                return;
            };
            let view: &NSView = button;
            let bounds = view.bounds();
            let anchor = if view.isFlipped() {
                NSPoint::new(0.0, bounds.size.height + 4.0)
            } else {
                NSPoint::new(0.0, -4.0)
            };
            let _ = self
                .ivars()
                .menu
                .popUpMenuPositioningItem_atLocation_inView(None, anchor, Some(view));
        }
    }
);

impl StatusItemClickTarget {
    fn new(mtm: MainThreadMarker, menu: Retained<NSMenu>) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(StatusItemTargetIvars { menu });
        // SAFETY: `NSObject::init` is the standard designated initializer.
        unsafe { objc2::msg_send![super(this), init] }
    }
}

/// Pure native AppKit macOS menu-bar status item and context menu manager.
///
/// Anchors the dropdown via `NSMenu::popUpMenuPositioningItem_atLocation_inView`
/// relative to the live `NSStatusBarButton` bounds so the menu never shifts on
/// the first click after launch.
pub struct MacTrayManager {
    status_item: Retained<NSStatusItem>,
    _click_target: Option<Retained<StatusItemClickTarget>>,
    _menu: Menu,
    capture_id: MenuId,
    unlock_pins_id: MenuId,
    preferences_id: MenuId,
    quit_id: MenuId,
}

impl Drop for MacTrayManager {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
    }
}

impl MacTrayManager {
    /// Creates the Captr menu-bar status item and native `NSMenu` dropdown.
    ///
    /// Must be called on the macOS main thread after `NSApplication` is initialized.
    pub fn new() -> Result<Self, PlatformError> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

        let menu = Menu::new();
        let capture_item = MenuItem::new("Capture Area (⌘⇧X)", true, None);
        let unlock_pins_item = MenuItem::new("Unlock Click-Through Pins", true, None);
        let preferences_item = MenuItem::new("Preferences…", true, None);
        let separator = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new("Quit Captr", true, None);

        let capture_id = capture_item.id().clone();
        let unlock_pins_id = unlock_pins_item.id().clone();
        let preferences_id = preferences_item.id().clone();
        let quit_id = quit_item.id().clone();

        menu.append_items(&[
            &capture_item,
            &unlock_pins_item,
            &preferences_item,
            &separator,
            &quit_item,
        ])
        .map_err(|err| PlatformError::Tray(err.to_string()))?;

        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(NSSquareStatusItemLength);
        let autosave = NSString::from_str("com.captr.status_item");
        status_item.setAutosaveName(Some(&autosave));

        let raw_menu = menu.ns_menu();
        let click_target = if !raw_menu.is_null() {
            // SAFETY: `ContextMenu::ns_menu()` returns a valid `NSMenu*` on the
            // main thread; `Retained::retain` increments its retain count.
            unsafe { Retained::retain(raw_menu.cast::<NSMenu>()) }
                .map(|ns_menu| StatusItemClickTarget::new(mtm, ns_menu))
        } else {
            None
        };

        if let Some(button) = status_item.button(mtm) {
            let image = build_retina_template_ns_image()?;
            button.setImage(Some(&image));
            let tooltip = NSString::from_str("Captr — Fast Desktop Screenshot");
            button.setToolTip(Some(&tooltip));
            if let Some(target) = &click_target {
                // SAFETY: `target` is retained by `MacTrayManager` for the full
                // lifetime of `status_item` and responds to `onStatusButtonClick:`.
                unsafe {
                    button.setTarget(Some(target));
                    button.setAction(Some(sel!(onStatusButtonClick:)));
                }
            }
        }

        Ok(Self {
            status_item,
            _click_target: click_target,
            _menu: menu,
            capture_id,
            unlock_pins_id,
            preferences_id,
            quit_id,
        })
    }
}

impl TrayManager for MacTrayManager {
    fn poll_action(&self) -> Option<TrayAction> {
        let receiver = MenuEvent::receiver();
        while let Ok(event) = receiver.try_recv() {
            if event.id == self.capture_id {
                return Some(TrayAction::Capture);
            }
            if event.id == self.unlock_pins_id {
                return Some(TrayAction::UnlockClickThroughPins);
            }
            if event.id == self.preferences_id {
                return Some(TrayAction::OpenPreferences);
            }
            if event.id == self.quit_id {
                return Some(TrayAction::Quit);
            }
        }
        None
    }
}

/// Builds a crisp 2x Retina (36x36 px -> 18x18 pt) monochrome viewfinder
/// template `NSImage` for the macOS menu bar.
fn build_retina_template_ns_image() -> Result<Retained<NSImage>, PlatformError> {
    const SIZE: usize = 36;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let on_border = ((4..=6).contains(&x) || (SIZE - 7..=SIZE - 5).contains(&x))
                && (4..=SIZE - 5).contains(&y)
                || ((4..=6).contains(&y) || (SIZE - 7..=SIZE - 5).contains(&y))
                    && (4..=SIZE - 5).contains(&x);
            let corner_cut = ((12..=23).contains(&x)
                && ((4..=6).contains(&y) || (SIZE - 7..=SIZE - 5).contains(&y)))
                || ((12..=23).contains(&y)
                    && ((4..=6).contains(&x) || (SIZE - 7..=SIZE - 5).contains(&x)));
            let center_cross = ((17..=18).contains(&x) && (14..=21).contains(&y))
                || ((17..=18).contains(&y) && (14..=21).contains(&x));

            if (on_border && !corner_cut) || center_cross {
                let idx = (y * SIZE + x) * 4;
                rgba[idx] = 0;
                rgba[idx + 1] = 0;
                rgba[idx + 2] = 0;
                rgba[idx + 3] = 255;
            }
        }
    }

    let png_bytes = encode_rgba_to_png(&rgba, PhysicalSize::new(SIZE as u32, SIZE as u32))?;
    let data = NSData::with_bytes(&png_bytes);
    let image = NSImage::initWithData(NSImage::alloc(), &data)
        .ok_or_else(|| PlatformError::Tray("failed to create NSImage from PNG".to_string()))?;
    image.setSize(NSSize::new(18.0, 18.0));
    image.setTemplate(true);
    Ok(image)
}
