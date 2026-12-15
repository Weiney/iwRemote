use std::ffi::{c_char, c_void, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null;
use std::sync::OnceLock;

use super::WindowRect;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_CF_NUMBER_SINT64_TYPE: isize = 4;
const K_AX_VALUE_CGPOINT_TYPE: u32 = 1;
const K_AX_VALUE_CGSIZE_TYPE: u32 = 2;
pub(super) const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
pub(super) const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
#[cfg(not(test))]
pub(super) const K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG: u32 = 1 << 0;

#[cfg(not(test))]
pub(super) type CGDisplayReconfigurationCallBack =
    unsafe extern "C" fn(display: u32, flags: u32, user_info: *mut c_void);

const CALAYERHOST_FRAMEWORKS: &[&str] = &[
    "Electron Framework.framework",
    "Chromium Embedded Framework.framework",
    "Google Chrome Framework.framework",
    "Chromium Framework.framework",
    "Microsoft Edge Framework.framework",
    "Brave Browser Framework.framework",
    "ArcCore.framework",
];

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

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    pub(super) fn AXIsProcessTrusted() -> bool;
    pub(super) fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *const c_void,
    ) -> i32;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_in_seconds: f32) -> i32;
    fn AXValueCreate(value_type: u32, value_ptr: *const c_void) -> *const c_void;
    fn AXValueGetValue(value: *const c_void, value_type: u32, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub(super) fn CGMainDisplayID() -> u32;
    pub(super) fn CGDisplayBounds(display: u32) -> CgRect;
    #[cfg(not(test))]
    pub(super) fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    #[cfg(not(test))]
    pub(super) fn CGDisplayRegisterReconfigurationCallback(
        callback: CGDisplayReconfigurationCallBack,
        user_info: *mut c_void,
    ) -> i32;
    pub(super) fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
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
    pub(super) static kCFBooleanTrue: *const c_void;
    pub(super) static kCFBooleanFalse: *const c_void;
}

