#[path = "win32_dxgi.rs"]
mod win32_dxgi;
#[path = "win32_wgc.rs"]
mod win32_wgc;

use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iwr_protocol::{DisplayInfo, RemoteCursorShape};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA,
    ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE, HINSTANCE, HWND, INVALID_HANDLE_VALUE,
    POINT, WAIT_OBJECT_0,
};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDCW, CreateDIBSection, DeleteDC, DeleteObject,
    EnumDisplayDevicesW, EnumDisplaySettingsW, GdiFlush, GetDC, GetDeviceCaps, MonitorFromPoint,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DEVMODEW,
    DIB_RGB_COLORS, DISPLAY_DEVICEW, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICE_PRIMARY_DEVICE,
    ENUM_CURRENT_SETTINGS, HBITMAP, HBRUSH, HDC, HGDIOBJ, HMONITOR, LOGPIXELSX,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop,
    DESKTOP_CREATEMENU, DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP,
    DESKTOP_WRITEOBJECTS, HDESK, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, GetCurrentThreadId, ResetEvent, WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetCursorPos, GetIconInfo, GetSystemMetrics, LoadCursorW,
    SetProcessDPIAware, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, ICONINFO, IDC_APPSTARTING,
    IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS,
    IDC_SIZENWSE, IDC_SIZEWE, IDC_WAIT, SM_CXSCREEN, SM_CYSCREEN,
};

use crate::synthetic::render_standby_rgba_into;
use crate::{
    decode_worker_capture_header, CaptureBackend, RawRgbaFrame, WORKER_CAPTURE_HEADER_LEN,
};
use win32_dxgi::{DxgiCaptureError, DxgiDuplicator};
use win32_wgc::WgcMonitorCapturer;

const DISPLAY_CACHE_TTL: Duration = Duration::from_millis(1500);
const DXGI_RETRY_COOLDOWN: Duration = Duration::from_secs(2);
const WGC_RETRY_COOLDOWN: Duration = Duration::from_secs(3);

fn ensure_per_monitor_dpi_aware() {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            let _ = SetProcessDPIAware();
        }
    });
}

struct ThreadDesktopGuard(usize);

impl Drop for ThreadDesktopGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = CloseDesktop(self.0 as HDESK);
            }
        }
    }
}

thread_local! {
    static ATTACHED_INPUT_DESKTOP: RefCell<Option<ThreadDesktopGuard>> = const { RefCell::new(None) };
}

fn query_desktop_name(hdesk: HDESK) -> Option<String> {
    if hdesk.is_null() {
        return None;
    }
    let mut buf = [0u16; 128];
    let mut needed: u32 = 0;
    // SAFETY: `buf` is valid UTF-16 storage for `UOI_NAME`.
    let ok = unsafe {
        GetUserObjectInformationW(
            hdesk.cast(),
            UOI_NAME,
            buf.as_mut_ptr().cast(),
            (buf.len() * size_of::<u16>()) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

pub(super) fn is_input_desktop_inaccessible() -> bool {
    // SAFETY: Checks whether `OpenInputDesktop(DESKTOP_READOBJECTS)` fails (e.g. `Winlogon` secure desktop).
    unsafe {
        let hdesk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if hdesk.is_null() {
            true
        } else {
            let _ = CloseDesktop(hdesk);
            false
        }
    }
}

pub fn sync_thread_input_desktop() -> bool {
    // SAFETY: Queries current thread/input desktops and attaches when the active desktop changed.
    unsafe {
        let access = DESKTOP_READOBJECTS
            | DESKTOP_WRITEOBJECTS
            | DESKTOP_CREATEWINDOW
            | DESKTOP_CREATEMENU
            | DESKTOP_SWITCHDESKTOP;
        let mut hdesk = OpenInputDesktop(0, 0, access);
        if hdesk.is_null() {
            hdesk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS);
        }
        if hdesk.is_null() {
            return false;
        }
        let target_name = query_desktop_name(hdesk);
        let current_desk = GetThreadDesktop(GetCurrentThreadId());
        let current_name = query_desktop_name(current_desk);
        if let (Some(cur), Some(tgt)) = (&current_name, &target_name) {
            if !tgt.is_empty() && cur.eq_ignore_ascii_case(tgt) {
                let _ = CloseDesktop(hdesk);
                return true;
            }
        }
        if SetThreadDesktop(hdesk) != 0 {
            ATTACHED_INPUT_DESKTOP.with(|slot| {
                *slot.borrow_mut() = Some(ThreadDesktopGuard(hdesk as usize));
            });
            true
        } else {
            let _ = CloseDesktop(hdesk);
            false
        }
    }
}

struct CachedGdiSurface {
    width: u32,
    height: u32,
    hdc_mem: isize,
    hbmp: isize,
    old_obj: isize,
    bits_ptr: usize,
}

impl Drop for CachedGdiSurface {
    fn drop(&mut self) {
        // SAFETY: Releases cached GDI memory DC and DIB section in reverse creation order.
        unsafe {
            let hdc_mem = self.hdc_mem as HDC;
            let old_obj = self.old_obj as HGDIOBJ;
            let hbmp = self.hbmp as HBITMAP;
            if !hdc_mem.is_null() && !old_obj.is_null() {
                SelectObject(hdc_mem, old_obj);
            }
            if !hbmp.is_null() {
                DeleteObject(hbmp as HGDIOBJ);
            }
            if !hdc_mem.is_null() {
                DeleteDC(hdc_mem);
            }
        }
    }
}

struct ScreenDcGuard {
    hwnd_desktop: HWND,
    hdc_screen: HDC,
}

impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.hdc_screen.is_null() {
            // SAFETY: Releases desktop DC acquired from `GetDC`.
            unsafe {
                ReleaseDC(self.hwnd_desktop, self.hdc_screen);
            }
        }
    }
}

struct SystemCursors {
    arrow: usize,
    ibeam: usize,
    hand: usize,
    wait: usize,
    appstarting: usize,
    cross: usize,
    sizewe: usize,
    sizens: usize,
    sizenwse: usize,
    sizenesw: usize,
    sizeall: usize,
    no: usize,
}

fn system_cursors() -> &'static SystemCursors {
    static CURSORS: OnceLock<SystemCursors> = OnceLock::new();
    CURSORS.get_or_init(|| unsafe {
        let null_inst: HINSTANCE = null_mut();
        SystemCursors {
            arrow: LoadCursorW(null_inst, IDC_ARROW) as usize,
            ibeam: LoadCursorW(null_inst, IDC_IBEAM) as usize,
            hand: LoadCursorW(null_inst, IDC_HAND) as usize,
            wait: LoadCursorW(null_inst, IDC_WAIT) as usize,
            appstarting: LoadCursorW(null_inst, IDC_APPSTARTING) as usize,
            cross: LoadCursorW(null_inst, IDC_CROSS) as usize,
            sizewe: LoadCursorW(null_inst, IDC_SIZEWE) as usize,
            sizens: LoadCursorW(null_inst, IDC_SIZENS) as usize,
            sizenwse: LoadCursorW(null_inst, IDC_SIZENWSE) as usize,
            sizenesw: LoadCursorW(null_inst, IDC_SIZENESW) as usize,
            sizeall: LoadCursorW(null_inst, IDC_SIZEALL) as usize,
            no: LoadCursorW(null_inst, IDC_NO) as usize,
        }
    })
}

