use std::ffi::c_void;
use std::mem::{size_of, transmute, zeroed};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use iwr_protocol::DisplayInfo;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    GWL_EXSTYLE, GW_OWNER, MONITORINFOF_PRIMARY, WINDOWPLACEMENT, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};

use super::win32::SavedWin32Window;
use super::{physical_display_rects, WindowRect};

const DWMWA_CLOAKED: u32 = 14;
type DwmGetWindowAttributeFn = unsafe extern "system" fn(HWND, u32, *mut c_void, u32) -> i32;

pub(super) fn rect_from_win32(r: RECT) -> WindowRect {
    WindowRect {
        x: r.left,
        y: r.top,
        width: r.right.saturating_sub(r.left),
        height: r.bottom.saturating_sub(r.top),
    }
}

pub(super) fn rect_to_win32(r: WindowRect) -> RECT {
    RECT {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

fn dwm_get_window_attribute() -> Option<DwmGetWindowAttributeFn> {
    static FN_PTR: OnceLock<Option<DwmGetWindowAttributeFn>> = OnceLock::new();
    *FN_PTR.get_or_init(|| unsafe {
        let dll: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
        let hmod = LoadLibraryExW(dll.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if hmod.is_null() {
            return None;
        }
        let proc = GetProcAddress(hmod, c"DwmGetWindowAttribute".as_ptr().cast::<u8>())?;
        Some(transmute::<
            unsafe extern "system" fn() -> isize,
            DwmGetWindowAttributeFn,
        >(proc))
    })
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let Some(dwm_fn) = dwm_get_window_attribute() else {
        return false;
    };
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        dwm_fn(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    hr >= 0 && cloaked != 0
}

pub(super) fn snapshot_hwnd(hwnd: HWND) -> Option<SavedWin32Window> {
    unsafe {
        let mut wp: WINDOWPLACEMENT = zeroed();
        wp.length = size_of::<WINDOWPLACEMENT>() as u32;
        let mut r: RECT = zeroed();
        if GetWindowPlacement(hwnd, &mut wp) == 0 || GetWindowRect(hwnd, &mut r) == 0 {
            return None;
        }
        Some(SavedWin32Window {
            hwnd: hwnd as isize,
            flags: wp.flags,
            show_cmd: wp.showCmd,
            pt_min: (wp.ptMinPosition.x, wp.ptMinPosition.y),
            pt_max: (wp.ptMaxPosition.x, wp.ptMaxPosition.y),
            rc_normal: rect_from_win32(wp.rcNormalPosition),
            rect: rect_from_win32(r),
        })
    }
}

struct EnumCtx {
    own_pid: u32,
    out: Vec<SavedWin32Window>,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let ctx = &mut *(lparam as *mut EnumCtx);
        if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 || pid == ctx.own_pid {
            return 1;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW) != 0 && (ex_style & WS_EX_APPWINDOW) == 0 {
            return 1;
        }
        if is_window_cloaked(hwnd) {
            return 1;
        }
        let text_len = GetWindowTextLengthW(hwnd);
        if text_len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; (text_len as usize) + 2];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if copied <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize]);
        let trimmed = title.trim();
        if trimmed.is_empty() || trimmed == "Program Manager" {
            return 1;
        }
        if let Some(snap) = snapshot_hwnd(hwnd) {
            ctx.out.push(snap);
        }
        1
    }))
    .unwrap_or(1)
}

pub(super) fn enum_visible_user_windows() -> Vec<SavedWin32Window> {
    let mut ctx = EnumCtx {
        own_pid: unsafe { GetCurrentProcessId() },
        out: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_windows_cb), (&mut ctx as *mut EnumCtx) as LPARAM);
    }
    ctx.out
}

pub(super) fn capture_single_window(window_id: &str) -> Option<SavedWin32Window> {
    let raw = window_id.strip_prefix("hwnd-")?.parse::<usize>().ok()?;
    let hwnd = raw as HWND;
    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
        return None;
    }
    snapshot_hwnd(hwnd)
}

struct MonitorCtx {
    virtual_names: Vec<String>,
    monitors: Vec<(String, WindowRect, bool)>,
}

unsafe extern "system" fn enum_monitors_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let ctx = &mut *(lparam as *mut MonitorCtx);
        let mut mi: MONITORINFOEXW = zeroed();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, (&mut mi as *mut MONITORINFOEXW).cast::<MONITORINFO>()) != 0 {
            let end = mi
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(mi.szDevice.len());
            let dev = String::from_utf16_lossy(&mi.szDevice[..end]);
            let dev_trimmed = dev.trim();
            if !ctx
                .virtual_names
                .iter()
                .any(|v| v.eq_ignore_ascii_case(dev_trimmed))
            {
                let work = rect_from_win32(mi.monitorInfo.rcWork);
                let is_primary = (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
                ctx.monitors.push((dev_trimmed.to_string(), work, is_primary));
            }
        }
        1
    }))
    .unwrap_or(1)
}

pub(super) fn query_physical_work_areas(
    physical_displays: &[DisplayInfo],
) -> (Vec<WindowRect>, WindowRect) {
    let mut ctx = MonitorCtx {
        virtual_names: crate::virtual_display::active_virtual_device_names(),
        monitors: Vec::new(),
    };
    unsafe {
        let _ = EnumDisplayMonitors(
            null_mut(),
            null(),
            Some(enum_monitors_cb),
            (&mut ctx as *mut MonitorCtx) as LPARAM,
        );
    }
    let preferred_id = physical_displays
        .iter()
        .find(|d| d.primary && d.is_virtual != Some(true) && !crate::snug_bridge::is_snug_display(d))
        .map(|d| d.id.as_str());
    if !ctx.monitors.is_empty() {
        let primary = preferred_id
            .and_then(|pref| {
                ctx.monitors
                    .iter()
                    .find(|(dev, _, _)| dev.eq_ignore_ascii_case(pref))
                    .map(|(_, r, _)| *r)
            })
            .or_else(|| {
                ctx.monitors
                    .iter()
                    .find(|(_, _, is_p)| *is_p)
                    .map(|(_, r, _)| *r)
            })
            .unwrap_or(ctx.monitors[0].1);
        let rects = ctx.monitors.into_iter().map(|(_, r, _)| r).collect();
        return (rects, primary);
    }
    let (mut rects, primary_opt) = physical_display_rects(physical_displays);
    let primary = primary_opt.unwrap_or(WindowRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    });
    if rects.is_empty() {
        rects.push(primary);
    }
    (rects, primary)
}
