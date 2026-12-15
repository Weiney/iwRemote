use std::ffi::{c_char, c_void, CStr};
use std::ptr::null;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;
const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;
pub(super) const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
pub(super) const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct CgPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct CgSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct CgRect {
    pub origin: CgPoint,
    pub size: CgSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub(super) fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32)
        -> *const c_void;
    pub(super) fn CGRectMakeWithDictionaryRepresentation(
        dict: *const c_void,
        rect: *mut CgRect,
    ) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    pub(super) fn CFGetTypeID(cf: *const c_void) -> usize;
    pub(super) fn CFArrayGetTypeID() -> usize;
    pub(super) fn CFArrayGetCount(the_array: *const c_void) -> isize;
    pub(super) fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
    pub(super) fn CFDictionaryGetValue(
        the_dict: *const c_void,
        key: *const c_void,
    ) -> *const c_void;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetLength(the_string: *const c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(
        the_string: *const c_void,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> bool;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
}

pub(super) struct CfGuard(pub(super) *const c_void);

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: [Category 12 — Resource Ownership] `self.0` is a +1 retained CoreFoundation
            // object returned by `CGWindowListCopyWindowInfo` or `CFStringCreateWithCString`.
            unsafe { CFRelease(self.0) };
        }
    }
}

pub(super) fn cf_guard(ptr: *const c_void) -> Option<CfGuard> {
    (!ptr.is_null()).then_some(CfGuard(ptr))
}

pub(super) fn cf_str(s: &CStr) -> Option<CfGuard> {
    // SAFETY: [Category 8 — FFI] `s` is a valid NUL-terminated static C string literal.
    cf_guard(unsafe { CFStringCreateWithCString(null(), s.as_ptr(), K_CF_STRING_ENCODING_UTF8) })
}

pub(super) fn read_cf_string(val: *const c_void) -> Option<String> {
    if val.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `val` is a non-null borrowed CFTypeRef verified as CFString.
    unsafe {
        if CFGetTypeID(val) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(val);
        let max_bytes = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max_bytes <= 1 {
            return Some(String::new());
        }
        let mut buf = vec![0 as c_char; usize::try_from(max_bytes).ok()?];
        if !CFStringGetCString(val, buf.as_mut_ptr(), max_bytes, K_CF_STRING_ENCODING_UTF8) {
            return None;
        }
        Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
    }
}

pub(super) fn read_cf_i32(val: *const c_void) -> Option<i32> {
    if val.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `val` is verified as CFNumber before unpacking `i32`.
    unsafe {
        if CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out = 0i32;
        CFNumberGetValue(val, K_CF_NUMBER_SINT32_TYPE, (&mut out as *mut i32).cast()).then_some(out)
    }
}

pub(super) fn read_cf_u32(val: *const c_void) -> Option<u32> {
    if val.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `val` is verified as CFNumber before unpacking `i64`.
    unsafe {
        if CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out = 0i64;
        if CFNumberGetValue(val, K_CF_NUMBER_SINT64_TYPE, (&mut out as *mut i64).cast()) {
            u32::try_from(out).ok()
        } else {
            None
        }
    }
}

pub(super) fn read_cf_f64(val: *const c_void) -> Option<f64> {
    if val.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `val` is verified as CFNumber before unpacking `f64`.
    unsafe {
        if CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out = 0f64;
        CFNumberGetValue(
            val,
            K_CF_NUMBER_FLOAT64_TYPE,
            (&mut out as *mut f64).cast(),
        )
        .then_some(out)
    }
}

pub(super) fn read_cf_bool(val: *const c_void) -> Option<bool> {
    if val.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `val` is verified as CFBoolean before calling `CFBooleanGetValue`.
    unsafe { (CFGetTypeID(val) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(val)) }
}
