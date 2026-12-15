use std::ffi::{c_char, c_void, CStr};
use std::ptr::null;

use iwr_input::DisplayBounds;
use iwr_protocol::{DisplayInfo, Platform};

use super::{
    build_ax_element_id, classify_ax_editable, fallback_rect_around_click, normalize_screen_rect,
    TextFocusProbeResult,
};

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_AX_VALUE_CGPOINT_TYPE: u32 = 1;
const K_AX_VALUE_CGSIZE_TYPE: u32 = 2;
const K_AX_VALUE_CGRECT_TYPE: u32 = 3;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> *const c_void;
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_in_seconds: f32) -> i32;
    fn AXUIElementGetPid(element: *const c_void, pid: *mut i32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: *const c_void,
        parameterized_attribute: *const c_void,
        parameter: *const c_void,
        result: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *const c_void,
    ) -> i32;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: *const c_void, value_type: u32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CgRect;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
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
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    static kCFBooleanTrue: *const c_void;
}

struct CfGuard(*const c_void);

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` holds a retained CoreFoundation / AXUIElement object.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_guard(ptr: *const c_void) -> Option<CfGuard> {
    (!ptr.is_null()).then_some(CfGuard(ptr))
}

fn cf_str(s: &CStr) -> Option<CfGuard> {
    // SAFETY: `s` is a valid NUL-terminated static C string literal.
    cf_guard(unsafe { CFStringCreateWithCString(null(), s.as_ptr(), K_CF_STRING_ENCODING_UTF8) })
}

fn ax_copy(el: *const c_void, attr: &CStr) -> Option<CfGuard> {
    let key = cf_str(attr)?;
    let mut out: *const c_void = null();
    // SAFETY: `el` and `key.0` are valid CF objects and `out` is a valid stack pointer.
    let err = unsafe { AXUIElementCopyAttributeValue(el, key.0, &mut out) };
    (err == 0).then(|| cf_guard(out)).flatten()
}

fn ax_copy_param(el: *const c_void, attr: &CStr, param: *const c_void) -> Option<CfGuard> {
    let key = cf_str(attr)?;
    let mut out: *const c_void = null();
    // SAFETY: `el`, `key.0`, and `param` are valid CF objects and `out` is a valid stack pointer.
    let err = unsafe { AXUIElementCopyParameterizedAttributeValue(el, key.0, param, &mut out) };
    (err == 0).then(|| cf_guard(out)).flatten()
}

fn ax_set(el: *const c_void, attr: &CStr, val: *const c_void) -> bool {
    let Some(key) = cf_str(attr) else {
        return false;
    };
    // SAFETY: `el`, `key.0`, and `val` are valid CF objects.
    unsafe { AXUIElementSetAttributeValue(el, key.0, val) == 0 }
}

fn ax_bool(el: *const c_void, attr: &CStr) -> Option<bool> {
    let val = ax_copy(el, attr)?;
    // SAFETY: Type-checked against `CFBooleanGetTypeID()` before calling `CFBooleanGetValue`.
    unsafe {
        (CFGetTypeID(val.0) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(val.0))
    }
}

fn ax_string(el: *const c_void, attr: &CStr) -> Option<String> {
    let val = ax_copy(el, attr)?;
    // SAFETY: Type-checked against `CFStringGetTypeID()` before querying UTF-8 string bytes.
    unsafe {
        if CFGetTypeID(val.0) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(val.0);
        let max_bytes = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max_bytes <= 1 {
            return Some(String::new());
        }
        let mut buf = vec![0 as c_char; max_bytes as usize];
        if !CFStringGetCString(val.0, buf.as_mut_ptr(), max_bytes, K_CF_STRING_ENCODING_UTF8) {
            return None;
        }
        Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
    }
}

fn ax_point(el: *const c_void, attr: &CStr) -> Option<CgPoint> {
    let val = ax_copy(el, attr)?;
    let mut pt = CgPoint { x: 0.0, y: 0.0 };
    // SAFETY: Type-checked against `AXValueGetTypeID()` before unpacking CGPoint.
    unsafe {
        if CFGetTypeID(val.0) != AXValueGetTypeID() {
            return None;
        }
        AXValueGetValue(val.0, K_AX_VALUE_CGPOINT_TYPE, (&mut pt as *mut CgPoint).cast())
            .then_some(pt)
    }
}

fn ax_size(el: *const c_void, attr: &CStr) -> Option<CgSize> {
    let val = ax_copy(el, attr)?;
    let mut sz = CgSize {
        width: 0.0,
        height: 0.0,
    };
    // SAFETY: Type-checked against `AXValueGetTypeID()` before unpacking CGSize.
    unsafe {
        if CFGetTypeID(val.0) != AXValueGetTypeID() {
            return None;
        }
        AXValueGetValue(val.0, K_AX_VALUE_CGSIZE_TYPE, (&mut sz as *mut CgSize).cast())
            .then_some(sz)
    }
}

fn ax_bounds_for_selected_range(el: *const c_void) -> Option<CgRect> {
    let range_val = ax_copy(el, c"AXSelectedTextRange")?;
    let bounds_val = ax_copy_param(el, c"AXBoundsForRange", range_val.0)?;
    let mut rect = CgRect {
        origin: CgPoint { x: 0.0, y: 0.0 },
        size: CgSize {
            width: 0.0,
            height: 0.0,
        },
    };
    // SAFETY: Type-checked against `AXValueGetTypeID()` before unpacking CGRect.
    let ok = unsafe {
        CFGetTypeID(bounds_val.0) == AXValueGetTypeID()
            && AXValueGetValue(
                bounds_val.0,
                K_AX_VALUE_CGRECT_TYPE,
                (&mut rect as *mut CgRect).cast(),
            )
    };
    if !ok {
        return None;
    }
    if rect.origin.x.is_finite()
        && rect.origin.y.is_finite()
        && rect.size.width.is_finite()
        && rect.size.height.is_finite()
        && rect.size.width >= 0.0
        && rect.size.height > 0.0
    {
        Some(rect)
    } else {
        None
    }
}

fn resolve_macos_display_logical_bounds(active_display: Option<&DisplayInfo>) -> (f64, f64, f64, f64) {
    if let Some(d) = active_display {
        if let Some(cg_id) = d.id.strip_prefix("cg-").and_then(|s| s.parse::<u32>().ok()) {
            // SAFETY: `CGDisplayBounds` is safe for any CGDirectDisplayID and returns CGRect by value.
            let r = unsafe { CGDisplayBounds(cg_id) };
            if r.origin.x.is_finite()
                && r.origin.y.is_finite()
                && r.size.width.is_finite()
                && r.size.height.is_finite()
                && r.size.width > 0.0
                && r.size.height > 0.0
            {
                return (r.origin.x, r.origin.y, r.size.width, r.size.height);
            }
        }
        let b = DisplayBounds::from_display_info_for_platform(d, Platform::Macos);
        return (
            f64::from(b.x),
            f64::from(b.y),
            f64::from(b.width.max(1)),
            f64::from(b.height.max(1)),
        );
    }
    // SAFETY: `CGMainDisplayID` and `CGDisplayBounds` take no pointers and return by value.
    let main_bounds = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    if main_bounds.size.width > 0.0 && main_bounds.size.height > 0.0 {
        (
            main_bounds.origin.x,
            main_bounds.origin.y,
            main_bounds.size.width,
            main_bounds.size.height,
        )
    } else {
        (0.0, 0.0, 1280.0, 720.0)
    }
}

pub(super) fn probe(
    active_display: Option<&DisplayInfo>,
    click_norm_x: f64,
    click_norm_y: f64,
) -> Option<TextFocusProbeResult> {
    // SAFETY: `AXIsProcessTrusted()` takes no arguments.
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }

    // SAFETY: `AXUIElementCreateSystemWide` returns an owned AXUIElementRef.
    let sys_wide = cf_guard(unsafe { AXUIElementCreateSystemWide() })?;
    // SAFETY: `sys_wide.0` is a valid AXUIElementRef.
    unsafe {
        AXUIElementSetMessagingTimeout(sys_wide.0, 0.08);
    }

    let focused_app = ax_copy(sys_wide.0, c"AXFocusedApplication");
    let mut focused_elem = ax_copy(sys_wide.0, c"AXFocusedUIElement");

    let app_elem = focused_app.or_else(|| {
        let el = focused_elem.as_ref()?;
        let mut pid = 0i32;
        // SAFETY: `el.0` is a valid AXUIElementRef and `pid` is a valid stack pointer.
        if unsafe { AXUIElementGetPid(el.0, &mut pid) } == 0 && pid > 0 {
            // SAFETY: `AXUIElementCreateApplication` returns an owned AXUIElementRef or null.
            cf_guard(unsafe { AXUIElementCreateApplication(pid) })
        } else {
            None
        }
    });

    if let Some(ref app) = app_elem {
        // SAFETY: `app.0` is a valid AXUIElementRef and `kCFBooleanTrue` is a global CF constant.
        unsafe {
            AXUIElementSetMessagingTimeout(app.0, 0.05);
        }
        let _ = ax_set(app.0, c"AXManualAccessibility", unsafe { kCFBooleanTrue });
    }

    let needs_requery = match &focused_elem {
        None => true,
        Some(el) => matches!(
            ax_string(el.0, c"AXRole").as_deref(),
            Some("AXWebArea" | "AXApplication")
        ),
    };
    if needs_requery {
        if let Some(fresh) = ax_copy(sys_wide.0, c"AXFocusedUIElement") {
            focused_elem = Some(fresh);
        }
    }

    let el = focused_elem?;
    // SAFETY: `el.0` is a valid AXUIElementRef.
    unsafe {
        AXUIElementSetMessagingTimeout(el.0, 0.08);
    }

    let ax_enabled = ax_bool(el.0, c"AXEnabled");
    let role = ax_string(el.0, c"AXRole");
    let subrole = ax_string(el.0, c"AXSubrole");
    let ax_editable = ax_bool(el.0, c"AXEditable");

    if !classify_ax_editable(
        role.as_deref(),
        subrole.as_deref(),
        ax_editable,
        ax_enabled,
    ) {
        return Some(TextFocusProbeResult::default());
    }

    let mut pid = 0i32;
    // SAFETY: `el.0` is a valid AXUIElementRef and `pid` is a valid stack pointer.
    if unsafe { AXUIElementGetPid(el.0, &mut pid) } != 0 || pid <= 0 {
        if let Some(ref app) = app_elem {
            // SAFETY: `app.0` is a valid AXUIElementRef and `pid` is a valid stack pointer.
            let _ = unsafe { AXUIElementGetPid(app.0, &mut pid) };
        }
    }

    let pos = ax_point(el.0, c"AXPosition");
    let size = ax_size(el.0, c"AXSize");

    let element_id = match (pos, size) {
        (Some(p), Some(s)) => Some(build_ax_element_id(
            pid,
            role.as_deref(),
            p.x,
            p.y,
            s.width,
            s.height,
        )),
        _ => Some(format!(
            "ax:{pid}:{}",
            role.as_deref().unwrap_or("AXUnknown")
        )),
    };

    let (disp_x, disp_y, disp_w, disp_h) = resolve_macos_display_logical_bounds(active_display);
    let _ = click_norm_x;
    let click_y_pt = disp_y
        + if click_norm_y.is_finite() {
            click_norm_y.clamp(0.0, 1.0)
        } else {
            0.5
        } * disp_h;

    let caret_rect = ax_bounds_for_selected_range(el.0)
        .and_then(|r| {
            normalize_screen_rect(
                r.origin.x,
                r.origin.y,
                r.size.width,
                r.size.height,
                disp_x,
                disp_y,
                disp_w,
                disp_h,
            )
        })
        .or_else(|| {
            let (p, s) = (pos?, size?);
            let (rx, ry, rw, rh) =
                fallback_rect_around_click(p.x, p.y, s.width, s.height, click_y_pt, 120.0, 28.0)?;
            normalize_screen_rect(rx, ry, rw, rh, disp_x, disp_y, disp_w, disp_h)
        });

    Some(TextFocusProbeResult {
        editable: true,
        element_id,
        caret_rect,
    })
}
