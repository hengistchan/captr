//! macOS clipboard (`NSPasteboard`) provider.

use captr_core::coords::PhysicalSize;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString};
use objc2_foundation::{NSData, NSString};

use crate::error::PlatformError;
use crate::export::encode_rgba_to_png;
use crate::traits::ClipboardProvider;

/// macOS [`ClipboardProvider`] backed by `NSPasteboard::generalPasteboard()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacClipboardProvider;

impl ClipboardProvider for MacClipboardProvider {
    fn write_image_rgba(&self, rgba: &[u8], size: PhysicalSize) -> Result<(), PlatformError> {
        let png_bytes = encode_rgba_to_png(rgba, size)?;
        let data = NSData::with_bytes(&png_bytes);
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        // SAFETY: `NSPasteboardTypePNG` is a valid global AppKit pasteboard type constant.
        let ok = unsafe { pasteboard.setData_forType(Some(&data), NSPasteboardTypePNG) };
        if ok {
            Ok(())
        } else {
            Err(PlatformError::Backend(
                "NSPasteboard refused PNG image data".to_string(),
            ))
        }
    }

    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        let ns_str = NSString::from_str(text);
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        // SAFETY: `NSPasteboardTypeString` is a valid global AppKit pasteboard type constant.
        let ok = unsafe { pasteboard.setString_forType(&ns_str, NSPasteboardTypeString) };
        if ok {
            Ok(())
        } else {
            Err(PlatformError::Backend(
                "NSPasteboard refused UTF-8 string".to_string(),
            ))
        }
    }
}
