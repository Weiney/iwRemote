use super::macos_cf::{
    cf_guard, cf_str, read_cf_bool, read_cf_f64, read_cf_i32, read_cf_string, read_cf_u32,
    CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFDictionaryGetValue, CFGetTypeID,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CgPoint, CgRect, CgSize,
    K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS, K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY,
};
use super::{is_system_auth_window, DetectedAuthDialog};

fn cg_rect_to_dialog(dialog_id: u32, owner: String, rect: CgRect) -> Option<DetectedAuthDialog> {
    if !rect.origin.x.is_finite()
        || !rect.origin.y.is_finite()
        || !rect.size.width.is_finite()
        || !rect.size.height.is_finite()
    {
        return None;
    }
    let w_round = rect.size.width.round();
    let h_round = rect.size.height.round();
    if w_round <= 0.0 || h_round <= 0.0 {
        return None;
    }
    let width = (w_round.clamp(1.0, f64::from(u32::MAX))) as u32;
    let height = (h_round.clamp(1.0, f64::from(u32::MAX))) as u32;
    let x = rect
        .origin
        .x
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    let y = rect
        .origin
        .y
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    Some(DetectedAuthDialog {
        dialog_id,
        owner,
        x,
        y,
        width,
        height,
    })
}

pub(super) fn detect_active() -> Option<DetectedAuthDialog> {
    let opts = K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS;
    // SAFETY: [Category 8 — FFI] `CGWindowListCopyWindowInfo` returns a +1 retained CFArrayRef
    // owned by `list` (`CfGuard`) or null.
    let list = cf_guard(unsafe { CGWindowListCopyWindowInfo(opts, 0) })?;
    let (
        Some(k_number),
        Some(k_layer),
        Some(k_owner),
        Some(k_alpha),
        Some(k_onscreen),
        Some(k_bounds),
    ) = (
        cf_str(c"kCGWindowNumber"),
        cf_str(c"kCGWindowLayer"),
        cf_str(c"kCGWindowOwnerName"),
        cf_str(c"kCGWindowAlpha"),
        cf_str(c"kCGWindowIsOnscreen"),
        cf_str(c"kCGWindowBounds"),
    )
    else {
        return None;
    };

    // SAFETY: [Category 8 — FFI] `list.0` is checked against `CFArrayGetTypeID()` before indexing;
    // borrowed dictionary values remain valid for the lifetime of `list`.
    unsafe {
        if CFGetTypeID(list.0) != CFArrayGetTypeID() {
            return None;
        }
        for idx in 0..CFArrayGetCount(list.0) {
            let dict = CFArrayGetValueAtIndex(list.0, idx);
            if dict.is_null() {
                continue;
            }
            let alpha = read_cf_f64(CFDictionaryGetValue(dict, k_alpha.0)).unwrap_or(1.0);
            let on_screen = read_cf_bool(CFDictionaryGetValue(dict, k_onscreen.0)).unwrap_or(false);
            if alpha <= 0.05 || !on_screen {
                continue;
            }
            let Some(owner) = read_cf_string(CFDictionaryGetValue(dict, k_owner.0)) else {
                continue;
            };
            let Some(layer) = read_cf_i32(CFDictionaryGetValue(dict, k_layer.0)) else {
                continue;
            };
            let Some(dialog_id) = read_cf_u32(CFDictionaryGetValue(dict, k_number.0)) else {
                continue;
            };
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
            {
                continue;
            }
            let Some(dialog) = cg_rect_to_dialog(dialog_id, owner, cg_rect) else {
                continue;
            };
            if is_system_auth_window(&dialog.owner, layer, (dialog.width, dialog.height)) {
                return Some(dialog);
            }
        }
    }
    None
}

pub(super) fn focus_dialog_window(dialog_id: u32) -> bool {
    let opts = K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS;
    // SAFETY: [Category 8 — FFI] `CGWindowListCopyWindowInfo` returns a +1 retained CFArrayRef
    // owned by `list` (`CfGuard`) or null.
    let Some(list) = cf_guard(unsafe { CGWindowListCopyWindowInfo(opts, 0) }) else {
        return false;
    };
    let (Some(k_number), Some(k_owner_pid)) = (cf_str(c"kCGWindowNumber"), cf_str(c"kCGWindowOwnerPID"))
    else {
        return false;
    };

    let mut owner_pid: Option<i32> = None;
    // SAFETY: [Category 8 — FFI] `list.0` is checked against `CFArrayGetTypeID()` before indexing;
    // borrowed dictionary values remain valid for the lifetime of `list`.
    unsafe {
        if CFGetTypeID(list.0) != CFArrayGetTypeID() {
            return false;
        }
        for idx in 0..CFArrayGetCount(list.0) {
            let dict = CFArrayGetValueAtIndex(list.0, idx);
            if dict.is_null() {
                continue;
            }
            if read_cf_u32(CFDictionaryGetValue(dict, k_number.0)) == Some(dialog_id) {
                owner_pid = read_cf_i32(CFDictionaryGetValue(dict, k_owner_pid.0));
                break;
            }
        }
    }

    let Some(pid) = owner_pid.filter(|&p| p > 1) else {
        return false;
    };

    objc2::rc::autoreleasepool(|_| {
        let Some(cls) = objc2::runtime::AnyClass::get("NSRunningApplication") else {
            return false;
        };
        // SAFETY: [Category 8 — FFI] `runningApplicationWithProcessIdentifier:` is a thread-safe
        // `NSRunningApplication` class method on a validated `pid_t > 1`.
        let app: Option<objc2::rc::Retained<objc2::runtime::AnyObject>> =
            unsafe { objc2::msg_send_id![cls, runningApplicationWithProcessIdentifier: pid] };
        let Some(app) = app else {
            return false;
        };
        // NSApplicationActivateIgnoringOtherApps = 1 << 1
        let options: usize = 1 << 1;
        // SAFETY: [Category 8 — FFI] `activateWithOptions:` is a standard `NSRunningApplication`
        // activation selector taking `NSUInteger` and returning Objective-C `BOOL`.
        let activated: objc2::runtime::Bool =
            unsafe { objc2::msg_send![&*app, activateWithOptions: options] };
        activated.as_bool()
    })
}
