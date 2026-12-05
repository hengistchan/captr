//! macOS 15+ screen frame capture via `ScreenCaptureKit` (`SCShareableContent` +
//! `SCScreenshotManager`).

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use captr_core::coords::{DisplayInfo, LogicalRect, PhysicalSize};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDirectDisplayID, CGDisplayBounds,
    CGDisplayCopyDisplayMode, CGDisplayIsMain, CGDisplayMode, CGGetActiveDisplayList, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
    SCWindow,
};

use crate::error::PlatformError;
use crate::traits::{CapturedFrame, ScreenCapturer};

const MAX_DISPLAYS: u32 = 16;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

/// macOS 15+ [`ScreenCapturer`] backed by `ScreenCaptureKit`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacScreenCapturer;

impl ScreenCapturer for MacScreenCapturer {
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        let mut display_ids = [0u32; MAX_DISPLAYS as usize];
        let mut count: u32 = 0;

        // SAFETY: `display_ids` has capacity `MAX_DISPLAYS` and `count` is a valid out-pointer.
        let err =
            unsafe { CGGetActiveDisplayList(MAX_DISPLAYS, display_ids.as_mut_ptr(), &mut count) };
        if err != objc2_core_graphics::CGError::Success {
            return Err(PlatformError::Backend(format!(
                "CGGetActiveDisplayList failed with code {err:?}"
            )));
        }

        let mut displays = Vec::with_capacity(count as usize);
        for &display_id in &display_ids[..count as usize] {
            let bounds = CGDisplayBounds(display_id);
            let scale_factor = query_display_scale_factor(display_id, bounds.size.width);
            displays.push(DisplayInfo {
                id: display_id,
                bounds: LogicalRect::new(
                    bounds.origin.x,
                    bounds.origin.y,
                    bounds.size.width,
                    bounds.size.height,
                ),
                scale_factor,
                is_primary: CGDisplayIsMain(display_id),
            });
        }
        Ok(displays)
    }

    fn capture_all_displays(&self) -> Result<Vec<CapturedFrame>, PlatformError> {
        let display_infos = self.list_displays()?;
        let shareable = fetch_shareable_content()?;
        // SAFETY: `SCShareableContent::displays` returns a retained `NSArray<SCDisplay>`.
        let sc_displays = unsafe { shareable.displays() };
        let empty_windows: Retained<NSArray<SCWindow>> = NSArray::new();

        let mut pending = Vec::with_capacity(display_infos.len());
        for info in display_infos {
            let Some(sc_display) = find_sc_display(&sc_displays, info.id) else {
                tracing::warn!(
                    display_id = info.id,
                    "SCDisplay not found in shareable content"
                );
                continue;
            };
            let physical = info
                .physical_size()
                .map_err(|err| PlatformError::Backend(err.to_string()))?;

            // Dispatch all ScreenCaptureKit screenshot requests concurrently so
            // multi-monitor freeze latency is max(t_i) instead of sum(t_i).
            let rx = dispatch_display_capture(&sc_display, &empty_windows, physical);
            pending.push((info, physical, rx));
        }

        let mut captured_images = Vec::with_capacity(pending.len());
        for (info, physical, rx) in pending {
            let cg_image = rx
                .recv_timeout(CAPTURE_TIMEOUT)
                .map_err(|_| {
                    PlatformError::Backend("timed out waiting for SCScreenshotManager".to_string())
                })?
                .map_err(PlatformError::Backend)?;
            captured_images.push((info, physical, cg_image));
        }

        // Convert CGImages into tightly packed RGBA8 buffers in parallel across cores.
        let frames: Vec<CapturedFrame> = std::thread::scope(|scope| {
            let handles: Vec<_> = captured_images
                .into_iter()
                .map(|(info, physical, cg_image)| {
                    scope.spawn(move || {
                        let rgba = cg_image_to_rgba(&cg_image, physical)?;
                        Ok::<CapturedFrame, PlatformError>(CapturedFrame {
                            display: info,
                            size: physical,
                            rgba,
                        })
                    })
                })
                .collect();

            let mut out = Vec::with_capacity(handles.len());
            for handle in handles {
                match handle.join() {
                    Ok(Ok(frame)) => out.push(frame),
                    Ok(Err(err)) => return Err(err),
                    Err(_) => {
                        return Err(PlatformError::Backend(
                            "display RGBA conversion thread panicked".to_string(),
                        ));
                    }
                }
            }
            Ok(out)
        })?;

        if frames.is_empty() {
            return Err(PlatformError::Backend(
                "no displays were captured by ScreenCaptureKit".to_string(),
            ));
        }

        Ok(frames)
    }
}

