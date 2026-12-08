//! Pure native macOS floating Smart Pin window (`NSPanel` + `CALayer`).
//!
//! Renders the pinned screenshot directly via CoreAnimation (`CALayer.contents`
//! backed by a `CGImage`), completely bypassing GPUI's per-window Metal
//! swapchain, MSAA buffers, and SpriteAtlas (~4–6 MiB per pin instead of
//! ~20 MiB per GPUI window).
//!
//! Supports:
//! - Borderless floating `NSPanel` with native shadow, rounded corners, and
//!   aspect-ratio-locked resize across all Spaces & full-screen apps.
//! - Native background drag (`mouseDownCanMoveWindow`), cursor-anchored scroll
//!   zoom, trackpad two-finger pinch (`magnifyWithEvent:`), and `Shift+Scroll`
//!   opacity adjustment (backed by `captr_core::pin::PinState`).
//! - Keyboard shortcuts (`Esc` close, `⌘C` copy, `⌘S` save PNG, `O` offline
//!   Vision OCR copy, `⌘0` reset, `⌘+`/`⌘-` zoom) and localized native
//!   right-click `NSMenu`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use captr_core::coords::{
    LogicalPoint, LogicalRect, LogicalSize, PhysicalSize, appkit_rect_to_top_left,
    top_left_rect_to_appkit,
};
use captr_core::pin::PinState;
use captr_core::settings::ResolvedLanguage;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSColor, NSEvent, NSEventModifierFlags, NSFloatingWindowLevel, NSMenu,
    NSMenuItem, NSPanel, NSScreen, NSView, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::error::PlatformError;
use crate::export::save_rgba_as_png;
use crate::traits::{ClipboardProvider, NativePinConfig, NativePinWindow, OcrEngine};

/// `NSBackingStoreBuffered` constant from AppKit (`NSWindow.h`).
const NS_BACKING_STORE_BUFFERED: usize = 2;

// Context-menu action tags.
const TAG_COPY_IMAGE: isize = 1;
const TAG_SAVE_PNG: isize = 2;
const TAG_COPY_OCR: isize = 3;
const TAG_RESET_100: isize = 4;
const TAG_OPACITY_100: isize = 10;
const TAG_OPACITY_75: isize = 11;
const TAG_OPACITY_50: isize = 12;
const TAG_OPACITY_30: isize = 13;
const TAG_CLOSE: isize = 99;

struct NativePinPanelIvars;

define_class!(
    // SAFETY: `NativePinPanel` subclasses `NSPanel` cleanly on the main thread
    // to allow borderless floating pins to accept key events (`Esc`, `⌘C`, etc.).
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NativePinPanelIvars]
    struct NativePinPanel;

    impl NativePinPanel {
        // SAFETY: Overrides `-[NSWindow canBecomeKeyWindow]` returning `BOOL`.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> Bool {
            Bool::YES
        }

        // SAFETY: Overrides `-[NSWindow canBecomeMainWindow]` returning `BOOL`.
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> Bool {
            Bool::NO
        }
    }
);

impl NativePinPanel {
    fn new(mtm: MainThreadMarker, frame: NSRect, style_mask: NSWindowStyleMask) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(NativePinPanelIvars);
        // SAFETY: Calls `NSPanel`'s designated initializer `initWithContentRect:styleMask:backing:defer:`
        // on the macOS main thread with `NSBackingStoreBuffered`.
        unsafe {
            msg_send![
                super(this),
                initWithContentRect: frame,
                styleMask: style_mask,
                backing: NS_BACKING_STORE_BUFFERED,
                defer: false
            ]
        }
    }
}

struct NativePinViewIvars {
    pin_id: u64,
    state: RefCell<PinState>,
    rgba: RefCell<Option<Arc<Vec<u8>>>>,
    phys_size: PhysicalSize,
    lang: ResolvedLanguage,
    save_directory: PathBuf,
    clipboard: Arc<dyn ClipboardProvider>,
    ocr: Arc<dyn OcrEngine>,
    on_close: Arc<dyn Fn(u64) + Send + Sync>,
    closed: Cell<bool>,
}