struct DxgiState {
    duplicator: Option<DxgiDuplicator>,
    cooldown_until: Option<Instant>,
}

struct WgcState {
    capturer: Option<WgcMonitorCapturer>,
    cooldown_until: Option<Instant>,
    no_frame_streak: u8,
}

pub struct Win32CaptureBackend {
    simulated_virtual: RwLock<Vec<DisplayInfo>>,
    display_cache: Mutex<Option<(Instant, Vec<DisplayInfo>)>>,
    gdi_surface: Mutex<Option<CachedGdiSurface>>,
    cursor_surface: Mutex<Option<CachedGdiSurface>>,
    dxgi: Mutex<DxgiState>,
    wgc: Mutex<WgcState>,
    worker_fallback: bool,
    gdi_only: bool,
}

impl Default for Win32CaptureBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Win32CaptureBackend {
    pub fn new() -> Self {
        Self::with_options(true, false)
    }

    pub fn new_without_worker_fallback() -> Self {
        Self::with_options(false, false)
    }

    pub fn new_gdi_secure_desktop_worker() -> Self {
        Self::with_options(false, true)
    }

    fn with_options(worker_fallback: bool, gdi_only: bool) -> Self {
        ensure_per_monitor_dpi_aware();
        Self {
            simulated_virtual: RwLock::new(Vec::new()),
            display_cache: Mutex::new(None),
            gdi_surface: Mutex::new(None),
            cursor_surface: Mutex::new(None),
            dxgi: Mutex::new(DxgiState {
                duplicator: None,
                cooldown_until: None,
            }),
            wgc: Mutex::new(WgcState {
                capturer: None,
                cooldown_until: None,
                no_frame_streak: 0,
            }),
            worker_fallback,
            gdi_only,
        }
    }

    fn merge_displays_with_simulated_and_fallback(
        &self,
        mut list: Vec<DisplayInfo>,
    ) -> Vec<DisplayInfo> {
        let sim = self
            .simulated_virtual
            .read()
            .unwrap_or_else(|e| e.into_inner());
        for vd in sim.iter() {
            if let Some(existing) = list.iter_mut().find(|d| d.id == vd.id) {
                *existing = vd.clone();
            } else {
                list.push(vd.clone());
            }
        }
        if list.is_empty() {
            // SAFETY: `GetSystemMetrics` queries primary virtual screen size with no pointers.
            let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            let (w, h) = if cx > 0 && cy > 0 {
                (cx as u32, cy as u32)
            } else {
                (1280, 720)
            };
            list.push(DisplayInfo {
                id: "synthetic-0".to_string(),
                name: "Headless Fallback Display".to_string(),
                x: 0,
                y: 0,
                width: w,
                height: h,
                scale_factor: 1.0,
                primary: true,
                is_virtual: Some(false),
                preset: None,
            });
        }
        list
    }

    fn invalidate_display_cache(&self) {
        let mut cache = self.display_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = None;
    }

    fn refresh_win32_displays(&self) -> Vec<DisplayInfo> {
        let fresh = enumerate_win32_displays();
        let mut cache = self.display_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((Instant::now(), fresh.clone()));
        fresh
    }

    fn cached_win32_displays(&self) -> Vec<DisplayInfo> {
        let mut cache = self.display_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((fetched_at, ref displays)) = *cache {
            if fetched_at.elapsed() < DISPLAY_CACHE_TTL {
                return displays.clone();
            }
        }
        let fresh = enumerate_win32_displays();
        *cache = Some((Instant::now(), fresh.clone()));
        fresh
    }
}

fn utf16_nul_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn looks_like_virtual_display(haystack: &str) -> bool {
    let lower = haystack.to_ascii_lowercase();
    for marker in ["snug", "parsec", "vdd", "idd", "mtt", "virtual", "dummy"] {
        if lower.contains(marker) {
            return true;
        }
    }
    false
}

fn query_monitor_scale_factor(
    device_name: *const u16,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> f64 {
    // SAFETY: Queries monitor effective DPI via `MonitorFromPoint` + `GetDpiForMonitor`, with `GetDeviceCaps` fallback.
    unsafe {
        let center = POINT {
            x: x.saturating_add((width / 2) as i32),
            y: y.saturating_add((height / 2) as i32),
        };
        let hmon: HMONITOR = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let null_mon: HMONITOR = zeroed();
        if hmon != null_mon {
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0 && dpi_x > 0 {
                return (f64::from(dpi_x) / 96.0).clamp(0.5, 4.0);
            }
        }

        let null_dc: HDC = zeroed();
        let hdc = CreateDCW(null(), device_name, null(), null());
        if hdc != null_dc {
            let dpi = GetDeviceCaps(hdc, LOGPIXELSX as i32);
            let _ = DeleteDC(hdc);
            if dpi > 0 {
                return (f64::from(dpi) / 96.0).clamp(0.5, 4.0);
            }
        }
        1.0
    }
}

fn enumerate_win32_displays() -> Vec<DisplayInfo> {
    ensure_per_monitor_dpi_aware();
    let mut out = Vec::new();
    let mut dev_idx = 0u32;

    loop {
        // SAFETY: `DISPLAY_DEVICEW` is a plain C struct; `cb` must be initialized before call.
        let mut dd: DISPLAY_DEVICEW = unsafe { zeroed() };
        dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;

        // SAFETY: `dd` points to valid initialized storage; null adapter enumerates display outputs.
        let ok = unsafe { EnumDisplayDevicesW(null(), dev_idx, &mut dd, 0) };
        if ok == 0 {
            break;
        }
        dev_idx += 1;

        if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE) == 0 {
            continue;
        }

        // SAFETY: `DEVMODEW` is a plain C struct; `dmSize` is set before calling `EnumDisplaySettingsW`.
        let mut dm: DEVMODEW = unsafe { zeroed() };
        dm.dmSize = size_of::<DEVMODEW>() as u16;

        // SAFETY: `dd.DeviceName` is a NUL-terminated UTF-16 buffer from `EnumDisplayDevicesW`.
        let mode_ok =
            unsafe { EnumDisplaySettingsW(dd.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) };
        if mode_ok == 0 || dm.dmPelsWidth == 0 || dm.dmPelsHeight == 0 {
            continue;
        }

        // SAFETY: `Anonymous1.Anonymous2.dmPosition` is valid for display device `DEVMODEW` records.
        let pos = unsafe { dm.Anonymous1.Anonymous2.dmPosition };
        let scale_factor = query_monitor_scale_factor(
            dd.DeviceName.as_ptr(),
            pos.x,
            pos.y,
            dm.dmPelsWidth,
            dm.dmPelsHeight,
        );

        let id = utf16_nul_to_string(&dd.DeviceName);
        let adapter_str = utf16_nul_to_string(&dd.DeviceString);
        let adapter_id = utf16_nul_to_string(&dd.DeviceID);

        // Query attached monitor child record (if present) for virtual monitor markers.
        let mut mon_dd: DISPLAY_DEVICEW = unsafe { zeroed() };
        mon_dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        let mon_ok = unsafe { EnumDisplayDevicesW(dd.DeviceName.as_ptr(), 0, &mut mon_dd, 0) };
        let monitor_str = if mon_ok != 0 {
            utf16_nul_to_string(&mon_dd.DeviceString)
        } else {
            String::new()
        };

        let combined_desc = format!("{id} {adapter_str} {adapter_id} {monitor_str}");
        let is_virtual = looks_like_virtual_display(&combined_desc);
        let primary = (dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE) != 0;

        let friendly = if !monitor_str.is_empty() && monitor_str != "Generic PnP Monitor" {
            format!("{} ({})", monitor_str, out.len() + 1)
        } else if !adapter_str.is_empty() {
            format!("Display {} ({})", out.len() + 1, adapter_str)
        } else {
            format!("Display {}", out.len() + 1)
        };

        out.push(DisplayInfo {
            id,
            name: friendly,
            x: pos.x,
            y: pos.y,
            width: dm.dmPelsWidth,
            height: dm.dmPelsHeight,
            scale_factor,
            primary,
            is_virtual: Some(is_virtual),
            preset: None,
        });
    }

    out.sort_by_key(|d| (!d.primary, d.x, d.y));
    out
}

