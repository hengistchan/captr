// Integration E2E visual test harness (`harness = false` so macOS Metal runs on the main thread).
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! End-to-end visual and interaction tests for `CaptureOverlayView`.
//!
//! Renders the real GPUI overlay view on macOS Metal via `VisualTestAppContext`,
//! drives real pointer & keyboard interactions, verifies clipboard output via
//! injected mock `PlatformServices`, and optionally exports PNG screenshots when
//! `CAPTR_E2E_SNAPSHOT_DIR` is set so layout and visual polish can be audited.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use captr_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use captr_core::settings::{AppSettings, LanguagePreference, ResolvedLanguage};
use captr_core::window::{WindowInfo, WindowSnapshot};
use captr_platform::{
    CapturedFrame, ClipboardProvider, OcrBlock, OcrEngine, OverlayWindowMode, PermissionChecker,
    PermissionStatus, PlatformError, PlatformServices, ScreenCapturer, TextRasterizer,
    UiElementDetector, WindowDetector, WindowOverlayExt, save_rgba_as_png,
};
use gpui_kit::{
    AppContext, Keystroke, Modifiers, MouseButton, VisualTestAppContext, point, px, size,
};
use raw_window_handle::RawWindowHandle;

use captr_app::overlay::CaptureOverlayView;
use captr_app::overlay::canvas::build_render_image;
use captr_app::overlay::registry::OverlayWindowRegistry;
use captr_app::pin::SmartPinView;
use captr_app::pin::registry::PinWindowRegistry;
use captr_app::settings::{
    PreferencesTab, PreferencesView, PreferencesWindowRegistry, SharedSettings,
    apply_theme_preference,
};

#[derive(Default)]
struct MockClipboard {
    last_text: Mutex<Option<String>>,
    last_image: Mutex<Option<(PhysicalSize, Vec<u8>)>>,
}

impl ClipboardProvider for MockClipboard {
    fn write_image_rgba(&self, rgba: &[u8], size: PhysicalSize) -> Result<(), PlatformError> {
        *self.last_image.lock().unwrap() = Some((size, rgba.to_vec()));
        Ok(())
    }

    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        *self.last_text.lock().unwrap() = Some(text.to_string());
        Ok(())
    }
}

struct NoopPlatform;

impl ScreenCapturer for NoopPlatform {
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        Ok(Vec::new())
    }
    fn capture_all_displays(&self) -> Result<Vec<CapturedFrame>, PlatformError> {
        Ok(Vec::new())
    }
}

impl WindowDetector for NoopPlatform {
    fn snapshot_windows(&self) -> Result<WindowSnapshot, PlatformError> {
        Ok(WindowSnapshot::default())
    }
}

impl UiElementDetector for NoopPlatform {
    fn hit_test_element(&self, _: LogicalPoint) -> Result<Option<LogicalRect>, PlatformError> {
        Ok(None)
    }
}

struct MockOcrEngine;

impl OcrEngine for MockOcrEngine {
    fn recognize_rgba(&self, _: &[u8], _: PhysicalSize) -> Result<Vec<OcrBlock>, PlatformError> {
        Ok(vec![
            OcrBlock {
                text: "Hello".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.35, 0.15),
                confidence: 0.99,
            },
            OcrBlock {
                text: "Captr".to_string(),
                normalized_bounds: LogicalRect::new(0.5, 0.1, 0.35, 0.15),
                confidence: 0.98,
            },
            OcrBlock {
                text: "Stage 4 OCR".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.45, 0.7, 0.18),
                confidence: 0.97,
            },
        ])
    }
}