define_class!(
    // SAFETY: `NativePinView` subclasses `NSView` on the main thread and owns
    // only interior-mutable Rust state accessed exclusively on the main thread.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NativePinViewIvars]
    struct NativePinView;

    impl NativePinView {
        // SAFETY: Overrides `-[NSResponder acceptsFirstResponder]`.
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> Bool {
            Bool::YES
        }

        // SAFETY: Overrides `-[NSView mouseDownCanMoveWindow]` for native drag.
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> Bool {
            Bool::YES
        }

        // SAFETY: Overrides `-[NSResponder keyDown:]`.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let key_code = event.keyCode();
            let flags = event.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);

            match key_code {
                53 => {
                    // Escape
                    self.close_internal();
                    return;
                }
                8 if cmd => {
                    // Cmd+C
                    self.copy_image_async();
                    return;
                }
                1 if cmd => {
                    // Cmd+S
                    self.save_png_async();
                    return;
                }
                29 if cmd => {
                    // Cmd+0
                    self.reset_transform();
                    return;
                }
                24 if cmd => {
                    // Cmd+= / Cmd++
                    self.zoom_centered(1.15);
                    return;
                }
                27 if cmd => {
                    // Cmd+-
                    self.zoom_centered(1.0 / 1.15);
                    return;
                }
                31 if !cmd => {
                    // O -> Offline Vision OCR copy
                    self.copy_ocr_async();
                    return;
                }
                _ => {}
            }

            if let Some(chars) = event.charactersIgnoringModifiers() {
                let lower = chars.to_string().to_ascii_lowercase();
                match lower.as_str() {
                    "c" if cmd => self.copy_image_async(),
                    "s" if cmd => self.save_png_async(),
                    "0" if cmd => self.reset_transform(),
                    "+" | "=" if cmd => self.zoom_centered(1.15),
                    "-" if cmd => self.zoom_centered(1.0 / 1.15),
                    "o" if !cmd => self.copy_ocr_async(),
                    _ => {}
                }
            }
        }

        // SAFETY: Overrides `-[NSResponder scrollWheel:]`.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            // SAFETY: `scrollingDeltaY` is a standard `NSEvent` CGFloat getter.
            let delta_y: f64 = unsafe { msg_send![event, scrollingDeltaY] };
            if !delta_y.is_finite() || delta_y.abs() < 1e-4 {
                return;
            }
            let flags = event.modifierFlags();
            if flags.contains(NSEventModifierFlags::Shift) {
                let next_alpha = self.ivars().state.borrow_mut().adjust_opacity(delta_y * 0.005);
                if let Some(window) = self.window() {
                    window.setAlphaValue(next_alpha);
                }
                return;
            }

            let Some(window) = self.window() else {
                return;
            };
            let current_bounds = current_window_top_left_bounds(&window);
            let local_anchor = self.local_anchor_from_event(event, current_bounds);
            {
                let mut state = self.ivars().state.borrow_mut();
                state.sync_scale_from_size(LogicalSize::new(
                    current_bounds.width,
                    current_bounds.height,
                ));
                state.zoom_by_scroll(delta_y);
            }
            let next_bounds = self
                .ivars()
                .state
                .borrow()
                .anchored_bounds_from(current_bounds, local_anchor);
            apply_window_top_left_bounds(&window, next_bounds);
        }

        // SAFETY: Overrides `-[NSResponder magnifyWithEvent:]` for trackpad pinch zoom.
        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            // SAFETY: `magnification` is a standard `NSEvent` CGFloat getter for magnify gestures.
            let mag: f64 = unsafe { msg_send![event, magnification] };
            if !mag.is_finite() || mag.abs() < 1e-4 {
                return;
            }
            let Some(window) = self.window() else {
                return;
            };
            let current_bounds = current_window_top_left_bounds(&window);
            let local_anchor = self.local_anchor_from_event(event, current_bounds);
            {
                let mut state = self.ivars().state.borrow_mut();
                state.sync_scale_from_size(LogicalSize::new(
                    current_bounds.width,
                    current_bounds.height,
                ));
                state.zoom_by_pinch(mag);
            }
            let next_bounds = self
                .ivars()
                .state
                .borrow()
                .anchored_bounds_from(current_bounds, local_anchor);
            apply_window_top_left_bounds(&window, next_bounds);
        }

        // SAFETY: Overrides `-[NSResponder rightMouseDown:]` to show native context menu.
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let menu = self.build_context_menu(mtm);
            let mouse = NSEvent::mouseLocation();
            let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, mouse, None);
        }

        // SAFETY: Matches AppKit `NSMenuItem` target-action ABI.
        #[unsafe(method(onPinMenuAction:))]
        fn on_pin_menu_action(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else {
                return;
            };
            // SAFETY: `tag` is a standard `NSMenuItem` NSInteger getter.
            let tag: isize = unsafe { msg_send![sender, tag] };
            match tag {
                TAG_COPY_IMAGE => self.copy_image_async(),
                TAG_SAVE_PNG => self.save_png_async(),
                TAG_COPY_OCR => self.copy_ocr_async(),
                TAG_RESET_100 => self.reset_transform(),
                TAG_OPACITY_100 => self.set_opacity(1.0),
                TAG_OPACITY_75 => self.set_opacity(0.75),
                TAG_OPACITY_50 => self.set_opacity(0.50),
                TAG_OPACITY_30 => self.set_opacity(0.30),
                TAG_CLOSE => self.close_internal(),
                _ => {}
            }
        }
    }
);