// 12px tall crisp white-filled, black-outlined arrow cursor for headless Windows hosts
// when `GetCursorInfo` reports `ci.flags == 0` (cursor hidden / no physical mouse attached).
const FALLBACK_CURSOR_12PX: [&[u8; 9]; 12] = [
    b"#........",
    b"##.......",
    b"#W#......",
    b"#WW#.....",
    b"#WWW#....",
    b"#WWWW#...",
    b"#WWWWW#..",
    b"#WWWWWW#.",
    b"#WWWW####",
    b"#WW#W#...",
    b"#W#.#W#..",
    b"##..###..",
];

fn draw_fallback_arrow_cursor(rgba: &mut [u8], width: u32, height: u32, tip_x: i32, tip_y: i32) {
    let w = width as i32;
    let h = height as i32;
    let stride = width as usize;
    for (dy, row) in FALLBACK_CURSOR_12PX.iter().enumerate() {
        let py = tip_y + dy as i32;
        if py < 0 || py >= h {
            continue;
        }
        for (dx, &cell) in row.iter().enumerate() {
            if cell == b'.' {
                continue;
            }
            let px = tip_x + dx as i32;
            if px < 0 || px >= w {
                continue;
            }
            let offset = ((py as usize) * stride + (px as usize)) * 4;
            if offset + 4 <= rgba.len() {
                let rgb = if cell == b'W' { 255u8 } else { 0u8 };
                rgba[offset] = rgb;
                rgba[offset + 1] = rgb;
                rgba[offset + 2] = rgb;
                rgba[offset + 3] = 255;
            }
        }
    }
}

/// # Safety
/// `hdc_screen` must be a valid desktop `HDC` for the lifetime of this call.
unsafe fn ensure_gdi_surface(
    surface_guard: &mut Option<CachedGdiSurface>,
    hdc_screen: HDC,
    width: u32,
    height: u32,
) -> Result<(HDC, *mut u8), String> {
    let w_i32 = i32::try_from(width).map_err(|_| "surface width overflow".to_string())?;
    let h_i32 = i32::try_from(height).map_err(|_| "surface height overflow".to_string())?;
    let null_dc: HDC = zeroed();
    let null_bmp: HBITMAP = zeroed();
    let needs_recreate = !matches!(
        &*surface_guard,
        Some(s) if s.width == width && s.height == height
    );
    if needs_recreate {
        *surface_guard = None;
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem == null_dc {
            return Err("CreateCompatibleDC failed".to_string());
        }
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w_i32;
        bmi.bmiHeader.biHeight = -h_i32; // Top-down scanlines.
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits_ptr: *mut core::ffi::c_void = null_mut();
        let hbmp = CreateDIBSection(hdc_screen, &bmi, DIB_RGB_COLORS, &mut bits_ptr, zeroed(), 0);
        if hbmp == null_bmp || bits_ptr.is_null() {
            DeleteDC(hdc_mem);
            return Err("CreateDIBSection failed".to_string());
        }
        let old_obj = SelectObject(hdc_mem, hbmp as HGDIOBJ);
        *surface_guard = Some(CachedGdiSurface {
            width,
            height,
            hdc_mem: hdc_mem as isize,
            hbmp: hbmp as isize,
            old_obj: old_obj as isize,
            bits_ptr: bits_ptr as usize,
        });
    }
    let surface = surface_guard
        .as_ref()
        .ok_or_else(|| "cached GDI surface missing".to_string())?;
    Ok((surface.hdc_mem as HDC, surface.bits_ptr as *mut u8))
}

fn overlay_win32_cursor_into_rgba(
    cursor_surface: &Mutex<Option<CachedGdiSurface>>,
    disp_x: i32,
    disp_y: i32,
    out: &mut RawRgbaFrame,
) {
    let w_i32 = i32::try_from(out.width).unwrap_or(i32::MAX);
    let h_i32 = i32::try_from(out.height).unwrap_or(i32::MAX);
    // SAFETY: Queries Win32 cursor state and composites icon patch onto a small top-down DIB.
    unsafe {
        let mut ci: CURSORINFO = zeroed();
        ci.cbSize = size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) == 0 {
            return;
        }
        if (ci.flags & CURSOR_SHOWING) == 0 || ci.hCursor.is_null() {
            if ci.flags == 0 {
                let mut pt: POINT = zeroed();
                if GetCursorPos(&mut pt) != 0 {
                    let lx = pt.x - disp_x;
                    let ly = pt.y - disp_y;
                    if lx >= 0 && ly >= 0 && lx < w_i32 && ly < h_i32 {
                        draw_fallback_arrow_cursor(&mut out.rgba, out.width, out.height, lx, ly);
                    }
                }
            }
            return;
        }
        let null_bmp: HBITMAP = zeroed();
        let mut hotspot_x = 0i32;
        let mut hotspot_y = 0i32;
        let mut ii: ICONINFO = zeroed();
        if GetIconInfo(ci.hCursor, &mut ii) != 0 {
            hotspot_x = ii.xHotspot as i32;
            hotspot_y = ii.yHotspot as i32;
            if ii.hbmMask != null_bmp {
                DeleteObject(ii.hbmMask as HGDIOBJ);
            }
            if ii.hbmColor != null_bmp {
                DeleteObject(ii.hbmColor as HGDIOBJ);
            }
        }
        let cx = ci.ptScreenPos.x - disp_x - hotspot_x;
        let cy = ci.ptScreenPos.y - disp_y - hotspot_y;
        let rx0 = cx.max(0);
        let ry0 = cy.max(0);
        let rx1 = (cx + 128).min(w_i32);
        let ry1 = (cy + 128).min(h_i32);
        if rx1 <= rx0 || ry1 <= ry0 {
            return;
        }
        let pw = (rx1 - rx0) as u32;
        let ph = (ry1 - ry0) as u32;
        let hwnd_desktop: HWND = zeroed();
        let hdc_screen = GetDC(hwnd_desktop);
        if hdc_screen == zeroed() {
            return;
        }
        let _screen_dc = ScreenDcGuard {
            hwnd_desktop,
            hdc_screen,
        };
        let mut guard = cursor_surface.lock().unwrap_or_else(|e| e.into_inner());
        let Ok((hdc_mem, bits_ptr)) = ensure_gdi_surface(&mut guard, hdc_screen, pw, ph) else {
            return;
        };
        let patch_bytes = (pw as usize) * (ph as usize) * 4;
        let dib_slice = core::slice::from_raw_parts_mut(bits_ptr, patch_bytes);
        let frame_stride = (out.width as usize) * 4;
        let patch_stride = (pw as usize) * 4;
        for row in 0..(ph as usize) {
            let src_off = ((ry0 as usize) + row) * frame_stride + (rx0 as usize) * 4;
            let dst_off = row * patch_stride;
            for col in 0..(pw as usize) {
                let s = src_off + col * 4;
                let d = dst_off + col * 4;
                dib_slice[d] = out.rgba[s + 2];
                dib_slice[d + 1] = out.rgba[s + 1];
                dib_slice[d + 2] = out.rgba[s];
                dib_slice[d + 3] = 255;
            }
        }
        let null_brush: HBRUSH = zeroed();
        let _ = DrawIconEx(
            hdc_mem,
            cx - rx0,
            cy - ry0,
            ci.hCursor,
            0,
            0,
            0,
            null_brush,
            DI_NORMAL,
        );
        let _ = GdiFlush();
        for row in 0..(ph as usize) {
            let src_off = row * patch_stride;
            let dst_off = ((ry0 as usize) + row) * frame_stride + (rx0 as usize) * 4;
            for col in 0..(pw as usize) {
                let s = src_off + col * 4;
                let d = dst_off + col * 4;
                out.rgba[d] = dib_slice[s + 2];
                out.rgba[d + 1] = dib_slice[s + 1];
                out.rgba[d + 2] = dib_slice[s];
                out.rgba[d + 3] = 255;
            }
        }
    }
}

