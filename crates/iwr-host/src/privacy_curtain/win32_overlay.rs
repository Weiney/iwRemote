use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplaySettingsW, DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ACTIVE,
    ENUM_CURRENT_SETTINGS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, HWND_TOPMOST, LWA_ALPHA, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use super::win32::{
    register_raw_keyboard_sink, set_raw_input_active, unregister_raw_keyboard_sink,
};

fn utf16_nul_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn is_virtual_display(dd: &DISPLAY_DEVICEW) -> bool {
    let adapter_str = utf16_nul_to_string(&dd.DeviceString);
    let adapter_id = utf16_nul_to_string(&dd.DeviceID);
    // SAFETY: [Category 4/8 — Uninitialized Memory & FFI] `mon` is zeroed with `cb` initialized
    // to `size_of::<DISPLAY_DEVICEW>()` and `dd.DeviceName` is a valid NUL-terminated UTF-16 buffer.
    let monitor_str = unsafe {
        let mut mon: DISPLAY_DEVICEW = zeroed();
        mon.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        if EnumDisplayDevicesW(dd.DeviceName.as_ptr(), 0, &mut mon, 0) != 0 {
            utf16_nul_to_string(&mon.DeviceString)
        } else {
            String::new()
        }
    };
    let lower = format!("{adapter_str} {adapter_id} {monitor_str}").to_ascii_lowercase();
    ["snug", "parsec", "vdd", "idd", "virtual", "dummy"]
        .iter()
        .any(|m| lower.contains(m))
}

fn enumerate_physical_monitor_rects() -> Vec<(i32, i32, i32, i32)> {
    let mut rects = Vec::new();
    let mut idx = 0u32;
    loop {
        // SAFETY: [Category 4 — Uninitialized Memory] Zeroing POD `DISPLAY_DEVICEW` and setting `cb`.
        let mut dd: DISPLAY_DEVICEW = unsafe { zeroed() };
        dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        // SAFETY: [Category 8 — FFI Boundary UB] `dd` has valid `cb` and buffer capacity for `EnumDisplayDevicesW`.
        let ok = unsafe { EnumDisplayDevicesW(null(), idx, &mut dd, 0) };
        if ok == 0 {
            break;
        }
        idx += 1;
        if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE) == 0 || is_virtual_display(&dd) {
            continue;
        }
        // SAFETY: [Category 4 — Uninitialized Memory] Zeroing POD `DEVMODEW` and setting `dmSize`.
        let mut dm: DEVMODEW = unsafe { zeroed() };
        dm.dmSize = size_of::<DEVMODEW>() as u16;
        // SAFETY: [Category 8 — FFI Boundary UB] `dd.DeviceName` is NUL-terminated and `dm` has `dmSize` set.
        let got_mode =
            unsafe { EnumDisplaySettingsW(dd.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) };
        if got_mode == 0 || dm.dmPelsWidth == 0 || dm.dmPelsHeight == 0 {
            continue;
        }
        // SAFETY: [Category 5 — Union Field] `EnumDisplaySettingsW` populates `dmPosition` for display devices.
        let pos = unsafe { dm.Anonymous1.Anonymous2.dmPosition };
        rects.push((pos.x, pos.y, dm.dmPelsWidth as i32, dm.dmPelsHeight as i32));
    }
    rects
}

pub(super) fn destroy_overlays(windows: &mut Vec<HWND>) {
    if set_raw_input_active(false) {
        unregister_raw_keyboard_sink();
    }
    for hwnd in windows.drain(..) {
        if !hwnd.is_null() {
            // SAFETY: [Category 3 — Use After Free] Each `hwnd` was created on this GUI thread and drained once.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Creates capture-excluded black overlays across active physical monitors.
/// Returns `true` iff at least one overlay was created and protected with
/// `SetWindowDisplayAffinity(..., WDA_EXCLUDEFROMCAPTURE)`.
pub(super) fn create_overlays(class_name: &[u16], overlays: &mut Vec<HWND>) -> bool {
    destroy_overlays(overlays);
    let ex_style =
        WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;

    let mut created_count = 0usize;
    for (x, y, w, h) in enumerate_physical_monitor_rects() {
        // SAFETY: [Category 8 — FFI Boundary UB] `class_name` is NUL-terminated UTF-16 registered on
        // this thread; `hwnd` is checked non-null before configuring affinity and topmost placement.
        unsafe {
            let hwnd = CreateWindowExW(
                ex_style,
                class_name.as_ptr(),
                class_name.as_ptr(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            if !hwnd.is_null() {
                let _ = SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
                if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
                    let _ = DestroyWindow(hwnd);
                    continue;
                }
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                overlays.push(hwnd);
                created_count += 1;
            }
        }
    }
    if let Some(&first_hwnd) = overlays.first() {
        let registered = register_raw_keyboard_sink(first_hwnd);
        set_raw_input_active(registered);
    }
    created_count > 0
}