pub(super) struct CfGuard(pub(super) *const c_void);

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` holds an owned CoreFoundation object from Create/Copy.
            unsafe { CFRelease(self.0) };
        }
    }
}

pub(super) fn cf_guard(ptr: *const c_void) -> Option<CfGuard> {
    (!ptr.is_null()).then_some(CfGuard(ptr))
}

pub(super) fn cf_str(s: &CStr) -> Option<CfGuard> {
    // SAFETY: `s` is a valid NUL-terminated C string literal.
    cf_guard(unsafe { CFStringCreateWithCString(null(), s.as_ptr(), K_CF_STRING_ENCODING_UTF8) })
}

pub(super) fn read_cf_string(val: *const c_void) -> Option<String> {
    unsafe {
        if val.is_null() || CFGetTypeID(val) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(val);
        let max_bytes = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        if max_bytes <= 1 {
            return Some(String::new());
        }
        let mut buf = vec![0 as c_char; max_bytes as usize];
        if !CFStringGetCString(val, buf.as_mut_ptr(), max_bytes, K_CF_STRING_ENCODING_UTF8) {
            return None;
        }
        Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
    }
}

pub(super) fn read_cf_i32(val: *const c_void) -> Option<i32> {
    unsafe {
        if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
            return None;
        }
        let mut out = 0i32;
        CFNumberGetValue(val, K_CF_NUMBER_SINT32_TYPE, (&mut out as *mut i32).cast()).then_some(out)
    }
}

pub(super) fn read_cf_u32(val: *const c_void) -> Option<u32> {
    unsafe {
        if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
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

type AxUIElementGetWindowFn = unsafe extern "C" fn(*const c_void, *mut u32) -> i32;

fn load_ax_get_window_fn() -> Option<AxUIElementGetWindowFn> {
    static FN: OnceLock<Option<AxUIElementGetWindowFn>> = OnceLock::new();
    *FN.get_or_init(|| {
        // SAFETY: `dlsym(RTLD_DEFAULT, ...)` probes ApplicationServices' private `_AXUIElementGetWindow` symbol.
        unsafe {
            let sym = libc::dlsym(libc::RTLD_DEFAULT, c"_AXUIElementGetWindow".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(core::mem::transmute::<*mut c_void, AxUIElementGetWindowFn>(sym))
            }
        }
    })
}

pub(super) fn ax_window_id(ax_win: *const c_void) -> Option<u32> {
    if ax_win.is_null() {
        return None;
    }
    let f = load_ax_get_window_fn()?;
    let mut wid: u32 = 0;
    // SAFETY: `ax_win` is a valid AXUIElementRef and `wid` is a valid stack out pointer.
    let err = unsafe { f(ax_win, &mut wid) };
    (err == 0 && wid != 0).then_some(wid)
}

pub(super) fn set_ax_messaging_timeout(el: *const c_void, timeout_secs: f32) {
    if !el.is_null() {
        // SAFETY: `el` is a valid AXUIElementRef.
        let _ = unsafe { AXUIElementSetMessagingTimeout(el, timeout_secs) };
    }
}

pub(super) fn ax_copy(el: *const c_void, attr: &CStr) -> Option<CfGuard> {
    let key = cf_str(attr)?;
    let mut out: *const c_void = null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, key.0, &mut out) };
    (err == 0).then(|| cf_guard(out)).flatten()
}

pub(super) fn ax_set(el: *const c_void, attr: &CStr, val: *const c_void) -> bool {
    let Some(key) = cf_str(attr) else {
        return false;
    };
    unsafe { AXUIElementSetAttributeValue(el, key.0, val) == 0 }
}

fn read_ax_bool(el: *const c_void, attr: &CStr) -> bool {
    ax_copy(el, attr)
        .map(|v| unsafe { CFGetTypeID(v.0) == CFBooleanGetTypeID() && CFBooleanGetValue(v.0) })
        .unwrap_or(false)
}

pub(super) struct AxFrameInfo {
    pub pos: CgPoint,
    pub size: CgSize,
    pub title: String,
    pub subrole: String,
    pub minimized: bool,
}

pub(super) fn read_ax_frame(ax_win: *const c_void) -> Option<AxFrameInfo> {
    let pos_val = ax_copy(ax_win, c"AXPosition")?;
    let size_val = ax_copy(ax_win, c"AXSize")?;
    let mut pt = CgPoint { x: 0.0, y: 0.0 };
    let mut sz = CgSize {
        width: 0.0,
        height: 0.0,
    };
    unsafe {
        if !AXValueGetValue(
            pos_val.0,
            K_AX_VALUE_CGPOINT_TYPE,
            (&mut pt as *mut CgPoint).cast(),
        ) || !AXValueGetValue(
            size_val.0,
            K_AX_VALUE_CGSIZE_TYPE,
            (&mut sz as *mut CgSize).cast(),
        ) {
            return None;
        }
    }
    let title = ax_copy(ax_win, c"AXTitle")
        .and_then(|v| read_cf_string(v.0))
        .unwrap_or_default();
    let subrole = ax_copy(ax_win, c"AXSubrole")
        .and_then(|v| read_cf_string(v.0))
        .unwrap_or_default();
    let minimized = read_ax_bool(ax_win, c"AXMinimized");
    Some(AxFrameInfo {
        pos: pt,
        size: sz,
        title,
        subrole,
        minimized,
    })
}

pub(super) fn compositor_nudge_width(target_width: f64) -> Option<f64> {
    (target_width.is_finite() && target_width >= 120.0).then_some(target_width + 1.0)
}

/// Returns candidate `(width, height)` nudge sizes in inward-first, height-first order so the
/// nudged frame stays inside its host display and avoids crossing `x = 0` or hitting Electron `minWidth`.
pub(super) fn compositor_nudge_candidates(width: f64, height: f64) -> Vec<(f64, f64)> {
    let Some(fallback_w) = compositor_nudge_width(width) else {
        return Vec::new();
    };
    if !height.is_finite() || height < 120.0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(5);
    if height - 2.0 >= 120.0 {
        out.push((width, height - 2.0));
    }
    if width - 2.0 >= 120.0 {
        out.push((width - 2.0, height));
    }
    out.push((width, height + 2.0));
    out.push((width + 2.0, height));
    out.push((fallback_w, height));
    out
}

pub(super) fn is_left_mouse_button_down() -> bool {
    // SAFETY: [Category 8 — FFI boundary UB] `CGEventSourceButtonState` accepts scalar session
    // and mouse-button constants (`0`, `0`) with no pointer preconditions.
    unsafe { CGEventSourceButtonState(0, 0) }
}

fn nudge_ax_size_raw(ax_win: *const c_void, width: f64, height: f64) -> bool {
    if ax_win.is_null() {
        return false;
    }
    let candidates = compositor_nudge_candidates(width, height);
    if candidates.is_empty() {
        return false;
    }
    let restore_sz = CgSize { width, height };
    // SAFETY: [Category 8 — FFI boundary UB] `restore_sz` is an initialized stack `CgSize`
    // matching `K_AX_VALUE_CGSIZE_TYPE` and outlives the synchronous `AXValueCreate` call;
    // `cf_guard` checks for null and releases the `AXValueRef` on drop.
    let Some(restore_sz_val) = cf_guard(unsafe {
        AXValueCreate(
            K_AX_VALUE_CGSIZE_TYPE,
            (&restore_sz as *const CgSize).cast(),
        )
    }) else {
        return false;
    };

    let mut applied = false;
    for (cw, ch) in candidates {
        let cand_sz = CgSize {
            width: cw,
            height: ch,
        };
        // SAFETY: [Category 8 — FFI boundary UB] `cand_sz` is an initialized stack `CgSize`
        // matching `K_AX_VALUE_CGSIZE_TYPE` and outlives the synchronous `AXValueCreate` call;
        // `cf_guard` checks for null and releases the `AXValueRef` on drop.
        let Some(cand_val) = cf_guard(unsafe {
            AXValueCreate(K_AX_VALUE_CGSIZE_TYPE, (&cand_sz as *const CgSize).cast())
        }) else {
            continue;
        };
        if !ax_set(ax_win, c"AXSize", cand_val.0) {
            continue;
        }
        match read_ax_frame(ax_win) {
            Some(actual) => {
                if (actual.size.width - width).abs() >= 0.75
                    || (actual.size.height - height).abs() >= 0.75
                {
                    applied = true;
                    break;
                }
            }
            None => {
                applied = true;
                break;
            }
        }
    }
    if !applied {
        return false;
    }

    std::thread::sleep(std::time::Duration::from_millis(90));
    let _ = ax_set(ax_win, c"AXSize", restore_sz_val.0);
    if let Some(post) = read_ax_frame(ax_win) {
        if (post.size.width - width).abs() > 1.0 || (post.size.height - height).abs() > 1.0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let _ = ax_set(ax_win, c"AXSize", restore_sz_val.0);
        }
    }
    true
}

pub(super) fn nudge_ax_window_compositor(
    ax_app: *const c_void,
    ax_win: *const c_void,
    fallback_width: f64,
    fallback_height: f64,
) -> bool {
    if ax_win.is_null()
        || is_left_mouse_button_down()
        || read_ax_bool(ax_win, c"AXMinimized")
        || read_ax_bool(ax_win, c"AXFullScreen")
    {
        return false;
    }
    let (w, h) = read_ax_frame(ax_win)
        .map(|f| (f.size.width, f.size.height))
        .unwrap_or((fallback_width, fallback_height));
    if compositor_nudge_candidates(w, h).is_empty() {
        return false;
    }

    let was_enhanced = !ax_app.is_null() && read_ax_bool(ax_app, c"AXEnhancedUserInterface");
    if was_enhanced {
        // SAFETY: `kCFBooleanFalse` is a global CoreFoundation constant.
        let _ = ax_set(ax_app, c"AXEnhancedUserInterface", unsafe {
            kCFBooleanFalse
        });
    }
    let nudged = nudge_ax_size_raw(ax_win, w, h);
    if was_enhanced {
        // SAFETY: `kCFBooleanTrue` is a global CoreFoundation constant.
        let _ = ax_set(ax_app, c"AXEnhancedUserInterface", unsafe {
            kCFBooleanTrue
        });
    }
    nudged
}

pub(super) fn is_calayerhost_app_bundle_from_exec_path(exec_path: &Path) -> bool {
    if let Some(stem) = exec_path.file_stem().and_then(|s| s.to_str()) {
        let low = stem.to_ascii_lowercase();
        if low == "electron" {
            return true;
        }
    }
    let Some(macos_dir) = exec_path.parent() else {
        return false;
    };
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return false;
    }
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return false;
    }
    let Some(app_dir) = contents_dir.parent() else {
        return false;
    };
    let is_app_bundle = app_dir
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"));
    if !is_app_bundle {
        return false;
    }
    let frameworks_dir = contents_dir.join("Frameworks");
    CALAYERHOST_FRAMEWORKS
        .iter()
        .any(|fw| frameworks_dir.join(fw).is_dir())
}

pub(super) fn is_calayerhost_app_pid(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    let mut buf = [0u8; 4096];
    // SAFETY: [Category 8 — FFI boundary UB / Category 10 — OOB] `buf` is a valid mutable
    // 4096-byte buffer whose exact byte capacity is passed as `buffersize`.
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), 4096) };
    if len <= 0 {
        return false;
    }
    let Ok(len_usize) = usize::try_from(len) else {
        return false;
    };
    let Some(slice) = buf.get(..len_usize) else {
        return false;
    };
    let exec_path = Path::new(OsStr::from_bytes(slice));
    is_calayerhost_app_bundle_from_exec_path(exec_path)
}

pub(super) fn set_ax_rect_for_app(
    ax_app: *const c_void,
    ax_win: *const c_void,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) {
    let was_enhanced = !ax_app.is_null() && read_ax_bool(ax_app, c"AXEnhancedUserInterface");
    if was_enhanced {
        // SAFETY: `kCFBooleanFalse` is a global CoreFoundation constant.
        let _ = ax_set(ax_app, c"AXEnhancedUserInterface", unsafe {
            kCFBooleanFalse
        });
    }

    if read_ax_bool(ax_win, c"AXFullScreen") {
        // SAFETY: `kCFBooleanFalse` is a global CoreFoundation constant.
        let _ = ax_set(ax_win, c"AXFullScreen", unsafe { kCFBooleanFalse });
        std::thread::sleep(std::time::Duration::from_millis(40));
    }

    let pt = CgPoint { x, y };
    let sz = CgSize { width, height };
    if let (Some(pt_val), Some(sz_val)) = (
        cf_guard(unsafe { AXValueCreate(K_AX_VALUE_CGPOINT_TYPE, (&pt as *const CgPoint).cast()) }),
        cf_guard(unsafe { AXValueCreate(K_AX_VALUE_CGSIZE_TYPE, (&sz as *const CgSize).cast()) }),
    ) {
        let apply_once = || {
            // Set AXPosition FIRST so macOS moves the window onto the physical screen before sizing,
            // preventing macOS from clamping desktop dimensions to a narrow virtual display.
            let _ = ax_set(ax_win, c"AXPosition", pt_val.0);
            let _ = ax_set(ax_win, c"AXSize", sz_val.0);
            let _ = ax_set(ax_win, c"AXPosition", pt_val.0);
            let _ = ax_set(ax_win, c"AXSize", sz_val.0);
        };
        apply_once();
        for _ in 0..2 {
            let Some(frame) = read_ax_frame(ax_win) else {
                break;
            };
            let size_mismatch = (frame.size.width - width).abs() > 8.0
                || (frame.size.height - height).abs() > 8.0;
            let pos_mismatch = (frame.pos.x - x).abs() > 12.0 || (frame.pos.y - y).abs() > 12.0;
            if !size_mismatch && !pos_mismatch {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(35));
            apply_once();
        }

        // Flush Chromium/Electron CALayerHost backing store on macOS >= 25 (Tahoe+) after
        // virtual-display switches by nudging width +1px across a compositor frame boundary.
        let _ = nudge_ax_size_raw(ax_win, width, height);
    }

    if was_enhanced {
        // SAFETY: `kCFBooleanTrue` is a global CoreFoundation constant.
        let _ = ax_set(ax_app, c"AXEnhancedUserInterface", unsafe {
            kCFBooleanTrue
        });
    }
}

pub(super) fn rect_from_cg(r: CgRect) -> WindowRect {
    WindowRect {
        x: r.origin.x.round() as i32,
        y: r.origin.y.round() as i32,
        width: r.size.width.round() as i32,
        height: r.size.height.round() as i32,
    }
}