fn try_capture_wgc_into(
    wgc_state: &Mutex<WgcState>,
    cursor_surface: &Mutex<Option<CachedGdiSurface>>,
    target: &DisplayInfo,
    include_cursor: bool,
    out: &mut RawRgbaFrame,
) -> Result<(), String> {
    let mut state = wgc_state.lock().unwrap_or_else(|e| e.into_inner());
    let needs_create = match state.capturer {
        Some(ref cap) => !cap.matches(&target.id, target.x, target.y),
        None => true,
    };
    if needs_create {
        state.capturer = None;
        state.no_frame_streak = 0;
        if let Some(until) = state.cooldown_until {
            if Instant::now() < until {
                return Err("wgc_retry_cooldown".to_string());
            }
        }
        match WgcMonitorCapturer::create(&target.id, target.x, target.y, target.width, target.height)
        {
            Ok(cap) => {
                state.cooldown_until = None;
                state.no_frame_streak = 0;
                state.capturer = Some(cap);
            }
            Err(err) => {
                state.cooldown_until = Some(Instant::now() + WGC_RETRY_COOLDOWN);
                return Err(err);
            }
        }
    }
    let Some(ref mut cap) = state.capturer else {
        return Err("wgc_missing".to_string());
    };
    match cap.capture_into(out) {
        Ok(()) => {
            state.no_frame_streak = 0;
            drop(state);
            if include_cursor {
                overlay_win32_cursor_into_rgba(cursor_surface, target.x, target.y, out);
            }
            Ok(())
        }
        Err(err) => {
            if err == "wgc_no_frame_arrived" {
                state.no_frame_streak = state.no_frame_streak.saturating_add(1);
                if state.no_frame_streak <= 3 {
                    return Err(err);
                }
            }
            state.capturer = None;
            state.no_frame_streak = 0;
            state.cooldown_until = Some(Instant::now() + WGC_RETRY_COOLDOWN);
            Err(err)
        }
    }
}

fn try_capture_dxgi_into(
    dxgi_state: &Mutex<DxgiState>,
    display_cache: &Mutex<Option<(Instant, Vec<DisplayInfo>)>>,
    cursor_surface: &Mutex<Option<CachedGdiSurface>>,
    target: &DisplayInfo,
    include_cursor: bool,
    out: &mut RawRgbaFrame,
) -> Result<(), DxgiCaptureError> {
    let mut state = dxgi_state.lock().unwrap_or_else(|e| e.into_inner());
    let needs_create = match state.duplicator {
        Some(ref dup) => !dup.matches(&target.id, target.width, target.height),
        None => true,
    };
    if needs_create {
        state.duplicator = None;
        if let Some(until) = state.cooldown_until {
            if Instant::now() < until {
                return Err(DxgiCaptureError::Transient("dxgi_retry_cooldown".to_string()));
            }
        }
        match DxgiDuplicator::acquire_or_create(&target.id, target.width, target.height) {
            Ok(dup) => {
                state.cooldown_until = None;
                state.duplicator = Some(dup);
            }
            Err(err) => {
                state.cooldown_until = Some(Instant::now() + DXGI_RETRY_COOLDOWN);
                return Err(DxgiCaptureError::Transient(err));
            }
        }
    }
    let Some(ref mut dup) = state.duplicator else {
        return Err(DxgiCaptureError::Transient("dxgi_missing".to_string()));
    };
    match dup.capture_into(out) {
        Ok(()) => {
            drop(state);
            if include_cursor {
                overlay_win32_cursor_into_rgba(cursor_surface, target.x, target.y, out);
            }
            Ok(())
        }
        Err(DxgiCaptureError::Transient(msg)) => Err(DxgiCaptureError::Transient(msg)),
        Err(DxgiCaptureError::ResetRequired(msg)) => {
            state.duplicator = None;
            state.cooldown_until = Some(Instant::now() + DXGI_RETRY_COOLDOWN);
            drop(state);
            *display_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
            Err(DxgiCaptureError::ResetRequired(msg))
        }
    }
}

