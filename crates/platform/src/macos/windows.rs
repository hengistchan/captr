//! Fast in-memory desktop window snapshot via `CGWindowListCopyWindowInfo`.

use std::ffi::c_void;

use captr_core::coords::LogicalRect;
use captr_core::window::{WindowInfo, WindowSnapshot};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFNumberType, CFRetained, CFString, CGRect,
    ConcreteType,
};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGNullWindowID,
};

use crate::error::PlatformError;
use crate::traits::WindowDetector;

/// macOS [`WindowDetector`] using `CGWindowListCopyWindowInfo`.
///
/// Requires zero Accessibility permissions; called once when capture triggers
/// so mouse-move Smart Snap runs purely in memory at 120fps.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacWindowDetector;

impl WindowDetector for MacWindowDetector {
    fn snapshot_windows(&self) -> Result<WindowSnapshot, PlatformError> {
        let options =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID).ok_or_else(|| {
            PlatformError::Backend("CGWindowListCopyWindowInfo returned null".to_string())
        })?;

        let count = list.count();
        let mut windows = Vec::with_capacity(count as usize);

        for index in 0..count {
            // SAFETY: `index < list.count()`, and `CGWindowListCopyWindowInfo` returns
            // an array whose elements are `CFDictionary` instances.
            let raw_ptr = unsafe { list.value_at_index(index) };
            if raw_ptr.is_null() {
                continue;
            }
            // SAFETY: Each entry in `CGWindowListCopyWindowInfo` is a valid `CFDictionary`.
            let dict = unsafe { &*raw_ptr.cast::<CFDictionary>() };

            let layer = dict_i32(dict, "kCGWindowLayer").unwrap_or(0);
            // Keep standard desktop windows (layer 0) and floating panels, skipping
            // menu bar / Dock / screensaver chrome layers.
            if layer != 0 {
                continue;
            }

            let Some(bounds) = dict_rect(dict, "kCGWindowBounds") else {
                continue;
            };
            if bounds.is_empty() {
                continue;
            }

            let id = dict_i32(dict, "kCGWindowNumber").unwrap_or(0).max(0) as u32;
            let owner_pid = dict_i32(dict, "kCGWindowOwnerPID").unwrap_or(0);
            let owner_name = dict_string(dict, "kCGWindowOwnerName").unwrap_or_default();
            let title = dict_string(dict, "kCGWindowName").unwrap_or_default();
            let is_on_screen = dict_bool(dict, "kCGWindowIsOnscreen").unwrap_or(true);

            windows.push(WindowInfo {
                id,
                owner_pid,
                owner_name,
                title,
                bounds,
                layer,
                is_on_screen,
            });
        }

        // Explicitly drop `list` to silence unused-variable warnings on `CFArray`.
        let _: CFRetained<CFArray> = list;
        Ok(WindowSnapshot::new(windows))
    }
}

fn dict_value(dict: &CFDictionary, key: &'static str) -> Option<*const c_void> {
    let cf_key = CFString::from_static_str(key);
    // SAFETY: `cf_key` is a valid `CFString` key; `dict` is a valid `CFDictionary`.
    let val = unsafe { dict.value(CFRetained::as_ptr(&cf_key).as_ptr().cast()) };
    (!val.is_null()).then_some(val)
}

fn dict_i32(dict: &CFDictionary, key: &'static str) -> Option<i32> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: Caller requests an integer property from the CGWindow dictionary;
    // verify the CoreFoundation runtime type ID before reading as `CFNumber`.
    let num = unsafe { &*ptr.cast::<CFNumber>() };
    if objc2_core_foundation::CFGetTypeID(Some(num)) != CFNumber::type_id() {
        return None;
    }
    let mut out: i32 = 0;
    // SAFETY: `out` is a valid mutable `i32` matching `CFNumberType::SInt32Type`.
    let ok = unsafe {
        num.value(
            CFNumberType::SInt32Type,
            std::ptr::from_mut(&mut out).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

fn dict_bool(dict: &CFDictionary, key: &'static str) -> Option<bool> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: Caller requests a boolean property (`kCGWindowIsOnscreen`);
    // verify runtime type ID before reading as `CFBoolean`.
    let boolean = unsafe { &*ptr.cast::<CFBoolean>() };
    if objc2_core_foundation::CFGetTypeID(Some(boolean)) != CFBoolean::type_id() {
        return None;
    }
    Some(boolean.value())
}

fn dict_string(dict: &CFDictionary, key: &'static str) -> Option<String> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: Caller requests a string property (`kCGWindowOwnerName` / `kCGWindowName`);
    // verify runtime type ID before reading as `CFString`.
    let cf_str = unsafe { &*ptr.cast::<CFString>() };
    if objc2_core_foundation::CFGetTypeID(Some(cf_str)) != CFString::type_id() {
        return None;
    }
    Some(cf_str.to_string())
}

fn dict_rect(dict: &CFDictionary, key: &'static str) -> Option<LogicalRect> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: `kCGWindowBounds` is a `CFDictionary` representing a `CGRect`.
    let bounds_dict = unsafe { &*ptr.cast::<CFDictionary>() };
    if objc2_core_foundation::CFGetTypeID(Some(bounds_dict)) != CFDictionary::type_id() {
        return None;
    }
    let mut rect = CGRect::default();
    // SAFETY: `rect` is a valid mutable `CGRect` out-pointer.
    let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds_dict), &mut rect) };
    ok.then(|| {
        LogicalRect::new(
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        )
    })
}
