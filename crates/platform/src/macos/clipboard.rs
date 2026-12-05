//! macOS clipboard (`NSPasteboard`) and PNG file export utilities.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use captr_core::coords::PhysicalSize;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString};
use objc2_foundation::{NSData, NSString};

use crate::error::PlatformError;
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

/// Encodes an RGBA8 buffer to PNG bytes in memory.
pub fn encode_rgba_to_png(rgba: &[u8], size: PhysicalSize) -> Result<Vec<u8>, PlatformError> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, size.width, size.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|err| PlatformError::Backend(format!("PNG header error: {err}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|err| PlatformError::Backend(format!("PNG encode error: {err}")))?;
    }
    Ok(out)
}

/// Writes an RGBA8 buffer to `path` as a PNG file.
pub fn save_rgba_as_png(rgba: &[u8], size: PhysicalSize, path: &Path) -> Result<(), PlatformError> {
    let file = File::create(path).map_err(|err| {
        PlatformError::Backend(format!("failed to create {}: {err}", path.display()))
    })?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), size.width, size.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|err| PlatformError::Backend(format!("PNG header error: {err}")))?;
    writer
        .write_image_data(rgba)
        .map_err(|err| PlatformError::Backend(format!("PNG write error: {err}")))?;
    Ok(())
}