fn capture_gdi_region_into(
    surface_cache: &Mutex<Option<CachedGdiSurface>>,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    include_cursor: bool,
    out: &mut RawRgbaFrame,
) -> Result<(), String> {
    ensure_per_monitor_dpi_aware();
    if width == 0 || height == 0 {
        return Err("invalid zero-sized display region".to_string());
    }
    let w_i32 = i32::try_from(width).map_err(|_| "display width overflow".to_string())?;
    let h_i32 = i32::try_from(height).map_err(|_| "display height overflow".to_string())?;
    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "capture frame byte size overflow".to_string())?;

    // SAFETY: Win32 GDI screen DC + persistent top-down 32-bit DIB capture.
    unsafe {
        let hwnd_desktop: HWND = zeroed();
        let null_dc: HDC = zeroed();
        let null_bmp: HBITMAP = zeroed();
        let null_brush: HBRUSH = zeroed();

        let hdc_screen = GetDC(hwnd_desktop);
        if hdc_screen == null_dc {
            return Err("GetDC(desktop) returned NULL".to_string());
        }
        let _screen_dc = ScreenDcGuard {
            hwnd_desktop,
            hdc_screen,
        };

        let mut surface_guard = surface_cache.lock().unwrap_or_else(|e| e.into_inner());
        let (hdc_mem, bits_ptr) =
            ensure_gdi_surface(&mut surface_guard, hdc_screen, width, height)?;

        let mut blt_ok = BitBlt(
            hdc_mem,
            0,
            0,
            w_i32,
            h_i32,
            hdc_screen,
            x,
            y,
            SRCCOPY | CAPTUREBLT,
        );
        if blt_ok == 0 {
            blt_ok = BitBlt(hdc_mem, 0, 0, w_i32, h_i32, hdc_screen, x, y, SRCCOPY);
        }
        if blt_ok == 0 {
            let err = GetLastError();
            *surface_guard = None;
            return Err(format!("BitBlt screen capture failed (error {err})"));
        }

        let mut draw_headless_fallback_cursor = false;
        if include_cursor {
            let mut ci: CURSORINFO = zeroed();
            ci.cbSize = size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut ci) != 0 {
                if (ci.flags & CURSOR_SHOWING) != 0 && ci.hCursor != zeroed() {
                    let mut hotspot_x = 0i32;
                    let mut hotspot_y = 0i32;
                    let mut ii: ICONINFO = zeroed();
                    if GetIconInfo(ci.hCursor, &mut ii) != 0 {
                        hotspot_x = ii.xHotspot as i32;
                        hotspot_y = ii.yHotspot as i32;
                        if ii.hbmMask != null_bmp {
                            DeleteObject(ii.hbmMask as HGDIOBJ);
                        }
                        if ii.hbmColor != null_bmp {
                            DeleteObject(ii.hbmColor as HGDIOBJ);
                        }
                    }
                    let cx = ci.ptScreenPos.x - x - hotspot_x;
                    let cy = ci.ptScreenPos.y - y - hotspot_y;
                    if cx > -64 && cy > -64 && cx < w_i32 + 64 && cy < h_i32 + 64 {
                        let _ =
                            DrawIconEx(hdc_mem, cx, cy, ci.hCursor, 0, 0, 0, null_brush, DI_NORMAL);
                    }
                } else if ci.flags == 0 {
                    draw_headless_fallback_cursor = true;
                }
            }
        }

        let _ = GdiFlush();

        let src_slice = core::slice::from_raw_parts(bits_ptr, byte_len);
        out.width = width;
        out.height = height;
        out.rgba.resize(byte_len, 0);
        out.rgba.copy_from_slice(src_slice);
        drop(surface_guard);

        for px in out.rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2); // BGRA -> RGBA
            px[3] = 255; // Opaque alpha for desktop surfaces
        }

        if include_cursor && draw_headless_fallback_cursor {
            let mut pt: POINT = zeroed();
            if GetCursorPos(&mut pt) != 0 {
                let lx = pt.x - x;
                let ly = pt.y - y;
                if lx >= 0 && ly >= 0 && lx < w_i32 && ly < h_i32 {
                    draw_fallback_arrow_cursor(&mut out.rgba, width, height, lx, ly);
                }
            }
        }

        Ok(())
    }
}

const SERVICE_UNLOCK_PIPE_NAME: &str = r"\\.\pipe\iwr-service-unlock";
const ENSURE_WORKER_COOLDOWN_MS: u64 = 3_000;
const PIPE_IO_TIMEOUT_MS: u32 = 1200;
const MAX_JSON_LINE: usize = 16 * 1024;

struct EventGuard(HANDLE);

impl EventGuard {
    fn create_manual_reset() -> Option<Self> {
        // SAFETY: Creates an unnamed manual-reset Win32 event handle closed on Drop.
        let h = unsafe { CreateEventW(null(), 1, 0, null()) };
        if h.is_null() {
            None
        } else {
            Some(Self(h))
        }
    }
}

impl Drop for EventGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned event handle.
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = null_mut();
        }
    }
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    wide
}

fn current_wts_session_id() -> Option<u32> {
    let mut sid: u32 = 0;
    // SAFETY: `ProcessIdToSessionId` writes the current process WTS session ID.
    let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut sid) };
    if ok != 0 && sid != 0 {
        Some(sid)
    } else {
        None
    }
}

fn open_pipe_client(pipe_name: &str, busy_wait_ms: u32) -> Option<HANDLE> {
    let pipe_w = to_wide_nul(pipe_name);
    // SAFETY: Opens existing overlapped Named Pipe handle; caller closes non-null handle with `CloseHandle`.
    unsafe {
        let mut h = CreateFileW(
            pipe_w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE && GetLastError() == ERROR_PIPE_BUSY && busy_wait_ms > 0 {
            let _ = WaitNamedPipeW(pipe_w.as_ptr(), busy_wait_ms);
            h = CreateFileW(
                pipe_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
        }
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            None
        } else {
            Some(h)
        }
    }
}

fn overlapped_read_chunk(handle: HANDLE, buf: &mut [u8], timeout_ms: u32) -> Result<usize, bool> {
    if buf.is_empty() {
        return Ok(0);
    }
    let Some(event) = EventGuard::create_manual_reset() else {
        return Err(false);
    };
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = event.0;
    let want = buf.len().min(u32::MAX as usize) as u32;
    let mut read_len: u32 = 0;
    // SAFETY: `handle` was opened with `FILE_FLAG_OVERLAPPED`; `ov` and `buf` stay alive until completion/cancel.
    let ok = unsafe { ReadFile(handle, buf.as_mut_ptr(), want, &mut read_len, &mut ov) };
    if ok != 0 {
        return Ok(read_len as usize);
    }
    let err = unsafe { GetLastError() };
    if err == ERROR_MORE_DATA {
        return Ok(read_len as usize);
    }
    if err == ERROR_BROKEN_PIPE {
        return Err(true);
    }
    if err != ERROR_IO_PENDING {
        return Err(false);
    }
    let wait = unsafe { WaitForSingleObject(event.0, timeout_ms) };
    if wait == WAIT_OBJECT_0 {
        let mut transferred: u32 = 0;
        let res = unsafe { GetOverlappedResult(handle, &ov, &mut transferred, 0) };
        let ov_err = unsafe { GetLastError() };
        if res != 0 || ov_err == ERROR_MORE_DATA {
            Ok(transferred as usize)
        } else {
            Err(ov_err == ERROR_BROKEN_PIPE)
        }
    } else {
        unsafe {
            let _ = CancelIoEx(handle, &ov);
            let mut transferred: u32 = 0;
            let _ = GetOverlappedResult(handle, &ov, &mut transferred, 1);
        }
        Err(false)
    }
}

fn pipe_write_all(handle: HANDLE, mut bytes: &[u8]) -> bool {
    let Some(event) = EventGuard::create_manual_reset() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_millis(u64::from(PIPE_IO_TIMEOUT_MS));
    while !bytes.is_empty() {
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u128::from(u32::MAX)) as u32;
        if remaining_ms == 0 {
            return false;
        }
        unsafe {
            let _ = ResetEvent(event.0);
        }
        let mut ov: OVERLAPPED = unsafe { zeroed() };
        ov.hEvent = event.0;
        let mut written: u32 = 0;
        let chunk_len = bytes.len().min(u32::MAX as usize) as u32;
        // SAFETY: `handle` is an overlapped Named Pipe handle and `bytes` is valid until `GetOverlappedResult`.
        let ok = unsafe { WriteFile(handle, bytes.as_ptr(), chunk_len, &mut written, &mut ov) };
        let step_written = if ok != 0 {
            written as usize
        } else if unsafe { GetLastError() } == ERROR_IO_PENDING {
            let wait = unsafe { WaitForSingleObject(event.0, remaining_ms) };
            if wait == WAIT_OBJECT_0 {
                let mut transferred: u32 = 0;
                if unsafe { GetOverlappedResult(handle, &ov, &mut transferred, 0) } != 0 {
                    transferred as usize
                } else {
                    return false;
                }
            } else {
                unsafe {
                    let _ = CancelIoEx(handle, &ov);
                    let mut transferred: u32 = 0;
                    let _ = GetOverlappedResult(handle, &ov, &mut transferred, 1);
                }
                return false;
            }
        } else {
            return false;
        };
        if step_written == 0 {
            return false;
        }
        bytes = &bytes[step_written..];
    }
    true
}