impl NativePinView {
    fn new(mtm: MainThreadMarker, frame: NSRect, ivars: NativePinViewIvars) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(ivars);
        // SAFETY: Standard `NSView::initWithFrame:` initializer on the main thread.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn local_anchor_from_event(&self, event: &NSEvent, bounds: LogicalRect) -> LogicalPoint {
        // SAFETY: `locationInWindow` is a standard `NSEvent` NSPoint getter.
        let loc: NSPoint = unsafe { msg_send![event, locationInWindow] };
        let y_top = (bounds.height - loc.y).clamp(0.0, bounds.height);
        LogicalPoint::new(loc.x.clamp(0.0, bounds.width), y_top)
    }

    fn set_opacity(&self, opacity: f64) {
        let clamped = self.ivars().state.borrow_mut().set_opacity(opacity);
        if let Some(window) = self.window() {
            window.setAlphaValue(clamped);
        }
    }

    fn zoom_centered(&self, factor: f64) {
        let Some(window) = self.window() else {
            return;
        };
        let current_bounds = current_window_top_left_bounds(&window);
        {
            let mut state = self.ivars().state.borrow_mut();
            state.sync_scale_from_size(LogicalSize::new(
                current_bounds.width,
                current_bounds.height,
            ));
            state.zoom_by_factor(factor);
        }
        let next_bounds = self
            .ivars()
            .state
            .borrow()
            .centered_bounds_from(current_bounds);
        apply_window_top_left_bounds(&window, next_bounds);
    }

    fn reset_transform(&self) {
        let Some(window) = self.window() else {
            return;
        };
        let current_bounds = current_window_top_left_bounds(&window);
        self.ivars().state.borrow_mut().reset_transform();
        let next_bounds = self
            .ivars()
            .state
            .borrow()
            .centered_bounds_from(current_bounds);
        window.setAlphaValue(1.0);
        apply_window_top_left_bounds(&window, next_bounds);
    }

    fn copy_image_async(&self) {
        let Some(rgba) = self.ivars().rgba.borrow().clone() else {
            return;
        };
        let phys_size = self.ivars().phys_size;
        let clipboard = Arc::clone(&self.ivars().clipboard);
        std::thread::spawn(move || {
            autoreleasepool(|_| {
                if let Err(err) = clipboard.write_image_rgba(&rgba, phys_size) {
                    tracing::error!(error = %err, "failed to copy native Smart Pin image");
                }
            });
        });
    }

    fn save_png_async(&self) {
        let Some(rgba) = self.ivars().rgba.borrow().clone() else {
            return;
        };
        let phys_size = self.ivars().phys_size;
        let save_dir = self.ivars().save_directory.clone();
        std::thread::spawn(move || {
            if let Err(err) = std::fs::create_dir_all(&save_dir) {
                tracing::error!(error = %err, "failed to create save directory for native Smart Pin");
                return;
            }
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let path = save_dir.join(format!("Captr-Pin-{ts}.png"));
            match save_rgba_as_png(&rgba, phys_size, &path) {
                Ok(()) => tracing::info!(path = %path.display(), "saved native Smart Pin PNG"),
                Err(err) => tracing::error!(error = %err, "failed to save native Smart Pin PNG"),
            }
        });
    }

    fn copy_ocr_async(&self) {
        let Some(rgba) = self.ivars().rgba.borrow().clone() else {
            return;
        };
        let phys_size = self.ivars().phys_size;
        let ocr = Arc::clone(&self.ivars().ocr);
        let clipboard = Arc::clone(&self.ivars().clipboard);
        std::thread::spawn(move || {
            autoreleasepool(|_| match ocr.recognize_rgba(&rgba, phys_size) {
                Ok(blocks) => {
                    let joined: String = blocks
                        .iter()
                        .map(|b| b.text.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !joined.is_empty()
                        && let Err(err) = clipboard.write_text(&joined)
                    {
                        tracing::error!(error = %err, "failed to copy native Smart Pin OCR text");
                    }
                }
                Err(err) => {
                    tracing::error!(error = %err, "native Smart Pin OCR failed");
                }
            });
        });
    }

    fn close_internal(&self) {
        if self.ivars().closed.replace(true) {
            return;
        }
        // Release the CGImage backing in CoreAnimation and CPU RGBA buffer
        // immediately so unified memory drops back to baseline right away.
        if let Some(layer) = self.layer() {
            // SAFETY: Clearing `CALayer.contents` releases its retained `CGImage`.
            unsafe {
                let nil: *mut AnyObject = std::ptr::null_mut();
                let _: () = msg_send![&*layer, setContents: nil];
            }
        }
        let _ = self.ivars().rgba.borrow_mut().take();
        if let Some(window) = self.window() {
            window.setAnimationBehavior(NSWindowAnimationBehavior::None);
            window.orderOut(None);
        }
        let pin_id = self.ivars().pin_id;
        let on_close = Arc::clone(&self.ivars().on_close);
        // Defer registry unregister/drop to the next RunLoop tick so `self` is
        // never deallocated synchronously while `keyDown:` / `onPinMenuAction:`
        // is still active on the Objective-C call stack.
        dispatch2::DispatchQueue::main().exec_async(move || {
            on_close(pin_id);
        });
    }

    fn build_context_menu(&self, mtm: MainThreadMarker) -> Retained<NSMenu> {
        let menu = NSMenu::new(mtm);
        let zh = self.ivars().lang == ResolvedLanguage::ZhCn;

        let items: &[Option<(&str, &str, isize)>] = if zh {
            &[
                Some(("复制图片", "c", TAG_COPY_IMAGE)),
                Some(("保存 PNG", "s", TAG_SAVE_PNG)),
                Some(("复制文字 (OCR)", "o", TAG_COPY_OCR)),
                None,
                Some(("重置 100%", "0", TAG_RESET_100)),
                Some(("不透明度 100%", "", TAG_OPACITY_100)),
                Some(("不透明度 75%", "", TAG_OPACITY_75)),
                Some(("不透明度 50%", "", TAG_OPACITY_50)),
                Some(("不透明度 30%", "", TAG_OPACITY_30)),
                None,
                Some(("关闭贴图", "", TAG_CLOSE)),
            ]
        } else {
            &[
                Some(("Copy Image", "c", TAG_COPY_IMAGE)),
                Some(("Save PNG", "s", TAG_SAVE_PNG)),
                Some(("Copy Text (OCR)", "o", TAG_COPY_OCR)),
                None,
                Some(("Reset 100%", "0", TAG_RESET_100)),
                Some(("Opacity 100%", "", TAG_OPACITY_100)),
                Some(("Opacity 75%", "", TAG_OPACITY_75)),
                Some(("Opacity 50%", "", TAG_OPACITY_50)),
                Some(("Opacity 30%", "", TAG_OPACITY_30)),
                None,
                Some(("Close Pin", "", TAG_CLOSE)),
            ]
        };

        for entry in items {
            match entry {
                Some((title, key_eq, tag)) => {
                    let ns_title = NSString::from_str(title);
                    let ns_key = NSString::from_str(key_eq);
                    // SAFETY: Creates a standard `NSMenuItem` targeting `self` on the main thread.
                    let item: Retained<NSMenuItem> = unsafe {
                        msg_send![
                            mtm.alloc::<NSMenuItem>(),
                            initWithTitle: &*ns_title,
                            action: Some(sel!(onPinMenuAction:)),
                            keyEquivalent: &*ns_key
                        ]
                    };
                    // SAFETY: `self` is a valid `NSObject` subclass alive while menu is open.
                    unsafe {
                        let target: &AnyObject = self;
                        let _: () = msg_send![&*item, setTarget: target];
                        let _: () = msg_send![&*item, setTag: *tag];
                    }
                    menu.addItem(&item);
                }
                None => {
                    let sep = NSMenuItem::separatorItem(mtm);
                    menu.addItem(&sep);
                }
            }
        }
        menu
    }
}