impl WindowOverlayExt for NoopPlatform {
    fn configure_window(
        &self,
        _: RawWindowHandle,
        _: OverlayWindowMode,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl PermissionChecker for NoopPlatform {
    fn screen_recording_status(&self) -> PermissionStatus {
        PermissionStatus::Granted
    }
    fn request_screen_recording(&self) -> Result<(), PlatformError> {
        Ok(())
    }
    fn accessibility_status(&self) -> PermissionStatus {
        PermissionStatus::Denied
    }
    fn request_accessibility(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl TextRasterizer for NoopPlatform {
    fn composite_text_annotations(
        &self,
        _image: &mut captr_core::image::RgbaImageData,
        _selection_origin: LogicalPoint,
        _scale_factor: f64,
        _annotations: &[captr_core::annotation::AnnotationShape],
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

fn mock_services() -> (PlatformServices, Arc<MockClipboard>) {
    let clipboard = Arc::new(MockClipboard::default());
    let noop = Arc::new(NoopPlatform);
    let services = PlatformServices {
        capturer: noop.clone(),
        windows: noop.clone(),
        ui_elements: noop.clone(),
        ocr: Arc::new(MockOcrEngine),
        text_rasterizer: noop.clone(),
        clipboard: clipboard.clone(),
        overlay: noop.clone(),
        permissions: noop,
    };
    (services, clipboard)
}

/// Generates a realistic 1280x800 desktop wallpaper + two mock app windows so
/// visual snapshots clearly expose contrast, cutouts, loupe pixels, and toolbar edges.
fn synthetic_desktop_frame() -> (CapturedFrame, WindowSnapshot) {
    let width = 1280u32;
    let height = 800u32;
    let mut rgba = vec![0u8; (width * height * 4) as usize];

    for y in 0..height {
        for x in 0..width {
            // Soft macOS-like dusk gradient wallpaper
            let r = (35.0 + (x as f32 / width as f32) * 55.0) as u8;
            let g = (48.0 + (y as f32 / height as f32) * 65.0) as u8;
            let b = (92.0 + (x as f32 / width as f32) * 70.0) as u8;
            let idx = ((y * width + x) * 4) as usize;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    // Mock Window 1: Dark IDE window at (140, 110, 620, 440)
    fill_mock_rect(&mut rgba, width, 140, 110, 620, 440, [24, 28, 38, 255]);
    fill_mock_rect(&mut rgba, width, 140, 110, 620, 32, [38, 43, 56, 255]);
    // Fake colorful syntax lines inside IDE
    for row in 0..10 {
        let y = 166 + row * 32;
        fill_mock_rect(&mut rgba, width, 172, y, 90, 10, [96, 165, 250, 255]);
        fill_mock_rect(
            &mut rgba,
            width,
            276,
            y,
            160 + (row % 3) * 45,
            10,
            [226, 232, 240, 255],
        );
        fill_mock_rect(&mut rgba, width, 540, y, 80, 10, [52, 211, 153, 255]);
    }

    // Mock Window 2: Light browser card at (790, 240, 410, 480)
    fill_mock_rect(&mut rgba, width, 790, 240, 410, 480, [248, 250, 252, 255]);
    fill_mock_rect(&mut rgba, width, 790, 240, 410, 36, [226, 232, 240, 255]);
    fill_mock_rect(&mut rgba, width, 820, 305, 350, 120, [56, 189, 248, 255]);
    fill_mock_rect(&mut rgba, width, 820, 448, 260, 16, [51, 65, 85, 255]);
    fill_mock_rect(&mut rgba, width, 820, 478, 310, 14, [100, 116, 139, 255]);

    let display = DisplayInfo {
        id: 1,
        bounds: LogicalRect::new(0.0, 0.0, f64::from(width), f64::from(height)),
        scale_factor: 1.0,
        is_primary: true,
    };

    let frame = CapturedFrame::from_rgba(display, PhysicalSize::new(width, height), rgba);

    let snapshot = WindowSnapshot::new(vec![
        WindowInfo {
            id: 101,
            owner_pid: 500,
            owner_name: "Code".to_string(),
            title: "overlay/mod.rs".to_string(),
            bounds: LogicalRect::new(140.0, 110.0, 620.0, 440.0),
            layer: 0,
            is_on_screen: true,
        },
        WindowInfo {
            id: 102,
            owner_pid: 501,
            owner_name: "Safari".to_string(),
            title: "Captr Docs".to_string(),
            bounds: LogicalRect::new(790.0, 240.0, 410.0, 480.0),
            layer: 0,
            is_on_screen: true,
        },
    ]);

    (frame, snapshot)
}

fn fill_mock_rect(rgba: &mut [u8], stride_px: u32, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
    for py in y..(y + h) {
        for px in x..(x + w) {
            let idx = ((py * stride_px + px) * 4) as usize;
            if let Some(slot) = rgba.get_mut(idx..idx + 4) {
                slot.copy_from_slice(&color);
            }
        }
    }
}

fn maybe_save_snapshot(
    cx: &mut VisualTestAppContext,
    window: gpui_kit::AnyWindowHandle,
    name: &str,
) {
    let Ok(dir) = std::env::var("CAPTR_E2E_SNAPSHOT_DIR") else {
        return;
    };
    let img = cx
        .capture_screenshot(window)
        .expect("Metal capture_screenshot should succeed");
    let path = PathBuf::from(dir).join(name);
    let size = PhysicalSize::new(img.width(), img.height());
    save_rgba_as_png(img.as_raw(), size, &path).expect("saving E2E snapshot PNG should succeed");
}

fn send_move(cx: &mut VisualTestAppContext, window: gpui_kit::AnyWindowHandle, x: f32, y: f32) {
    cx.simulate_mouse_move(window, point(px(x), px(y)), None, Modifiers::none());
    cx.run_until_parked();
}

fn send_drag(
    cx: &mut VisualTestAppContext,
    window: gpui_kit::AnyWindowHandle,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) {
    cx.simulate_mouse_down(
        window,
        point(px(x1), px(y1)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        window,
        point(px(x2), px(y2)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        window,
        point(px(x2), px(y2)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
}

fn send_click(cx: &mut VisualTestAppContext, window: gpui_kit::AnyWindowHandle, x: f32, y: f32) {
    send_drag(cx, window, x, y, x, y);
}

fn main() {
    #[cfg(target_os = "macos")]
    {
        e2e_overlay_visual_and_interaction_flows();
        e2e_multimonitor_loupe_exclusivity_and_fullscreen_toolbar();
        e2e_stage4_ocr_and_smart_pin_flows();
        e2e_stage_c_spotlight_and_adaptive_theme();
    }
}

#[cfg(target_os = "macos")]
fn e2e_overlay_visual_and_interaction_flows() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, clipboard) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let pin_registry = PinWindowRegistry::default();
    let settings = SharedSettings::default();

    let window_handle: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image,
                    Arc::new(snapshot),
                    services,
                    registry.clone(),
                    pin_registry,
                    settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open_offscreen_window should succeed")
        .into();
    registry.register(1, window_handle, None);
    cx.run_until_parked();

    // 1. Hover over an edge of a syntax bar inside the mock IDE window so the
    // circular pixel loupe clearly displays contrasting magnified pixels.
    send_move(&mut cx, window_handle, 276.0, 232.0);
    maybe_save_snapshot(&mut cx, window_handle, "01_hover_snap.png");

    // Verify pressing 'c' copies hovered pixel hex color to mock clipboard.
    cx.dispatch_keystroke(window_handle, Keystroke::parse("c").unwrap());
    cx.run_until_parked();
    assert!(
        clipboard
            .last_text
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|s| s.starts_with('#') && s.len() == 7),
        "pressing 'c' should copy a #RRGGBB hex string"
    );

    // 2. Single-click to lock Smart Snap selection -> 8 handles + inline frosted-glass toolbar.
    send_click(&mut cx, window_handle, 290.0, 235.0);
    maybe_save_snapshot(&mut cx, window_handle, "02_selected_toolbar.png");

    // 3. Activate Arrow, Rect, and Mosaic tools via view methods and draw live annotations.
    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Arrow, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    send_drag(&mut cx, window_handle, 220.0, 240.0, 470.0, 340.0);

    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Rectangle, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    send_drag(&mut cx, window_handle, 485.0, 280.0, 680.0, 410.0);

    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Mosaic, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    send_drag(&mut cx, window_handle, 170.0, 420.0, 390.0, 500.0);

    // Switch back to Arrow tool so the expanded color/stroke toolbar is visible in snapshot 3.
    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Arrow, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    maybe_save_snapshot(
        &mut cx,
        window_handle,
        "03_annotations_and_expanded_toolbar.png",
    );

    // 4. Press Enter to copy composited image to mock clipboard and verify exact cropped size.
    cx.dispatch_keystroke(window_handle, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();

    let copied = clipboard.last_image.lock().unwrap().clone();
    let (copied_size, copied_rgba) = copied.expect("Enter should copy composited RGBA image");
    assert_eq!(copied_size, PhysicalSize::new(620, 440));
    assert_eq!(copied_rgba.len(), 620 * 440 * 4);
}

#[cfg(target_os = "macos")]
fn e2e_multimonitor_loupe_exclusivity_and_fullscreen_toolbar() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame1, _) = synthetic_desktop_frame();
    let mut frame2 = frame1.clone();
    frame2.display.id = 2;
    frame2.display.is_primary = false;
    frame2.display.bounds.x = 1280.0;

    // Full-screen window covering 100% of display 1 (1280 x 800).
    let fullscreen_snapshot = Arc::new(WindowSnapshot::new(vec![WindowInfo {
        id: 201,
        owner_pid: 600,
        owner_name: "Browser".to_string(),
        title: "Full Screen Page".to_string(),
        bounds: LogicalRect::new(0.0, 0.0, 1280.0, 800.0),
        layer: 0,
        is_on_screen: true,
    }]));

    let render1 = build_render_image(&frame1.pixels, frame1.size);
    let render2 = build_render_image(&frame2.pixels, frame2.size);
    let (services, _) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let pin_registry = PinWindowRegistry::default();
    let settings = SharedSettings::default();

    let win1: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame1.display,
                    frame1.size,
                    render1,
                    Arc::clone(&fullscreen_snapshot),
                    services.clone(),
                    registry.clone(),
                    pin_registry.clone(),
                    settings.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open display 1")
        .into();
    registry.register(1, win1, None);

    let win2: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame2.display,
                    frame2.size,
                    render2,
                    Arc::clone(&fullscreen_snapshot),
                    services,
                    registry.clone(),
                    pin_registry,
                    settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open display 2")
        .into();
    registry.register(2, win2, None);
    cx.run_until_parked();

    // Before pointer enters any display, neither display should claim active hover.
    assert!(!registry.is_active_display(1));
    assert!(!registry.is_active_display(2));

    // Moving cursor onto display 1 activates only display 1.
    send_move(&mut cx, win1, 500.0, 400.0);
    assert!(registry.is_active_display(1));
    assert!(!registry.is_active_display(2));

    // Moving cursor onto display 2 transfers active ownership exclusively to display 2.
    send_move(&mut cx, win2, 300.0, 300.0);
    assert!(!registry.is_active_display(1));
    assert!(registry.is_active_display(2));

    // Move back to display 1 and click to lock the 100% full-screen window.
    send_move(&mut cx, win1, 640.0, 400.0);
    send_click(&mut cx, win1, 640.0, 400.0);
    assert_eq!(registry.locked_display(), Some(1));

    // Snapshot display 1 to visually confirm the inline toolbar docks cleanly
    // INSIDE the bottom edge of the full-screen selection (never hidden below).
    maybe_save_snapshot(&mut cx, win1, "04_fullscreen_toolbar_inside.png");
    // Snapshot display 2 to confirm it stays cleanly dimmed with zero loupe.
    maybe_save_snapshot(&mut cx, win2, "05_inactive_monitor_no_loupe.png");
}

#[cfg(target_os = "macos")]
fn e2e_stage4_ocr_and_smart_pin_flows() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, clipboard) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let pin_registry = PinWindowRegistry::default();
    let settings = SharedSettings::default();

    let window_handle: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image.clone(),
                    Arc::new(snapshot),
                    services.clone(),
                    registry.clone(),
                    pin_registry.clone(),
                    settings.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open overlay for OCR test")
        .into();
    registry.register(1, window_handle, None);
    cx.run_until_parked();

    // Lock the IDE window selection at (140, 110, 620, 440).
    send_move(&mut cx, window_handle, 300.0, 250.0);
    send_click(&mut cx, window_handle, 300.0, 250.0);

    // Press 'o' to trigger in-selection OCR (runs MockOcrEngine on background executor).
    cx.dispatch_keystroke(window_handle, Keystroke::parse("o").unwrap());
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, window_handle, "06_in_selection_ocr.png");

    // Copy all recognized text via Cmd+C.
    cx.dispatch_keystroke(window_handle, Keystroke::parse("cmd-c").unwrap());
    cx.run_until_parked();
    assert_eq!(
        clipboard.last_text.lock().unwrap().as_deref(),
        Some("Hello Captr\nStage 4 OCR")
    );

    // Drag a marquee over only the bottom OCR box ("Stage 4 OCR") inside (140,110)-(760,550).
    // Normalized y=[0.45..0.63] -> logical y=[308..387].
    send_drag(&mut cx, window_handle, 180.0, 300.0, 600.0, 395.0);
    cx.dispatch_keystroke(window_handle, Keystroke::parse("cmd-c").unwrap());
    cx.run_until_parked();
    assert_eq!(
        clipboard.last_text.lock().unwrap().as_deref(),
        Some("Stage 4 OCR")
    );

    // Exercise SmartPinView directly in an offscreen Metal window:
    // zoom, opacity, and in-pin OCR copy.
    let pin_size = LogicalSize::new(320.0, 220.0);
    let pin_rgba = Arc::new(vec![200u8; 320 * 220 * 4]);
    let pin_phys = PhysicalSize::new(320, 220);
    let pin_img = build_render_image(&pin_rgba, pin_phys);
    let pin_id = pin_registry.allocate_id();

    let mut pin_entity = None;
    let pin_win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(320.0), px(220.0)), |window, cx| {
            let view = cx.new(|cx| {
                SmartPinView::new(
                    pin_id,
                    pin_rgba,
                    pin_phys,
                    pin_img,
                    pin_size,
                    services.clone(),
                    pin_registry.clone(),
                    ResolvedLanguage::En,
                    None,
                    window,
                    cx,
                )
            });
            pin_entity = Some(view.clone());
            view
        })
        .expect("open SmartPinView")
        .into();
    let entity = pin_entity.expect("pin entity created");
    pin_registry.register(pin_id, pin_win, entity.downgrade(), None);
    cx.run_until_parked();

    // Trigger OCR inside the Smart Pin and copy recognized text.
    cx.dispatch_keystroke(pin_win, Keystroke::parse("o").unwrap());
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, pin_win, "07_smart_pin_ocr.png");

    *clipboard.last_text.lock().unwrap() = None;
    cx.dispatch_keystroke(pin_win, Keystroke::parse("cmd-c").unwrap());
    cx.run_until_parked();
    assert_eq!(
        clipboard.last_text.lock().unwrap().as_deref(),
        Some("Hello Captr\nStage 4 OCR")
    );

    // First Esc exits OCR mode on SmartPinView; second Esc closes the pin cleanly.
    cx.dispatch_keystroke(pin_win, Keystroke::parse("escape").unwrap());
    cx.run_until_parked();
    assert!(!cx.read_entity(&entity, |pin, _| pin.state().is_ocr_active()));
    assert_eq!(pin_registry.count(), 1);

    cx.dispatch_keystroke(pin_win, Keystroke::parse("escape").unwrap());
    cx.run_until_parked();
    assert_eq!(pin_registry.count(), 0);

    // Render native macOS-style PreferencesView in both Light and Dark modes to
    // verify zero overflow and crisp contrast across themes.
    let light_settings = SharedSettings::in_memory(AppSettings {
        theme: captr_core::settings::ThemePreference::Light,
        language: LanguagePreference::English,
        ..AppSettings::default()
    });
    let prefs_reg = PreferencesWindowRegistry::default();
    let prefs_win_light: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(560.0), px(476.0)), |window, cx| {
            apply_theme_preference(light_settings.get().theme, Some(window), cx);
            cx.new(|cx| {
                PreferencesView::new(
                    light_settings,
                    services.clone(),
                    prefs_reg.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open Light PreferencesView")
        .into();
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, prefs_win_light, "08_preferences_light.png");

    let dark_settings = SharedSettings::in_memory(AppSettings {
        theme: captr_core::settings::ThemePreference::Dark,
        language: LanguagePreference::SimplifiedChinese,
        ui_element_snap: true,
        ..AppSettings::default()
    });
    let mut prefs_entity = None;
    let prefs_win_dark: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(560.0), px(468.0)), |window, cx| {
            apply_theme_preference(dark_settings.get().theme, Some(window), cx);
            let view =
                cx.new(|cx| PreferencesView::new(dark_settings, services, prefs_reg, window, cx));
            prefs_entity = Some(view.clone());
            view
        })
        .expect("open Dark PreferencesView")
        .into();
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, prefs_win_dark, "09_preferences_dark.png");

    let prefs = prefs_entity.expect("prefs entity created");
    cx.update_entity(&prefs, |view, cx| {
        view.select_tab(PreferencesTab::Permissions, cx);
    });
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, prefs_win_dark, "10_preferences_permissions.png");
}