fn pipe_read_exact(handle: HANDLE, mut dst: &mut [u8]) -> bool {
    let deadline = Instant::now() + Duration::from_millis(u64::from(PIPE_IO_TIMEOUT_MS));
    while !dst.is_empty() {
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u128::from(u32::MAX)) as u32;
        if remaining_ms == 0 {
            return false;
        }
        let Ok(n) = overlapped_read_chunk(handle, dst, remaining_ms) else {
            return false;
        };
        if n == 0 {
            return false;
        }
        dst = &mut dst[n..];
    }
    true
}

fn read_pipe_json_line(handle: HANDLE) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_millis(u64::from(PIPE_IO_TIMEOUT_MS));
    let mut line = Vec::with_capacity(256);
    let mut chunk = [0u8; 512];
    loop {
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u128::from(u32::MAX)) as u32;
        if remaining_ms == 0 {
            chunk.fill(0);
            line.fill(0);
            return None;
        }
        match overlapped_read_chunk(handle, &mut chunk, remaining_ms) {
            Ok(0) | Err(true) => {
                chunk.fill(0);
                if line.is_empty() {
                    return None;
                }
                return Some(line);
            }
            Err(false) => {
                chunk.fill(0);
                line.fill(0);
                return None;
            }
            Ok(n) => {
                if let Some(nl) = chunk[..n].iter().position(|&b| b == b'\n') {
                    if line.len().saturating_add(nl) > MAX_JSON_LINE {
                        chunk[..n].fill(0);
                        line.fill(0);
                        return None;
                    }
                    line.extend_from_slice(&chunk[..nl]);
                    chunk[..n].fill(0);
                    return Some(line);
                }
                if line.len().saturating_add(n) > MAX_JSON_LINE {
                    chunk[..n].fill(0);
                    line.fill(0);
                    return None;
                }
                line.extend_from_slice(&chunk[..n]);
                chunk[..n].fill(0);
            }
        }
    }
}

fn ensure_winlogon_worker_throttled(sid: u32) -> bool {
    static LAST_ENSURE_MS: AtomicU64 = AtomicU64::new(0);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let prev = LAST_ENSURE_MS.load(Ordering::Acquire);
    if prev != 0 && now_ms.saturating_sub(prev) < ENSURE_WORKER_COOLDOWN_MS {
        return false;
    }
    if LAST_ENSURE_MS
        .compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let Some(h) = open_pipe_client(SERVICE_UNLOCK_PIPE_NAME, 250) else {
        return false;
    };
    let req = format!("{{\"op\":\"ensure-worker\",\"sessionId\":{sid}}}\n");
    let wrote = pipe_write_all(h, req.as_bytes());
    let resp = if wrote { read_pipe_json_line(h) } else { None };
    unsafe {
        let _ = CloseHandle(h);
    }
    let Some(mut line) = resp else {
        return false;
    };
    let ok = {
        let text = String::from_utf8_lossy(&line);
        text.contains("\"ok\":true") || text.contains("\"ok\": true")
    };
    line.fill(0);
    ok
}

struct PersistentCapturePipe {
    sid: u32,
    handle: isize,
}

impl Drop for PersistentCapturePipe {
    fn drop(&mut self) {
        let h = self.handle as HANDLE;
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            // SAFETY: `self` owns the open Named Pipe client handle.
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        self.handle = 0;
    }
}

static WORKER_CAPTURE_PIPE: Mutex<Option<PersistentCapturePipe>> = Mutex::new(None);

fn try_capture_via_winlogon_worker_into(out: &mut RawRgbaFrame) -> Result<(), String> {
    let sid = current_wts_session_id()
        .ok_or_else(|| "winlogon worker unavailable outside interactive WTS session".to_string())?;
    let worker_pipe = format!(r"\\.\pipe\iwr-winlogon-worker-{sid}");
    let mut guard = WORKER_CAPTURE_PIPE
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let mut last_err = String::new();
    for attempt in 0..2 {
        let need_open = match guard.as_ref() {
            Some(p) => p.sid != sid || p.handle == 0,
            None => true,
        };
        if need_open {
            *guard = None;
            let handle = match open_pipe_client(&worker_pipe, 50) {
                Some(h) => h,
                None => {
                    if attempt > 0 || !ensure_winlogon_worker_throttled(sid) {
                        return Err("winlogon worker pipe unavailable".to_string());
                    }
                    open_pipe_client(&worker_pipe, 200)
                        .ok_or_else(|| "winlogon worker pipe did not come online".to_string())?
                }
            };
            *guard = Some(PersistentCapturePipe {
                sid,
                handle: handle as isize,
            });
        }

        let handle = guard.as_ref().map(|p| p.handle as HANDLE).unwrap_or(null_mut());
        if handle.is_null() {
            *guard = None;
            last_err = "winlogon worker handle missing".to_string();
            continue;
        }

        if !pipe_write_all(handle, b"{\"op\":\"capture\"}\n") {
            *guard = None;
            last_err = "failed sending capture request to winlogon worker".to_string();
            continue;
        }

        let mut status = [0u8; 1];
        if !pipe_read_exact(handle, &mut status) {
            *guard = None;
            last_err = "winlogon worker capture response EOF".to_string();
            continue;
        }
        if status[0] != 1 {
            // Worker cleanly replied with 1-byte failure sentinel; pipe remains synchronized.
            return Err("winlogon worker capture failed".to_string());
        }

        let mut hdr = [0u8; WORKER_CAPTURE_HEADER_LEN];
        hdr[0] = status[0];
        if !pipe_read_exact(handle, &mut hdr[1..]) {
            *guard = None;
            last_err = "truncated winlogon worker capture header".to_string();
            continue;
        }

        let (width, height, rgba_len) = match decode_worker_capture_header(&hdr) {
            Ok(parsed) => parsed,
            Err(err) => {
                *guard = None;
                return Err(err);
            }
        };

        out.rgba.resize(rgba_len, 0);
        if !pipe_read_exact(handle, &mut out.rgba) {
            *guard = None;
            last_err = "truncated winlogon worker capture pixel payload".to_string();
            continue;
        }
        out.width = width;
        out.height = height;
        return Ok(());
    }

    Err(if last_err.is_empty() {
        "winlogon worker capture failed".to_string()
    } else {
        last_err
    })
}