struct MainThreadPin {
    panel: Retained<NativePinPanel>,
    view: Retained<NativePinView>,
}

// SAFETY: `MainThreadPin` is constructed on the macOS main thread and only ever
// accessed or dropped on the main thread via `DispatchQueue::main().exec_async`.
unsafe impl Send for MainThreadPin {}

/// Live handle to a pure native macOS `NSPanel` + `CALayer` Smart Pin window.
pub struct MacNativePinWindow {
    inner: std::sync::Mutex<Option<MainThreadPin>>,
}

impl NativePinWindow for MacNativePinWindow {
    fn close(&self) {
        let taken = self.inner.lock().ok().and_then(|mut g| g.take());
        if let Some(pin) = taken {
            let teardown = move || {
                let pin = pin;
                pin.view.close_internal();
                pin.panel.orderOut(None);
                drop(pin);
            };
            if MainThreadMarker::new().is_some() {
                teardown();
            } else {
                dispatch2::DispatchQueue::main().exec_async(teardown);
            }
        }
    }
}

impl Drop for MacNativePinWindow {
    fn drop(&mut self) {
        self.close();
    }
}

/// Spawns a pure native macOS `NSPanel` + `CALayer` Smart Pin window.
pub fn spawn_native_pin_window(
    config: NativePinConfig,
) -> Result<Box<dyn NativePinWindow>, PlatformError> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

    let cg_image = autoreleasepool(|_| rgba_to_cg_image(&config.rgba, config.phys_size))?;
    let primary_height = NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    let appkit_rect = top_left_rect_to_appkit(config.global_bounds, primary_height);
    let ns_frame = NSRect::new(
        NSPoint::new(appkit_rect.x, appkit_rect.y),
        NSSize::new(
            appkit_rect.width.max(48.0),
            appkit_rect.height.max(48.0),
        ),
    );

    let style_mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::Resizable;
    let panel = NativePinPanel::new(mtm, ns_frame, style_mask);

    let clear = NSColor::clearColor();
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&clear));
    panel.setHasShadow(true);
    panel.setHidesOnDeactivate(false);
    panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel.setMinSize(NSSize::new(48.0, 48.0));
    panel.setMovableByWindowBackground(true);
    // SAFETY: `setReleasedWhenClosed:` is a standard `NSWindow` setter.
    unsafe {
        let _: () = msg_send![&*panel, setReleasedWhenClosed: false];
    }
    if ns_frame.size.width > 1.0 && ns_frame.size.height > 1.0 {
        panel.setContentAspectRatio(ns_frame.size);
    }

    let base_size = LogicalSize::new(ns_frame.size.width, ns_frame.size.height);
    let view_frame = NSRect::new(NSPoint::new(0.0, 0.0), ns_frame.size);
    let view = NativePinView::new(
        mtm,
        view_frame,
        NativePinViewIvars {
            pin_id: config.pin_id,
            state: RefCell::new(PinState::new(base_size)),
            rgba: RefCell::new(Some(config.rgba)),
            phys_size: config.phys_size,
            lang: config.lang,
            save_directory: config.save_directory,
            clipboard: config.clipboard,
            ocr: config.ocr,
            on_close: config.on_close,
            closed: Cell::new(false),
        },
    );

    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(8.0);
        layer.setMasksToBounds(true);
        let gravity = NSString::from_str("resizeAspect");
        let min_filter = NSString::from_str("trilinear");
        // SAFETY: Attaches the retained `CGImage` directly to `CALayer.contents`
        // with trilinear downscaling (zero GPUI Metal swapchain / atlas overhead).
        unsafe {
            let cg_ptr = CFRetained::as_ptr(&cg_image).as_ptr().cast::<AnyObject>();
            let _: () = msg_send![&*layer, setContents: cg_ptr];
            let _: () = msg_send![&*layer, setContentsGravity: &*gravity];
            let _: () = msg_send![&*layer, setMinificationFilter: &*min_filter];
        }
    }

    panel.setContentView(Some(&view));
    panel.invalidateShadow();
    panel.makeFirstResponder(Some(&view));
    NSApplication::sharedApplication(mtm).activate();
    panel.makeKeyAndOrderFront(None);

    Ok(Box::new(MacNativePinWindow {
        inner: std::sync::Mutex::new(Some(MainThreadPin { panel, view })),
    }))
}

