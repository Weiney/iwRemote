use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ExtendedColorType, ImageBuffer, ImageEncoder, Rgba};
use iwr_input::DisplayBounds;
use iwr_protocol::{
    encode_base64, DisplayInfo, RemoteAppInfo, RemoteAppSource, RemoteWindowInfo,
    WindowWorkbenchAction,
};

use crate::window_restore::WindowRestoreManager;

pub const MAX_ICON_DATA_URL_LEN: usize = 65_536;
#[cfg_attr(not(windows), allow(dead_code))]
const ICON_CACHE_CAP: usize = 256;
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_INSTALLED_APPS: usize = 240;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectI32 {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub fn compensate_dwm_extended_frame(
    target: DisplayBounds,
    window_rect: RectI32,
    extended_frame: RectI32,
) -> DisplayBounds {
    let inset_left = (extended_frame.left.saturating_sub(window_rect.left)).clamp(0, 32);
    let inset_top = (extended_frame.top.saturating_sub(window_rect.top)).clamp(0, 32);
    let inset_right = (window_rect.right.saturating_sub(extended_frame.right)).clamp(0, 32);
    let inset_bottom = (window_rect.bottom.saturating_sub(extended_frame.bottom)).clamp(0, 32);

    DisplayBounds {
        x: target.x.saturating_sub(inset_left),
        y: target.y.saturating_sub(inset_top),
        width: target
            .width
            .saturating_add(inset_left)
            .saturating_add(inset_right)
            .max(120),
        height: target
            .height
            .saturating_add(inset_top)
            .saturating_add(inset_bottom)
            .max(120),
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn resolve_virtual_viewport_fit_target(
    work_left: i32,
    work_top: i32,
    work_w: i32,
    work_h: i32,
    action: WindowWorkbenchAction,
    target_is_virtual_or_cropped: bool,
) -> Option<DisplayBounds> {
    let w = work_w.max(200);
    let h = work_h.max(200);
    match action {
        WindowWorkbenchAction::SnugFit => Some(DisplayBounds::new(work_left, work_top, w, h)),
        WindowWorkbenchAction::Maximize if target_is_virtual_or_cropped => {
            Some(DisplayBounds::new(work_left, work_top, w, h))
        }
        WindowWorkbenchAction::LeftHalf if target_is_virtual_or_cropped => {
            Some(DisplayBounds::new(work_left, work_top, w / 2, h))
        }
        WindowWorkbenchAction::RightHalf if target_is_virtual_or_cropped => {
            let half = w / 2;
            Some(DisplayBounds::new(work_left + half, work_top, w - half, h))
        }
        _ => None,
    }
}

pub fn should_include_start_menu_entry(display_name: &str) -> bool {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    for blocked in [
        "uninstall",
        "uninst",
        "readme",
        "read me",
        "help",
        "manual",
        "documentation",
        "release notes",
        "changelog",
        "license",
    ] {
        if lower.contains(blocked) {
            return false;
        }
    }
    for blocked_zh in ["卸载", "帮助", "说明", "自述", "文档"] {
        if trimmed.contains(blocked_zh) {
            return false;
        }
    }
    true
}

pub(crate) fn encode_rgba_32x32_png_data_url(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
) -> Option<String> {
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_raw(width, height, rgba)?;
    let resized = if (width, height) != (32, 32) {
        image::imageops::resize(&img, 32, 32, FilterType::Triangle)
    } else {
        img
    };
    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new(&mut png_bytes);
    encoder
        .write_image(resized.as_raw(), 32, 32, ExtendedColorType::Rgba8)
        .ok()?;
    let data_url = format!("data:image/png;base64,{}", encode_base64(&png_bytes));
    if data_url.len() <= MAX_ICON_DATA_URL_LEN {
        Some(data_url)
    } else {
        None
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Default)]
struct BoundedIconCache {
    map: HashMap<String, Option<String>>,
    order: VecDeque<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl BoundedIconCache {
    fn get(&self, key: &str) -> Option<Option<String>> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: String, val: Option<String>) {
        if let Some(slot) = self.map.get_mut(&key) {
            *slot = val;
            return;
        }
        while self.order.len() >= ICON_CACHE_CAP {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, val);
    }
}

#[derive(Debug, Clone)]
enum LaunchTarget {
    #[cfg_attr(not(windows), allow(dead_code))]
    ShellOpen { target: String, args: Option<String> },
    Simulated { app_name: String, title: String, executable: String },
}

pub fn window_belongs_to_display(
    win_left: i32,
    win_top: i32,
    win_right: i32,
    win_bottom: i32,
    bounds: DisplayBounds,
) -> bool {
    if bounds.width <= 0 || bounds.height <= 0 || win_right <= win_left || win_bottom <= win_top {
        return false;
    }
    let bx1 = i64::from(bounds.x);
    let by1 = i64::from(bounds.y);
    let bx2 = bx1 + i64::from(bounds.width);
    let by2 = by1 + i64::from(bounds.height);

    let cx = (i64::from(win_left) + i64::from(win_right)) / 2;
    let cy = (i64::from(win_top) + i64::from(win_bottom)) / 2;
    if cx >= bx1 && cx < bx2 && cy >= by1 && cy < by2 {
        return true;
    }

    let ix0 = i64::from(win_left).max(bx1);
    let iy0 = i64::from(win_top).max(by1);
    let ix1 = i64::from(win_right).min(bx2);
    let iy1 = i64::from(win_bottom).min(by2);
    if ix1 <= ix0 || iy1 <= iy0 {
        return false;
    }
    let inter_area = (ix1 - ix0) * (iy1 - iy0);
    let win_area = i64::from(win_right - win_left) * i64::from(win_bottom - win_top);
    inter_area.saturating_mul(2) >= win_area
}

pub struct WorkbenchManager {
    fake_windows: bool,
    fake_capture: bool,
    mock_windows: Mutex<Vec<RemoteWindowInfo>>,
    app_allowlist: Mutex<HashMap<String, LaunchTarget>>,
    #[cfg_attr(not(windows), allow(dead_code))]
    icon_cache: Mutex<BoundedIconCache>,
    next_mock_seq: AtomicU64,
}

impl WorkbenchManager {
    pub fn new(fake_windows: bool) -> Self {
        Self::new_with_capture_mode(fake_windows, false)
    }

    pub fn new_with_capture_mode(fake_windows: bool, fake_capture: bool) -> Self {
        let env_fake = std::env::var("IWR_FAKE_WINDOWS")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);
        let env_fake_cap = std::env::var("IWR_FAKE_CAPTURE")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);
        let use_fake = fake_windows || env_fake;
        let use_fake_cap = fake_capture || env_fake_cap;
        let initial = vec![
            RemoteWindowInfo {
                id: "win-1001".to_string(),
                title: "iwRemote - Workspace".to_string(),
                app_name: "Code".to_string(),
                minimized: false,
                on_active_display: None,
                icon_data_url: None,
                can_restore: None,
                executable: Some("Code.exe".to_string()),
            },
            RemoteWindowInfo {
                id: "win-1002".to_string(),
                title: "Windows PowerShell".to_string(),
                app_name: "WindowsTerminal".to_string(),
                minimized: false,
                on_active_display: None,
                icon_data_url: None,
                can_restore: None,
                executable: Some("WindowsTerminal.exe".to_string()),
            },
            RemoteWindowInfo {
                id: "win-1003".to_string(),
                title: "Notes.md - Notepad".to_string(),
                app_name: "Notepad".to_string(),
                minimized: true,
                on_active_display: None,
                icon_data_url: None,
                can_restore: None,
                executable: Some("notepad.exe".to_string()),
            },
        ];
        Self {
            fake_windows: use_fake,
            fake_capture: use_fake_cap,
            mock_windows: Mutex::new(initial),
            app_allowlist: Mutex::new(HashMap::new()),
            icon_cache: Mutex::new(BoundedIconCache::default()),
            next_mock_seq: AtomicU64::new(2000),
        }
    }

    pub fn is_supported(&self) -> bool {
        cfg!(windows) || self.fake_windows
    }

    pub fn is_app_launcher_supported(&self) -> bool {
        cfg!(windows) || self.fake_windows || self.fake_capture
    }

    pub fn list_windows(
        &self,
        active_display_bounds: Option<DisplayBounds>,
    ) -> Result<Vec<RemoteWindowInfo>, String> {
        let dummy_restore = WindowRestoreManager::new(self.fake_windows);
        self.list_windows_with_context(active_display_bounds, &[], &dummy_restore)
    }

    pub fn list_windows_with_context(
        &self,
        active_display_bounds: Option<DisplayBounds>,
        all_displays: &[DisplayInfo],
        window_restore: &WindowRestoreManager,
    ) -> Result<Vec<RemoteWindowInfo>, String> {
        if self.fake_windows {
            let guard = self.mock_windows.lock().unwrap_or_else(|e| e.into_inner());
            let _ = (active_display_bounds, all_displays, window_restore);
            return Ok(guard.clone());
        }
        #[cfg(windows)]
        {
            Ok(win32_wb::enumerate_remote_windows(
                active_display_bounds,
                all_displays,
                window_restore,
                &self.icon_cache,
            ))
        }
        #[cfg(not(windows))]
        {
            let _ = (active_display_bounds, all_displays, window_restore);
            Err("window workbench unsupported on this OS".to_string())
        }
    }

    pub fn perform_action(
        &self,
        display_bounds: DisplayBounds,
        window_id: &str,
        action: WindowWorkbenchAction,
    ) -> Result<(), String> {
        self.perform_action_with_context(display_bounds, false, window_id, action, None, &[])
    }

    pub fn perform_action_with_context(
        &self,
        display_bounds: DisplayBounds,
        target_is_virtual_or_cropped: bool,
        window_id: &str,
        action: WindowWorkbenchAction,
        window_restore: Option<&WindowRestoreManager>,
        all_displays: &[DisplayInfo],
    ) -> Result<(), String> {
        if self.fake_windows {
            let mut guard = self.mock_windows.lock().unwrap_or_else(|e| e.into_inner());
            let idx = guard
                .iter()
                .position(|w| w.id == window_id)
                .ok_or_else(|| format!("window not found: {window_id}"))?;

            match action {
                WindowWorkbenchAction::Minimize => {
                    guard[idx].minimized = true;
                }
                WindowWorkbenchAction::SnugFit => {
                    guard[idx].minimized = false;
                    guard[idx].on_active_display = Some(true);
                    guard[idx].can_restore = Some(true);
                    if idx > 0 {
                        let win = guard.remove(idx);
                        guard.insert(0, win);
                    }
                }
                WindowWorkbenchAction::Restore => {
                    guard[idx].minimized = false;
                    guard[idx].on_active_display = Some(false);
                    guard[idx].can_restore = None;
                }
                WindowWorkbenchAction::Close => {
                    guard.remove(idx);
                }
                WindowWorkbenchAction::Focus
                | WindowWorkbenchAction::Maximize
                | WindowWorkbenchAction::LeftHalf
                | WindowWorkbenchAction::RightHalf => {
                    guard[idx].minimized = false;
                    if target_is_virtual_or_cropped {
                        guard[idx].can_restore = Some(true);
                    }
                    if idx > 0 {
                        let win = guard.remove(idx);
                        guard.insert(0, win);
                    }
                }
            }
            let _ = (display_bounds, window_restore, all_displays);
            return Ok(());
        }

        #[cfg(windows)]
        {
            match action {
                WindowWorkbenchAction::Restore => {
                    if let Some(wr) = window_restore {
                        wr.restore_single_window(window_id, all_displays)
                    } else {
                        win32_wb::perform_win32_window_action(
                            display_bounds,
                            target_is_virtual_or_cropped,
                            window_id,
                            action,
                        )
                    }
                }
                WindowWorkbenchAction::Close => {
                    if let Some(wr) = window_restore {
                        wr.restore_before_close(window_id, all_displays);
                    }
                    win32_wb::perform_win32_window_action(
                        display_bounds,
                        target_is_virtual_or_cropped,
                        window_id,
                        action,
                    )
                }
                _ => win32_wb::perform_win32_window_action(
                    display_bounds,
                    target_is_virtual_or_cropped,
                    window_id,
                    action,
                ),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (
                display_bounds,
                target_is_virtual_or_cropped,
                window_id,
                action,
                window_restore,
                all_displays,
            );
            Err("window workbench unsupported on this OS".to_string())
        }
    }

    pub fn list_installed_apps(&self) -> Result<Vec<RemoteAppInfo>, String> {
        if self.fake_windows || self.fake_capture {
            let icon = encode_rgba_32x32_png_data_url(2, 2, [64, 156, 255, 255].repeat(4));
            let entries = vec![
                (
                    RemoteAppInfo {
                        id: "sys-explorer".to_string(),
                        name: "文件资源管理器".to_string(),
                        icon_data_url: icon.clone(),
                        source: Some(RemoteAppSource::System),
                    },
                    LaunchTarget::Simulated {
                        app_name: "explorer".to_string(),
                        title: "文件资源管理器".to_string(),
                        executable: "explorer.exe".to_string(),
                    },
                ),
                (
                    RemoteAppInfo {
                        id: "sys-terminal".to_string(),
                        name: "Windows 终端".to_string(),
                        icon_data_url: icon.clone(),
                        source: Some(RemoteAppSource::System),
                    },
                    LaunchTarget::Simulated {
                        app_name: "WindowsTerminal".to_string(),
                        title: "Windows PowerShell".to_string(),
                        executable: "WindowsTerminal.exe".to_string(),
                    },
                ),
                (
                    RemoteAppInfo {
                        id: "sys-notepad".to_string(),
                        name: "记事本".to_string(),
                        icon_data_url: icon.clone(),
                        source: Some(RemoteAppSource::System),
                    },
                    LaunchTarget::Simulated {
                        app_name: "Notepad".to_string(),
                        title: "无标题 - 记事本".to_string(),
                        executable: "notepad.exe".to_string(),
                    },
                ),
                (
                    RemoteAppInfo {
                        id: "lnk-vscode".to_string(),
                        name: "Visual Studio Code".to_string(),
                        icon_data_url: icon,
                        source: Some(RemoteAppSource::StartMenu),
                    },
                    LaunchTarget::Simulated {
                        app_name: "Code".to_string(),
                        title: "Visual Studio Code".to_string(),
                        executable: "Code.exe".to_string(),
                    },
                ),
            ];
            let mut allow = self
                .app_allowlist
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            allow.clear();
            let mut out = Vec::with_capacity(entries.len());
            for (info, target) in entries {
                allow.insert(info.id.clone(), target);
                out.push(info);
            }
            return Ok(out);
        }

        #[cfg(windows)]
        {
            let entries = win32_wb::enumerate_installed_apps(&self.icon_cache);
            let mut allow = self
                .app_allowlist
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            allow.clear();
            let mut out = Vec::with_capacity(entries.len());
            for (info, target) in entries {
                allow.insert(info.id.clone(), target);
                out.push(info);
            }
            Ok(out)
        }
        #[cfg(not(windows))]
        {
            Err("app launcher unsupported on this OS".to_string())
        }
    }

    pub fn launch_installed_app(
        &self,
        app_id: &str,
        active_bounds: DisplayBounds,
        active_is_virtual: bool,
        active_is_cropped: bool,
        window_restore: &WindowRestoreManager,
        all_displays: &[DisplayInfo],
    ) -> Result<Option<String>, String> {
        let lookup = {
            let allow = self
                .app_allowlist
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            allow.get(app_id).cloned()
        };
        let target = match lookup {
            Some(t) => t,
            None => {
                // Populate allowlist once if not enumerated yet in this session, then re-check strictly.
                let is_empty = self
                    .app_allowlist
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_empty();
                if is_empty {
                    let _ = self.list_installed_apps();
                }
                let allow = self
                    .app_allowlist
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                allow
                    .get(app_id)
                    .cloned()
                    .ok_or_else(|| format!("unknown or disallowed app_id: {app_id}"))?
            }
        };

        match target {
            LaunchTarget::Simulated {
                app_name,
                title,
                executable,
            } => {
                let _ = (active_bounds, window_restore, all_displays);
                let seq = self.next_mock_seq.fetch_add(1, Ordering::Relaxed);
                let win_id = format!("win-{seq}");
                let mut guard = self.mock_windows.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert(
                    0,
                    RemoteWindowInfo {
                        id: win_id.clone(),
                        title,
                        app_name,
                        minimized: false,
                        on_active_display: Some(true),
                        icon_data_url: None,
                        can_restore: (active_is_virtual || active_is_cropped).then_some(true),
                        executable: Some(executable),
                    },
                );
                Ok(Some(win_id))
            }
            LaunchTarget::ShellOpen { target, args } => {
                #[cfg(windows)]
                {
                    win32_wb::launch_and_snug_fit(
                        &target,
                        args.as_deref(),
                        active_bounds,
                        active_is_virtual,
                        active_is_cropped,
                        window_restore,
                        all_displays,
                    )
                }
                #[cfg(not(windows))]
                {
                    let _ = (
                        target,
                        args,
                        active_bounds,
                        active_is_virtual,
                        active_is_cropped,
                        window_restore,
                        all_displays,
                    );
                    Err("app launcher unsupported on this OS".to_string())
                }
            }
        }
    }
}

#[cfg(windows)]
mod win32_wb {
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::mem::{size_of, transmute, zeroed};
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use iwr_input::DisplayBounds;
    use iwr_protocol::{
        DisplayInfo, RemoteAppInfo, RemoteAppSource, RemoteWindowInfo, WindowWorkbenchAction,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW, MonitorFromPoint,
        MonitorFromWindow, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::System::Threading::{
        AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess,
        QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, ShellExecuteW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
        SHGFI_USEFILEATTRIBUTES,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, DestroyIcon, EnumWindows, GetClassLongPtrW, GetForegroundWindow,
        GetIconInfo, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
        PostMessageW, SendMessageTimeoutW, SetForegroundWindow, SetWindowPos, ShowWindow,
        GCLP_HICON, GCLP_HICONSM, GWL_EXSTYLE, HICON, HWND_TOP, ICONINFO, ICON_BIG, ICON_SMALL,
        ICON_SMALL2, SMTO_ABORTIFHUNG, SWP_SHOWWINDOW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE,
        SW_SHOWNORMAL, WINDOWPLACEMENT, WM_CLOSE, WM_GETICON, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };

    use super::{
        compensate_dwm_extended_frame, encode_rgba_32x32_png_data_url,
        should_include_start_menu_entry, BoundedIconCache, LaunchTarget, RectI32,
        MAX_INSTALLED_APPS,
    };
    use crate::window_restore::{virtual_display_rects, WindowRestoreManager};

    const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
    const DWMWA_CLOAKED: u32 = 14;

    type DwmGetWindowAttributeFn = unsafe extern "system" fn(HWND, u32, *mut c_void, u32) -> i32;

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

    fn query_dwm_extended_frame(hwnd: HWND) -> Option<RectI32> {
        let dwm_fn = dwm_get_window_attribute()?;
        let mut rc: RECT = unsafe { zeroed() };
        let hr = unsafe {
            dwm_fn(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut rc as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
        };
        if hr >= 0 && rc.right > rc.left && rc.bottom > rc.top {
            Some(RectI32 {
                left: rc.left,
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom,
            })
        } else {
            None
        }
    }

    struct IconInfoGuard(ICONINFO);
    impl Drop for IconInfoGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.0.hbmColor.is_null() {
                    let _ = DeleteObject(self.0.hbmColor as HGDIOBJ);
                }
                if !self.0.hbmMask.is_null() {
                    let _ = DeleteObject(self.0.hbmMask as HGDIOBJ);
                }
            }
        }
    }

    struct ScreenDcGuard(HDC);
    impl Drop for ScreenDcGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = ReleaseDC(null_mut(), self.0);
                }
            }
        }
    }

    fn hicon_to_png_data_url(hicon: HICON) -> Option<String> {
        if hicon.is_null() {
            return None;
        }
        unsafe {
            let mut ii: ICONINFO = zeroed();
            if GetIconInfo(hicon, &mut ii) == 0 {
                return None;
            }
            let _ii_guard = IconInfoGuard(ii);

            let hdc = GetDC(null_mut());
            if hdc.is_null() {
                return None;
            }
            let _dc_guard = ScreenDcGuard(hdc);

            let (w, h, has_color) = if !ii.hbmColor.is_null() {
                let mut bmp: BITMAP = zeroed();
                if GetObjectW(
                    ii.hbmColor as HGDIOBJ,
                    size_of::<BITMAP>() as i32,
                    (&mut bmp as *mut BITMAP).cast(),
                ) == 0
                {
                    return None;
                }
                (bmp.bmWidth, bmp.bmHeight.abs(), true)
            } else if !ii.hbmMask.is_null() {
                let mut bmp: BITMAP = zeroed();
                if GetObjectW(
                    ii.hbmMask as HGDIOBJ,
                    size_of::<BITMAP>() as i32,
                    (&mut bmp as *mut BITMAP).cast(),
                ) == 0
                {
                    return None;
                }
                (bmp.bmWidth, (bmp.bmHeight.abs() / 2).max(1), false)
            } else {
                return None;
            };

            if w <= 0 || h <= 0 || w > 512 || h > 512 {
                return None;
            }
            let wu = w as u32;
            let hu = h as u32;
            let byte_len = (wu as usize) * (hu as usize) * 4;
            let mut bgra = vec![0u8; byte_len];

            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let src_bmp = if has_color { ii.hbmColor } else { ii.hbmMask };
            let rows = GetDIBits(
                hdc,
                src_bmp,
                0,
                hu,
                bgra.as_mut_ptr().cast(),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if rows == 0 {
                return None;
            }

            let mut rgba = vec![0u8; byte_len];
            let mut any_nonzero_alpha = false;
            for (src, dst) in bgra
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = src[3];
                if src[3] != 0 {
                    any_nonzero_alpha = true;
                }
            }

            if !any_nonzero_alpha && !ii.hbmMask.is_null() {
                let mut mask_bgra = vec![0u8; byte_len];
                let mask_rows = GetDIBits(
                    hdc,
                    ii.hbmMask,
                    0,
                    hu,
                    mask_bgra.as_mut_ptr().cast(),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                if mask_rows > 0 {
                    for (m, px) in mask_bgra
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
                    {
                        let transparent = m[0] > 128 && m[1] > 128 && m[2] > 128;
                        px[3] = if transparent { 0 } else { 255 };
                    }
                } else {
                    for px in rgba.as_chunks_mut::<4>().0 {
                        px[3] = 255;
                    }
                }
            }

            encode_rgba_32x32_png_data_url(wu, hu, rgba)
        }
    }

    fn extract_icon_for_path(path: &str, cache: &Mutex<BoundedIconCache>) -> Option<String> {
        let key = path.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        {
            let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.get(&key) {
                return cached;
            }
        }

        let mut wide: Vec<u16> = path.encode_utf16().collect();
        wide.push(0);
        let mut extracted: Option<String> = None;
        unsafe {
            let mut sfi: SHFILEINFOW = zeroed();
            let mut res = SHGetFileInfoW(
                wide.as_ptr(),
                0,
                &mut sfi,
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            );
            if (res == 0 || sfi.hIcon.is_null()) && !path.contains(':') {
                res = SHGetFileInfoW(
                    wide.as_ptr(),
                    FILE_ATTRIBUTE_NORMAL,
                    &mut sfi,
                    size_of::<SHFILEINFOW>() as u32,
                    SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
                );
            }
            if res != 0 && !sfi.hIcon.is_null() {
                extracted = hicon_to_png_data_url(sfi.hIcon);
                let _ = DestroyIcon(sfi.hIcon);
            }
        }

        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key, extracted.clone());
        extracted
    }

    fn extract_icon_for_window(
        hwnd: HWND,
        exe_full_path: Option<&str>,
        cache: &Mutex<BoundedIconCache>,
    ) -> Option<String> {
        if let Some(p) = exe_full_path {
            let key = p.trim().to_ascii_lowercase();
            let cached = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key);
            if let Some(Some(hit)) = cached {
                return Some(hit);
            }
        }
        unsafe {
            for icon_kind in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
                let mut hicon_raw = 0usize;
                let ok = SendMessageTimeoutW(
                    hwnd,
                    WM_GETICON,
                    icon_kind as usize,
                    0,
                    SMTO_ABORTIFHUNG,
                    50,
                    &mut hicon_raw,
                );
                if ok != 0 && hicon_raw != 0 {
                    if let Some(url) = hicon_to_png_data_url(hicon_raw as HICON) {
                        return Some(url);
                    }
                }
            }
            for cls_idx in [GCLP_HICON, GCLP_HICONSM] {
                let hicon_raw = GetClassLongPtrW(hwnd, cls_idx);
                if hicon_raw != 0 {
                    if let Some(url) = hicon_to_png_data_url(hicon_raw as HICON) {
                        return Some(url);
                    }
                }
            }
        }
        exe_full_path.and_then(|p| extract_icon_for_path(p, cache))
    }

    struct EnumContext<'a> {
        own_pid: u32,
        active_bounds: Option<DisplayBounds>,
        target_hmon: HMONITOR,
        has_physical_display: bool,
        virtual_rects: Vec<crate::window_restore::WindowRect>,
        window_restore: &'a WindowRestoreManager,
        icon_cache: &'a Mutex<BoundedIconCache>,
        out: Vec<RemoteWindowInfo>,
    }

    fn resolve_target_hmon(bounds: DisplayBounds) -> HMONITOR {
        if bounds.width <= 0 || bounds.height <= 0 {
            return null_mut();
        }
        let center = POINT {
            x: bounds.x.saturating_add(bounds.width.max(1) / 2),
            y: bounds.y.saturating_add(bounds.height.max(1) / 2),
        };
        unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST) }
    }

    unsafe fn is_window_on_display(
        hwnd: HWND,
        bounds: DisplayBounds,
        target_hmon: HMONITOR,
        minimized: bool,
    ) -> bool {
        if minimized {
            let mut wp: WINDOWPLACEMENT = zeroed();
            wp.length = size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(hwnd, &mut wp) != 0 {
                let rc = wp.rcNormalPosition;
                if rc.right > rc.left && rc.bottom > rc.top {
                    return super::window_belongs_to_display(
                        rc.left, rc.top, rc.right, rc.bottom, bounds,
                    );
                }
            }
            let win_hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            return !target_hmon.is_null() && !win_hmon.is_null() && win_hmon == target_hmon;
        }
        let win_hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if !target_hmon.is_null() && !win_hmon.is_null() {
            return win_hmon == target_hmon;
        }
        let mut cur: RECT = zeroed();
        if GetWindowRect(hwnd, &mut cur) != 0 {
            return super::window_belongs_to_display(
                cur.left, cur.top, cur.right, cur.bottom, bounds,
            );
        }
        false
    }

    fn query_process_image_info(pid: u32) -> (String, Option<String>, Option<String>) {
        unsafe {
            let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if hproc.is_null() {
                return (format!("PID {pid}"), None, None);
            }
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len);
            let _ = CloseHandle(hproc);
            if ok == 0 || len == 0 {
                return (format!("PID {pid}"), None, None);
            }
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            let p = Path::new(&full);
            let app_name = p
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("App")
                .to_string();
            let executable = p
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(512).collect());
            (app_name, executable, Some(full))
        }
    }

    unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            let ctx = &mut *(lparam as *mut EnumContext<'_>);
            if IsWindowVisible(hwnd) == 0 {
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

            // Skip DWM-cloaked windows (suspended UWP shells, inactive virtual desktop windows).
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
            let title = String::from_utf16_lossy(&buf[..copied as usize])
                .trim()
                .to_string();
            if title.is_empty() || title == "Program Manager" {
                return 1;
            }

            let id = format!("hwnd-{}", hwnd as usize);
            let minimized = IsIconic(hwnd) != 0;
            let on_active_display = ctx.active_bounds.map(|bounds| {
                is_window_on_display(hwnd, bounds, ctx.target_hmon, minimized)
            });

            let has_ledger = ctx.window_restore.has_saved_window(&id);
            let mut on_virtual = false;
            if !minimized && !ctx.virtual_rects.is_empty() {
                let mut cur: RECT = zeroed();
                if GetWindowRect(hwnd, &mut cur) != 0 {
                    on_virtual = ctx.virtual_rects.iter().any(|vr| {
                        let b = DisplayBounds::new(vr.x, vr.y, vr.width, vr.height);
                        super::window_belongs_to_display(cur.left, cur.top, cur.right, cur.bottom, b)
                    });
                }
            }
            let can_restore =
                (has_ledger || (on_virtual && ctx.has_physical_display)).then_some(true);

            let (app_name, executable, full_exe) = query_process_image_info(pid);
            let icon_data_url =
                extract_icon_for_window(hwnd, full_exe.as_deref(), ctx.icon_cache);

            ctx.out.push(RemoteWindowInfo {
                id,
                title,
                app_name,
                minimized,
                on_active_display,
                icon_data_url,
                can_restore,
                executable,
            });
            1
        }))
        .unwrap_or(1)
    }

    pub fn enumerate_remote_windows(
        active_display_bounds: Option<DisplayBounds>,
        all_displays: &[DisplayInfo],
        window_restore: &WindowRestoreManager,
        icon_cache: &Mutex<BoundedIconCache>,
    ) -> Vec<RemoteWindowInfo> {
        let valid_bounds = active_display_bounds.filter(|b| b.width > 0 && b.height > 0);
        let target_hmon = valid_bounds.map(resolve_target_hmon).unwrap_or(null_mut());
        let has_physical_display = all_displays.iter().any(|d| d.is_virtual != Some(true));
        let virtual_rects = virtual_display_rects(all_displays);
        let mut ctx = EnumContext {
            own_pid: unsafe { GetCurrentProcessId() },
            active_bounds: valid_bounds,
            target_hmon,
            has_physical_display,
            virtual_rects,
            window_restore,
            icon_cache,
            out: Vec::new(),
        };
        unsafe {
            let _ = EnumWindows(
                Some(enum_windows_cb),
                (&mut ctx as *mut EnumContext<'_>) as isize,
            );
        }
        ctx.out
    }

    fn resolve_work_area(bounds: DisplayBounds, use_full_bounds: bool) -> RECT {
        if use_full_bounds && bounds.width > 0 && bounds.height > 0 {
            return RECT {
                left: bounds.x,
                top: bounds.y,
                right: bounds.x.saturating_add(bounds.width),
                bottom: bounds.y.saturating_add(bounds.height),
            };
        }
        unsafe {
            let center = POINT {
                x: bounds.x.saturating_add(bounds.width.max(1) / 2),
                y: bounds.y.saturating_add(bounds.height.max(1) / 2),
            };
            let hmon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_null() {
                let mut mi: MONITORINFO = zeroed();
                mi.cbSize = size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) != 0 {
                    return mi.rcWork;
                }
            }
        }
        RECT {
            left: bounds.x,
            top: bounds.y,
            right: bounds.x.saturating_add(bounds.width.max(800)),
            bottom: bounds.y.saturating_add(bounds.height.max(600)),
        }
    }

    unsafe fn window_matches_target_display(
        hwnd: HWND,
        bounds: DisplayBounds,
        target_hmon: HMONITOR,
    ) -> bool {
        if bounds.width <= 0 || bounds.height <= 0 {
            return true;
        }
        let win_hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let hmon_matches =
            !target_hmon.is_null() && !win_hmon.is_null() && win_hmon == target_hmon;
        let mut cur: RECT = zeroed();
        if GetWindowRect(hwnd, &mut cur) != 0 {
            let rect_matches = super::window_belongs_to_display(
                cur.left, cur.top, cur.right, cur.bottom, bounds,
            );
            hmon_matches && rect_matches
        } else {
            hmon_matches
        }
    }

    unsafe fn move_window_onto_work_area(hwnd: HWND, work: &RECT) {
        unsafe {
            let mut cur: RECT = zeroed();
            if GetWindowRect(hwnd, &mut cur) == 0 {
                return;
            }
            let work_w = (work.right - work.left).max(200);
            let work_h = (work.bottom - work.top).max(200);
            let win_w = (cur.right - cur.left).clamp(200, work_w);
            let win_h = (cur.bottom - cur.top).clamp(160, work_h);
            let x = work.left + (work_w - win_w) / 2;
            let y = work.top + (work_h - win_h) / 2;
            let _ = SetWindowPos(hwnd, HWND_TOP, x, y, win_w, win_h, SWP_SHOWWINDOW);
        }
    }

    unsafe fn focus_window_attached(hwnd: HWND) {
        let cur_tid = GetCurrentThreadId();
        let fg_hwnd = GetForegroundWindow();
        let fg_tid = if !fg_hwnd.is_null() {
            GetWindowThreadProcessId(fg_hwnd, null_mut())
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(hwnd, null_mut());

        let attached_fg =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        let attached_target = target_tid != 0
            && target_tid != cur_tid
            && target_tid != fg_tid
            && AttachThreadInput(cur_tid, target_tid, 1) != 0;

        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);

        if attached_target {
            let _ = AttachThreadInput(cur_tid, target_tid, 0);
        }
        if attached_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }

    unsafe fn apply_snug_fit_with_dwm_compensation(hwnd: HWND, target: DisplayBounds) {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        for pass in 0..2 {
            let mut wr: RECT = zeroed();
            let adjusted = if GetWindowRect(hwnd, &mut wr) != 0 {
                if let Some(ef) = query_dwm_extended_frame(hwnd) {
                    compensate_dwm_extended_frame(
                        target,
                        RectI32 {
                            left: wr.left,
                            top: wr.top,
                            right: wr.right,
                            bottom: wr.bottom,
                        },
                        ef,
                    )
                } else {
                    target
                }
            } else {
                target
            };
            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                adjusted.x,
                adjusted.y,
                adjusted.width,
                adjusted.height,
                SWP_SHOWWINDOW,
            );
            if pass == 0 {
                // Re-check once in case SW_RESTORE just populated DWM extended frame bounds.
                let mut post_wr: RECT = zeroed();
                if GetWindowRect(hwnd, &mut post_wr) != 0 {
                    if let Some(post_ef) = query_dwm_extended_frame(hwnd) {
                        if post_ef.left == target.x
                            && post_ef.top == target.y
                            && (post_ef.right - post_ef.left) == target.width
                            && (post_ef.bottom - post_ef.top) == target.height
                        {
                            break;
                        }
                    }
                }
            }
        }
        focus_window_attached(hwnd);
    }

    pub fn perform_win32_window_action(
        display_bounds: DisplayBounds,
        target_is_virtual_or_cropped: bool,
        window_id: &str,
        action: WindowWorkbenchAction,
    ) -> Result<(), String> {
        let raw_addr = window_id
            .strip_prefix("hwnd-")
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(|| format!("invalid window id: {window_id}"))?;
        let hwnd = raw_addr as HWND;

        unsafe {
            if hwnd.is_null() || IsWindow(hwnd) == 0 {
                return Err("target window no longer exists".to_string());
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == GetCurrentProcessId() {
                return Err("cannot manipulate host process window".to_string());
            }

            let target_hmon = resolve_target_hmon(display_bounds);
            let work = resolve_work_area(display_bounds, target_is_virtual_or_cropped);
            let work_w = (work.right - work.left).max(200);
            let work_h = (work.bottom - work.top).max(200);

            if let Some(target) = super::resolve_virtual_viewport_fit_target(
                work.left,
                work.top,
                work_w,
                work_h,
                action,
                target_is_virtual_or_cropped,
            ) {
                apply_snug_fit_with_dwm_compensation(hwnd, target);
                return Ok(());
            }

            match action {
                WindowWorkbenchAction::Focus => {
                    if IsIconic(hwnd) != 0 {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    if !window_matches_target_display(hwnd, display_bounds, target_hmon) {
                        if IsZoomed(hwnd) != 0 {
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                        }
                        move_window_onto_work_area(hwnd, &work);
                    }
                    focus_window_attached(hwnd);
                }
                WindowWorkbenchAction::Maximize => {
                    if IsIconic(hwnd) != 0 {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    if !window_matches_target_display(hwnd, display_bounds, target_hmon) {
                        if IsZoomed(hwnd) != 0 {
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                        }
                        move_window_onto_work_area(hwnd, &work);
                    }
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    focus_window_attached(hwnd);
                }
                WindowWorkbenchAction::Minimize => {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                WindowWorkbenchAction::LeftHalf => {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOP,
                        work.left,
                        work.top,
                        work_w / 2,
                        work_h,
                        SWP_SHOWWINDOW,
                    );
                    focus_window_attached(hwnd);
                }
                WindowWorkbenchAction::RightHalf => {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let half = work_w / 2;
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOP,
                        work.left + half,
                        work.top,
                        work_w - half,
                        work_h,
                        SWP_SHOWWINDOW,
                    );
                    focus_window_attached(hwnd);
                }
                WindowWorkbenchAction::SnugFit => {
                    let target = DisplayBounds::new(work.left, work.top, work_w, work_h);
                    apply_snug_fit_with_dwm_compensation(hwnd, target);
                }
                WindowWorkbenchAction::Restore => {
                    if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    move_window_onto_work_area(hwnd, &work);
                    focus_window_attached(hwnd);
                }
                WindowWorkbenchAction::Close => {
                    let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
        }
        Ok(())
    }

    fn fnv1a_64_hex(s: &str) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in s.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{h:016x}")
    }

    fn collect_lnk_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > 4 || out.len() >= MAX_INSTALLED_APPS {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if out.len() >= MAX_INSTALLED_APPS {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                collect_lnk_files(&path, depth + 1, out);
            } else if ft.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            {
                out.push(path);
            }
        }
    }

    pub fn enumerate_installed_apps(
        icon_cache: &Mutex<BoundedIconCache>,
    ) -> Vec<(RemoteAppInfo, LaunchTarget)> {
        let mut out = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();

        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
        let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();

        let explorer_exe = format!(r"{sys_root}\explorer.exe");
        let wt_exe = format!(r"{local_app_data}\Microsoft\WindowsApps\wt.exe");
        let ps_exe = format!(r"{sys_root}\System32\WindowsPowerShell\v1.0\powershell.exe");
        let notepad_exe = format!(r"{sys_root}\System32\notepad.exe");
        let taskmgr_exe = format!(r"{sys_root}\System32\Taskmgr.exe");
        let settings_icon = format!(r"{sys_root}\ImmersiveControlPanel\SystemSettings.exe");

        let mut essentials: Vec<(&str, &str, &str, &str)> = vec![
            ("sys-explorer", "文件资源管理器", "explorer.exe", &explorer_exe),
        ];
        if !local_app_data.is_empty() && Path::new(&wt_exe).exists() {
            essentials.push(("sys-terminal", "Windows 终端", &wt_exe, &wt_exe));
        } else {
            essentials.push(("sys-powershell", "PowerShell", &ps_exe, &ps_exe));
        }
        essentials.push(("sys-notepad", "记事本", &notepad_exe, &notepad_exe));
        essentials.push(("sys-taskmgr", "任务管理器", &taskmgr_exe, &taskmgr_exe));
        essentials.push(("sys-settings", "系统设置", "ms-settings:", &settings_icon));

        for (id, name, target, icon_path) in essentials {
            seen_names.insert(name.to_ascii_lowercase());
            let icon_data_url = extract_icon_for_path(icon_path, icon_cache);
            out.push((
                RemoteAppInfo {
                    id: id.to_string(),
                    name: name.to_string(),
                    icon_data_url,
                    source: Some(RemoteAppSource::System),
                },
                LaunchTarget::ShellOpen {
                    target: target.to_string(),
                    args: None,
                },
            ));
        }

        let mut roots = Vec::new();
        if let Some(pd) = std::env::var_os("ProgramData") {
            roots.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
        }
        if let Some(ad) = std::env::var_os("APPDATA") {
            roots.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
        }

        let mut lnk_paths = Vec::new();
        for root in roots {
            if root.exists() {
                collect_lnk_files(&root, 0, &mut lnk_paths);
            }
        }
        lnk_paths.sort();

        for lnk in lnk_paths {
            if out.len() >= MAX_INSTALLED_APPS {
                break;
            }
            let Some(stem) = lnk.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let display_name = stem.trim();
            if !should_include_start_menu_entry(display_name) {
                continue;
            }
            let norm = display_name.to_ascii_lowercase();
            if !seen_names.insert(norm) {
                continue;
            }
            let path_str = lnk.to_string_lossy().to_string();
            let icon_data_url = extract_icon_for_path(&path_str, icon_cache);
            let id = format!("lnk-{}", fnv1a_64_hex(&path_str));
            out.push((
                RemoteAppInfo {
                    id,
                    name: display_name.chars().take(256).collect(),
                    icon_data_url,
                    source: Some(RemoteAppSource::StartMenu),
                },
                LaunchTarget::ShellOpen {
                    target: path_str,
                    args: None,
                },
            ));
        }

        out
    }

    fn snapshot_visible_top_hwnds() -> HashSet<isize> {
        struct Ctx {
            own_pid: u32,
            hwnds: HashSet<isize>,
        }
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                let ctx = &mut *(lparam as *mut Ctx);
                if IsWindowVisible(hwnd) == 0 {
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
                if is_window_cloaked(hwnd) || GetWindowTextLengthW(hwnd) <= 0 {
                    return 1;
                }
                ctx.hwnds.insert(hwnd as isize);
                1
            }))
            .unwrap_or(1)
        }
        let mut ctx = Ctx {
            own_pid: unsafe { GetCurrentProcessId() },
            hwnds: HashSet::new(),
        };
        unsafe {
            let _ = EnumWindows(Some(cb), (&mut ctx as *mut Ctx) as LPARAM);
        }
        ctx.hwnds
    }

    pub fn launch_and_snug_fit(
        target: &str,
        args: Option<&str>,
        active_bounds: DisplayBounds,
        active_is_virtual: bool,
        active_is_cropped: bool,
        window_restore: &WindowRestoreManager,
        all_displays: &[DisplayInfo],
    ) -> Result<Option<String>, String> {
        let before = if active_is_virtual {
            snapshot_visible_top_hwnds()
        } else {
            HashSet::new()
        };

        let verb_w: Vec<u16> = "open\0".encode_utf16().collect();
        let target_w: Vec<u16> = format!("{target}\0").encode_utf16().collect();
        let args_w: Option<Vec<u16>> = args.map(|a| format!("{a}\0").encode_utf16().collect());
        let hinst = unsafe {
            ShellExecuteW(
                null_mut(),
                verb_w.as_ptr(),
                target_w.as_ptr(),
                args_w.as_ref().map_or(null(), |v| v.as_ptr()),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if (hinst as usize) <= 32 {
            return Err(format!("ShellExecuteW failed with code {}", hinst as usize));
        }

        if !active_is_virtual {
            return Ok(None);
        }

        // Poll up to 3.0s (15 x 200ms) for a newly spawned top-level visible window.
        for _ in 0..15 {
            std::thread::sleep(Duration::from_millis(200));
            let after = snapshot_visible_top_hwnds();
            if let Some(&new_hwnd) = after.iter().find(|h| !before.contains(h)) {
                let win_id = format!("hwnd-{new_hwnd}");
                window_restore.record_before_mutation(&win_id, all_displays);
                let _ = perform_win32_window_action(
                    active_bounds,
                    active_is_virtual || active_is_cropped,
                    &win_id,
                    WindowWorkbenchAction::SnugFit,
                );
                return Ok(Some(win_id));
            }
        }
        Ok(None)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::ptr::null;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};

        struct TempHwnd(HWND);

        impl Drop for TempHwnd {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        let _ = DestroyWindow(self.0);
                    }
                }
            }
        }

        #[test]
        fn enumerate_remote_windows_excludes_own_pid_program_manager_and_cloaked() {
            let own_pid = unsafe { GetCurrentProcessId() };
            let wr = WindowRestoreManager::new(true);
            let cache = Mutex::new(BoundedIconCache::default());
            let windows = enumerate_remote_windows(None, &[], &wr, &cache);
            for w in &windows {
                assert_ne!(
                    w.title, "Program Manager",
                    "Program Manager shell window must be excluded"
                );
                assert!(!w.title.is_empty());
                let raw =
                    w.id.strip_prefix("hwnd-")
                        .and_then(|s| s.parse::<usize>().ok())
                        .expect("hwnd id format");
                let hwnd = raw as HWND;
                let mut pid = 0u32;
                unsafe {
                    GetWindowThreadProcessId(hwnd, &mut pid);
                }
                assert_ne!(pid, own_pid, "own process window must be excluded");
                assert!(!is_window_cloaked(hwnd), "cloaked windows must be excluded");
            }
        }

        #[test]
        fn perform_win32_window_action_rejects_invalid_ids_and_own_pid_window() {
            let bounds = DisplayBounds::new(0, 0, 1920, 1080);

            let err_fmt = perform_win32_window_action(
                bounds,
                false,
                "not-a-valid-hwnd",
                WindowWorkbenchAction::Focus,
            )
            .unwrap_err();
            assert!(err_fmt.contains("invalid window id"));

            let err_null =
                perform_win32_window_action(bounds, false, "hwnd-0", WindowWorkbenchAction::Focus)
                    .unwrap_err();
            assert!(err_null.contains("no longer exists"));

            // Create a hidden window owned by the current test process to exercise the own-PID guard.
            let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title: Vec<u16> = "iwRemote-OwnPid-Test\0".encode_utf16().collect();
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    0,
                    0,
                    0,
                    10,
                    10,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            assert!(!hwnd.is_null(), "CreateWindowExW for STATIC window failed");
            let _guard = TempHwnd(hwnd);

            let own_id = format!("hwnd-{}", hwnd as usize);
            let err_own = perform_win32_window_action(
                bounds,
                false,
                &own_id,
                WindowWorkbenchAction::Focus,
            )
            .unwrap_err();
            assert!(
                err_own.contains("cannot manipulate host process window"),
                "expected own-PID rejection, got: {err_own}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_belongs_to_display_ignores_8px_maximized_dwm_border_bleed() {
        let physical = DisplayBounds::new(0, 0, 1920, 1080);
        let virtual_portrait = DisplayBounds::new(1920, 0, 1080, 1920);

        // Windows 10/11 maximized window on Monitor 1 has an 8px invisible border at [-8, -8, 1928, 1088].
        assert!(window_belongs_to_display(-8, -8, 1928, 1088, physical));
        assert!(!window_belongs_to_display(
            -8,
            -8,
            1928,
            1088,
            virtual_portrait
        ));

        // Window mostly on virtual_portrait (75% overlap) belongs to virtual_portrait even if center is on edge.
        assert!(window_belongs_to_display(
            1820,
            100,
            2220,
            500,
            virtual_portrait
        ));
    }

    #[test]
    fn compensate_dwm_extended_frame_expands_by_invisible_win10_11_border_insets() {
        let target = DisplayBounds::new(1920, 0, 1080, 1900);
        // Typical Windows 10/11 window: 7px invisible border on left, right, bottom; 0 on top.
        let win_rect = RectI32 {
            left: 93,
            top: 100,
            right: 907,
            bottom: 707,
        };
        let ext_frame = RectI32 {
            left: 100,
            top: 100,
            right: 900,
            bottom: 700,
        };
        let adjusted = compensate_dwm_extended_frame(target, win_rect, ext_frame);
        assert_eq!(adjusted, DisplayBounds::new(1913, 0, 1094, 1907));

        // Extreme bogus negative/huge offsets are clamped cleanly to [0..32].
        let weird_ext = RectI32 {
            left: 200,
            top: 200,
            right: 300,
            bottom: 300,
        };
        let clamped = compensate_dwm_extended_frame(target, win_rect, weird_ext);
        assert_eq!(clamped, DisplayBounds::new(1888, -32, 1144, 1964));
    }

    #[test]
    fn virtual_viewport_fit_target_routes_maximize_and_splits_to_full_viewport() {
        assert_eq!(
            resolve_virtual_viewport_fit_target(1920, 0, 1081, 1900, WindowWorkbenchAction::Maximize, true),
            Some(DisplayBounds::new(1920, 0, 1081, 1900))
        );
        assert_eq!(
            resolve_virtual_viewport_fit_target(1920, 0, 1081, 1900, WindowWorkbenchAction::LeftHalf, true),
            Some(DisplayBounds::new(1920, 0, 540, 1900))
        );
        assert_eq!(
            resolve_virtual_viewport_fit_target(1920, 0, 1081, 1900, WindowWorkbenchAction::RightHalf, true),
            Some(DisplayBounds::new(2460, 0, 541, 1900))
        );
        assert_eq!(
            resolve_virtual_viewport_fit_target(0, 0, 1920, 1032, WindowWorkbenchAction::Maximize, false),
            None
        );
        assert_eq!(
            resolve_virtual_viewport_fit_target(0, 0, 1920, 1032, WindowWorkbenchAction::SnugFit, false),
            Some(DisplayBounds::new(0, 0, 1920, 1032))
        );
    }

    #[test]
    fn start_menu_filter_excludes_uninstallers_and_docs_and_keeps_apps() {
        assert!(!should_include_start_menu_entry(""));
        assert!(!should_include_start_menu_entry("Uninstall MyApp"));
        assert!(!should_include_start_menu_entry("卸载 网易云音乐"));
        assert!(!should_include_start_menu_entry("Git Readme"));
        assert!(!should_include_start_menu_entry("User Manual"));
        assert!(should_include_start_menu_entry("Visual Studio Code"));
        assert!(should_include_start_menu_entry("Google Chrome"));
    }

    #[test]
    fn simulated_workbench_supports_snug_fit_restore_close_and_allowlisted_app_launch() {
        let mgr = WorkbenchManager::new_with_capture_mode(true, true);
        let apps = mgr.list_installed_apps().expect("list simulated apps");
        assert!(!apps.is_empty());
        assert!(apps
            .iter()
            .all(|a| a.icon_data_url.as_deref().is_some_and(|u| u.starts_with("data:image/png;base64,"))));

        let wr = WindowRestoreManager::new(true);
        let bounds = DisplayBounds::new(1920, 0, 1080, 1900);

        // Reject unknown / arbitrary executable not in allowlist.
        let denied = mgr.launch_installed_app(
            "cmd.exe /c calc",
            bounds,
            true,
            false,
            &wr,
            &[],
        );
        assert!(denied.is_err());

        // Launch allowlisted app.
        let launched_id = mgr
            .launch_installed_app(&apps[0].id, bounds, true, false, &wr, &[])
            .expect("launch allowlisted app")
            .expect("simulated launch returns window_id");

        let windows = mgr.list_windows(None).expect("list windows");
        let launched = windows.iter().find(|w| w.id == launched_id).unwrap();
        assert_eq!(launched.can_restore, Some(true));

        // Restore clears can_restore.
        mgr.perform_action(bounds, &launched_id, WindowWorkbenchAction::Restore)
            .expect("restore");
        let windows_after_restore = mgr.list_windows(None).unwrap();
        let restored = windows_after_restore
            .iter()
            .find(|w| w.id == launched_id)
            .unwrap();
        assert_eq!(restored.can_restore, None);

        // SnugFit sets can_restore and on_active_display.
        mgr.perform_action(bounds, &launched_id, WindowWorkbenchAction::SnugFit)
            .expect("snug-fit");
        let windows_after_fit = mgr.list_windows(None).unwrap();
        let fitted = windows_after_fit
            .iter()
            .find(|w| w.id == launched_id)
            .unwrap();
        assert_eq!(fitted.can_restore, Some(true));
        assert_eq!(fitted.on_active_display, Some(true));

        // Close removes window.
        mgr.perform_action(bounds, &launched_id, WindowWorkbenchAction::Close)
            .expect("close");
        let windows_after_close = mgr.list_windows(None).unwrap();
        assert!(!windows_after_close.iter().any(|w| w.id == launched_id));
    }
}