impl CaptureBackend for Win32CaptureBackend {
    fn list_displays(&self) -> Vec<DisplayInfo> {
        self.merge_displays_with_simulated_and_fallback(self.cached_win32_displays())
    }

    fn refresh_displays(&self) -> Vec<DisplayInfo> {
        self.merge_displays_with_simulated_and_fallback(self.refresh_win32_displays())
    }

    fn capture_rgba(&self, display_id: &str) -> Result<RawRgbaFrame, String> {
        let mut frame = RawRgbaFrame::default();
        self.capture_rgba_into(display_id, true, &mut frame)?;
        Ok(frame)
    }

    fn capture_rgba_into(
        &self,
        display_id: &str,
        include_cursor: bool,
        out: &mut RawRgbaFrame,
    ) -> Result<(), String> {
        let attached = sync_thread_input_desktop();
        if !self.worker_fallback && !attached {
            return Err("failed to attach worker thread to active input desktop".to_string());
        }
        {
            let sim = self
                .simulated_virtual
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(vd) = sim.iter().find(|d| d.id == display_id) {
                render_standby_rgba_into(vd.width, vd.height, out);
                return Ok(());
            }
        }

        let find_target = |list: &[DisplayInfo]| -> Option<DisplayInfo> {
            if display_id.is_empty() || display_id == "primary" {
                list.iter()
                    .find(|d| d.primary)
                    .or_else(|| list.first())
                    .cloned()
            } else {
                list.iter().find(|d| d.id == display_id).cloned()
            }
        };

        let mut displays = self.cached_win32_displays();
        let target = match find_target(&displays) {
            Some(found) => Some(found),
            None => {
                // Requested display not found in cache; refresh immediately once.
                displays = self.refresh_win32_displays();
                find_target(&displays)
            }
        };

        if displays.is_empty()
            && (display_id.is_empty() || display_id == "primary" || display_id == "synthetic-0")
        {
            if self.worker_fallback
                && is_input_desktop_inaccessible()
                && try_capture_via_winlogon_worker_into(out).is_ok()
            {
                return Ok(());
            }
            // SAFETY: `GetSystemMetrics` queries primary desktop metrics even when monitors are in DPMS sleep.
            let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
            if cx > 0 && cy > 0 {
                return match capture_gdi_region_into(
                    &self.gdi_surface,
                    0,
                    0,
                    cx as u32,
                    cy as u32,
                    include_cursor,
                    out,
                ) {
                    Ok(()) => Ok(()),
                    Err(err) => {
                        if self.worker_fallback && try_capture_via_winlogon_worker_into(out).is_ok()
                        {
                            Ok(())
                        } else {
                            Err(err)
                        }
                    }
                };
            }
            render_standby_rgba_into(1280, 720, out);
            return Ok(());
        }

        let mut target = target.ok_or_else(|| format!("unknown display id: {display_id}"))?;
        let is_primary = target.primary || display_id.is_empty() || display_id == "primary";
        if self.worker_fallback
            && is_primary
            && is_input_desktop_inaccessible()
            && try_capture_via_winlogon_worker_into(out).is_ok()
        {
            return Ok(());
        }
        if !self.gdi_only {
            if target.is_virtual == Some(true) {
                if try_capture_wgc_into(
                    &self.wgc,
                    &self.cursor_surface,
                    &target,
                    include_cursor,
                    out,
                )
                .is_ok()
                {
                    return Ok(());
                }
                match try_capture_dxgi_into(
                    &self.dxgi,
                    &self.display_cache,
                    &self.cursor_surface,
                    &target,
                    include_cursor,
                    out,
                ) {
                    Ok(()) => return Ok(()),
                    Err(DxgiCaptureError::ResetRequired(_)) => {
                        let refreshed = self.refresh_win32_displays();
                        if let Some(updated) = find_target(&refreshed) {
                            target = updated;
                        }
                    }
                    Err(DxgiCaptureError::Transient(_)) => {}
                }
            } else {
                match try_capture_dxgi_into(
                    &self.dxgi,
                    &self.display_cache,
                    &self.cursor_surface,
                    &target,
                    include_cursor,
                    out,
                ) {
                    Ok(()) => return Ok(()),
                    Err(DxgiCaptureError::ResetRequired(_)) => {
                        let refreshed = self.refresh_win32_displays();
                        if let Some(updated) = find_target(&refreshed) {
                            target = updated;
                        }
                    }
                    Err(DxgiCaptureError::Transient(_)) => {}
                }
                if try_capture_wgc_into(
                    &self.wgc,
                    &self.cursor_surface,
                    &target,
                    include_cursor,
                    out,
                )
                .is_ok()
                {
                    return Ok(());
                }
            }
        }
        match capture_gdi_region_into(
            &self.gdi_surface,
            target.x,
            target.y,
            target.width,
            target.height,
            include_cursor,
            out,
        ) {
            Ok(()) => Ok(()),
            Err(err) => {
                if self.worker_fallback
                    && (is_primary || is_input_desktop_inaccessible())
                    && try_capture_via_winlogon_worker_into(out).is_ok()
                {
                    Ok(())
                } else {
                    Err(err)
                }
            }
        }
    }

    fn query_cursor_shape(&self) -> RemoteCursorShape {
        // SAFETY: Queries global cursor handle and compares against cached system cursor handles.
        unsafe {
            let mut ci: CURSORINFO = zeroed();
            ci.cbSize = size_of::<CURSORINFO>() as u32;
            if GetCursorInfo(&mut ci) == 0 {
                return RemoteCursorShape::Default;
            }
            if (ci.flags & CURSOR_SHOWING) == 0 || ci.hCursor.is_null() {
                return RemoteCursorShape::Default;
            }
            let h = ci.hCursor as usize;
            let c = system_cursors();
            if h == c.arrow && c.arrow != 0 {
                RemoteCursorShape::Default
            } else if h == c.ibeam && c.ibeam != 0 {
                RemoteCursorShape::Text
            } else if h == c.hand && c.hand != 0 {
                RemoteCursorShape::Pointer
            } else if h == c.wait && c.wait != 0 {
                RemoteCursorShape::Wait
            } else if h == c.appstarting && c.appstarting != 0 {
                RemoteCursorShape::Progress
            } else if h == c.cross && c.cross != 0 {
                RemoteCursorShape::Crosshair
            } else if h == c.sizewe && c.sizewe != 0 {
                RemoteCursorShape::EwResize
            } else if h == c.sizens && c.sizens != 0 {
                RemoteCursorShape::NsResize
            } else if h == c.sizenwse && c.sizenwse != 0 {
                RemoteCursorShape::NwseResize
            } else if h == c.sizenesw && c.sizenesw != 0 {
                RemoteCursorShape::NeswResize
            } else if h == c.sizeall && c.sizeall != 0 {
                RemoteCursorShape::Move
            } else if h == c.no && c.no != 0 {
                RemoteCursorShape::NotAllowed
            } else {
                RemoteCursorShape::Default
            }
        }
    }