fn current_window_top_left_bounds(window: &objc2_app_kit::NSWindow) -> LogicalRect {
    let frame = window.frame();
    let appkit_rect = LogicalRect::new(
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
    );
    let primary_height = MainThreadMarker::new()
        .and_then(|mtm| NSScreen::screens(mtm).firstObject())
        .map_or(0.0, |s| s.frame().size.height);
    appkit_rect_to_top_left(appkit_rect, primary_height)
}

fn apply_window_top_left_bounds(window: &objc2_app_kit::NSWindow, bounds: LogicalRect) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(primary) = NSScreen::screens(mtm).firstObject() else {
        return;
    };
    let primary_height = primary.frame().size.height;
    let appkit_rect = top_left_rect_to_appkit(bounds, primary_height);
    let ns_frame = NSRect::new(
        NSPoint::new(appkit_rect.x, appkit_rect.y),
        NSSize::new(
            appkit_rect.width.max(48.0),
            appkit_rect.height.max(48.0),
        ),
    );
    window.setFrame_display(ns_frame, true);
    window.invalidateShadow();
}

fn rgba_to_cg_image(rgba: &[u8], size: PhysicalSize) -> Result<CFRetained<CGImage>, PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("Smart Pin row stride overflow".to_string()))?;
    let expected_len = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| PlatformError::Backend("Smart Pin buffer size overflow".to_string()))?;
    if rgba.len() < expected_len {
        return Err(PlatformError::Backend(format!(
            "Smart Pin RGBA buffer too small: got {}, expected {expected_len}",
            rgba.len()
        )));
    }

    let mut owned = rgba[..expected_len].to_vec();
    // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics global constant.
    let color_space =
        CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or_else(|| {
            PlatformError::Backend("failed to create sRGB CGColorSpace".to_string())
        })?;
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    // SAFETY: `owned` has exact capacity `bytes_per_row * height` and outlives
    // `CGBitmapContextCreateImage`, which copies out an immutable `CGImage`.
    let ctx = unsafe {
        CGBitmapContextCreate(
            owned.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
        )
    }
    .ok_or_else(|| PlatformError::Backend("CGBitmapContextCreate returned null".to_string()))?;

    let image = CGBitmapContextCreateImage(Some(&ctx))
        .ok_or_else(|| PlatformError::Backend("CGBitmapContextCreateImage failed".to_string()))?;
    drop(ctx);
    drop(owned);
    Ok(image)
}
