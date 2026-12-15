use std::ffi::c_void;

use super::macos_ffi::{
    ax_copy, ax_window_id, cf_guard, cf_str, read_ax_frame, read_cf_i32, read_cf_string,
    read_cf_u32, rect_from_cg, set_ax_messaging_timeout, AXUIElementCreateApplication,
    CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFDictionaryGetValue, CFGetTypeID,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CgPoint, CgRect, CgSize,
    K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS, K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY,
};
use super::WindowRect;

#[derive(Debug, Clone)]
pub(super) struct CgWinInfo {
    pub window_id: Option<u32>,
    pub pid: i32,
    pub title: String,
    pub rect: WindowRect,
}

pub(super) struct AxWinItem {
    pub ax_app: *const c_void,
    pub ax_win: *const c_void,
    pub window_id: Option<u32>,
    pub pos: CgPoint,
    pub size: CgSize,
    pub title: String,
    pub subrole: String,
    pub minimized: bool,
}

pub(super) fn collect_cg_layer0_windows_opts(on_screen_only: bool) -> Vec<CgWinInfo> {
    let opts = if on_screen_only {
        K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS
    } else {
        K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS
    };
    // SAFETY: `CGWindowListCopyWindowInfo` returns a newly created CFArray or null.
    let Some(list) = cf_guard(unsafe { CGWindowListCopyWindowInfo(opts, 0) }) else {
        return Vec::new();
    };
    let (
        Some(k_number),
        Some(k_layer),
        Some(k_pid),
        Some(k_owner),
        Some(k_name),
        Some(k_bounds),
    ) = (
        cf_str(c"kCGWindowNumber"),
        cf_str(c"kCGWindowLayer"),
        cf_str(c"kCGWindowOwnerPID"),
        cf_str(c"kCGWindowOwnerName"),
        cf_str(c"kCGWindowName"),
        cf_str(c"kCGWindowBounds"),
    )
    else {
        return Vec::new();
    };
    let own_pid = std::process::id() as i32;
    let mut out = Vec::new();
    // SAFETY: `list.0` is a CFArray of CFDictionaries returned by CoreGraphics.
    unsafe {
        if CFGetTypeID(list.0) != CFArrayGetTypeID() {
            return out;
        }
        for idx in 0..CFArrayGetCount(list.0) {
            let dict = CFArrayGetValueAtIndex(list.0, idx);
            if dict.is_null() || read_cf_i32(CFDictionaryGetValue(dict, k_layer.0)) != Some(0) {
                continue;
            }
            let Some(pid) = read_cf_i32(CFDictionaryGetValue(dict, k_pid.0)) else {
                continue;
            };
            if pid <= 0 || pid == own_pid {
                continue;
            }
            let owner = read_cf_string(CFDictionaryGetValue(dict, k_owner.0)).unwrap_or_default();
            let owner_low = owner.trim().to_ascii_lowercase();
            if owner_low == "snug" || owner_low.contains("iwremote") {
                continue;
            }
            let bounds_dict = CFDictionaryGetValue(dict, k_bounds.0);
            let mut cg_rect = CgRect {
                origin: CgPoint { x: 0.0, y: 0.0 },
                size: CgSize {
                    width: 0.0,
                    height: 0.0,
                },
            };
            if bounds_dict.is_null()
                || !CGRectMakeWithDictionaryRepresentation(bounds_dict, &mut cg_rect)
                || cg_rect.size.width < 40.0
                || cg_rect.size.height < 40.0
            {
                continue;
            }
            let window_id = read_cf_u32(CFDictionaryGetValue(dict, k_number.0));
            let title = read_cf_string(CFDictionaryGetValue(dict, k_name.0)).unwrap_or_default();
            out.push(CgWinInfo {
                window_id,
                pid,
                title,
                rect: rect_from_cg(cg_rect),
            });
        }
    }
    out
}

pub(super) fn with_app_ax_windows<F>(pid: i32, mut f: F)
where
    F: FnMut(&[AxWinItem]),
{
    let Some(app) = cf_guard(unsafe { AXUIElementCreateApplication(pid) }) else {
        return;
    };
    set_ax_messaging_timeout(app.0, 0.75);
    let Some(arr) = ax_copy(app.0, c"AXWindows") else {
        return;
    };
    let mut items = Vec::new();
    // SAFETY: `app.0` and `arr.0` are kept alive for the entire scope of `f(...)`.
    unsafe {
        if CFGetTypeID(arr.0) != CFArrayGetTypeID() {
            return;
        }
        for idx in 0..CFArrayGetCount(arr.0) {
            let win = CFArrayGetValueAtIndex(arr.0, idx);
            if !win.is_null() {
                if let Some(frame) = read_ax_frame(win) {
                    items.push(AxWinItem {
                        ax_app: app.0,
                        ax_win: win,
                        window_id: ax_window_id(win),
                        pos: frame.pos,
                        size: frame.size,
                        title: frame.title,
                        subrole: frame.subrole,
                        minimized: frame.minimized,
                    });
                }
            }
        }
    }
    f(&items);
}