#[cfg(target_os = "macos")]
fn e2e_stage_c_spotlight_and_adaptive_theme() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, clipboard) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let settings = SharedSettings::in_memory(AppSettings {
        theme: captr_core::settings::ThemePreference::Light,
        language: LanguagePreference::English,
        ..AppSettings::default()
    });
    let display_id = frame.display.id;
    let frame_w = frame.size.width as usize;
    let orig_pixels = frame.pixels.clone();

    let win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image,
                    Arc::new(snapshot),
                    services,
                    registry.clone(),
                    PinWindowRegistry::default(),
                    settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open offscreen Light overlay window")
        .into();
    registry.register(display_id, win, None);
    cx.run_until_parked();

    // Drag a freeform selection (100, 80) -> (500, 380).
    send_drag(&mut cx, win, 100.0, 80.0, 500.0, 380.0);

    // Activate Spotlight tool ('s') and draw a spotlight cutout (160, 140) -> (260, 240).
    cx.dispatch_keystroke(win, Keystroke::parse("s").unwrap());
    cx.run_until_parked();
    send_drag(&mut cx, win, 160.0, 140.0, 260.0, 240.0);
    maybe_save_snapshot(&mut cx, win, "11_light_chrome_spotlight.png");

    // Export selection via Enter and verify spotlight cutout vs dimmed background pixels.
    cx.dispatch_keystroke(win, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();

    let copied = clipboard.last_image.lock().unwrap().take();
    let (sel_size, rgba) = copied.expect("spotlight selection copied to clipboard");
    assert_eq!(sel_size.width, 400);
    assert_eq!(sel_size.height, 300);

    // Inside spotlight (relative to (100, 80), so (110, 110) -> desktop (210, 190))
    // must remain untouched vs `frame.pixels`, whereas outside spotlight (10, 10)
    // -> desktop (110, 90) must be dimmed by ~55% (keeping ~45% brightness).
    let inside_idx = (110 * 400 + 110) * 4;
    let orig_inside_idx = (190 * frame_w + 210) * 4;
    assert_eq!(
        &rgba[inside_idx..inside_idx + 3],
        &orig_pixels[orig_inside_idx..orig_inside_idx + 3],
        "inside spotlight pixel must remain untouched"
    );

    let outside_idx = (10 * 400 + 10) * 4;
    let orig_outside_idx = (90 * frame_w + 110) * 4;
    let orig_sum: u32 = orig_pixels[orig_outside_idx..orig_outside_idx + 3]
        .iter()
        .map(|&v| u32::from(v))
        .sum();
    let dimmed_sum: u32 = rgba[outside_idx..outside_idx + 3]
        .iter()
        .map(|&v| u32::from(v))
        .sum();
    assert!(
        dimmed_sum * 2 <= orig_sum,
        "expected outside spotlight pixel sum ({dimmed_sum}) to be dimmed to ~45% of original ({orig_sum})"
    );

    // Also verify Beautify mode ('b') expands exported dimensions by 2 * padding.
    let (srv2, cb2) = mock_services();
    let win2: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            let (f2, s2) = synthetic_desktop_frame();
            let r2 = build_render_image(&f2.pixels, f2.size);
            let reg2 = OverlayWindowRegistry::default();
            cx.new(|cx| {
                CaptureOverlayView::new(
                    f2.display,
                    f2.size,
                    r2,
                    Arc::new(s2),
                    srv2,
                    reg2,
                    PinWindowRegistry::default(),
                    SharedSettings::in_memory(AppSettings::default()),
                    window,
                    cx,
                )
            })
        })
        .expect("open Beautify overlay window")
        .into();
    cx.run_until_parked();
    send_drag(&mut cx, win2, 100.0, 80.0, 500.0, 380.0);
    cx.dispatch_keystroke(win2, Keystroke::parse("b").unwrap());
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, win2, "12_beautify_preview.png");
    cx.dispatch_keystroke(win2, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();

    let (b_size, _) = cb2
        .last_image
        .lock()
        .unwrap()
        .take()
        .expect("beautified selection copied to clipboard");
    assert_eq!(b_size.width, 480);
    assert_eq!(b_size.height, 380);

    // Verify custom ToolbarConfig (only 3 tools) renders compactly without panics.
    let (srv3, _) = mock_services();
    let custom_settings = SharedSettings::in_memory(AppSettings {
        toolbar: captr_core::settings::ToolbarConfig {
            visible_tools: vec![
                captr_core::settings::ToolbarToolId::Arrow,
                captr_core::settings::ToolbarToolId::Rectangle,
                captr_core::settings::ToolbarToolId::Text,
            ],
        },
        ..AppSettings::default()
    });
    let win3: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            let (f3, s3) = synthetic_desktop_frame();
            let r3 = build_render_image(&f3.pixels, f3.size);
            let reg3 = OverlayWindowRegistry::default();
            cx.new(|cx| {
                CaptureOverlayView::new(
                    f3.display,
                    f3.size,
                    r3,
                    Arc::new(s3),
                    srv3,
                    reg3,
                    PinWindowRegistry::default(),
                    custom_settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open custom-toolbar overlay window")
        .into();
    cx.run_until_parked();
    send_drag(&mut cx, win3, 100.0, 80.0, 500.0, 380.0);
    maybe_save_snapshot(&mut cx, win3, "13_custom_toolbar.png");
}
