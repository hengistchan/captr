//! macOS 15+ native backend for `captr-platform`.
//!
//! Stage 1 implements:
//! - Menu-bar-only activation policy (`NSApplicationActivationPolicy::Accessory`)
//! - Global capture hotkey registration (`Cmd+Shift+4`-style / `Cmd+Shift+X`)
//! - System menu-bar tray icon & menu (`Capture`, `Preferences`, `Quit`)
//!
//! Stage 2–4 will flesh out `ScreenCaptureKit`, `CGWindowList`, `AXUIElement`,
//! `NSWindow` overlay/pin configuration, and Apple Vision OCR under this module.

pub mod accessibility;
pub mod capture;
pub mod clipboard;
pub mod overlay;
pub mod permissions;
pub mod windows;

pub use accessibility::MacUiElementDetector;
pub use capture::MacScreenCapturer;
pub use clipboard::MacClipboardProvider;
pub use overlay::MacWindowOverlayExt;
pub use permissions::MacPermissionChecker;
pub use windows::MacWindowDetector;

use std::sync::Arc;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager as NativeHotKeyManager, HotKeyState};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSMenu};
use objc2_foundation::NSString;
use tray_icon::menu::{ContextMenu, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::error::PlatformError;
use crate::services::ShellEvent;
use crate::traits::{GlobalHotkeyManager, TrayAction, TrayManager};

/// Keeps the macOS menu-bar tray icon and global hotkey manager alive.
pub struct MacShellGuard {
    _tray: MacTrayManager,
    _hotkeys: MacGlobalHotkeyManager,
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

    let hotkey_cb = Arc::clone(&on_event);
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if capture_hotkey_id.is_some_and(|id| event.id() == id)
            && event.state() == HotKeyState::Pressed
        {
            hotkey_cb(ShellEvent::Capture);
        }
    }));

    let capture_id = tray.capture_id.clone();
    let preferences_id = tray.preferences_id.clone();
    let quit_id = tray.quit_id.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == capture_id {
            on_event(ShellEvent::Capture);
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

/// macOS menu-bar tray icon and context menu manager.
pub struct MacTrayManager {
    _tray_icon: TrayIcon,
    _menu: Menu,
    capture_id: MenuId,
    preferences_id: MenuId,
    quit_id: MenuId,
}

impl MacTrayManager {
    /// Creates the Captr menu-bar status item and dropdown menu.
    ///
    /// Must be called on the macOS main thread after NSApplication is initialized.
    pub fn new() -> Result<Self, PlatformError> {
        let menu = Menu::new();
        let capture_item = MenuItem::new("Capture Area (⌘⇧X)", true, None);
        let preferences_item = MenuItem::new("Preferences…", true, None);
        let separator = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new("Quit Captr", true, None);

        let capture_id = capture_item.id().clone();
        let preferences_id = preferences_item.id().clone();
        let quit_id = quit_item.id().clone();

        menu.append_items(&[&capture_item, &preferences_item, &separator, &quit_item])
            .map_err(|err| PlatformError::Tray(err.to_string()))?;

        let icon = build_template_icon()?;
        // Do NOT pass `.with_menu(...)` to `TrayIconBuilder`: `tray-icon` uses a
        // temporary `setMenu -> performClick -> setMenu(None)` workaround that
        // mispositions the dropdown menu horizontally on macOS 15+ / multi-monitor
        // setups. Instead, attach the `NSMenu` natively to `NSStatusItem::setMenu`.
        let tray_icon = TrayIconBuilder::new()
            .with_menu_on_left_click(false)
            .with_tooltip("Captr — Fast Desktop Screenshot")
            .with_icon_templated(icon)
            .build()
            .map_err(|err| PlatformError::Tray(err.to_string()))?;

        if let Some(status_item) = tray_icon.ns_status_item() {
            let autosave = NSString::from_str("com.captr.status_item");
            status_item.setAutosaveName(Some(&autosave));

            // Detach `tray-icon`'s custom button target/action so clicks go
            // strictly through AppKit's native `NSStatusItem::menu` handling.
            if let Some(mtm) = MainThreadMarker::new()
                && let Some(button) = status_item.button(mtm)
            {
                // SAFETY: Clearing target/action on the status item button is
                // standard AppKit usage on the main thread when using `setMenu`.
                unsafe {
                    button.setTarget(None);
                    button.setAction(None);
                }
            }

            let raw_menu = menu.ns_menu();
            if !raw_menu.is_null() {
                // SAFETY: `menu` is owned by `MacTrayManager` for the lifetime of
                // `tray_icon`, and `ContextMenu::ns_menu()` returns a valid `NSMenu*`
                // on the macOS main thread.
                let ns_menu = unsafe { &*raw_menu.cast::<NSMenu>() };
                status_item.setMenu(Some(ns_menu));
            }
        }

        Ok(Self {
            _tray_icon: tray_icon,
            _menu: menu,
            capture_id,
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

/// Builds a crisp 18x18 monochrome viewfinder template icon for the macOS menu bar.
fn build_template_icon() -> Result<Icon, PlatformError> {
    const SIZE: usize = 18;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let on_border = (x == 2 || x == SIZE - 3) && (2..=SIZE - 3).contains(&y)
                || (y == 2 || y == SIZE - 3) && (2..=SIZE - 3).contains(&x);
            let corner_cut = ((6..=11).contains(&x) && (y == 2 || y == SIZE - 3))
                || ((6..=11).contains(&y) && (x == 2 || x == SIZE - 3));
            let center_cross = (x == 8 || x == 9) && (7..=10).contains(&y)
                || (y == 8 || y == 9) && (7..=10).contains(&x);

            if (on_border && !corner_cut) || center_cross {
                let idx = (y * SIZE + x) * 4;
                rgba[idx] = 0;
                rgba[idx + 1] = 0;
                rgba[idx + 2] = 0;
                rgba[idx + 3] = 255;
            }
        }
    }

    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32)
        .map_err(|err| PlatformError::Tray(err.to_string()))
}