    fn upsert_virtual_display(&self, mut info: DisplayInfo) {
        info.width = info.width.max(1);
        info.height = info.height.max(1);
        info.is_virtual = Some(true);
        {
            let mut guard = self
                .simulated_virtual
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.iter_mut().find(|d| d.id == info.id) {
                *existing = info;
            } else {
                guard.push(info);
            }
        }
        self.invalidate_display_cache();
    }

    fn remove_virtual_display(&self, id: &str) -> bool {
        let removed = {
            let mut guard = self
                .simulated_virtual
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let before = guard.len();
            guard.retain(|d| d.id != id);
            guard.len() != before
        };
        if removed {
            self.invalidate_display_cache();
        }
        removed
    }

    fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
        self.simulated_virtual
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iwr_protocol::VirtualDisplayPreset;

    #[test]
    fn list_displays_is_non_empty_and_primary_capture_produces_non_zero_rgba() {
        let backend = Win32CaptureBackend::new();
        let displays = backend.list_displays();
        assert!(
            !displays.is_empty(),
            "Win32CaptureBackend must return at least one display"
        );
        assert!(displays.iter().any(|d| d.width > 0 && d.height > 0));

        match backend.capture_rgba("primary") {
            Ok(frame) => {
                assert!(frame.width > 0 && frame.height > 0);
                assert_eq!(
                    frame.rgba.len(),
                    (frame.width as usize) * (frame.height as usize) * 4
                );
                assert!(
                    frame.rgba.iter().any(|&b| b != 0),
                    "captured RGBA frame must contain non-zero pixel bytes"
                );
            }
            Err(err)
                if err.contains("BitBlt screen capture failed (error 6)")
                    || err.contains("BitBlt screen capture failed (error 5)") =>
            {
                // Locked / disconnected / secure Windows desktops deny user-mode GDI BitBlt
                // with ERROR_INVALID_HANDLE (6) or ERROR_ACCESS_DENIED (5). Verify display
                // lookup and cache population still succeeded cleanly.
                assert!(backend.display_cache.lock().unwrap().is_some());
            }
            Err(err) => panic!("unexpected primary display capture failure on Windows: {err}"),
        }
    }

    #[test]
    fn looks_like_virtual_display_matches_known_markers_case_insensitively() {
        assert!(looks_like_virtual_display("Parsec Virtual Display Adapter"));
        assert!(looks_like_virtual_display("Snug Display 1"));
        assert!(looks_like_virtual_display("ROOT\\DISPLAY\\VDD_0"));
        assert!(looks_like_virtual_display("IddSampleDriver"));
        assert!(looks_like_virtual_display("Dummy HDMI Plug"));
        assert!(!looks_like_virtual_display(
            "NVIDIA GeForce RTX 4090 Generic PnP Monitor"
        ));
        assert!(!looks_like_virtual_display("Dell U2723QE"));
    }

    #[test]
    fn utf16_nul_to_string_stops_at_nul_and_trims_whitespace() {
        let buf: Vec<u16> = "  DISPLAY1  \0trailing".encode_utf16().collect();
        assert_eq!(utf16_nul_to_string(&buf), "DISPLAY1");

        let no_nul: Vec<u16> = "  Monitor  ".encode_utf16().collect();
        assert_eq!(utf16_nul_to_string(&no_nul), "Monitor");

        assert_eq!(utf16_nul_to_string(&[0, 65, 66]), "");
        assert_eq!(utf16_nul_to_string(&[]), "");
    }

    #[test]
    fn simulated_virtual_display_add_and_remove_invalidates_display_cache() {
        let backend = Win32CaptureBackend::new();

        // Populate cache via cached_win32_displays() and confirm back-to-back calls reuse it.
        let _ = backend.cached_win32_displays();
        let ts1 = backend
            .display_cache
            .lock()
            .unwrap()
            .as_ref()
            .expect("cache populated")
            .0;

        let _ = backend.cached_win32_displays();
        let ts2 = backend
            .display_cache
            .lock()
            .unwrap()
            .as_ref()
            .expect("cache still warm")
            .0;
        assert_eq!(
            ts1, ts2,
            "back-to-back cached_win32_displays must hit display cache"
        );

        // Adding a simulated virtual display invalidates the cache immediately.
        backend.upsert_virtual_display(DisplayInfo {
            id: "vdd-cache-test".to_string(),
            name: "Virtual Cache Test".to_string(),
            x: 1920,
            y: 0,
            width: 393,
            height: 852,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });
        assert!(
            backend.display_cache.lock().unwrap().is_none(),
            "upsert_virtual_display must invalidate cached Win32 displays"
        );

        // Capturing the simulated virtual display yields non-zero RGBA pixels.
        let vframe = backend
            .capture_rgba("vdd-cache-test")
            .expect("capture simulated virtual display");
        assert_eq!((vframe.width, vframe.height), (393, 852));
        assert!(vframe.rgba.iter().any(|&b| b != 0));

        // Re-populate cache, then confirm remove_virtual_display invalidates it again.
        let _ = backend.cached_win32_displays();
        assert!(backend.display_cache.lock().unwrap().is_some());
        assert!(backend.remove_virtual_display("vdd-cache-test"));
        assert!(
            backend.display_cache.lock().unwrap().is_none(),
            "remove_virtual_display must invalidate cached Win32 displays"
        );

        // Missing display_id triggers cache refresh and returns an unknown display error.
        let err = backend.capture_rgba("nonexistent-display-id").unwrap_err();
        assert!(err.contains("unknown display id"));
        assert!(backend.display_cache.lock().unwrap().is_some());
    }

    #[test]
    fn fallback_arrow_cursor_draws_12px_white_filled_black_outlined_arrow_and_clips_safely() {
        let width = 32u32;
        let height = 32u32;
        let mut rgba = vec![128u8; (width * height * 4) as usize];

        draw_fallback_arrow_cursor(&mut rgba, width, height, 4, 5);

        let pixel = |buf: &[u8], x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * width + x) * 4) as usize;
            [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
        };

        // Tip at (4, 5) is black outline.
        assert_eq!(pixel(&rgba, 4, 5), [0, 0, 0, 255]);
        // Interior fill pixel at (5, 7) (dx=1, dy=2 -> 'W') is white.
        assert_eq!(pixel(&rgba, 5, 7), [255, 255, 255, 255]);
        // Bottom row (dy=11 -> y=16, dx=0..1 '#') is black outline.
        assert_eq!(pixel(&rgba, 4, 16), [0, 0, 0, 255]);
        // Background outside sprite remains untouched gray.
        assert_eq!(pixel(&rgba, 0, 0), [128, 128, 128, 128]);
        assert_eq!(pixel(&rgba, 4, 17), [128, 128, 128, 128]);

        // Edge clipping at bottom-right corner must never panic.
        draw_fallback_arrow_cursor(&mut rgba, width, height, 30, 30);
        assert_eq!(pixel(&rgba, 30, 30), [0, 0, 0, 255]);
        assert_eq!(pixel(&rgba, 31, 31), [0, 0, 0, 255]);
    }
}
