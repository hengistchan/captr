//! Offline macOS OCR engine powered by Apple Vision (`VNRecognizeTextRequest`).
//!
//! Designed to run off the main thread so UI rendering remains 120fps while
//! Vision performs neural text recognition on Retina image buffers.

use std::ffi::c_void;

use captr_core::coords::PhysicalSize;
use captr_core::ocr::vision_normalized_to_top_left;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSArray, NSDictionary};
use objc2_vision::{
    VNImageOption, VNImageRequestHandler, VNRecognizeTextRequest, VNRequest,
    VNRequestTextRecognitionLevel,
};

use crate::error::PlatformError;
use crate::traits::{OcrBlock, OcrEngine};

/// macOS offline [`OcrEngine`] backed by Apple Vision `VNRecognizeTextRequest`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacVisionOcrEngine;

impl OcrEngine for MacVisionOcrEngine {
    fn recognize_rgba(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> Result<Vec<OcrBlock>, PlatformError> {
        if size.width == 0 || size.height == 0 {
            return Ok(Vec::new());
        }

        let cg_image = rgba_to_cg_image(rgba, size)?;

        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);
        request.setAutomaticallyDetectsLanguage(true);

        let options: Retained<NSDictionary<VNImageOption, AnyObject>> = NSDictionary::new();
        // SAFETY: `cg_image` and `options` are valid retained CoreGraphics / Foundation objects.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &cg_image,
                &options,
            )
        };

        let request_ref: &VNRequest = &request;
        let requests: Retained<NSArray<VNRequest>> = NSArray::from_slice(&[request_ref]);

        handler
            .performRequests_error(&requests)
            .map_err(|err| PlatformError::Backend(format!("Vision OCR failed: {err}")))?;

        let Some(observations) = request.results() else {
            return Ok(Vec::new());
        };

        let mut blocks = Vec::with_capacity(observations.len());
        for obs in observations.iter() {
            let candidates = obs.topCandidates(1);
            let Some(best) = candidates.firstObject() else {
                continue;
            };
            let text = best.string().to_string();
            if text.trim().is_empty() {
                continue;
            }
            let confidence = best.confidence();
            // SAFETY: `boundingBox()` returns the normalized bottom-left CGRect in `[0, 1]`.
            let bbox = unsafe { obs.boundingBox() };
            let normalized_bounds = vision_normalized_to_top_left(
                bbox.origin.x,
                bbox.origin.y,
                bbox.size.width,
                bbox.size.height,
            );
            blocks.push(OcrBlock {
                text,
                normalized_bounds,
                confidence,
            });
        }

        Ok(blocks)
    }
}

fn rgba_to_cg_image(rgba: &[u8], size: PhysicalSize) -> Result<CFRetained<CGImage>, PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("OCR image row stride overflow".to_string()))?;
    let expected_len = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| PlatformError::Backend("OCR image buffer size overflow".to_string()))?;
    if rgba.len() < expected_len {
        return Err(PlatformError::Backend(format!(
            "OCR RGBA buffer too small: got {}, expected {expected_len}",
            rgba.len()
        )));
    }

    let mut owned = rgba[..expected_len].to_vec();
    let color_space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| PlatformError::Backend("failed to create RGB CGColorSpace".to_string()))?;
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    // SAFETY: `owned` has exact capacity `bytes_per_row * height` and stays
    // alive until after `CGBitmapContextCreateImage` copies out the immutable `CGImage`.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_ocr_handles_empty_and_blank_rgba_buffers_without_error() {
        let engine = MacVisionOcrEngine;

        // Zero-sized buffer returns empty cleanly.
        let empty = engine.recognize_rgba(&[], PhysicalSize::new(0, 0));
        assert!(empty.is_ok());
        assert!(empty.unwrap_or_default().is_empty());

        // Real 128x64 solid white RGBA buffer executes the full Apple Vision
        // pipeline off the main thread without Obj-C exceptions or crashes.
        let size = PhysicalSize::new(128, 64);
        let rgba = vec![255u8; (size.width * size.height * 4) as usize];
        let result = engine.recognize_rgba(&rgba, size);
        assert!(result.is_ok(), "Apple Vision OCR failed: {result:?}");
    }
}