fn query_display_scale_factor(display_id: CGDirectDisplayID, logical_width: f64) -> f64 {
    if logical_width <= 0.0 {
        return 1.0;
    }
    let Some(mode) = CGDisplayCopyDisplayMode(display_id) else {
        return 1.0;
    };
    let pixel_w = CGDisplayMode::pixel_width(Some(&mode)) as f64;
    let scale = (pixel_w / logical_width).max(1.0);
    // Snap common integer scales cleanly to avoid float drift (e.g. 1.9999 -> 2.0).
    if (scale - scale.round()).abs() < 0.01 {
        scale.round()
    } else {
        scale
    }
}

fn find_sc_display(
    sc_displays: &NSArray<SCDisplay>,
    target_id: CGDirectDisplayID,
) -> Option<Retained<SCDisplay>> {
    for display in sc_displays.iter() {
        // SAFETY: `SCDisplay::displayID` is a read-only getter returning `CGDirectDisplayID`.
        let id = unsafe { display.displayID() };
        if id == target_id {
            return Some(display);
        }
    }
    None
}

fn fetch_shareable_content() -> Result<Retained<SCShareableContent>, PlatformError> {
    let (tx, rx) = mpsc::channel::<Result<Retained<SCShareableContent>, String>>();

    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = if !error.is_null() {
                // SAFETY: `error` is non-null and valid for the duration of this completion callback.
                let err_ref = unsafe { &*error };
                Err(err_ref.localizedDescription().to_string())
            } else if !content.is_null() {
                // SAFETY: `content` is a valid Objective-C object pointer; `retain` increments its refcount.
                match unsafe { Retained::retain(content) } {
                    Some(retained) => Ok(retained),
                    None => Err("failed to retain SCShareableContent".to_string()),
                }
            } else {
                Err("SCShareableContent callback returned neither content nor error".to_string())
            };
            let _ = tx.send(result);
        },
    );

    // SAFETY: `block` is a valid Objective-C completion block matching the method signature.
    unsafe {
        SCShareableContent::getShareableContentWithCompletionHandler(&block);
    }

    rx.recv_timeout(CAPTURE_TIMEOUT)
        .map_err(|_| {
            PlatformError::Backend("timed out waiting for SCShareableContent".to_string())
        })?
        .map_err(PlatformError::Backend)
}

fn dispatch_display_capture(
    display: &SCDisplay,
    excluding_windows: &NSArray<SCWindow>,
    physical: PhysicalSize,
) -> mpsc::Receiver<Result<CFRetained<CGImage>, String>> {
    // SAFETY: `SCContentFilter` and `SCStreamConfiguration` are initialized with
    // valid Objective-C objects and positive pixel dimensions.
    let (filter, config) = unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            display,
            excluding_windows,
        );
        let config = SCStreamConfiguration::new();
        config.setWidth(physical.width as usize);
        config.setHeight(physical.height as usize);
        config.setShowsCursor(false);
        (filter, config)
    };

    let (tx, rx) = mpsc::channel::<Result<CFRetained<CGImage>, String>>();

    let block = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let result = if !error.is_null() {
            // SAFETY: `error` is non-null and valid for the duration of this completion callback.
            let err_ref = unsafe { &*error };
            Err(err_ref.localizedDescription().to_string())
        } else if !image.is_null() {
            // SAFETY: `image` is a valid non-null `CGImageRef` owned by the caller;
            // we retain it so it outlives the completion handler.
            let non_null = std::ptr::NonNull::new(image);
            match non_null.map(|ptr| unsafe { CFRetained::retain(ptr) }) {
                Some(retained) => Ok(retained),
                None => Err("CGImage pointer was null".to_string()),
            }
        } else {
            Err("SCScreenshotManager returned neither CGImage nor error".to_string())
        };
        let _ = tx.send(result);
    });

    // SAFETY: `filter`, `config`, and `block` are valid for the async ScreenCaptureKit call.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&block),
        );
    }

    rx
}

fn cg_image_to_rgba(image: &CGImage, size: PhysicalSize) -> Result<Vec<u8>, PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("image row stride overflow".to_string()))?;
    let total_bytes = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| PlatformError::Backend("image buffer size overflow".to_string()))?;

    let mut rgba = vec![0u8; total_bytes];
    let color_space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| PlatformError::Backend("failed to create RGB CGColorSpace".to_string()))?;
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    // SAFETY: `rgba` has exact capacity `bytes_per_row * height` and lives for
    // the entire lifetime of `ctx`, which is dropped before returning `rgba`.
    let ctx = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
        )
    }
    .ok_or_else(|| PlatformError::Backend("CGBitmapContextCreate returned null".to_string()))?;

    let rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(size.width as f64, size.height as f64),
    );
    CGContext::draw_image(Some(&ctx), rect, Some(image));
    drop(ctx);

    Ok(rgba)
}
