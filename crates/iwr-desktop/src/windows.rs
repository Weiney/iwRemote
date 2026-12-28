use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iwr_protocol::Platform;
use serde_json::json;
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{
    ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget,
};
#[cfg(target_os = "macos")]
use tao::platform::macos::WindowBuilderExtMacOS;
#[cfg(target_os = "windows")]
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Fullscreen, Icon, Window, WindowBuilder, WindowId};
use wry::http::{header, Request, Response, StatusCode};
#[cfg(target_os = "windows")]
use wry::WebViewBuilderExtWindows;
use wry::{WebContext, WebView, WebViewBuilder};

use crate::ipc::{escape_js_json, DesktopUiCmd, IpcRouter};
use crate::shortcut_grab::{NativeKeyPayload, NativeShortcutGrabController, ShortcutGrabStatus};
use crate::store::{CloseBehavior, ThemeSetting};

mod embedded_assets {
    include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));
}

#[cfg(all(target_os = "windows", target_env = "gnu"))]
mod webview2_gnu_shim {
    use core::ffi::c_void;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_WITH_ALTERED_SEARCH_PATH,
    };

    include!(concat!(env!("OUT_DIR"), "/webview2_loader.rs"));

    const E_FAIL_HR: i32 = -2147467259i32; // 0x80004005

    static CONFIGURED_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

    pub fn set_configured_data_dir(dir: PathBuf) {
        let _ = CONFIGURED_DATA_DIR.set(dir);
    }

    fn clean_win32_abs_path(p: &Path) -> Option<String> {
        let abs = p.canonicalize().ok().or_else(|| {
            if p.is_absolute() {
                Some(p.to_path_buf())
            } else {
                std::env::current_dir().ok().map(|cwd| cwd.join(p))
            }
        })?;
        let raw = abs.to_string_lossy();
        let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
            rest.to_string()
        } else {
            raw.into_owned()
        };
        Some(stripped.replace('/', "\\"))
    }

    pub fn ensure_webview2_loader() -> Option<HMODULE> {
        static MODULE: OnceLock<usize> = OnceLock::new();
        let raw = *MODULE.get_or_init(|| {
            if !WEBVIEW2_LOADER_DLL.is_empty() {
                let base_dir = CONFIGURED_DATA_DIR
                    .get()
                    .cloned()
                    .unwrap_or_else(crate::store::default_data_dir);
                let cache_dir = base_dir.join("bin");
                if fs::create_dir_all(&cache_dir).is_ok() {
                    let dll_path = cache_dir.join(format!(
                        "WebView2Loader-0.33.0-{}.dll",
                        std::env::consts::ARCH
                    ));
                    let matches_embedded = fs::read(&dll_path)
                        .map(|bytes| bytes.as_slice() == WEBVIEW2_LOADER_DLL)
                        .unwrap_or(false);
                    let ready = if matches_embedded {
                        true
                    } else {
                        crate::store::write_atomic_bytes(&dll_path, WEBVIEW2_LOADER_DLL).is_ok()
                    };
                    if ready {
                        if let Some(clean_abs) = clean_win32_abs_path(&dll_path) {
                            let mut wide: Vec<u16> = clean_abs.encode_utf16().collect();
                            wide.push(0);
                            let loaded = unsafe {
                                LoadLibraryExW(
                                    wide.as_ptr(),
                                    core::ptr::null_mut(),
                                    LOAD_WITH_ALTERED_SEARCH_PATH,
                                )
                            };
                            if !loaded.is_null() {
                                return loaded as usize;
                            }
                        }
                    }
                }
                return 0;
            }

            // Fallback when WEBVIEW2_LOADER_DLL is empty (non-release debug builds without embedded loader):
            // restrict search strictly to System32, never CWD or PATH.
            let sys_name: Vec<u16> = "WebView2Loader.dll\0".encode_utf16().collect();
            let sys_loaded = unsafe {
                LoadLibraryExW(
                    sys_name.as_ptr(),
                    core::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            };
            if sys_loaded.is_null() {
                0
            } else {
                sys_loaded as usize
            }
        });
        if raw == 0 {
            None
        } else {
            Some(raw as HMODULE)
        }
    }

    type CreateEnvWithOptsFn =
        unsafe extern "system" fn(*const u16, *const u16, *mut c_void, *mut c_void) -> i32;
    type GetVersionFn = unsafe extern "system" fn(*const u16, *mut *mut u16) -> i32;
    type CompareVersionsFn = unsafe extern "system" fn(*const u16, *const u16, *mut i32) -> i32;

    #[no_mangle]
    pub unsafe extern "system" fn CreateCoreWebView2EnvironmentWithOptions(
        browser_exe_folder: *const u16,
        user_data_folder: *const u16,
        env_options: *mut c_void,
        handler: *mut c_void,
    ) -> i32 {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(hmod) = ensure_webview2_loader() else {
                return E_FAIL_HR;
            };
            let Some(proc) = GetProcAddress(
                hmod,
                c"CreateCoreWebView2EnvironmentWithOptions"
                    .as_ptr()
                    .cast::<u8>(),
            ) else {
                return E_FAIL_HR;
            };
            let func: CreateEnvWithOptsFn =
                core::mem::transmute::<unsafe extern "system" fn() -> isize, CreateEnvWithOptsFn>(
                    proc,
                );
            func(browser_exe_folder, user_data_folder, env_options, handler)
        }))
        .unwrap_or(E_FAIL_HR)
    }

    #[no_mangle]
    pub unsafe extern "system" fn GetAvailableCoreWebView2BrowserVersionString(
        browser_exe_folder: *const u16,
        version_info: *mut *mut u16,
    ) -> i32 {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(hmod) = ensure_webview2_loader() else {
                return E_FAIL_HR;
            };
            let Some(proc) = GetProcAddress(
                hmod,
                c"GetAvailableCoreWebView2BrowserVersionString"
                    .as_ptr()
                    .cast::<u8>(),
            ) else {
                return E_FAIL_HR;
            };
            let func: GetVersionFn =
                core::mem::transmute::<unsafe extern "system" fn() -> isize, GetVersionFn>(proc);
            func(browser_exe_folder, version_info)
        }))
        .unwrap_or(E_FAIL_HR)
    }

    #[no_mangle]
    pub unsafe extern "system" fn CompareBrowserVersions(
        v1: *const u16,
        v2: *const u16,
        result: *mut i32,
    ) -> i32 {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(hmod) = ensure_webview2_loader() else {
                return E_FAIL_HR;
            };
            let Some(proc) = GetProcAddress(hmod, c"CompareBrowserVersions".as_ptr().cast::<u8>())
            else {
                return E_FAIL_HR;
            };
            let func: CompareVersionsFn =
                core::mem::transmute::<unsafe extern "system" fn() -> isize, CompareVersionsFn>(
                    proc,
                );
            func(v1, v2, result)
        }))
        .unwrap_or(E_FAIL_HR)
    }

    #[used]
    #[export_name = "__imp_CreateCoreWebView2EnvironmentWithOptions"]
    pub static IMP_CREATE_ENV_WITH_OPTS: CreateEnvWithOptsFn =
        CreateCoreWebView2EnvironmentWithOptions;

    #[used]
    #[export_name = "__imp_GetAvailableCoreWebView2BrowserVersionString"]
    pub static IMP_GET_AVAILABLE_VERSION: GetVersionFn =
        GetAvailableCoreWebView2BrowserVersionString;

    #[used]
    #[export_name = "__imp_CompareBrowserVersions"]
    pub static IMP_COMPARE_VERSIONS: CompareVersionsFn = CompareBrowserVersions;
}

const BRIDGE_JS: &str = include_str!("bridge.js");

pub const WEBVIEW_CSP: &str = "default-src 'self' 'unsafe-inline' data: blob:; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self' ws: wss: http: https:";

#[derive(Debug, Clone, PartialEq, Eq)]
enum WindowKind {
    Main,
    TrayPopover,
    Approval { session_id: String },
    ControlBar,
    Viewer { session_id: String },
}

struct ManagedWindow {
    webview_id: String,
    kind: WindowKind,
    // Drop WebView BEFORE Window so child HWND/view detaches cleanly before parent window closes.
    webview: WebView,
    window: Arc<Window>,
}

struct ViewerGrabEntry {
    enabled: bool,
    capture_eligible: bool,
    paused_by_escape: bool,
    last_emitted_status: Option<ShortcutGrabStatus>,
}

impl Default for ViewerGrabEntry {
    fn default() -> Self {
        Self {
            enabled: true,
            capture_eligible: false,
            paused_by_escape: false,
            last_emitted_status: None,
        }
    }
}

struct WindowManager {
    router: Arc<IpcRouter>,
    start_minimized: bool,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ui_proxy: EventLoopProxy<DesktopUiCmd>,
    tray_proxy: Option<EventLoopProxy<DesktopUiCmd>>,
    tray_instance_tag: String,
    tray: Option<crate::tray::SystemTray>,
    tray_last_hidden_at: Option<Instant>,
    tray_shown_at: Option<Instant>,
    tray_had_foreground: bool,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    tray_mouse_released: bool,
    web_context: WebContext,
    protocol_registered: bool,
    loopback_origin: Option<String>,
    #[cfg(target_os = "macos")]
    _asset_server: Option<crate::asset_server::LoopbackAssetServer>,
    windows: HashMap<WindowId, ManagedWindow>,
    by_webview_id: HashMap<String, WindowId>,
    focused_window: Option<WindowId>,
    viewer_grab_states: HashMap<String, ViewerGrabEntry>,
    shortcut_grab: NativeShortcutGrabController,
    last_main_close_ask_at: Option<Instant>,
    shutting_down: bool,
    on_cleanup: Option<Arc<dyn Fn() + Send + Sync>>,
}

fn iwr_app_url_for_origin(loopback_origin: Option<&str>, hash_route: &str) -> String {
    let owned_base;
    let base: &str = if let Some(origin) = loopback_origin {
        owned_base = format!("{}/", origin.trim_end_matches('/'));
        &owned_base
    } else if cfg!(target_os = "windows") {
        "http://iwr.localhost/"
    } else {
        "iwr://localhost/"
    };
    if hash_route.is_empty() || hash_route == "/" {
        base.to_string()
    } else if hash_route.starts_with('#') {
        format!("{base}{hash_route}")
    } else {
        format!("{base}#{hash_route}")
    }
}

fn matches_exact_origin(uri: &str, origin: &str) -> bool {
    if let Some(after_prefix) = uri.strip_prefix(origin) {
        return after_prefix.is_empty()
            || after_prefix.starts_with('/')
            || after_prefix.starts_with('#')
            || after_prefix.starts_with('?');
    }
    false
}

fn is_allowed_webview_navigation_for_origin(uri: &str, loopback_origin: Option<&str>) -> bool {
    if uri == "about:blank" {
        return true;
    }
    if let Some(origin) = loopback_origin {
        return matches_exact_origin(uri, origin);
    }
    for origin in [
        "iwr://localhost",
        "http://iwr.localhost",
        "https://iwr.localhost",
    ] {
        if matches_exact_origin(uri, origin) {
            return true;
        }
    }
    false
}

#[cfg(test)]
fn is_allowed_webview_navigation(uri: &str) -> bool {
    is_allowed_webview_navigation_for_origin(uri, None)
}

fn is_allowed_ipc_origin(uri: &str, loopback_origin: Option<&str>) -> bool {
    if let Some(origin) = loopback_origin {
        return matches_exact_origin(uri, origin);
    }
    for origin in [
        "iwr://localhost",
        "http://iwr.localhost",
        "https://iwr.localhost",
    ] {
        if matches_exact_origin(uri, origin) {
            return true;
        }
    }
    false
}

pub(crate) fn resolve_embedded_asset(raw_path: &str) -> Option<(&'static str, &'static [u8])> {
    let normalized = if raw_path.is_empty() || raw_path == "/" {
        "/index.html"
    } else {
        raw_path
    };

    embedded_assets::get_embedded_asset(normalized).or_else(|| {
        if !normalized.contains('.') {
            embedded_assets::get_embedded_asset("/index.html")
        } else {
            None
        }
    })
}

pub fn serve_custom_protocol_request(request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    match resolve_embedded_asset(request.uri().path()) {
        Some((content_type, bytes)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CONTENT_SECURITY_POLICY, WEBVIEW_CSP)
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Cow::Borrowed(bytes))
            .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"" as &[u8]))),
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(header::CONTENT_SECURITY_POLICY, WEBVIEW_CSP)
            .body(Cow::Borrowed(b"404 Not Found" as &[u8]))
            .unwrap_or_else(|_| Response::new(Cow::Borrowed(b"404" as &[u8]))),
    }
}

const MAC_TRANSPARENT_CSS_JS: &str = r#"(function() {
  var inject = function() {
    var target = document.head || document.documentElement;
    if (!target) return false;
    if (!document.getElementById("iwr-mac-transparent")) {
      var style = document.createElement("style");
      style.id = "iwr-mac-transparent";
      style.textContent = "html, body, #root { background: transparent !important; background-image: none !important; }";
      target.appendChild(style);
    }
    return !!document.head;
  };
  if (!inject()) {
    document.addEventListener("DOMContentLoaded", inject, { once: true });
    var mo = new MutationObserver(function() {
      if (inject()) mo.disconnect();
    });
    mo.observe(document, { childList: true, subtree: true });
  }
})();"#;

fn format_init_script(boot_json: &str, mac_transparent: bool) -> String {
    let transparent_js = if mac_transparent {
        MAC_TRANSPARENT_CSS_JS
    } else {
        ""
    };
    format!(
        "if (window === window.top) {{\nwindow.__IWR_NATIVE_BOOT__ = {boot_json};\n{transparent_js}\n{BRIDGE_JS}\n}}"
    )
}

fn build_init_script(router: &IpcRouter, mac_transparent: bool, start_minimized: bool) -> String {
    let boot = json!({
        "platform": Platform::current(),
        "appVersion": env!("CARGO_PKG_VERSION"),
        "clientId": router.client_id(),
        "hostFingerprint": router.fingerprint(),
        "deviceName": router.device_name(),
        "startMinimized": start_minimized,
    });
    let boot_json = escape_js_json(boot.to_string());
    format_init_script(&boot_json, mac_transparent)
}

fn peek_fast_window_drag(raw_json: &str) -> Option<u64> {
    if !raw_json.contains("\"window.drag\"") {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    if v.get("method")?.as_str()? == "window.drag" {
        v.get("id")?.as_u64()
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
mod win32_frame {
    use core::ffi::c_void;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        MONITOR_DEFAULTTONULL,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, GetAsyncKeyState, GetFocus, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
        VK_LBUTTON, VK_MENU, VK_RBUTTON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetAncestor, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, IsChild, IsIconic, MessageBoxW,
        SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
        GA_ROOT, GA_ROOTOWNER, GWL_EXSTYLE, GWL_STYLE, MB_ICONERROR, MB_OK, SPI_GETWORKAREA,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_RESTORE, SW_SHOW, WS_BORDER,
        WS_CAPTION, WS_DLGFRAME, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE,
        WS_EX_WINDOWEDGE, WS_POPUP, WS_THICKFRAME,
    };

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWCP_ROUND: u32 = 2;

    type DwmSetWindowAttributeFn =
        unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;

    fn dwm_set_window_attribute_fn() -> Option<DwmSetWindowAttributeFn> {
        static FN_PTR: OnceLock<usize> = OnceLock::new();
        let addr = *FN_PTR.get_or_init(|| {
            let dll: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
            unsafe {
                let hmod = LoadLibraryExW(
                    dll.as_ptr(),
                    core::ptr::null_mut(),
                    LOAD_LIBRARY_SEARCH_SYSTEM32,
                );
                if hmod.is_null() {
                    return 0;
                }
                match GetProcAddress(hmod, c"DwmSetWindowAttribute".as_ptr().cast::<u8>()) {
                    Some(f) => f as usize,
                    None => 0,
                }
            }
        });
        if addr == 0 {
            None
        } else {
            Some(unsafe { core::mem::transmute::<usize, DwmSetWindowAttributeFn>(addr) })
        }
    }

    pub fn apply_dwm_dark_mode(hwnd: HWND, dark_mode: bool) {
        if hwnd.is_null() {
            return;
        }
        if let Some(dwm_set) = dwm_set_window_attribute_fn() {
            let dark_val: u32 = u32::from(dark_mode);
            unsafe {
                let _ = dwm_set(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    (&dark_val as *const u32).cast::<c_void>(),
                    core::mem::size_of::<u32>() as u32,
                );
            }
        }
    }

    pub fn set_window_corner_preference(hwnd: HWND, rounded: bool) {
        if hwnd.is_null() {
            return;
        }
        if let Some(dwm_set) = dwm_set_window_attribute_fn() {
            let corner_val: u32 = if rounded {
                DWMWCP_ROUND
            } else {
                DWMWCP_DONOTROUND
            };
            unsafe {
                let _ = dwm_set(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&corner_val as *const u32).cast::<c_void>(),
                    core::mem::size_of::<u32>() as u32,
                );
            }
        }
    }

    pub fn is_window_visible_on_any_work_area(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            let mut rect: RECT = core::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return false;
            }
            if rect.right <= rect.left || rect.bottom <= rect.top {
                return false;
            }
            let hmon = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL);
            if hmon.is_null() {
                return false;
            }
            let mut mi: MONITORINFO = core::mem::zeroed();
            mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return false;
            }
            let inter_w = rect.right.min(mi.rcWork.right) - rect.left.max(mi.rcWork.left);
            let inter_h = rect.bottom.min(mi.rcWork.bottom) - rect.top.max(mi.rcWork.top);
            inter_w >= 80 && inter_h >= 60
        }
    }

    /// Eliminates `tao`'s `AdjustWindowRectEx(..., WS_CAPTION, ...)` height/width inflation on
    /// undecorated Win32 windows and enables Windows 11 DWM rounded corners + theme border.
    pub fn apply_undecorated_hwnd_fix(
        hwnd: HWND,
        phys_w: i32,
        phys_h: i32,
        resizable: bool,
        dark_mode: bool,
    ) {
        if hwnd.is_null() || phys_w <= 0 || phys_h <= 0 {
            return;
        }
        unsafe {
            if !resizable {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                let cleaned_style =
                    (style & !(WS_CAPTION | WS_DLGFRAME | WS_BORDER | WS_THICKFRAME)) | WS_POPUP;
                if cleaned_style != style {
                    SetWindowLongPtrW(hwnd, GWL_STYLE, cleaned_style as isize);
                }

                let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
                let cleaned_ex = ex_style
                    & !(WS_EX_WINDOWEDGE
                        | WS_EX_CLIENTEDGE
                        | WS_EX_DLGMODALFRAME
                        | WS_EX_STATICEDGE);
                if cleaned_ex != ex_style {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, cleaned_ex as isize);
                }
            }

            apply_dwm_dark_mode(hwnd, dark_mode);
            set_window_corner_preference(hwnd, true);

            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                0,
                0,
                phys_w,
                phys_h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    pub fn is_window_or_descendant_foreground(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_null()
                && (fg == hwnd
                    || IsChild(hwnd, fg) != 0
                    || GetAncestor(fg, GA_ROOT) == hwnd
                    || GetAncestor(fg, GA_ROOTOWNER) == hwnd)
            {
                return true;
            }
            let focus = GetFocus();
            !focus.is_null() && (focus == hwnd || IsChild(hwnd, focus) != 0)
        }
    }

    pub fn bring_to_foreground(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            let fg = GetForegroundWindow();
            let fg_tid = if fg.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, core::ptr::null_mut())
            };
            let cur_tid = GetCurrentThreadId();
            let attached =
                fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;

            let show_cmd = if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, show_cmd);
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);

            if !is_window_or_descendant_foreground(hwnd) {
                keybd_event(VK_MENU as u8, 0, KEYEVENTF_EXTENDEDKEY, 0);
                keybd_event(VK_MENU as u8, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, 0);
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
            }

            if attached {
                let _ = AttachThreadInput(fg_tid, cur_tid, 0);
            }
        }
        is_window_or_descendant_foreground(hwnd)
    }

    pub fn is_mouse_button_down_outside_window(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            let ldown = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
            let rdown = (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0;
            if !ldown && !rdown {
                return false;
            }
            let mut pt: POINT = core::mem::zeroed();
            let mut rect: RECT = core::mem::zeroed();
            if GetCursorPos(&mut pt) == 0 || GetWindowRect(hwnd, &mut rect) == 0 {
                return false;
            }
            pt.x < rect.left || pt.x >= rect.right || pt.y < rect.top || pt.y >= rect.bottom
        }
    }

    pub fn query_cursor_pos() -> Option<(i32, i32)> {
        unsafe {
            let mut pt: POINT = core::mem::zeroed();
            if GetCursorPos(&mut pt) != 0 {
                Some((pt.x, pt.y))
            } else {
                None
            }
        }
    }

    fn query_primary_work_area() -> Option<RECT> {
        unsafe {
            let mut work_rect: RECT = core::mem::zeroed();
            if SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                (&mut work_rect as *mut RECT).cast::<c_void>(),
                0,
            ) != 0
            {
                Some(work_rect)
            } else {
                None
            }
        }
    }

    pub fn query_work_area_for_point(anchor_x: i32, anchor_y: i32) -> Option<RECT> {
        unsafe {
            let hmon = MonitorFromPoint(
                POINT {
                    x: anchor_x,
                    y: anchor_y,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            if !hmon.is_null() {
                let mut mi: MONITORINFO = core::mem::zeroed();
                mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(hmon, &mut mi) != 0
                    && mi.rcWork.right > mi.rcWork.left
                    && mi.rcWork.bottom > mi.rcWork.top
                {
                    return Some(mi.rcWork);
                }
            }
            query_primary_work_area()
        }
    }

    pub fn reposition_and_size(hwnd: HWND, x: i32, y: i32, phys_w: i32, phys_h: i32) {
        if hwnd.is_null() || phys_w <= 0 || phys_h <= 0 {
            return;
        }
        unsafe {
            SetWindowPos(
                hwnd,
                core::ptr::null_mut(),
                x,
                y,
                phys_w,
                phys_h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    pub fn resize_preserving_center_x(hwnd: HWND, phys_w: i32, phys_h: i32) {
        if hwnd.is_null() || phys_w <= 0 || phys_h <= 0 {
            return;
        }
        unsafe {
            let mut rect: RECT = core::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) != 0 {
                let cur_w = rect.right - rect.left;
                let center_x = rect.left + cur_w / 2;
                let new_x = center_x - phys_w / 2;
                let cur_y = rect.top;
                SetWindowPos(
                    hwnd,
                    core::ptr::null_mut(),
                    new_x,
                    cur_y,
                    phys_w,
                    phys_h,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            } else {
                SetWindowPos(
                    hwnd,
                    core::ptr::null_mut(),
                    0,
                    0,
                    phys_w,
                    phys_h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    pub fn show_message_box_error(title: &str, message: &str) {
        let mut title_w: Vec<u16> = title.encode_utf16().collect();
        title_w.push(0);
        let mut msg_w: Vec<u16> = message.encode_utf16().collect();
        msg_w.push(0);
        unsafe {
            let _ = MessageBoxW(
                core::ptr::null_mut(),
                msg_w.as_ptr(),
                title_w.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_frame {
    use std::cell::RefCell;
    use std::sync::Once;

    use core_graphics::display::CGDisplay;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::{AnyObject, Sel};
    use objc2::{declare_class, msg_send, msg_send_id, mutability, sel, ClassType, DeclaredClass};
    use objc2_app_kit::{
        NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        NSApplication, NSColor, NSEvent, NSEventModifierFlags, NSMenu, NSMenuItem,
        NSModalPanelWindowLevel, NSPopUpMenuWindowLevel, NSScreen, NSStatusWindowLevel, NSWindow,
        NSWindowCollectionBehavior, NSWindowLevel,
    };
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSRect, NSString,
    };
    use tao::event_loop::EventLoopProxy;
    use tao::platform::macos::WindowExtMacOS;
    use tao::window::Window;

    use super::{
        cocoa_point_to_tao_physical, cocoa_visible_frame_to_tao_work_area,
        compute_macos_popover_top_left_cocoa, resolve_primary_height_points, CocoaPoint, CocoaRect,
    };
    use crate::ipc::DesktopUiCmd;
    use crate::store::ThemeSetting;

    struct MenuItemSpec {
        title: &'static str,
        action: Sel,
        key: &'static str,
        modifiers: NSEventModifierFlags,
        targeted: bool,
    }

    struct MainMenuTargetIvars {
        proxy: EventLoopProxy<DesktopUiCmd>,
    }

    declare_class!(
        struct MainMenuTarget;

        // SAFETY:
        // - `NSObject` has no subclassing requirements.
        // - `MainThreadOnly` matches AppKit `NSMenuItem` callbacks on the main thread.
        // - `MainMenuTarget` does not implement `Drop` manually.
        unsafe impl ClassType for MainMenuTarget {
            type Super = NSObject;
            type Mutability = mutability::MainThreadOnly;
            const NAME: &'static str = "IwRemoteMainMenuTarget";
        }

        impl DeclaredClass for MainMenuTarget {
            type Ivars = MainMenuTargetIvars;
        }

        unsafe impl NSObjectProtocol for MainMenuTarget {}

        unsafe impl MainMenuTarget {
            #[method(openSettings:)]
            fn open_settings(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.navigate_main("#/settings");
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwRemoteMainMenuTarget::openSettings:");
                }
            }

            #[method(navHome:)]
            fn nav_home(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.navigate_main("#/");
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwRemoteMainMenuTarget::navHome:");
                }
            }

            #[method(navDevices:)]
            fn nav_devices(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.navigate_main("#/devices");
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwRemoteMainMenuTarget::navDevices:");
                }
            }

            #[method(hideToTray:)]
            fn hide_to_tray(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = self.ivars().proxy.send_event(DesktopUiCmd::HideToTray {
                        webview_id: "main".to_string(),
                    });
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwRemoteMainMenuTarget::hideToTray:");
                }
            }
        }
    );

    impl MainMenuTarget {
        fn new(proxy: EventLoopProxy<DesktopUiCmd>, mtm: MainThreadMarker) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(MainMenuTargetIvars { proxy });
            // SAFETY: Initializing an `NSObject` subclass on the verified main thread.
            unsafe { msg_send_id![super(this), init] }
        }

        fn navigate_main(&self, hash: &'static str) {
            PENDING_MAIN_NAV_HASH.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    *slot = Some(hash);
                }
            });
            activate_app();
            let _ = self.ivars().proxy.send_event(DesktopUiCmd::OpenMainWindow);
        }
    }

    thread_local! {
        static MAIN_MENU_TARGET: RefCell<Option<Retained<MainMenuTarget>>> =
            const { RefCell::new(None) };
        static PENDING_MAIN_NAV_HASH: RefCell<Option<&'static str>> =
            const { RefCell::new(None) };
        static MENU_SHORTCUTS_SUPPRESSED: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
        static SAVED_MENU_EQUIVALENTS: RefCell<Vec<(Retained<NSMenuItem>, String, NSEventModifierFlags)>> =
            const { RefCell::new(Vec::new()) };
    }

    /// Temporarily clears or restores non-Edit `NSApp.mainMenu` key equivalents
    /// (`Cmd+Q/W/H/Opt+H/M/,/1/2/3`) while a Viewer window actively grabs shortcuts.
    pub fn set_main_menu_shortcuts_suppressed(suppressed: bool) {
        let already = MENU_SHORTCUTS_SUPPRESSED.with(|c| c.get());
        if already == suppressed {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        autoreleasepool(|_| {
            if suppressed {
                let app = NSApplication::sharedApplication(mtm);
                // SAFETY: `NSApplication::mainMenu` returns the application's main menu on the main thread.
                let Some(main_menu) = (unsafe { app.mainMenu() }) else {
                    return;
                };
                let empty_key = NSString::from_str("");
                let empty_mask = NSEventModifierFlags::empty();
                let mut saved = Vec::new();
                // SAFETY: Iterating `NSApp.mainMenu` submenus on the verified main thread.
                unsafe {
                    let top_count = main_menu.numberOfItems();
                    for i in 0..top_count {
                        let Some(top_item) = main_menu.itemAtIndex(i) else {
                            continue;
                        };
                        let Some(submenu) = top_item.submenu() else {
                            continue;
                        };
                        // Keep Edit menu untouched (Edit shortcuts pass through WKWebView DOM).
                        if submenu.title().to_string() == "Edit" {
                            continue;
                        }
                        let sub_count = submenu.numberOfItems();
                        for j in 0..sub_count {
                            let Some(item) = submenu.itemAtIndex(j) else {
                                continue;
                            };
                            if item.isSeparatorItem() {
                                continue;
                            }
                            let key = item.keyEquivalent().to_string();
                            if key.is_empty() {
                                continue;
                            }
                            let mask = item.keyEquivalentModifierMask();
                            item.setKeyEquivalent(&empty_key);
                            item.setKeyEquivalentModifierMask(empty_mask);
                            saved.push((item, key, mask));
                        }
                    }
                }
                SAVED_MENU_EQUIVALENTS.with(|cell| {
                    if let Ok(mut slot) = cell.try_borrow_mut() {
                        *slot = saved;
                    }
                });
                MENU_SHORTCUTS_SUPPRESSED.with(|c| c.set(true));
            } else {
                let saved = SAVED_MENU_EQUIVALENTS.with(|cell| {
                    cell.try_borrow_mut()
                        .map(|mut slot| std::mem::take(&mut *slot))
                        .unwrap_or_default()
                });
                // SAFETY: Restoring saved `NSMenuItem` key equivalents on the verified main thread.
                unsafe {
                    for (item, key, mask) in saved {
                        let ns_key = NSString::from_str(&key);
                        item.setKeyEquivalent(&ns_key);
                        item.setKeyEquivalentModifierMask(mask);
                    }
                }
                MENU_SHORTCUTS_SUPPRESSED.with(|c| c.set(false));
            }
        });
    }

    pub fn take_pending_nav_hash() -> Option<&'static str> {
        PENDING_MAIN_NAV_HASH.with(|cell| cell.try_borrow_mut().ok().and_then(|mut s| s.take()))
    }

    pub fn perform_edit_action(action: crate::ipc::EditMenuAction) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let sel = match action {
            crate::ipc::EditMenuAction::Undo => sel!(undo:),
            crate::ipc::EditMenuAction::Redo => sel!(redo:),
            crate::ipc::EditMenuAction::Cut => sel!(cut:),
            crate::ipc::EditMenuAction::Copy => sel!(copy:),
            crate::ipc::EditMenuAction::Paste => sel!(paste:),
            crate::ipc::EditMenuAction::SelectAll => sel!(selectAll:),
        };
        // SAFETY: `sendAction:to:from:` is a standard `NSApplication` method dispatching `sel`
        // down the AppKit responder chain on the verified main thread with nil `to` and `from`.
        unsafe {
            let _: objc2::runtime::Bool = msg_send![
                &*app,
                sendAction: sel,
                to: Option::<&AnyObject>::None,
                from: Option::<&AnyObject>::None
            ];
        }
    }

    fn add_menu_items(
        menu: &NSMenu,
        target: Option<&AnyObject>,
        specs: &[Option<MenuItemSpec>],
    ) {
        for entry in specs {
            let Some(spec) = entry else {
                // SAFETY: `NSMenuItem::separatorItem` returns a newly constructed separator item;
                // AppKit permits constructing `NSMenuItem` instances in GUI and test contexts.
                let sep: Retained<NSMenuItem> =
                    unsafe { msg_send_id![NSMenuItem::class(), separatorItem] };
                menu.addItem(&sep);
                continue;
            };
            let title = NSString::from_str(spec.title);
            let key = NSString::from_str(spec.key);
            // SAFETY: `NSMenuItem` allocation + `initWithTitle:action:keyEquivalent:` produces a
            // valid `Retained<NSMenuItem>` with non-null title/key `NSString`s and valid `Sel`.
            let item: Retained<NSMenuItem> = unsafe {
                let raw = msg_send_id![NSMenuItem::class(), alloc];
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    raw,
                    &title,
                    Some(spec.action),
                    &key,
                )
            };
            if spec.targeted {
                if let Some(target_obj) = target {
                    // SAFETY: `target_obj` points to `MainMenuTarget` retained for app lifetime.
                    unsafe { item.setTarget(Some(target_obj)) };
                }
            }
            item.setKeyEquivalentModifierMask(spec.modifiers);
            menu.addItem(&item);
        }
    }

    fn add_submenu(
        main_menu: &NSMenu,
        title: &str,
        target: Option<&AnyObject>,
        specs: &[Option<MenuItemSpec>],
    ) {
        let ns_title = NSString::from_str(title);
        // SAFETY: `NSMenuItem::new` and `NSMenu::initWithTitle:` allocate valid AppKit menu
        // objects; `setSubmenu` and `addItem` retain them within `main_menu`.
        let (container, submenu): (Retained<NSMenuItem>, Retained<NSMenu>) = unsafe {
            let item = msg_send_id![NSMenuItem::class(), new];
            let menu_alloc = msg_send_id![NSMenu::class(), alloc];
            let submenu = NSMenu::initWithTitle(menu_alloc, &ns_title);
            (item, submenu)
        };
        add_menu_items(&submenu, target, specs);
        container.setSubmenu(Some(&submenu));
        main_menu.addItem(&container);
    }

    /// Constructs the macOS menu bar (`iwRemote`, `Edit`, `视图`, `Window`) with Preferences,
    /// navigation shortcuts (`Cmd+1`/`2`/`3`/`Cmd+,`), and standard WKWebView editing actions.
    pub fn build_main_menu(target: Option<&AnyObject>) -> Retained<NSMenu> {
        let cmd = NSEventModifierFlags::NSEventModifierFlagCommand;
        let cmd_opt = cmd | NSEventModifierFlags::NSEventModifierFlagOption;
        let cmd_shift = cmd | NSEventModifierFlags::NSEventModifierFlagShift;
        let none = NSEventModifierFlags::empty();

        // SAFETY: `NSMenu::new` returns a valid empty top-level `NSMenu`.
        let main_menu: Retained<NSMenu> = unsafe { msg_send_id![NSMenu::class(), new] };

        add_submenu(
            &main_menu,
            "iwRemote",
            target,
            &[
                Some(MenuItemSpec {
                    title: "偏好设置…",
                    action: sel!(openSettings:),
                    key: ",",
                    modifiers: cmd,
                    targeted: true,
                }),
                None,
                Some(MenuItemSpec {
                    title: "Hide iwRemote",
                    action: sel!(hide:),
                    key: "h",
                    modifiers: cmd,
                    targeted: false,
                }),
                Some(MenuItemSpec {
                    title: "Hide Others",
                    action: sel!(hideOtherApplications:),
                    key: "h",
                    modifiers: cmd_opt,
                    targeted: false,
                }),
                Some(MenuItemSpec {
                    title: "Show All",
                    action: sel!(unhideAllApplications:),
                    key: "",
                    modifiers: none,
                    targeted: false,
                }),
                None,
                Some(MenuItemSpec {
                    title: "Quit iwRemote",
                    action: sel!(terminate:),
                    key: "q",
                    modifiers: cmd,
                    targeted: false,
                }),
            ],
        );

        add_submenu(
            &main_menu,
            "Edit",
            target,
            &[
                Some(MenuItemSpec {
                    title: "Undo",
                    action: sel!(undo:),
                    key: "z",
                    modifiers: cmd,
                    targeted: false,
                }),
                Some(MenuItemSpec {
                    title: "Redo",
                    action: sel!(redo:),
                    key: "z",
                    modifiers: cmd_shift,
                    targeted: false,
                }),
                None,
                Some(MenuItemSpec {
                    title: "Cut",
                    action: sel!(cut:),
                    key: "x",
                    modifiers: cmd,
                    targeted: false,
                }),
                Some(MenuItemSpec {
                    title: "Copy",
                    action: sel!(copy:),
                    key: "c",
                    modifiers: cmd,
                    targeted: false,
                }),
                Some(MenuItemSpec {
                    title: "Paste",
                    action: sel!(paste:),
                    key: "v",
                    modifiers: cmd,
                    targeted: false,
                }),
                Some(MenuItemSpec {
                    title: "Select All",
                    action: sel!(selectAll:),
                    key: "a",
                    modifiers: cmd,
                    targeted: false,
                }),
            ],
        );

        add_submenu(
            &main_menu,
            "视图",
            target,
            &[
                Some(MenuItemSpec {
                    title: "远程控制",
                    action: sel!(navHome:),
                    key: "1",
                    modifiers: cmd,
                    targeted: true,
                }),
                Some(MenuItemSpec {
                    title: "设备列表",
                    action: sel!(navDevices:),
                    key: "2",
                    modifiers: cmd,
                    targeted: true,
                }),
                Some(MenuItemSpec {
                    title: "设置",
                    action: sel!(openSettings:),
                    key: "3",
                    modifiers: cmd,
                    targeted: true,
                }),
            ],
        );

        add_submenu(
            &main_menu,
            "Window",
            target,
            &[
                Some(MenuItemSpec {
                    title: "Minimize",
                    action: sel!(performMiniaturize:),
                    key: "m",
                    modifiers: cmd,
                    targeted: false,
                }),
                Some(MenuItemSpec {
                    title: "隐藏到托盘",
                    action: sel!(hideToTray:),
                    key: "",
                    modifiers: none,
                    targeted: true,
                }),
                Some(MenuItemSpec {
                    title: "Close Window",
                    action: sel!(performClose:),
                    key: "w",
                    modifiers: cmd,
                    targeted: false,
                }),
            ],
        );

        main_menu
    }

    pub fn install_main_menu(proxy: &EventLoopProxy<DesktopUiCmd>) {
        static INSTALL_ONCE: Once = Once::new();
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        INSTALL_ONCE.call_once(|| {
            autoreleasepool(|_| {
                let target = MainMenuTarget::new(proxy.clone(), mtm);
                // SAFETY: `target` is an Objective-C `NSObject` subclass (`IwRemoteMainMenuTarget`)
                // retained in `MAIN_MENU_TARGET` for the lifetime of the application.
                let target_obj: &AnyObject =
                    unsafe { &*(Retained::as_ptr(&target).cast::<AnyObject>()) };
                let menu = build_main_menu(Some(target_obj));
                MAIN_MENU_TARGET.with(|cell| {
                    if let Ok(mut slot) = cell.try_borrow_mut() {
                        *slot = Some(target);
                    }
                });
                let app = NSApplication::sharedApplication(mtm);
                app.setMainMenu(Some(&menu));
            });
        });
    }

    fn cocoa_rect_from_ns(r: NSRect) -> CocoaRect {
        CocoaRect {
            x: r.origin.x,
            y: r.origin.y,
            width: r.size.width,
            height: r.size.height,
        }
    }

    fn primary_height_points(primary_screen: &NSScreen) -> f64 {
        resolve_primary_height_points(
            Some(primary_screen.frame().size.height),
            CGDisplay::main().bounds().size.height,
        )
    }

    pub fn query_main_screen_center() -> Option<(i32, i32)> {
        autoreleasepool(|_| {
            let mtm = MainThreadMarker::new()?;
            let screens = all_screens();
            let primary = screens.first()?;
            let primary_h = primary_height_points(primary);
            let main_screen = NSScreen::mainScreen(mtm).unwrap_or_else(|| primary.clone());
            let frame = main_screen.frame();
            let scale = main_screen.backingScaleFactor().max(1.0);
            Some(cocoa_point_to_tao_physical(
                CocoaPoint {
                    x: frame.origin.x + frame.size.width * 0.5,
                    y: frame.origin.y + frame.size.height * 0.5,
                },
                primary_h,
                scale,
            ))
        })
    }

    fn all_screens() -> Vec<Retained<NSScreen>> {
        // SAFETY: `NSScreen.screens` returns an `NSArray<NSScreen>` (which on modern macOS may
        // be a Swift `_ContiguousArrayStorage` whose `count` encoding is `q` rather than `Q`).
        // Iterating via `objectEnumerator`/`nextObject` avoids `NSArray::count` encoding traps.
        unsafe {
            let screens: Retained<NSArray<NSScreen>> = msg_send_id![NSScreen::class(), screens];
            let enumerator: Retained<objc2::runtime::AnyObject> =
                msg_send_id![&*screens, objectEnumerator];
            let mut out = Vec::new();
            while let Some(screen) = msg_send_id![&*enumerator, nextObject] {
                out.push(screen);
            }
            out
        }
    }

    pub fn query_cursor_pos() -> Option<(i32, i32)> {
        autoreleasepool(|_| {
            let screens = all_screens();
            let primary = screens.first()?;
            let primary_h = primary_height_points(primary);
            // SAFETY: `NSEvent.mouseLocation` is a class getter returning global Cocoa coords.
            let pt = unsafe { NSEvent::mouseLocation() };

            let mut matched_scale = primary.backingScaleFactor().max(1.0);
            for screen in &screens {
                let frame = screen.frame();
                if pt.x >= frame.origin.x
                    && pt.x < frame.origin.x + frame.size.width
                    && pt.y >= frame.origin.y
                    && pt.y < frame.origin.y + frame.size.height
                {
                    matched_scale = screen.backingScaleFactor().max(1.0);
                    break;
                }
            }
            Some(cocoa_point_to_tao_physical(
                CocoaPoint { x: pt.x, y: pt.y },
                primary_h,
                matched_scale,
            ))
        })
    }

    pub fn query_work_area_for_point(anchor_x: i32, anchor_y: i32) -> Option<(i32, i32, i32, i32)> {
        autoreleasepool(|_| {
            let screens = all_screens();
            let primary = screens.first()?;
            let primary_h = primary_height_points(primary);

            for screen in &screens {
                let scale = screen.backingScaleFactor().max(1.0);
                let frame = cocoa_rect_from_ns(screen.frame());
                let (fl, ft, fr, fb) = cocoa_visible_frame_to_tao_work_area(frame, primary_h, scale);
                if anchor_x >= fl && anchor_x < fr && anchor_y >= ft && anchor_y < fb {
                    let visible = cocoa_rect_from_ns(screen.visibleFrame());
                    let bounds = cocoa_visible_frame_to_tao_work_area(visible, primary_h, scale);
                    if bounds.2 > bounds.0 && bounds.3 > bounds.1 {
                        return Some(bounds);
                    }
                }
            }

            let primary_scale = primary.backingScaleFactor().max(1.0);
            let visible = cocoa_rect_from_ns(primary.visibleFrame());
            let bounds = cocoa_visible_frame_to_tao_work_area(visible, primary_h, primary_scale);
            (bounds.2 > bounds.0 && bounds.3 > bounds.1).then_some(bounds)
        })
    }

    fn with_ns_window<R>(window: &Window, f: impl FnOnce(&NSWindow, MainThreadMarker) -> R) -> Option<R> {
        let mtm = MainThreadMarker::new()?;
        let ptr = window.ns_window().cast::<NSWindow>();
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `window.ns_window()` is non-null, belongs to `window`, and we verified we are
        // on the main thread before borrowing `&NSWindow`.
        let ns_win = unsafe { &*ptr };
        Some(f(ns_win, mtm))
    }

    pub fn set_dock_icon_visible(visible: bool) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        // `NSApplicationActivationPolicyRegular` = 0, `NSApplicationActivationPolicyAccessory` = 1.
        let policy: objc2_foundation::NSInteger = if visible { 0 } else { 1 };
        // SAFETY: `setActivationPolicy:` is a standard `NSApplication` selector taking `NSInteger`
        // and returning `BOOL`, invoked here on the verified main thread.
        let _: objc2::runtime::Bool = unsafe { msg_send![&*app, setActivationPolicy: policy] };
    }

    pub fn drain_autorelease_pool() {
        autoreleasepool(|_| {});
    }

    pub fn activate_app() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        // Menu-bar status items and explicit window activation on macOS 14+ must use
        // `activateIgnoringOtherApps:` because cooperative `activate` is ignored by WindowServer.
        #[expect(
            deprecated,
            reason = "NSApplication.activateIgnoringOtherApps: is required to activate over frontmost apps on macOS 14+"
        )]
        app.activateIgnoringOtherApps(true);
    }

    pub fn macos_floating_window_config(
        kind: &super::WindowKind,
    ) -> (NSWindowLevel, NSWindowCollectionBehavior) {
        match kind {
            super::WindowKind::TrayPopover => (
                NSPopUpMenuWindowLevel,
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Transient
                    | NSWindowCollectionBehavior::IgnoresCycle,
            ),
            super::WindowKind::Approval { .. } => (
                NSModalPanelWindowLevel,
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            ),
            super::WindowKind::ControlBar => (
                NSStatusWindowLevel,
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary,
            ),
            _ => (
                NSModalPanelWindowLevel,
                NSWindowCollectionBehavior::MoveToActiveSpace
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            ),
        }
    }

    pub fn configure_transparent_floating_window(window: &Window, kind: &super::WindowKind) {
        with_ns_window(window, |ns_win, _mtm| {
            ns_win.setOpaque(false);
            // SAFETY: `NSColor::clearColor` is a standard AppKit class constructor on the main thread.
            let clear = unsafe { NSColor::clearColor() };
            ns_win.setBackgroundColor(Some(&clear));
            let has_shadow = !matches!(kind, super::WindowKind::ControlBar);
            ns_win.setHasShadow(has_shadow);
            if matches!(kind, super::WindowKind::ControlBar) {
                crate::macos_control_bar::configure_control_bar_window(ns_win);
            }
            let (level, behavior) = macos_floating_window_config(kind);
            ns_win.setLevel(level);
            // SAFETY: `setCollectionBehavior` and `invalidateShadow` are called on a live `NSWindow`
            // on the main thread.
            unsafe {
                ns_win.setCollectionBehavior(behavior);
                if has_shadow {
                    ns_win.invalidateShadow();
                }
            }
        });
    }

    fn screen_containing_point(
        screens: &[Retained<NSScreen>],
        x: f64,
        y: f64,
    ) -> Option<&Retained<NSScreen>> {
        screens.iter().find(|s| {
            let f = s.frame();
            x >= f.origin.x
                && x < f.origin.x + f.size.width
                && y >= f.origin.y
                && y < f.origin.y + f.size.height
        })
    }

    pub fn resize_control_bar_preserving_center_cocoa(
        window: &Window,
        width_pt: f64,
        height_pt: f64,
    ) {
        crate::macos_control_bar::resize_control_bar_preserving_center_cocoa(
            window, width_pt, height_pt,
        );
    }

    pub fn screen_visible_x_span_for_ns_window(
        ns_win: &NSWindow,
        center_x: f64,
        center_y: f64,
    ) -> Option<(f64, f64)> {
        let screens = all_screens();
        let containing = ns_win
            .screen()
            .or_else(|| screen_containing_point(&screens, center_x, center_y).cloned())
            .or_else(|| screens.into_iter().next())?;
        let vis = containing.visibleFrame();
        Some((vis.origin.x, vis.size.width))
    }

    pub fn order_front_regardless(window: &Window) {
        with_ns_window(window, |ns_win, _mtm| {
            // SAFETY: `orderFrontRegardless` is invoked on a live `NSWindow` on the main thread.
            unsafe { ns_win.orderFrontRegardless() };
        });
    }

    pub fn is_window_key(window: &Window) -> bool {
        with_ns_window(window, |ns_win, _mtm| ns_win.isKeyWindow()).unwrap_or(false)
    }

    pub fn compute_tray_top_left(pop_w_pt: f64, pop_h_pt: f64) -> Option<(f64, f64)> {
        let screens = all_screens();
        let primary = screens.first()?;
        if let Some(btn_rect_pt) = crate::tray::effective_status_item_screen_rect_cocoa() {
            let target_screen = screen_containing_point(
                &screens,
                btn_rect_pt.0 + btn_rect_pt.2 * 0.5,
                btn_rect_pt.1 + btn_rect_pt.3 * 0.5,
            )
            .unwrap_or(primary);
            let (vis, scr) = (target_screen.visibleFrame(), target_screen.frame());
            return Some(compute_macos_popover_top_left_cocoa(
                btn_rect_pt,
                (vis.origin.x, vis.origin.y, vis.size.width, vis.size.height),
                (scr.origin.x, scr.origin.y, scr.size.width, scr.size.height),
                pop_w_pt,
                pop_h_pt,
            ));
        }
        let vis = primary.visibleFrame();
        Some((
            (vis.origin.x + vis.size.width - pop_w_pt - 8.0).max(vis.origin.x + 8.0),
            vis.origin.y + vis.size.height - 6.0,
        ))
    }

    pub struct MacosPopoverState {
        pub app_is_active: bool,
        pub popover_is_key: bool,
        pub mouse_button_pressed: bool,
        pub cursor_in_popover: bool,
        pub cursor_in_status_item: bool,
    }

    pub fn query_popover_state_for_rect(
        popover_is_key: bool,
        frame: (f64, f64, f64, f64),
    ) -> Option<MacosPopoverState> {
        let mtm = MainThreadMarker::new()?;
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: `app.isActive()` queries active state of the shared `NSApplication`.
        let app_is_active = unsafe { app.isActive() };
        // SAFETY: `NSEvent::pressedMouseButtons()` and `NSEvent::mouseLocation()` are
        // AppKit class getters returning current global mouse mask and Cocoa cursor coords.
        let (pressed, mouse_pt) =
            unsafe { (NSEvent::pressedMouseButtons(), NSEvent::mouseLocation()) };
        let cursor_in_popover = crate::tray::is_point_in_cocoa_rect(
            mouse_pt.x, mouse_pt.y, frame.0, frame.1, frame.2, frame.3,
        );
        let cursor_in_status_item =
            crate::tray::is_point_in_macos_status_item(mouse_pt.x, mouse_pt.y);
        Some(MacosPopoverState {
            app_is_active,
            popover_is_key,
            mouse_button_pressed: pressed != 0,
            cursor_in_popover,
            cursor_in_status_item,
        })
    }

    pub fn invalidate_window_shadow(window: &Window) {
        with_ns_window(window, |ns_win, _mtm| {
            // SAFETY: `invalidateShadow` is invoked on a live `NSWindow` on the main thread.
            unsafe { ns_win.invalidateShadow() };
        });
    }

    pub fn resolve_appearance(
        theme_setting: ThemeSetting,
        is_control_bar: bool,
    ) -> Option<Retained<NSAppearance>> {
        if is_control_bar || matches!(theme_setting, ThemeSetting::Dark) {
            // SAFETY: `NSAppearanceNameDarkAqua` is a static AppKit constant.
            NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua })
        } else if matches!(theme_setting, ThemeSetting::Light) {
            // SAFETY: `NSAppearanceNameAqua` is a static AppKit constant.
            NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua })
        } else {
            None
        }
    }

    pub fn apply_window_appearance(
        window: &Window,
        theme_setting: ThemeSetting,
        is_control_bar: bool,
    ) {
        with_ns_window(window, |ns_win, _mtm| {
            let appearance = resolve_appearance(theme_setting, is_control_bar);
            // SAFETY: `NSWindow` conforms to `NSAppearanceCustomization`; called on the main thread.
            unsafe { ns_win.setAppearance(appearance.as_deref()) };
        });
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos_frame::{
    compute_tray_top_left as macos_compute_tray_top_left,
    query_popover_state_for_rect as macos_query_popover_state_for_rect,
    resolve_appearance as macos_resolve_appearance, MacosPopoverState,
};

#[cfg(target_os = "macos")]
pub(crate) fn hide_macos_tray_window_immediately() {
    crate::macos_tray_panel::hide_tray_panel();
}

pub fn show_fatal_error_dialog(title: &str, message: &str) {
    #[cfg(target_os = "windows")]
    {
        win32_frame::show_message_box_error(title, message);
    }
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("{title}: {message}");
    }
}

fn create_app_window_icon() -> Option<Icon> {
    Icon::from_rgba(crate::tray::create_blinky_app_rgba(64), 64, 64).ok()
}

#[expect(clippy::too_many_arguments, reason = "pre-existing tray anchor geometry helper")]
fn compute_tray_popover_pos_scaled(
    anchor_x: i32,
    anchor_y: i32,
    phys_w: i32,
    phys_h: i32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    scale: f64,
) -> (i32, i32) {
    let s = scale.max(1.0);
    let margin = (8.0 * s).round() as i32;
    let top_band = (60.0 * s).round() as i32;
    let min_x = work_left + margin;
    let max_x = (work_right - phys_w - margin).max(min_x);
    let x = (anchor_x - phys_w / 2).clamp(min_x, max_x);

    let y = if anchor_y < work_top + top_band {
        work_top + margin
    } else {
        (work_bottom - phys_h - margin).max(work_top + margin)
    };
    (x, y)
}

#[cfg_attr(not(test), allow(dead_code))]
#[expect(clippy::too_many_arguments, reason = "pre-existing tray anchor geometry helper")]
fn compute_tray_popover_pos(
    anchor_x: i32,
    anchor_y: i32,
    phys_w: i32,
    phys_h: i32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
) -> (i32, i32) {
    compute_tray_popover_pos_scaled(
        anchor_x,
        anchor_y,
        phys_w,
        phys_h,
        work_left,
        work_top,
        work_right,
        work_bottom,
        1.0,
    )
}

#[expect(clippy::too_many_arguments, reason = "pre-existing centered rect helper")]
fn compute_centered_window_rect(
    desired_w: i32,
    desired_h: i32,
    min_w: i32,
    min_h: i32,
    margin_x: i32,
    margin_y: i32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
) -> (i32, i32, i32, i32) {
    let work_w = (work_right - work_left).max(1);
    let work_h = (work_bottom - work_top).max(1);
    let avail_w = (work_w - 2 * margin_x.max(0)).max(1);
    let avail_h = (work_h - 2 * margin_y.max(0)).max(1);
    let eff_min_w = min_w.max(1).min(work_w);
    let eff_min_h = min_h.max(1).min(work_h);
    let max_w = avail_w.max(eff_min_w).min(work_w);
    let max_h = avail_h.max(eff_min_h).min(work_h);
    let w = desired_w.clamp(eff_min_w, max_w);
    let h = desired_h.clamp(eff_min_h, max_h);
    let x = (work_left + (work_w - w) / 2).clamp(work_left, (work_right - w).max(work_left));
    let y = (work_top + (work_h - h) / 2).clamp(work_top, (work_bottom - h).max(work_top));
    (x, y, w, h)
}

fn compute_viewer_initial_logical_size(work_w: i32, work_h: i32, scale: f64) -> (f64, f64) {
    let safe_scale = scale.max(1.0);
    let max_w = ((work_w.max(1) as f64) / safe_scale - 32.0).max(720.0);
    let max_h = ((work_h.max(1) as f64) / safe_scale - 64.0).max(480.0);
    (
        1200.0_f64.min(max_w).max(720.0),
        780.0_f64.min(max_h).max(480.0),
    )
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
struct CocoaRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
struct CocoaPoint {
    x: f64,
    y: f64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn cocoa_visible_frame_to_tao_work_area(
    visible: CocoaRect,
    primary_height_pt: f64,
    scale_factor: f64,
) -> (i32, i32, i32, i32) {
    let scale = scale_factor.max(1.0);
    let left_pt = visible.x;
    let right_pt = visible.x + visible.width.max(0.0);
    let top_pt = primary_height_pt - (visible.y + visible.height.max(0.0));
    let bottom_pt = primary_height_pt - visible.y;
    (
        (left_pt * scale).round() as i32,
        (top_pt * scale).round() as i32,
        (right_pt * scale).round() as i32,
        (bottom_pt * scale).round() as i32,
    )
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn cocoa_point_to_tao_physical(
    point: CocoaPoint,
    primary_height_pt: f64,
    scale_factor: f64,
) -> (i32, i32) {
    let scale = scale_factor.max(1.0);
    (
        (point.x * scale).round() as i32,
        ((primary_height_pt - point.y) * scale).round() as i32,
    )
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn resolve_primary_height_points(nss_primary_h: Option<f64>, cg_display_h: f64) -> f64 {
    nss_primary_h
        .filter(|h| *h > 0.0)
        .unwrap_or(if cg_display_h > 0.0 { cg_display_h } else { 900.0 })
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn compute_macos_popover_top_left_cocoa(
    btn_rect_pt: (f64, f64, f64, f64),
    visible_frame_pt: (f64, f64, f64, f64),
    screen_frame_pt: (f64, f64, f64, f64),
    pop_w_pt: f64,
    pop_h_pt: f64,
) -> (f64, f64) {
    let (btn_x, btn_bottom_y, btn_w, _btn_h) = btn_rect_pt;
    let (vis_x, vis_y, vis_w, vis_h) = if visible_frame_pt.2 > 0.0 && visible_frame_pt.3 > 0.0 {
        visible_frame_pt
    } else {
        screen_frame_pt
    };
    let (_scr_x, scr_y, _scr_w, scr_h) = screen_frame_pt;

    let btn_mid_x = btn_x + btn_w * 0.5;
    let min_x = vis_x + 8.0;
    let max_x = (vis_x + vis_w - pop_w_pt - 8.0).max(min_x);
    let x_pt = (btn_mid_x - pop_w_pt * 0.5).clamp(min_x, max_x);

    let max_top_y = if scr_h > 0.0 {
        (vis_y + vis_h - 6.0).min(scr_y + scr_h - 6.0)
    } else {
        vis_y + vis_h - 6.0
    };
    let min_top_y = (vis_y + pop_h_pt + 8.0).min(max_top_y);
    let raw_top_y = (btn_bottom_y - 6.0).min(vis_y + vis_h - 6.0);
    let top_y_pt = raw_top_y.clamp(min_top_y, max_top_y);
    (x_pt, top_y_pt)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[expect(
    clippy::too_many_arguments,
    reason = "explicit boolean inputs for unit-tested macOS tray dismissal state machine"
)]
fn should_dismiss_macos_tray_popover(
    tray_had_foreground: bool,
    app_is_active: bool,
    popover_is_key: bool,
    other_managed_window_is_key: bool,
    tray_mouse_released: bool,
    mouse_button_pressed: bool,
    cursor_in_popover: bool,
    cursor_in_status_item: bool,
    focus_loss_grace_elapsed: bool,
) -> bool {
    if cursor_in_status_item {
        return false;
    }
    if tray_mouse_released && mouse_button_pressed && !cursor_in_popover {
        return true;
    }
    if tray_had_foreground
        && focus_loss_grace_elapsed
        && !popover_is_key
        && (!app_is_active || other_managed_window_is_key)
    {
        return true;
    }
    false
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn should_dismiss_on_macos_unfocus(
    tray_had_foreground: bool,
    app_is_active: bool,
    other_managed_window_is_key: bool,
    cursor_in_status_item: bool,
    focus_loss_grace_elapsed: bool,
) -> bool {
    should_dismiss_macos_tray_popover(
        tray_had_foreground,
        app_is_active,
        false,
        other_managed_window_is_key,
        false,
        false,
        false,
        cursor_in_status_item,
        focus_loss_grace_elapsed,
    )
}

fn compute_approval_window_pos(
    work_area: (i32, i32, i32, i32),
    phys_w: i32,
    phys_h: i32,
    scale: f64,
    anchor_top_right: bool,
) -> (i32, i32) {
    let (left, top, right, bottom) = work_area;
    if anchor_top_right {
        let margin_x = (16.0 * scale).round() as i32;
        let margin_y = (16.0 * scale).round() as i32;
        let x = (right - phys_w - margin_x).max(left + margin_x);
        let y = (top + margin_y).min((bottom - phys_h - margin_y).max(top));
        (x, y)
    } else {
        let margin = (24.0 * scale).round() as i32;
        let x = (right - phys_w - margin).max(left + margin);
        let y = (bottom - phys_h - margin).max(top + margin);
        (x, y)
    }
}

fn resolve_work_area_bounds(
    target: &EventLoopWindowTarget<DesktopUiCmd>,
    anchor_x: i32,
    anchor_y: i32,
) -> Option<(i32, i32, i32, i32)> {
    #[cfg(target_os = "windows")]
    if let Some(work_rect) = win32_frame::query_work_area_for_point(anchor_x, anchor_y) {
        return Some((
            work_rect.left,
            work_rect.top,
            work_rect.right,
            work_rect.bottom,
        ));
    }

    #[cfg(target_os = "macos")]
    if let Some(work_bounds) = macos_frame::query_work_area_for_point(anchor_x, anchor_y) {
        return Some(work_bounds);
    }

    let matched = target.available_monitors().find(|mon| {
        let pos = mon.position();
        let size = mon.size();
        anchor_x >= pos.x
            && anchor_x < pos.x + size.width as i32
            && anchor_y >= pos.y
            && anchor_y < pos.y + size.height as i32
    });

    matched.or_else(|| target.primary_monitor()).map(|mon| {
        let pos = mon.position();
        let size = mon.size();
        (
            pos.x,
            pos.y,
            pos.x + size.width as i32,
            pos.y + size.height as i32,
        )
    })
}

fn resolve_target_monitor_scale_and_work_area(
    target: &EventLoopWindowTarget<DesktopUiCmd>,
    anchor_x: i32,
    anchor_y: i32,
) -> (f64, Option<(i32, i32, i32, i32)>) {
    let matched_mon = target
        .available_monitors()
        .find(|mon| {
            let pos = mon.position();
            let size = mon.size();
            anchor_x >= pos.x
                && anchor_x < pos.x + size.width as i32
                && anchor_y >= pos.y
                && anchor_y < pos.y + size.height as i32
        })
        .or_else(|| target.primary_monitor());
    let scale = matched_mon
        .as_ref()
        .map(|m| m.scale_factor().max(1.0))
        .unwrap_or(1.0);
    let work_bounds = resolve_work_area_bounds(target, anchor_x, anchor_y).or_else(|| {
        matched_mon.map(|mon| {
            let pos = mon.position();
            let size = mon.size();
            (
                pos.x,
                pos.y,
                pos.x + size.width as i32,
                pos.y + size.height as i32,
            )
        })
    });
    (scale, work_bounds)
}

fn resolve_tray_popover_pos(
    target: &EventLoopWindowTarget<DesktopUiCmd>,
    anchor_x: i32,
    anchor_y: i32,
    phys_w: i32,
    phys_h: i32,
) -> (i32, i32) {
    let (scale, work_bounds) = resolve_target_monitor_scale_and_work_area(target, anchor_x, anchor_y);
    if let Some((left, top, right, bottom)) = work_bounds {
        return compute_tray_popover_pos_scaled(
            anchor_x, anchor_y, phys_w, phys_h, left, top, right, bottom, scale,
        );
    }

    let margin = (8.0 * scale.max(1.0)).round() as i32;
    (
        (anchor_x - phys_w / 2).max(margin),
        (anchor_y - phys_h - margin).max(margin),
    )
}

fn resolve_approval_window_pos(
    target: &EventLoopWindowTarget<DesktopUiCmd>,
    anchor_x: i32,
    anchor_y: i32,
    phys_w: i32,
    phys_h: i32,
    scale: f64,
) -> Option<(i32, i32)> {
    let work_area = resolve_work_area_bounds(target, anchor_x, anchor_y)?;
    Some(compute_approval_window_pos(
        work_area,
        phys_w,
        phys_h,
        scale,
        cfg!(target_os = "macos"),
    ))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn compute_macos_control_bar_x_cocoa(
    center_x: f64,
    width_pt: f64,
    vis_x: f64,
    vis_w: f64,
) -> f64 {
    let min_x = vis_x + 8.0;
    let max_x = (vis_x + vis_w - width_pt - 8.0).max(min_x);
    (center_x - width_pt * 0.5).clamp(min_x, max_x)
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_screen_visible_x_span(
    ns_win: &objc2_app_kit::NSWindow,
    center_x: f64,
    center_y: f64,
) -> Option<(f64, f64)> {
    macos_frame::screen_visible_x_span_for_ns_window(ns_win, center_x, center_y)
}

fn control_bar_logical_size(expanded: bool) -> LogicalSize<f64> {
    #[cfg(target_os = "macos")]
    {
        if expanded {
            LogicalSize::new(
                crate::macos_control_bar::MACOS_CONTROL_BAR_EXPANDED_WIDTH_PT,
                crate::macos_control_bar::MACOS_CONTROL_BAR_HEIGHT_PT,
            )
        } else {
            LogicalSize::new(
                crate::macos_control_bar::MACOS_CONTROL_BAR_COLLAPSED_WIDTH_PT,
                crate::macos_control_bar::MACOS_CONTROL_BAR_HEIGHT_PT,
            )
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if expanded {
            LogicalSize::new(540.0, 38.0)
        } else {
            LogicalSize::new(184.0, 32.0)
        }
    }
}

fn resolve_control_bar_pos(
    target: &EventLoopWindowTarget<DesktopUiCmd>,
    anchor_x: i32,
    anchor_y: i32,
    phys_w: i32,
    scale: f64,
) -> Option<(i32, i32)> {
    let (left, top, right, _bottom) = resolve_work_area_bounds(target, anchor_x, anchor_y)?;
    let margin_x = (16.0 * scale).round() as i32;
    let margin_y = (12.0 * scale).round() as i32;
    let work_w = right - left;
    let x = (left + (work_w - phys_w) / 2).max(left + margin_x);
    let y = top + margin_y;
    Some((x, y))
}

#[derive(Debug, Clone, Copy)]
struct UndecoratedGeometry {
    size: LogicalSize<f64>,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    resizable: bool,
}

#[derive(Debug, Clone, Copy)]
enum InitialPlacement {
    Default,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    CenteredUndecorated {
        anchor_x: i32,
        anchor_y: i32,
        desired: LogicalSize<f64>,
        min: LogicalSize<f64>,
        margin_x_logical: f64,
        margin_y_logical: f64,
    },
    CenteredDecorated {
        anchor_x: i32,
        anchor_y: i32,
    },
}

impl WindowManager {
    fn new(
        router: Arc<IpcRouter>,
        proxy: EventLoopProxy<DesktopUiCmd>,
        start_minimized: bool,
        instance_tag: String,
        on_cleanup: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        #[cfg(all(target_os = "windows", target_env = "gnu"))]
        webview2_gnu_shim::set_configured_data_dir(router.data_dir().to_path_buf());

        let webview_data_dir = router.data_dir().join("webview");
        let _ = std::fs::create_dir_all(&webview_data_dir);

        #[cfg(target_os = "macos")]
        let (asset_server, loopback_origin) =
            match crate::asset_server::LoopbackAssetServer::start(resolve_embedded_asset) {
                Ok(srv) => {
                    let origin = srv.origin().to_string();
                    (Some(srv), Some(origin))
                }
                Err(err) => {
                    eprintln!(
                        "[iwr-desktop] loopback asset server unavailable ({err}); falling back to iwr:// custom protocol"
                    );
                    (None, None)
                }
            };
        #[cfg(not(target_os = "macos"))]
        let loopback_origin: Option<String> = None;

        let shortcut_grab = NativeShortcutGrabController::new(proxy.clone());

        Self {
            router,
            start_minimized,
            ui_proxy: proxy.clone(),
            tray_proxy: Some(proxy),
            tray_instance_tag: instance_tag,
            tray: None,
            tray_last_hidden_at: None,
            tray_shown_at: None,
            tray_had_foreground: false,
            tray_mouse_released: false,
            web_context: WebContext::new(Some(webview_data_dir)),
            protocol_registered: false,
            loopback_origin,
            #[cfg(target_os = "macos")]
            _asset_server: asset_server,
            windows: HashMap::new(),
            by_webview_id: HashMap::new(),
            focused_window: None,
            viewer_grab_states: HashMap::new(),
            shortcut_grab,
            last_main_close_ask_at: None,
            shutting_down: false,
            on_cleanup,
        }
    }

    fn init_tray(&mut self) {
        if let Some(proxy) = self.tray_proxy.take() {
            self.tray = crate::tray::SystemTray::new(proxy, self.tray_instance_tag.clone());
        }
    }

    fn is_tray_active(&self) -> bool {
        self.tray.as_ref().is_some_and(|t| t.is_active())
    }

    fn has_tray_host(&self) -> bool {
        self.tray.is_some()
    }

    fn is_tray_popover_visible(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            crate::macos_tray_panel::is_tray_panel_visible()
        }
        #[cfg(not(target_os = "macos"))]
        self.by_webview_id
            .get("tray")
            .and_then(|wid| self.windows.get(wid))
            .is_some_and(|m| m.window.is_visible())
    }

    fn hide_tray_popover(&mut self, record_hidden_at: bool) {
        #[cfg(target_os = "macos")]
        {
            crate::macos_tray_panel::hide_tray_panel();
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(&tid) = self.by_webview_id.get("tray") {
            if let Some(t) = self.windows.get(&tid) {
                t.window.set_visible(false);
            }
        }
        self.tray_last_hidden_at = if record_hidden_at {
            Some(Instant::now())
        } else {
            None
        };
        self.tray_shown_at = None;
        self.tray_had_foreground = false;
        self.tray_mouse_released = false;
    }

    fn emit_event_to_webview(&self, webview_id: &str, event: &str, payload: serde_json::Value) {
        let _ = self.emit_event_to_webview_checked(webview_id, event, payload);
    }

    fn emit_event_to_webview_checked(
        &self,
        webview_id: &str,
        event: &str,
        payload: serde_json::Value,
    ) -> bool {
        let Some(&wid) = self.by_webview_id.get(webview_id) else {
            return false;
        };
        let Some(m) = self.windows.get(&wid) else {
            return false;
        };
        let envelope = json!({
            "type": "event",
            "event": event,
            "payload": payload,
        });
        let escaped = escape_js_json(envelope.to_string());
        let script = format!(
            "window.__IWR_NATIVE_DISPATCH__ && window.__IWR_NATIVE_DISPATCH__({escaped});"
        );
        m.webview.evaluate_script(&script).is_ok()
    }

    fn active_anchor_point(&self) -> (i32, i32) {
        if let Some(&main_id) = self.by_webview_id.get("main") {
            if let Some(m) = self.windows.get(&main_id) {
                if m.window.is_visible() {
                    if let Ok(pos) = m.window.outer_position() {
                        let sz = m.window.outer_size();
                        return (pos.x + (sz.width as i32) / 2, pos.y + (sz.height as i32) / 2);
                    }
                }
            }
        }
        #[cfg(target_os = "windows")]
        if let Some(pt) = win32_frame::query_cursor_pos() {
            return pt;
        }
        #[cfg(target_os = "macos")]
        if let Some(pt) =
            macos_frame::query_main_screen_center().or_else(macos_frame::query_cursor_pos)
        {
            return pt;
        }
        (0, 0)
    }

    fn effective_window_dark_mode(&self, window: &Window, kind: &WindowKind) -> bool {
        if matches!(kind, WindowKind::ControlBar) {
            return true;
        }
        match self.router.theme_setting() {
            ThemeSetting::Dark => true,
            ThemeSetting::Light => false,
            ThemeSetting::System => {
                #[cfg(any(target_os = "windows", target_os = "macos"))]
                {
                    matches!(window.theme(), tao::window::Theme::Dark)
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    let _ = window;
                    false
                }
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "pre-existing window/webview spawn helper")]
    fn spawn_window_with_webview(
        &mut self,
        target: &EventLoopWindowTarget<DesktopUiCmd>,
        webview_id: String,
        kind: WindowKind,
        window_builder: WindowBuilder,
        hash_route: &str,
        undecorated: Option<UndecoratedGeometry>,
        placement: InitialPlacement,
        focused: bool,
    ) -> Result<WindowId, String> {
        if let Some(&existing_id) = self.by_webview_id.get(&webview_id) {
            if let Some(existing) = self.windows.get(&existing_id) {
                if let WindowKind::Viewer { ref session_id } = kind {
                    self.router.discard_pending_viewer(session_id);
                }
                if cfg!(target_os = "macos") && matches!(kind, WindowKind::TrayPopover) {
                    return Ok(existing_id);
                }
                if existing.window.is_minimized() {
                    existing.window.set_minimized(false);
                }
                #[cfg(target_os = "macos")]
                if !focused {
                    macos_frame::order_front_regardless(&existing.window);
                } else {
                    existing.window.set_visible(true);
                    if matches!(kind, WindowKind::Approval { .. }) {
                        macos_frame::order_front_regardless(&existing.window);
                    }
                    existing.window.set_focus();
                }
                #[cfg(not(target_os = "macos"))]
                {
                    existing.window.set_visible(true);
                    if focused {
                        existing.window.set_focus();
                    }
                }
                return Ok(existing_id);
            }
        }

        let mac_transparent = cfg!(target_os = "macos")
            && matches!(
                kind,
                WindowKind::TrayPopover | WindowKind::Approval { .. } | WindowKind::ControlBar
            );

        let window_builder = if mac_transparent {
            window_builder.with_transparent(true)
        } else {
            window_builder
        };

        let tao_focused = if cfg!(target_os = "macos") && matches!(kind, WindowKind::TrayPopover) {
            false
        } else {
            focused
        };
        let window = Arc::new(
            window_builder
                .with_visible(false)
                .with_focused(tao_focused)
                .build(target)
                .map_err(|e| format!("failed to build window '{webview_id}': {e}"))?,
        );
        let win_id = window.id();

        #[cfg(target_os = "macos")]
        macos_frame::apply_window_appearance(
            &window,
            self.router.theme_setting(),
            matches!(kind, WindowKind::ControlBar),
        );

        let window_is_dark = self.effective_window_dark_mode(&window, &kind);
        let actual_scale = window.scale_factor().max(1.0);
        #[cfg(target_os = "windows")]
        let mut resolved_undecorated_phys: Option<(i32, i32)> = None;

        if let Some(geom) = undecorated {
            let applied_centered = match placement {
                InitialPlacement::CenteredUndecorated {
                    anchor_x,
                    anchor_y,
                    desired,
                    min,
                    margin_x_logical,
                    margin_y_logical,
                } => {
                    if let Some((wl, wt, wr, wb)) =
                        resolve_work_area_bounds(target, anchor_x, anchor_y)
                    {
                        let desired_phys = desired.to_physical::<i32>(actual_scale);
                        let min_phys = min.to_physical::<i32>(actual_scale);
                        let mx = (margin_x_logical * actual_scale).round() as i32;
                        let my = (margin_y_logical * actual_scale).round() as i32;
                        let (cx, cy, cw, ch) = compute_centered_window_rect(
                            desired_phys.width,
                            desired_phys.height,
                            min_phys.width,
                            min_phys.height,
                            mx,
                            my,
                            wl,
                            wt,
                            wr,
                            wb,
                        );
                        window.set_inner_size(PhysicalSize::new(cw as u32, ch as u32));
                        #[cfg(target_os = "windows")]
                        {
                            let hwnd = window.hwnd() as windows_sys::Win32::Foundation::HWND;
                            win32_frame::apply_undecorated_hwnd_fix(
                                hwnd,
                                cw,
                                ch,
                                geom.resizable,
                                window_is_dark,
                            );
                            win32_frame::reposition_and_size(hwnd, cx, cy, cw, ch);
                        }
                        #[cfg(not(target_os = "windows"))]
                        {
                            window.set_outer_position(PhysicalPosition::new(cx, cy));
                        }
                        #[cfg(target_os = "windows")]
                        {
                            resolved_undecorated_phys = Some((cw, ch));
                        }
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            };

            if !applied_centered {
                window.set_inner_size(geom.size);
                #[cfg(target_os = "windows")]
                {
                    let phys = geom.size.to_physical::<i32>(actual_scale);
                    resolved_undecorated_phys = Some((phys.width, phys.height));
                    win32_frame::apply_undecorated_hwnd_fix(
                        window.hwnd() as windows_sys::Win32::Foundation::HWND,
                        phys.width,
                        phys.height,
                        geom.resizable,
                        window_is_dark,
                    );
                }
            }
        } else {
            #[cfg(target_os = "windows")]
            {
                win32_frame::apply_dwm_dark_mode(
                    window.hwnd() as windows_sys::Win32::Foundation::HWND,
                    window_is_dark,
                );
            }
            if let InitialPlacement::CenteredDecorated { anchor_x, anchor_y } = placement {
                if let Some((wl, wt, wr, wb)) = resolve_work_area_bounds(target, anchor_x, anchor_y)
                {
                    let outer = window.outer_size();
                    let ow = outer.width as i32;
                    let oh = outer.height as i32;
                    let work_w = (wr - wl).max(1);
                    let work_h = (wb - wt).max(1);
                    let cx = (wl + (work_w - ow) / 2).clamp(wl, (wr - ow).max(wl));
                    let cy = (wt + (work_h - oh) / 2).clamp(wt, (wb - oh).max(wt));
                    window.set_outer_position(PhysicalPosition::new(cx, cy));
                }
            }
        }

        let bg_color = if matches!(kind, WindowKind::ControlBar) {
            (24, 24, 27, 255)
        } else if window_is_dark {
            (20, 21, 24, 255)
        } else {
            (244, 245, 247, 255)
        };

        let init_script = build_init_script(
            &self.router,
            mac_transparent,
            matches!(kind, WindowKind::Main) && self.start_minimized,
        );
        let url = iwr_app_url_for_origin(self.loopback_origin.as_deref(), hash_route);
        let ipc_router = self.router.clone();
        let ipc_wid = webview_id.clone();
        let ipc_origin = self.loopback_origin.clone();
        let nav_origin = self.loopback_origin.clone();

        let mut builder = WebViewBuilder::with_web_context(&mut self.web_context)
            .with_id(&webview_id)
            .with_transparent(mac_transparent)
            .with_accept_first_mouse(mac_transparent)
            .with_focused(tao_focused)
            .with_autoplay(true)
            .with_clipboard(true)
            .with_initialization_script(&init_script);
        #[cfg(target_os = "windows")]
        if matches!(kind, WindowKind::Viewer { .. }) {
            builder = builder.with_browser_accelerator_keys(false);
        }
        if matches!(kind, WindowKind::Main) {
            let weak_win = Arc::downgrade(&window);
            builder = builder.with_document_title_changed_handler(move |title| {
                let trimmed = title.trim();
                if !trimmed.is_empty() {
                    if let Some(win) = weak_win.upgrade() {
                        win.set_title(trimmed);
                    }
                }
            });
        }
        if !mac_transparent {
            builder = builder.with_background_color(bg_color);
        }

        if self.loopback_origin.is_none() && (!cfg!(target_os = "linux") || !self.protocol_registered) {
            builder = builder.with_custom_protocol("iwr".to_string(), move |_wid, req| {
                serve_custom_protocol_request(&req)
            });
            self.protocol_registered = true;
        }

        let webview = builder
            .with_ipc_handler(move |req: Request<String>| {
                let sender_uri = req.uri().to_string();
                if !is_allowed_ipc_origin(&sender_uri, ipc_origin.as_deref()) {
                    eprintln!("[iwr-desktop] rejected IPC from unauthorized origin: {sender_uri}");
                    return;
                }
                let body = req.body();
                if let Some(req_id) = peek_fast_window_drag(body) {
                    ipc_router.emit_ui_cmd(DesktopUiCmd::DragWindow {
                        webview_id: ipc_wid.clone(),
                    });
                    let reply = json!({
                        "type": "response",
                        "id": req_id,
                        "ok": true,
                        "result": { "ok": true },
                    });
                    ipc_router.emit_ui_cmd(DesktopUiCmd::DeliverReply {
                        webview_id: ipc_wid.clone(),
                        json: reply.to_string(),
                    });
                    return;
                }
                ipc_router.spawn_rpc(ipc_wid.clone(), body.clone());
            })
            .with_navigation_handler(move |uri: String| {
                is_allowed_webview_navigation_for_origin(&uri, nav_origin.as_deref())
            })
            .with_url(url)
            .build(&*window)
            .map_err(|e| format!("failed to build WebView '{webview_id}': {e}"))?;

        #[cfg(target_os = "macos")]
        if matches!(kind, WindowKind::TrayPopover) {
            let size = undecorated
                .map(|g| g.size)
                .unwrap_or_else(|| LogicalSize::new(396.0, 508.0));
            if !crate::macos_tray_panel::attach_tray_window(
                &window,
                size,
                self.router.theme_setting(),
            ) {
                return Err("failed to attach macOS tray popover to NSPanel".to_string());
            }
        } else {
            if mac_transparent {
                macos_frame::configure_transparent_floating_window(&window, &kind);
            }
            if !focused {
                macos_frame::order_front_regardless(&window);
            } else {
                window.set_visible(true);
                if matches!(kind, WindowKind::Approval { .. }) {
                    macos_frame::order_front_regardless(&window);
                }
                window.set_focus();
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            window.set_visible(true);
            #[cfg(target_os = "windows")]
            if let Some(geom) = undecorated {
                // tao 0.30.8's set_visible(true) can re-assert GWL_STYLE / frame flags on Win32;
                // re-apply the undecorated HWND fix (with SWP_NOMOVE) immediately after showing.
                let (phys_w, phys_h) = resolved_undecorated_phys.unwrap_or_else(|| {
                    let p = geom.size.to_physical::<i32>(window.scale_factor().max(1.0));
                    (p.width, p.height)
                });
                win32_frame::apply_undecorated_hwnd_fix(
                    window.hwnd() as windows_sys::Win32::Foundation::HWND,
                    phys_w,
                    phys_h,
                    geom.resizable,
                    window_is_dark,
                );
            }
            if focused {
                window.set_focus();
            }
        }

        let is_viewer = matches!(kind, WindowKind::Viewer { .. });
        let spawned_wid = webview_id.clone();
        self.by_webview_id.insert(webview_id.clone(), win_id);
        self.windows.insert(
            win_id,
            ManagedWindow {
                webview_id,
                kind,
                webview,
                window,
            },
        );
        if focused {
            self.focused_window = Some(win_id);
        }
        if is_viewer {
            self.viewer_grab_states
                .entry(spawned_wid)
                .or_default();
            self.reconcile_shortcut_grab(false);
        }
        Ok(win_id)
    }

    fn open_main_window(
        &mut self,
        target: &EventLoopWindowTarget<DesktopUiCmd>,
    ) -> Result<WindowId, String> {
        self.open_main_window_with_route(target, None)
    }

    fn open_main_window_with_route(
        &mut self,
        target: &EventLoopWindowTarget<DesktopUiCmd>,
        hash_route: Option<&str>,
    ) -> Result<WindowId, String> {
        let desired = LogicalSize::new(740.0, 470.0);
        let min_size = LogicalSize::new(700.0, 460.0);
        self.last_main_close_ask_at = None;

        if let Some(&existing_id) = self.by_webview_id.get("main") {
            if let Some(existing) = self.windows.get(&existing_id) {
                if existing.window.is_minimized() {
                    existing.window.set_minimized(false);
                }
                #[cfg(target_os = "windows")]
                {
                    let hwnd = existing.window.hwnd() as windows_sys::Win32::Foundation::HWND;
                    if !win32_frame::is_window_visible_on_any_work_area(hwnd) {
                        let (ax, ay) = win32_frame::query_cursor_pos().unwrap_or((0, 0));
                        let (mon_scale, work_bounds) =
                            resolve_target_monitor_scale_and_work_area(target, ax, ay);
                        if let Some((wl, wt, wr, wb)) = work_bounds {
                            let desired_phys = desired.to_physical::<i32>(mon_scale);
                            let min_phys = min_size.to_physical::<i32>(mon_scale);
                            let (cx, cy, cw, ch) = compute_centered_window_rect(
                                desired_phys.width,
                                desired_phys.height,
                                min_phys.width,
                                min_phys.height,
                                0,
                                0,
                                wl,
                                wt,
                                wr,
                                wb,
                            );
                            win32_frame::reposition_and_size(hwnd, cx, cy, cw, ch);
                        }
                    }
                    win32_frame::set_window_corner_preference(hwnd, !existing.window.is_maximized());
                }
                #[cfg(target_os = "macos")]
                {
                    let monitors: Vec<(i32, i32, i32, i32)> = existing
                        .window
                        .available_monitors()
                        .map(|mon| {
                            let p = mon.position();
                            let s = mon.size();
                            (p.x, p.y, p.x + s.width as i32, p.y + s.height as i32)
                        })
                        .collect();
                    let is_visible_on_monitor = if monitors.is_empty() {
                        existing.window.current_monitor().is_some()
                    } else if let Ok(pos) = existing.window.outer_position() {
                        let sz = existing.window.outer_size();
                        let win_rect = (
                            pos.x,
                            pos.y,
                            pos.x + sz.width as i32,
                            pos.y + sz.height as i32,
                        );
                        is_rect_visible_on_any_monitor(win_rect, &monitors)
                    } else {
                        false
                    };
                    if !is_visible_on_monitor {
                        let (ax, ay) = macos_frame::query_main_screen_center()
                            .or_else(macos_frame::query_cursor_pos)
                            .unwrap_or((0, 0));
                        if let Some((wl, wt, wr, wb)) = resolve_work_area_bounds(target, ax, ay) {
                            let outer = existing.window.outer_size();
                            let ow = (outer.width as i32).max(1);
                            let oh = (outer.height as i32).max(1);
                            let work_w = (wr - wl).max(1);
                            let work_h = (wb - wt).max(1);
                            let cx = (wl + (work_w - ow) / 2).clamp(wl, (wr - ow).max(wl));
                            let cy = (wt + (work_h - oh) / 2).clamp(wt, (wb - oh).max(wt));
                            existing
                                .window
                                .set_outer_position(PhysicalPosition::new(cx, cy));
                        }
                    }
                    macos_frame::set_dock_icon_visible(true);
                    macos_frame::activate_app();
                }
                existing.window.set_visible(true);
                existing.window.set_focus();
                if let Some(hash) = hash_route {
                    let _ = existing
                        .webview
                        .evaluate_script(&format!("window.location.hash = {hash:?};"));
                }
                #[cfg(target_os = "windows")]
                win32_frame::bring_to_foreground(
                    existing.window.hwnd() as windows_sys::Win32::Foundation::HWND,
                );
                return Ok(existing_id);
            }
        }

        let initial_route = hash_route.unwrap_or("/");
        let (ax, ay) = self.active_anchor_point();
        let (init_scale, work_bounds) = resolve_target_monitor_scale_and_work_area(target, ax, ay);
        let wb = WindowBuilder::new()
            .with_title("iwRemote")
            .with_inner_size(desired)
            .with_min_inner_size(min_size)
            .with_window_icon(create_app_window_icon());

        #[cfg(target_os = "macos")]
        let mut wb = wb
            .with_decorations(true)
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
            .with_title_hidden(true);

        #[cfg(not(target_os = "macos"))]
        let mut wb = wb.with_decorations(false);

        if let Some((wl, wt, wr, wb_bottom)) = work_bounds {
            let desired_phys = desired.to_physical::<i32>(init_scale);
            let min_phys = min_size.to_physical::<i32>(init_scale);
            let (x, y, _, _) = compute_centered_window_rect(
                desired_phys.width,
                desired_phys.height,
                min_phys.width,
                min_phys.height,
                0,
                0,
                wl,
                wt,
                wr,
                wb_bottom,
            );
            wb = wb.with_position(PhysicalPosition::new(x, y));
        }

        #[cfg(target_os = "macos")]
        {
            macos_frame::set_dock_icon_visible(true);
            macos_frame::activate_app();
            self.spawn_window_with_webview(
                target,
                "main".to_string(),
                WindowKind::Main,
                wb,
                initial_route,
                None,
                InitialPlacement::CenteredDecorated {
                    anchor_x: ax,
                    anchor_y: ay,
                },
                true,
            )
        }

        #[cfg(not(target_os = "macos"))]
        self.spawn_window_with_webview(
            target,
            "main".to_string(),
            WindowKind::Main,
            wb,
            initial_route,
            Some(UndecoratedGeometry {
                size: desired,
                resizable: true,
            }),
            InitialPlacement::CenteredUndecorated {
                anchor_x: ax,
                anchor_y: ay,
                desired,
                min: min_size,
                margin_x_logical: 0.0,
                margin_y_logical: 0.0,
            },
            true,
        )
    }

    fn tray_popover_window_builder(
        desired: LogicalSize<f64>,
        pos: Option<PhysicalPosition<i32>>,
    ) -> WindowBuilder {
        let mut wb = WindowBuilder::new()
            .with_title("iwRemote")
            .with_inner_size(desired)
            .with_resizable(false)
            .with_maximizable(false)
            .with_minimizable(false)
            .with_decorations(false)
            .with_always_on_top(true);
        if let Some(p) = pos {
            wb = wb.with_position(p);
        }
        #[cfg(target_os = "windows")]
        {
            wb = wb.with_skip_taskbar(true).with_undecorated_shadow(false);
        }
        wb
    }

    #[cfg(target_os = "macos")]
    fn prewarm_macos_tray_popover(&mut self, target: &EventLoopWindowTarget<DesktopUiCmd>) {
        if self.by_webview_id.contains_key("tray") {
            return;
        }
        let desired = LogicalSize::new(396.0, 508.0);
        let wb = Self::tray_popover_window_builder(desired, None);
        let _ = self.spawn_window_with_webview(
            target,
            "tray".to_string(),
            WindowKind::TrayPopover,
            wb,
            "#/tray",
            Some(UndecoratedGeometry {
                size: desired,
                resizable: false,
            }),
            InitialPlacement::Default,
            false,
        );
    }

    fn record_tray_popover_shown(&mut self, had_fg: bool, emit_window_shown: bool) {
        self.tray_shown_at = Some(Instant::now());
        self.tray_had_foreground = had_fg;
        self.tray_mouse_released = false;
        self.emit_event_to_webview("tray", "tray:shown", json!({}));
        if emit_window_shown {
            self.emit_event_to_webview("tray", "window:shown", json!({}));
        }
    }

    fn toggle_tray_popover(
        &mut self,
        target: &EventLoopWindowTarget<DesktopUiCmd>,
        anchor_x: i32,
        anchor_y: i32,
    ) {
        let desired = LogicalSize::new(396.0, 508.0);

        if let Some(&existing_id) = self.by_webview_id.get("tray") {
            if self.is_tray_popover_visible() {
                self.hide_tray_popover(false);
                return;
            }
            #[cfg(not(target_os = "macos"))]
            if self
                .tray_last_hidden_at
                .take()
                .is_some_and(|t| t.elapsed() < Duration::from_millis(300))
            {
                return;
            }
            #[cfg(target_os = "macos")]
            {
                if crate::macos_tray_panel::has_tray_panel() {
                    let _ = existing_id;
                    self.tray_last_hidden_at = None;
                    let had_fg = crate::macos_tray_panel::show_tray_panel(
                        self.router.theme_setting(),
                        desired,
                    );
                    self.record_tray_popover_shown(had_fg, true);
                    return;
                }
                self.by_webview_id.remove("tray");
                self.windows.remove(&existing_id);
            }

            #[cfg(not(target_os = "macos"))]
            if let Some(existing) = self.windows.get(&existing_id) {
                let (scale, _) =
                    resolve_target_monitor_scale_and_work_area(target, anchor_x, anchor_y);
                let phys = desired.to_physical::<i32>(scale);
                let (x, y) =
                    resolve_tray_popover_pos(target, anchor_x, anchor_y, phys.width, phys.height);

                #[cfg(target_os = "windows")]
                let had_fg = {
                    let hwnd = existing.window.hwnd() as windows_sys::Win32::Foundation::HWND;
                    let is_dark = self.effective_window_dark_mode(&existing.window, &existing.kind);
                    win32_frame::reposition_and_size(hwnd, x, y, phys.width, phys.height);
                    existing.window.set_visible(true);
                    win32_frame::apply_undecorated_hwnd_fix(
                        hwnd,
                        phys.width,
                        phys.height,
                        false,
                        is_dark,
                    );
                    existing.window.set_focus();
                    win32_frame::bring_to_foreground(hwnd)
                };
                #[cfg(not(target_os = "windows"))]
                let had_fg = {
                    existing
                        .window
                        .set_outer_position(PhysicalPosition::new(x, y));
                    existing.window.set_visible(true);
                    existing.window.set_focus();
                    true
                };

                self.record_tray_popover_shown(had_fg, true);
                return;
            }
        }

        self.tray_last_hidden_at = None;
        let (init_scale, _) =
            resolve_target_monitor_scale_and_work_area(target, anchor_x, anchor_y);
        let init_phys = desired.to_physical::<i32>(init_scale);
        let (x, y) = resolve_tray_popover_pos(
            target,
            anchor_x,
            anchor_y,
            init_phys.width,
            init_phys.height,
        );
        let wb = Self::tray_popover_window_builder(desired, Some(PhysicalPosition::new(x, y)));

        if let Ok(win_id) = self.spawn_window_with_webview(
            target,
            "tray".to_string(),
            WindowKind::TrayPopover,
            wb,
            "#/tray",
            Some(UndecoratedGeometry {
                size: desired,
                resizable: false,
            }),
            InitialPlacement::Default,
            true,
        ) {
            #[cfg(target_os = "macos")]
            let had_fg = {
                let _ = win_id;
                crate::macos_tray_panel::show_tray_panel(
                    self.router.theme_setting(),
                    desired,
                )
            };
            #[cfg(not(target_os = "macos"))]
            let had_fg = {
                #[cfg(target_os = "windows")]
                let mut had_fg = true;
                #[cfg(not(target_os = "windows"))]
                let had_fg = true;
                if let Some(m) = self.windows.get(&win_id) {
                    let actual_scale = m.window.scale_factor().max(1.0);
                    let actual_phys = desired.to_physical::<i32>(actual_scale);
                    let (ax, ay) = resolve_tray_popover_pos(
                        target,
                        anchor_x,
                        anchor_y,
                        actual_phys.width,
                        actual_phys.height,
                    );
                    #[cfg(target_os = "windows")]
                    {
                        let hwnd = m.window.hwnd() as windows_sys::Win32::Foundation::HWND;
                        win32_frame::reposition_and_size(
                            hwnd,
                            ax,
                            ay,
                            actual_phys.width,
                            actual_phys.height,
                        );
                        had_fg = win32_frame::bring_to_foreground(hwnd);
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        m.window.set_outer_position(PhysicalPosition::new(ax, ay));
                    }
                }
                had_fg
            };
            self.record_tray_popover_shown(had_fg, false);
        }
    }

    fn open_approval_window(
        &mut self,
        target: &EventLoopWindowTarget<DesktopUiCmd>,
        session_id: &str,
    ) {
        let webview_id = format!("approve-{session_id}");
        let desired = LogicalSize::new(360.0, 184.0);
        let (anchor_x, anchor_y) = self.active_anchor_point();
        let (init_scale, _) =
            resolve_target_monitor_scale_and_work_area(target, anchor_x, anchor_y);
        let init_phys = desired.to_physical::<i32>(init_scale);

        let mut wb = WindowBuilder::new()
            .with_title("iwRemote")
            .with_inner_size(desired)
            .with_resizable(false)
            .with_maximizable(false)
            .with_minimizable(false)
            .with_decorations(false)
            .with_always_on_top(true);

        #[cfg(target_os = "windows")]
        {
            wb = wb.with_skip_taskbar(true).with_undecorated_shadow(false);
        }

        if let Some((x, y)) = resolve_approval_window_pos(
            target,
            anchor_x,
            anchor_y,
            init_phys.width,
            init_phys.height,
            init_scale,
        ) {
            wb = wb.with_position(PhysicalPosition::new(x, y));
        }

        let route = format!("#/approve/{session_id}");
        if let Ok(win_id) = self.spawn_window_with_webview(
            target,
            webview_id,
            WindowKind::Approval {
                session_id: session_id.to_string(),
            },
            wb,
            &route,
            Some(UndecoratedGeometry {
                size: desired,
                resizable: false,
            }),
            InitialPlacement::Default,
            true,
        ) {
            if let Some(m) = self.windows.get(&win_id) {
                let actual_scale = m.window.scale_factor().max(1.0);
                let actual_phys = desired.to_physical::<i32>(actual_scale);
                if let Some((ax, ay)) = resolve_approval_window_pos(
                    target,
                    anchor_x,
                    anchor_y,
                    actual_phys.width,
                    actual_phys.height,
                    actual_scale,
                ) {
                    #[cfg(target_os = "windows")]
                    win32_frame::reposition_and_size(
                        m.window.hwnd() as windows_sys::Win32::Foundation::HWND,
                        ax,
                        ay,
                        actual_phys.width,
                        actual_phys.height,
                    );
                    #[cfg(not(target_os = "windows"))]
                    m.window.set_outer_position(PhysicalPosition::new(ax, ay));
                }
                #[cfg(target_os = "macos")]
                {
                    macos_frame::order_front_regardless(&m.window);
                    macos_frame::invalidate_window_shadow(&m.window);
                }
            }
        }
    }

    fn ensure_control_bar(&mut self, target: &EventLoopWindowTarget<DesktopUiCmd>) {
        if self.by_webview_id.contains_key("control-bar") {
            return;
        }
        let desired = control_bar_logical_size(true);
        let (anchor_x, anchor_y) = self.active_anchor_point();
        let (init_scale, _) =
            resolve_target_monitor_scale_and_work_area(target, anchor_x, anchor_y);
        let init_phys = desired.to_physical::<i32>(init_scale);

        let mut wb = WindowBuilder::new()
            .with_title("iwRemote Active Session")
            .with_inner_size(desired)
            .with_resizable(false)
            .with_maximizable(false)
            .with_minimizable(false)
            .with_decorations(false)
            .with_always_on_top(true);

        #[cfg(target_os = "windows")]
        {
            wb = wb.with_skip_taskbar(true).with_undecorated_shadow(false);
        }

        if let Some((x, y)) =
            resolve_control_bar_pos(target, anchor_x, anchor_y, init_phys.width, init_scale)
        {
            wb = wb.with_position(PhysicalPosition::new(x, y));
        }

        if let Ok(win_id) = self.spawn_window_with_webview(
            target,
            "control-bar".to_string(),
            WindowKind::ControlBar,
            wb,
            "#/control-bar",
            Some(UndecoratedGeometry {
                size: desired,
                resizable: false,
            }),
            InitialPlacement::Default,
            false,
        ) {
            if let Some(m) = self.windows.get(&win_id) {
                let actual_scale = m.window.scale_factor().max(1.0);
                let actual_phys = desired.to_physical::<i32>(actual_scale);
                if let Some((ax, ay)) = resolve_control_bar_pos(
                    target,
                    anchor_x,
                    anchor_y,
                    actual_phys.width,
                    actual_scale,
                ) {
                    #[cfg(target_os = "windows")]
                    win32_frame::reposition_and_size(
                        m.window.hwnd() as windows_sys::Win32::Foundation::HWND,
                        ax,
                        ay,
                        actual_phys.width,
                        actual_phys.height,
                    );
                    #[cfg(not(target_os = "windows"))]
                    m.window.set_outer_position(PhysicalPosition::new(ax, ay));
                }
                #[cfg(target_os = "macos")]
                macos_frame::order_front_regardless(&m.window);
            }
        }
    }

    fn set_control_bar_expanded(&mut self, expanded: bool) {
        let Some(&wid) = self.by_webview_id.get("control-bar") else {
            return;
        };
        let Some(m) = self.windows.get(&wid) else {
            return;
        };
        let desired = control_bar_logical_size(expanded);

        #[cfg(target_os = "windows")]
        {
            let scale = m.window.scale_factor().max(1.0);
            let phys = desired.to_physical::<i32>(scale);
            win32_frame::resize_preserving_center_x(
                m.window.hwnd() as windows_sys::Win32::Foundation::HWND,
                phys.width,
                phys.height,
            );
        }
        #[cfg(target_os = "macos")]
        {
            macos_frame::resize_control_bar_preserving_center_cocoa(
                &m.window,
                desired.width,
                desired.height,
            );
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let scale = m.window.scale_factor().max(1.0);
            let phys = desired.to_physical::<i32>(scale);
            if let Ok(pos) = m.window.outer_position() {
                let cur_w = m.window.outer_size().width as i32;
                let center_x = pos.x + cur_w / 2;
                let new_x = center_x - phys.width / 2;
                m.window.set_inner_size(desired);
                m.window
                    .set_outer_position(PhysicalPosition::new(new_x, pos.y));
            } else {
                m.window.set_inner_size(desired);
            }
        }
    }

    fn open_viewer_window(
        &mut self,
        target: &EventLoopWindowTarget<DesktopUiCmd>,
        session_id: &str,
    ) {
        let webview_id = format!("viewer-{session_id}");
        let (ax, ay) = self.active_anchor_point();
        let (init_scale, work_bounds) = resolve_target_monitor_scale_and_work_area(target, ax, ay);
        let (init_w, init_h) = if let Some((wl, wt, wr, wb_bottom)) = work_bounds {
            compute_viewer_initial_logical_size(wr - wl, wb_bottom - wt, init_scale)
        } else {
            (1200.0, 780.0)
        };
        let initial_logical = LogicalSize::new(init_w, init_h);

        let mut wb = WindowBuilder::new()
            .with_title("iwRemote Viewer")
            .with_inner_size(initial_logical)
            .with_min_inner_size(LogicalSize::new(720.0, 480.0))
            .with_decorations(true)
            .with_window_icon(create_app_window_icon());

        if let Some((wl, wt, wr, wb_bottom)) = work_bounds {
            let est_phys = initial_logical.to_physical::<i32>(init_scale);
            let (est_x, est_y, _, _) = compute_centered_window_rect(
                est_phys.width,
                est_phys.height,
                (720.0 * init_scale).round() as i32,
                (480.0 * init_scale).round() as i32,
                0,
                0,
                wl,
                wt,
                wr,
                wb_bottom,
            );
            wb = wb.with_position(PhysicalPosition::new(est_x, est_y));
        }

        let route = format!("#/view/{session_id}");
        #[cfg(target_os = "macos")]
        {
            macos_frame::set_dock_icon_visible(true);
            macos_frame::activate_app();
        }
        if self
            .spawn_window_with_webview(
                target,
                webview_id.clone(),
                WindowKind::Viewer {
                    session_id: session_id.to_string(),
                },
                wb,
                &route,
                None,
                InitialPlacement::CenteredDecorated {
                    anchor_x: ax,
                    anchor_y: ay,
                },
                true,
            )
            .is_err()
        {
            self.router.discard_pending_viewer(session_id);
            self.router.clear_outbound_viewer_for_webview(&webview_id);
        }
        self.sync_active_viewer_lan_throttle();
    }

    fn sync_active_viewer_lan_throttle(&self) {
        let active_viewers = self
            .windows
            .values()
            .filter(|w| matches!(w.kind, WindowKind::Viewer { .. }))
            .count();
        self.router.set_active_viewer_sessions(active_viewers);
    }

    fn hide_main_to_tray(&mut self) {
        self.last_main_close_ask_at = None;
        let Some(&wid) = self.by_webview_id.get("main") else {
            return;
        };
        if !self.is_tray_active() {
            if let Some(m) = self.windows.get(&wid) {
                m.window.set_minimized(true);
            }
            return;
        }
        if let Some(m) = self.windows.get(&wid) {
            m.window.set_visible(false);
        }
        #[cfg(target_os = "macos")]
        {
            let has_open_viewer = self
                .windows
                .values()
                .any(|w| matches!(w.kind, WindowKind::Viewer { .. }));
            if !has_open_viewer {
                macos_frame::set_dock_icon_visible(false);
            }
        }
    }

    fn close_by_window_id(&mut self, win_id: WindowId) -> bool {
        if let Some(managed) = self.windows.get(&win_id) {
            match managed.kind {
                WindowKind::Main => match self.router.close_behavior() {
                    CloseBehavior::Quit => {}
                    CloseBehavior::Minimize => {
                        self.hide_main_to_tray();
                        return false;
                    }
                    CloseBehavior::Ask => {
                        let now = Instant::now();
                        if should_force_close_on_ask(self.last_main_close_ask_at, now, true) {
                            self.last_main_close_ask_at = None;
                            if self.is_tray_active() {
                                self.hide_main_to_tray();
                                return false;
                            }
                        } else {
                            if managed.window.is_minimized() {
                                managed.window.set_minimized(false);
                            }
                            #[cfg(target_os = "macos")]
                            {
                                macos_frame::set_dock_icon_visible(true);
                                macos_frame::activate_app();
                            }
                            managed.window.set_visible(true);
                            managed.window.set_focus();
                            let eval_ok = self.emit_event_to_webview_checked(
                                "main",
                                "window:close-requested",
                                json!({}),
                            );
                            if should_force_close_on_ask(None, now, eval_ok) {
                                self.last_main_close_ask_at = None;
                                if self.is_tray_active() {
                                    self.hide_main_to_tray();
                                    return false;
                                }
                            } else {
                                self.last_main_close_ask_at = Some(now);
                                return false;
                            }
                        }
                    }
                },
                WindowKind::TrayPopover => {
                    self.hide_tray_popover(false);
                    return false;
                }
                WindowKind::Approval { .. }
                | WindowKind::Viewer { .. }
                | WindowKind::ControlBar => {}
            }
        }

        let Some(managed) = self.windows.remove(&win_id) else {
            return false;
        };
        if self.focused_window == Some(win_id) {
            self.focused_window = None;
        }
        self.by_webview_id.remove(&managed.webview_id);
        self.router.abort_downloads_for_webview(&managed.webview_id);
        self.router
            .clear_outbound_viewer_for_webview(&managed.webview_id);
        match managed.kind {
            WindowKind::Main => return true,
            WindowKind::TrayPopover => {}
            WindowKind::Approval { ref session_id } => {
                self.router.reject_if_pending(session_id);
            }
            WindowKind::Viewer { ref session_id } => {
                self.viewer_grab_states.remove(&managed.webview_id);
                self.router.discard_pending_viewer(session_id);
                self.sync_active_viewer_lan_throttle();
                self.reconcile_shortcut_grab(false);
            }
            WindowKind::ControlBar => {}
        }
        false
    }

    fn close_by_webview_id(&mut self, webview_id: &str) -> bool {
        let Some(&win_id) = self.by_webview_id.get(webview_id) else {
            return false;
        };
        self.close_by_window_id(win_id)
    }

    fn on_window_resized(&self, win_id: WindowId) {
        #[cfg(target_os = "windows")]
        {
            if let Some(m) = self.windows.get(&win_id) {
                if m.kind == WindowKind::Main {
                    win32_frame::set_window_corner_preference(
                        m.window.hwnd() as windows_sys::Win32::Foundation::HWND,
                        !m.window.is_maximized(),
                    );
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(m) = self.windows.get(&win_id) {
                if matches!(
                    m.kind,
                    WindowKind::TrayPopover | WindowKind::Approval { .. }
                ) {
                    macos_frame::invalidate_window_shadow(&m.window);
                }
            }
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        let _ = win_id;
    }

    fn on_window_theme_changed(&self, _win_id: WindowId, theme: tao::window::Theme) {
        #[cfg(target_os = "windows")]
        {
            if self.router.theme_setting() == ThemeSetting::System {
                let is_dark = matches!(theme, tao::window::Theme::Dark);
                for m in self.windows.values() {
                    if !matches!(m.kind, WindowKind::ControlBar) {
                        win32_frame::apply_dwm_dark_mode(
                            m.window.hwnd() as windows_sys::Win32::Foundation::HWND,
                            is_dark,
                        );
                    }
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = (_win_id, theme);
    }

    fn reconcile_shortcut_grab(&mut self, force_emit_focused: bool) {
        let focused_viewer: Option<(String, isize)> = self.focused_window.and_then(|wid| {
            let m = self.windows.get(&wid)?;
            if !matches!(m.kind, WindowKind::Viewer { .. }) {
                return None;
            }
            #[cfg(target_os = "windows")]
            let handle = m.window.hwnd();
            #[cfg(not(target_os = "windows"))]
            let handle = 0isize;
            Some((m.webview_id.clone(), handle))
        });

        let (target_wid, target_handle, escape_listen, active_grab) =
            if let Some((ref wid, handle)) = focused_viewer {
                let entry = self.viewer_grab_states.entry(wid.clone()).or_default();
                let eligible = entry.enabled && entry.capture_eligible;
                let active = eligible && !entry.paused_by_escape;
                (Some(wid.as_str()), handle, eligible, active)
            } else {
                (None, 0, false, false)
            };

        let sync =
            self.shortcut_grab
                .sync_target(target_wid, target_handle, escape_listen, active_grab);

        #[cfg(target_os = "macos")]
        macos_frame::set_main_menu_shortcuts_suppressed(sync.active);

        if let Some(reset_wid) = sync.reset_webview_id {
            self.emit_event_to_webview(
                &reset_wid,
                "viewer:native-key",
                serde_json::to_value(NativeKeyPayload::Reset).unwrap_or_else(|_| json!({ "type": "reset" })),
            );
        }

        // Update & emit status to all open viewer windows whose effective status changed.
        let focused_wid_owned = focused_viewer.as_ref().map(|(w, _)| w.clone());
        let viewer_ids: Vec<String> = self
            .windows
            .values()
            .filter(|w| matches!(w.kind, WindowKind::Viewer { .. }))
            .map(|w| w.webview_id.clone())
            .collect();

        if viewer_ids.is_empty() {
            self.shortcut_grab.stop();
            return;
        }

        for wid in viewer_ids {
            let is_focused = focused_wid_owned.as_deref() == Some(wid.as_str());
            let entry = self.viewer_grab_states.entry(wid.clone()).or_default();
            let status = ShortcutGrabStatus {
                active: is_focused && sync.active,
                enabled: entry.enabled,
                paused_by_escape: entry.paused_by_escape,
                permission_missing: sync.permission_missing,
                platform_supported: sync.platform_supported,
            };
            let should_emit = entry.last_emitted_status != Some(status)
                || (force_emit_focused && is_focused);
            if should_emit {
                entry.last_emitted_status = Some(status);
                if let Ok(payload) = serde_json::to_value(status) {
                    self.emit_event_to_webview(&wid, "viewer:shortcut-grab-state", payload);
                }
            }
        }
    }

    fn on_window_focused(&mut self, win_id: WindowId) {
        self.focused_window = Some(win_id);
        self.reconcile_shortcut_grab(false);
    }

    fn on_window_unfocused(&mut self, win_id: WindowId) {
        if self.focused_window == Some(win_id) {
            self.focused_window = None;
        }
        let kind = self.windows.get(&win_id).map(|m| m.kind.clone());
        if matches!(kind, Some(WindowKind::Viewer { .. })) {
            self.reconcile_shortcut_grab(false);
            return;
        }
        let Some(m) = self.windows.get(&win_id) else {
            return;
        };
        if m.kind == WindowKind::ControlBar {
            self.emit_event_to_webview("control-bar", "window:blurred", json!({}));
            return;
        }
        if m.kind != WindowKind::TrayPopover || !self.is_tray_popover_visible() {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            let hwnd = m.window.hwnd() as windows_sys::Win32::Foundation::HWND;
            let is_fg = win32_frame::is_window_or_descendant_foreground(hwnd);
            if is_fg {
                self.tray_had_foreground = true;
                return;
            }
            if self
                .tray_shown_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(350))
            {
                return;
            }
        }

        #[cfg(target_os = "macos")]
        {
            let other_managed_window_is_key = self.windows.iter().any(|(&id, win)| {
                id != win_id && win.window.is_visible() && macos_frame::is_window_key(&win.window)
            });
            let focus_loss_grace_elapsed = self
                .tray_shown_at
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(150));
            let Some(state) = crate::macos_tray_panel::query_tray_panel_state() else {
                return;
            };
            if !should_dismiss_on_macos_unfocus(
                self.tray_had_foreground,
                state.app_is_active,
                other_managed_window_is_key,
                state.cursor_in_status_item,
                focus_loss_grace_elapsed,
            ) {
                return;
            }
        }

        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            if self
                .tray_shown_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(350))
            {
                return;
            }
        }

        self.hide_tray_popover(true);
    }

    fn poll_tray_popover_dismiss(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let Some(&tid) = self.by_webview_id.get("tray") else {
                return;
            };
            let Some(t) = self.windows.get(&tid) else {
                return;
            };
            if !t.window.is_visible() {
                return;
            }

            let hwnd = t.window.hwnd() as windows_sys::Win32::Foundation::HWND;
            let is_fg = win32_frame::is_window_or_descendant_foreground(hwnd);
            if is_fg {
                self.tray_had_foreground = true;
            }

            if self
                .tray_shown_at
                .is_some_and(|shown| shown.elapsed() >= Duration::from_millis(350))
            {
                let lost_fg = self.tray_had_foreground && !is_fg;
                let clicked_outside = !self.tray_had_foreground
                    && win32_frame::is_mouse_button_down_outside_window(hwnd);
                if lost_fg || clicked_outside {
                    self.hide_tray_popover(true);
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            let Some(&tid) = self.by_webview_id.get("tray") else {
                return;
            };
            if !self.is_tray_popover_visible() {
                return;
            }

            let Some(state) = crate::macos_tray_panel::query_tray_panel_state() else {
                return;
            };
            if state.popover_is_key {
                self.tray_had_foreground = true;
            }
            if !state.mouse_button_pressed {
                self.tray_mouse_released = true;
            }
            let other_managed_window_is_key = self.windows.iter().any(|(&id, win)| {
                id != tid && win.window.is_visible() && macos_frame::is_window_key(&win.window)
            });
            let focus_loss_grace_elapsed = self
                .tray_shown_at
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(150));

            if should_dismiss_macos_tray_popover(
                self.tray_had_foreground,
                state.app_is_active,
                state.popover_is_key,
                other_managed_window_is_key,
                self.tray_mouse_released,
                state.mouse_button_pressed,
                state.cursor_in_popover,
                state.cursor_in_status_item,
                focus_loss_grace_elapsed,
            ) {
                self.hide_tray_popover(true);
            }
        }
    }

    fn shutdown_all_resources(&mut self) {
        if self.shutting_down {
            return;
        }
        self.shutting_down = true;
        self.shortcut_grab.stop();
        self.viewer_grab_states.clear();
        self.focused_window = None;

        #[cfg(target_os = "macos")]
        {
            macos_frame::set_main_menu_shortcuts_suppressed(false);
            crate::macos_tray_panel::hide_tray_panel();
            crate::macos_perm_helper::close_perm_helper();
        }
        self.tray = None;
        #[cfg(target_os = "macos")]
        for m in self.windows.values() {
            if !matches!(m.kind, WindowKind::TrayPopover) {
                m.window.set_visible(false);
            }
        }
        self.windows.clear();
        self.by_webview_id.clear();
        #[cfg(target_os = "macos")]
        crate::macos_tray_panel::destroy_tray_panel();
        self.router.shutdown();
        if let Some(cb) = self.on_cleanup.take() {
            cb();
        }
        crate::shutdown::run_emergency_teardown();
    }

    fn quit_app(&mut self, control_flow: &mut ControlFlow) {
        self.shutdown_all_resources();
        *control_flow = ControlFlow::Exit;
        #[cfg(target_os = "macos")]
        {
            macos_frame::drain_autorelease_pool();
            std::process::exit(0);
        }
    }

    fn handle_ui_cmd(
        &mut self,
        cmd: DesktopUiCmd,
        target: &EventLoopWindowTarget<DesktopUiCmd>,
        control_flow: &mut ControlFlow,
    ) {
        match cmd {
            DesktopUiCmd::MinimizeWindow { webview_id } => {
                if let Some(&wid) = self.by_webview_id.get(&webview_id) {
                    if let Some(m) = self.windows.get(&wid) {
                        m.window.set_minimized(true);
                    }
                }
            }
            DesktopUiCmd::ToggleMaximizeWindow { webview_id } => {
                if let Some(&wid) = self.by_webview_id.get(&webview_id) {
                    if let Some(m) = self.windows.get(&wid) {
                        m.window.set_maximized(!m.window.is_maximized());
                    }
                }
            }
            DesktopUiCmd::CloseWindow { webview_id } => {
                if self.close_by_webview_id(&webview_id) {
                    self.quit_app(control_flow);
                }
            }
            DesktopUiCmd::DragWindow { webview_id } => {
                if let Some(&wid) = self.by_webview_id.get(&webview_id) {
                    if let Some(m) = self.windows.get(&wid) {
                        let _ = m.window.drag_window();
                    }
                }
            }
            DesktopUiCmd::SetFullscreen {
                webview_id,
                fullscreen,
            } => {
                if let Some(&wid) = self.by_webview_id.get(&webview_id) {
                    if let Some(m) = self.windows.get(&wid) {
                        let mode = if fullscreen {
                            Some(Fullscreen::Borderless(None))
                        } else {
                            None
                        };
                        m.window.set_fullscreen(mode);
                    }
                    self.emit_event_to_webview(
                        &webview_id,
                        "viewer:fullscreen",
                        json!({ "fullscreen": fullscreen }),
                    );
                }
            }
            DesktopUiCmd::UpdateViewerShortcutGrab {
                webview_id,
                enabled,
                capture_eligible,
                paused_by_escape,
            } => {
                let entry = self.viewer_grab_states.entry(webview_id.clone()).or_default();
                if let Some(v) = enabled {
                    entry.enabled = v;
                    if v {
                        entry.paused_by_escape = false;
                    }
                }
                if let Some(v) = capture_eligible {
                    entry.capture_eligible = v;
                }
                if let Some(v) = paused_by_escape {
                    entry.paused_by_escape = v;
                }
                // Force emission back to the requesting webview so initial mount syncs state.
                entry.last_emitted_status = None;
                self.reconcile_shortcut_grab(true);
            }
            DesktopUiCmd::ViewerNativeKeyBatch { webview_id, events } => {
                for evt in events {
                    if let Ok(payload) = serde_json::to_value(&evt) {
                        self.emit_event_to_webview(&webview_id, "viewer:native-key", payload);
                    }
                }
            }
            DesktopUiCmd::ShortcutGrabEscapeToggled { webview_id } => {
                let entry = self.viewer_grab_states.entry(webview_id.clone()).or_default();
                entry.paused_by_escape = !entry.paused_by_escape;
                entry.last_emitted_status = None;
                self.emit_event_to_webview(
                    &webview_id,
                    "viewer:native-key",
                    serde_json::to_value(NativeKeyPayload::Reset)
                        .unwrap_or_else(|_| json!({ "type": "reset" })),
                );
                self.reconcile_shortcut_grab(true);
            }
            DesktopUiCmd::ShortcutGrabTapTimeout { webview_id } => {
                if let Some(wid) = webview_id {
                    self.emit_event_to_webview(
                        &wid,
                        "viewer:native-key",
                        serde_json::to_value(NativeKeyPayload::Reset)
                            .unwrap_or_else(|_| json!({ "type": "reset" })),
                    );
                }
            }
            DesktopUiCmd::OpenViewerWindow { session_id } => {
                self.hide_tray_popover(false);
                self.open_viewer_window(target, &session_id);
            }
            DesktopUiCmd::OpenApprovalWindow { session_id } => {
                self.open_approval_window(target, &session_id);
            }
            DesktopUiCmd::CloseApprovalWindow { session_id } => {
                let wid = format!("approve-{session_id}");
                let _ = self.close_by_webview_id(&wid);
            }
            DesktopUiCmd::SyncActiveSessions { count } => {
                if count > 0 {
                    self.ensure_control_bar(target);
                } else {
                    let _ = self.close_by_webview_id("control-bar");
                }
            }
            DesktopUiCmd::ToggleTrayPopover { anchor_x, anchor_y } => {
                self.toggle_tray_popover(target, anchor_x, anchor_y);
            }
            DesktopUiCmd::OpenMainWindow => {
                self.hide_tray_popover(false);
                #[cfg(target_os = "macos")]
                let hash_route = macos_frame::take_pending_nav_hash();
                #[cfg(not(target_os = "macos"))]
                let hash_route: Option<&str> = None;
                let _ = self.open_main_window_with_route(target, hash_route);
            }
            DesktopUiCmd::HideToTray { webview_id } => {
                if webview_id == "tray" {
                    self.hide_tray_popover(false);
                } else if webview_id == "main" {
                    self.hide_main_to_tray();
                } else if let Some(&wid) = self.by_webview_id.get(&webview_id) {
                    if let Some(m) = self.windows.get(&wid) {
                        m.window.set_visible(false);
                    }
                }
            }
            DesktopUiCmd::SetControlBarExpanded { expanded } => {
                self.set_control_bar_expanded(expanded);
            }
            DesktopUiCmd::ActivateExistingInstance { raw_link } => {
                self.hide_tray_popover(false);
                let main_existed = self.by_webview_id.contains_key("main");
                let parsed_link = raw_link
                    .as_deref()
                    .and_then(iwr_protocol::parse_connect_link);
                if main_existed {
                    let _ = self.open_main_window(target);
                    if let Some(link) = parsed_link {
                        self.router.deliver_deep_link(link);
                    }
                } else {
                    if let Some(link) = parsed_link {
                        self.router.set_initial_deep_link(link);
                    }
                    let _ = self.open_main_window(target);
                }
            }
            DesktopUiCmd::SyncTheme { is_dark } => {
                #[cfg(target_os = "windows")]
                {
                    let theme_setting = self.router.theme_setting();
                    for m in self.windows.values() {
                        let effective_dark = if matches!(m.kind, WindowKind::ControlBar) {
                            true
                        } else {
                            match theme_setting {
                                ThemeSetting::System => {
                                    matches!(
                                        WindowExtWindows::theme(&*m.window),
                                        tao::window::Theme::Dark
                                    )
                                }
                                _ => is_dark,
                            }
                        };
                        win32_frame::apply_dwm_dark_mode(
                            m.window.hwnd() as windows_sys::Win32::Foundation::HWND,
                            effective_dark,
                        );
                    }
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = is_dark;
                    let theme_setting = self.router.theme_setting();
                    for m in self.windows.values() {
                        if !matches!(m.kind, WindowKind::TrayPopover) {
                            macos_frame::apply_window_appearance(
                                &m.window,
                                theme_setting,
                                matches!(m.kind, WindowKind::ControlBar),
                            );
                        }
                    }
                    crate::macos_tray_panel::apply_tray_panel_appearance(theme_setting);
                }
                #[cfg(not(any(target_os = "windows", target_os = "macos")))]
                {
                    let _ = is_dark;
                }
            }
            DesktopUiCmd::QuitApp => {
                self.quit_app(control_flow);
            }
            DesktopUiCmd::PerformEditAction(action) => {
                #[cfg(target_os = "macos")]
                macos_frame::perform_edit_action(action);
                #[cfg(not(target_os = "macos"))]
                let _ = action;
            }
            DesktopUiCmd::ShowMacosPermHelper { kind, chained } => {
                #[cfg(target_os = "macos")]
                crate::macos_perm_helper::show_perm_helper(kind, chained, &self.ui_proxy);
                #[cfg(not(target_os = "macos"))]
                let _ = (kind, chained);
            }
            DesktopUiCmd::SyncMacosPermHelper => {
                #[cfg(target_os = "macos")]
                if !crate::macos_perm_helper::sync_perm_helper() {
                    self.router.cancel_macos_perm_flow();
                }
            }
            DesktopUiCmd::CloseMacosPermHelper => {
                #[cfg(target_os = "macos")]
                {
                    crate::macos_perm_helper::close_perm_helper();
                    self.router.cancel_macos_perm_flow();
                }
            }
            DesktopUiCmd::BroadcastEvent { json } => {
                let script =
                    format!("window.__IWR_NATIVE_DISPATCH__ && window.__IWR_NATIVE_DISPATCH__({json});");
                for m in self.windows.values() {
                    let _ = m.webview.evaluate_script(&script);
                }
            }
            DesktopUiCmd::DeliverReply { webview_id, json } => {
                if let Some(&wid) = self.by_webview_id.get(&webview_id) {
                    if let Some(m) = self.windows.get(&wid) {
                        let script = format!(
                            "window.__IWR_NATIVE_DISPATCH__ && window.__IWR_NATIVE_DISPATCH__({json});"
                        );
                        let _ = m.webview.evaluate_script(&script);
                    }
                }
            }
        }
    }
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn is_rect_visible_on_any_monitor(
    win_rect: (i32, i32, i32, i32),
    monitors: &[(i32, i32, i32, i32)],
) -> bool {
    let (wl, wt, wr, wb) = win_rect;
    if wr <= wl || wb <= wt {
        return false;
    }
    monitors.iter().any(|&(ml, mt, mr, mb)| {
        let inter_w = wr.min(mr) - wl.max(ml);
        let inter_h = wb.min(mb) - wt.max(mt);
        inter_w >= 80 && inter_h >= 60
    })
}

const CLOSE_ASK_FORCE_WINDOW: Duration = Duration::from_millis(2500);

fn should_force_close_on_ask(last_ask: Option<Instant>, now: Instant, eval_ok: bool) -> bool {
    if !eval_ok {
        return true;
    }
    last_ask.is_some_and(|prev| now.saturating_duration_since(prev) <= CLOSE_ASK_FORCE_WINDOW)
}

pub fn create_event_loop() -> EventLoop<DesktopUiCmd> {
    EventLoopBuilder::<DesktopUiCmd>::with_user_event().build()
}

pub fn run_gui(
    event_loop: EventLoop<DesktopUiCmd>,
    router: Arc<IpcRouter>,
    start_minimized: bool,
    instance_tag: String,
    on_cleanup: Option<Arc<dyn Fn() + Send + Sync>>,
) -> ! {
    let proxy = event_loop.create_proxy();
    #[cfg(target_os = "macos")]
    let menu_proxy = proxy.clone();
    let mut wm = WindowManager::new(router, proxy, start_minimized, instance_tag, on_cleanup);

    event_loop.run(move |event, target, control_flow| {
        match event {
            Event::NewEvents(StartCause::Init) => {
                #[cfg(target_os = "macos")]
                macos_frame::install_main_menu(&menu_proxy);
                wm.init_tray();
                if start_minimized && wm.has_tray_host() {
                    #[cfg(target_os = "macos")]
                    {
                        macos_frame::set_dock_icon_visible(false);
                        wm.prewarm_macos_tray_popover(target);
                    }
                } else {
                    match wm.open_main_window(target) {
                        Ok(main_id) => {
                            #[cfg(target_os = "macos")]
                            if wm.has_tray_host() {
                                wm.prewarm_macos_tray_popover(target);
                                if let Some(main_win) = wm.windows.get(&main_id) {
                                    main_win.window.set_focus();
                                }
                            }
                            #[cfg(not(target_os = "macos"))]
                            let _ = main_id;
                        }
                        Err(err) => {
                            eprintln!("Failed to open iwRemote main window: {err}");
                            #[cfg(target_os = "windows")]
                            let detail = format!(
                                "无法打开 iwRemote 主窗口（请确认系统已安装 Microsoft Edge WebView2 Runtime）：\n\n{err}"
                            );
                            #[cfg(not(target_os = "windows"))]
                            let detail = format!(
                                "无法打开 iwRemote 主窗口（请确认系统 WebView 环境可用）：\n\n{err}"
                            );
                            show_fatal_error_dialog("iwRemote 启动失败", &detail);
                            wm.shutdown_all_resources();
                            *control_flow = ControlFlow::ExitWithCode(1);
                        }
                    }
                }
            }
            #[cfg(target_os = "macos")]
            Event::Reopen { .. } => {
                wm.hide_tray_popover(false);
                macos_frame::set_dock_icon_visible(true);
                macos_frame::activate_app();
                let _ = wm.open_main_window(target);
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                wm.poll_tray_popover_dismiss();
            }
            Event::MainEventsCleared => {
                wm.poll_tray_popover_dismiss();
            }
            Event::UserEvent(cmd) => {
                wm.handle_ui_cmd(cmd, target, control_flow);
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Resized(_),
                ..
            } => {
                wm.on_window_resized(window_id);
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::ThemeChanged(theme),
                ..
            } => {
                wm.on_window_theme_changed(window_id, theme);
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Focused(true),
                ..
            } => {
                wm.on_window_focused(window_id);
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Focused(false),
                ..
            } => {
                wm.on_window_unfocused(window_id);
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if wm.close_by_window_id(window_id) {
                    wm.quit_app(control_flow);
                }
            }
            Event::LoopDestroyed => {
                wm.shutdown_all_resources();
            }
            _ => {}
        }

        if !matches!(
            *control_flow,
            ControlFlow::Exit | ControlFlow::ExitWithCode(_)
        ) {
            *control_flow = if wm.is_tray_popover_visible() {
                ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(100))
            } else {
                ControlFlow::Wait
            };
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_protocol_serves_embedded_index_with_strict_csp() {
        let req = Request::builder()
            .uri("iwr://localhost/")
            .body(Vec::new())
            .unwrap();
        let resp = serve_custom_protocol_request(&req);
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap(),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .unwrap()
                .to_str()
                .unwrap(),
            WEBVIEW_CSP
        );
        let html = String::from_utf8_lossy(resp.body());
        assert!(html.contains("<div id=\"root\">"));

        // Missing asset with file extension returns 404
        let missing = Request::builder()
            .uri("iwr://localhost/assets/does-not-exist.js")
            .body(Vec::new())
            .unwrap();
        let resp_404 = serve_custom_protocol_request(&missing);
        assert_eq!(resp_404.status(), StatusCode::NOT_FOUND);
    }

    #[cfg(all(target_os = "windows", target_env = "gnu"))]
    #[test]
    fn webview2_loader_loads_embedded_dll_from_absolute_data_dir() {
        let test_dir = std::env::temp_dir().join(format!(
            "iwr-wv2-loader-test-{}",
            std::process::id()
        ));
        webview2_gnu_shim::set_configured_data_dir(test_dir.clone());
        let hmod = webview2_gnu_shim::ensure_webview2_loader();
        assert!(hmod.is_some(), "embedded WebView2Loader.dll must load via absolute path");
        assert!(
            test_dir
                .join("bin")
                .join(format!("WebView2Loader-0.33.0-{}.dll", std::env::consts::ARCH))
                .is_file(),
            "WebView2Loader.dll must be extracted into configured data_dir/bin"
        );
    }

    #[test]
    fn tray_popover_anchor_clamps_to_work_area() {
        // Bottom-right taskbar anchor on 1920x1080 (work area bottom = 1040)
        let (x, y) = compute_tray_popover_pos(1840, 1060, 396, 508, 0, 0, 1920, 1040);
        assert_eq!(x, 1920 - 396 - 8);
        assert_eq!(y, 1040 - 508 - 8);

        // Centered anchor near middle of taskbar
        let (cx, cy) = compute_tray_popover_pos(960, 1060, 396, 508, 0, 0, 1920, 1040);
        assert_eq!(cx, 960 - 198);
        assert_eq!(cy, 1040 - 508 - 8);

        // Top taskbar anchor
        let (tx, ty) = compute_tray_popover_pos(1200, 20, 396, 508, 0, 40, 1920, 1080);
        assert_eq!(tx, 1200 - 198);
        assert_eq!(ty, 48);
    }

    #[test]
    fn centered_window_rect_handles_dpi_taskbar_offsets_negative_monitors_and_clamping() {
        // 100% DPI (1920x1080, bottom taskbar 40px -> work_h = 1040), Main 740x470 (min 700x460)
        let (x, y, w, h) = compute_centered_window_rect(740, 470, 700, 460, 0, 0, 0, 0, 1920, 1040);
        assert_eq!((w, h), (740, 470));
        assert_eq!((x, y), ((1920 - 740) / 2, (1040 - 470) / 2));

        // 150% DPI (1920x1080 physical, work_h = 1040), Main 1110x705 (min 1050x690)
        let (x150, y150, w150, h150) =
            compute_centered_window_rect(1110, 705, 1050, 690, 0, 0, 0, 0, 1920, 1040);
        assert_eq!((w150, h150), (1110, 705));
        assert_eq!((x150, y150), ((1920 - 1110) / 2, (1040 - 705) / 2));

        // 200% DPI (3840x2160 physical, work_h = 2080), Main 1480x940 (min 1400x920)
        let (x200, y200, w200, h200) =
            compute_centered_window_rect(1480, 940, 1400, 920, 0, 0, 0, 0, 3840, 2080);
        assert_eq!((w200, h200), (1480, 940));
        assert_eq!((x200, y200), ((3840 - 1480) / 2, (2080 - 940) / 2));

        // Negative secondary monitor to the left/above primary (-1920..0, -1080..-40)
        let (nx, ny, nw, nh) =
            compute_centered_window_rect(740, 470, 700, 460, 0, 0, -1920, -1080, 0, -40);
        assert_eq!((nw, nh), (740, 470));
        assert_eq!(nx, -1920 + (1920 - 740) / 2);
        assert_eq!(ny, -1080 + (1040 - 470) / 2);

        // Top + left taskbar offsets (work_left = 72, work_top = 48)
        let (ox, oy, ow, oh) =
            compute_centered_window_rect(740, 470, 700, 460, 0, 0, 72, 48, 1920, 1080);
        assert_eq!((ow, oh), (740, 470));
        assert_eq!(ox, 72 + (1848 - 740) / 2);
        assert_eq!(oy, 48 + (1032 - 470) / 2);

        // Work area smaller than min size clamps cleanly to work area bounds
        let (sx, sy, sw, sh) =
            compute_centered_window_rect(740, 470, 700, 460, 16, 16, 0, 0, 640, 400);
        assert_eq!((sx, sy, sw, sh), (0, 0, 640, 400));

        // Viewer initial logical size clamping on 1920x1080@150% (work_h = 1040)
        let (vw, vh) = compute_viewer_initial_logical_size(1920, 1040, 1.5);
        assert_eq!(vw, 1200.0);
        assert!((vh - (1040.0 / 1.5 - 64.0)).abs() < 1e-6);
        assert!((480.0..780.0).contains(&vh));

        // Viewer on cramped 1280x720@150% respects min 720x480
        let (vw_small, vh_small) = compute_viewer_initial_logical_size(1280, 680, 1.5);
        assert!((vw_small - (1280.0 / 1.5 - 32.0)).abs() < 1e-6);
        assert_eq!(vh_small, 480.0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn win32_undecorated_hwnd_fix_eliminates_caption_and_edge_inflation() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            AdjustWindowRectEx, CreateWindowExW, DestroyWindow, GetClientRect, GetWindowLongPtrW,
            GetWindowRect, GWL_EXSTYLE, WS_CAPTION, WS_CLIPSIBLINGS, WS_EX_WINDOWEDGE, WS_POPUP,
            WS_SYSMENU,
        };

        unsafe {
            // 1. ControlBar 540x38 + center-preserving morph to 184x32 and back
            let style = WS_POPUP | WS_CAPTION | WS_CLIPSIBLINGS | WS_SYSMENU;
            let ex_style = WS_EX_WINDOWEDGE;
            let mut inflated = RECT {
                left: 0,
                top: 0,
                right: 540,
                bottom: 38,
            };
            let _ = AdjustWindowRectEx(&mut inflated, style, 0, ex_style);
            let init_w = inflated.right - inflated.left;
            let init_h = inflated.bottom - inflated.top;
            assert!(
                init_h > 60,
                "AdjustWindowRectEx with WS_CAPTION inflates 38px height (got {init_h})"
            );

            let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title: Vec<u16> = "iwr-bar-test\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(
                ex_style,
                class_name.as_ptr(),
                title.as_ptr(),
                style,
                300,
                12,
                init_w,
                init_h,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null(),
            );
            assert!(!hwnd.is_null(), "test HWND creation must succeed");

            win32_frame::apply_undecorated_hwnd_fix(hwnd, 540, 38, false, false);

            let mut after: RECT = core::mem::zeroed();
            let mut client: RECT = core::mem::zeroed();
            let _ = GetWindowRect(hwnd, &mut after);
            let _ = GetClientRect(hwnd, &mut client);
            let final_w = after.right - after.left;
            let final_h = after.bottom - after.top;
            let client_w = client.right - client.left;
            let client_h = client.bottom - client.top;
            let final_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let orig_center_x = after.left + final_w / 2;

            assert_eq!(final_w, 540, "ControlBar HWND width must match exact 540px");
            assert_eq!(
                final_h, 38,
                "ControlBar HWND height must match exact 38px without WS_CAPTION inflation"
            );
            assert_eq!(client_w, 540, "ControlBar client width must equal outer 540px");
            assert_eq!(client_h, 38, "ControlBar client height must equal outer 38px");
            assert_eq!(
                final_ex & WS_EX_WINDOWEDGE,
                0,
                "WS_EX_WINDOWEDGE must be stripped on non-resizable undecorated popup"
            );

            // Morph to collapsed 184x32 and back to 540x38 keeping horizontal center X fixed
            win32_frame::resize_preserving_center_x(hwnd, 184, 32);
            let mut collapsed: RECT = core::mem::zeroed();
            let _ = GetWindowRect(hwnd, &mut collapsed);
            assert_eq!(collapsed.right - collapsed.left, 184);
            assert_eq!(collapsed.bottom - collapsed.top, 32);
            assert_eq!(collapsed.left + 184 / 2, orig_center_x);
            assert_eq!(collapsed.top, after.top);

            win32_frame::resize_preserving_center_x(hwnd, 540, 38);
            let mut restored: RECT = core::mem::zeroed();
            let _ = GetWindowRect(hwnd, &mut restored);
            assert_eq!(restored.right - restored.left, 540);
            assert_eq!(restored.bottom - restored.top, 38);
            assert_eq!(restored.left, after.left);
            assert_eq!(restored.top, after.top);

            // 2. TrayPopover 396x508 exact outer/client bounds
            win32_frame::apply_undecorated_hwnd_fix(hwnd, 396, 508, false, false);
            let mut popover: RECT = core::mem::zeroed();
            let mut pop_client: RECT = core::mem::zeroed();
            let _ = GetWindowRect(hwnd, &mut popover);
            let _ = GetClientRect(hwnd, &mut pop_client);

            let _ = DestroyWindow(hwnd);

            assert_eq!(popover.right - popover.left, 396);
            assert_eq!(popover.bottom - popover.top, 508);
            assert_eq!(pop_client.right - pop_client.left, 396);
            assert_eq!(pop_client.bottom - pop_client.top, 508);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn child_hwnd_focus_keeps_tray_popover_foreground_active() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetAncestor, IsChild, GA_ROOT, WS_CHILD,
            WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        };

        unsafe {
            // 1. Multi-monitor work area lookup returns valid positive bounds
            let primary_work = win32_frame::query_work_area_for_point(0, 0)
                .expect("work area for (0,0) must succeed");
            assert!(primary_work.right > primary_work.left);
            assert!(primary_work.bottom > primary_work.top);

            let nearest_work = win32_frame::query_work_area_for_point(999_999, 999_999)
                .expect("MONITOR_DEFAULTTONEAREST must resolve far-away coordinates");
            assert!(nearest_work.right > nearest_work.left);
            assert!(nearest_work.bottom > nearest_work.top);

            // 2. Invisible WS_POPUP parent + WS_CHILD WebView2-like child HWND
            let class_static: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let class_edit: Vec<u16> = "EDIT\0".encode_utf16().collect();
            let parent_title: Vec<u16> = "iwr-tray-parent-test\0".encode_utf16().collect();
            let child_title: Vec<u16> = "iwr-tray-child-test\0".encode_utf16().collect();

            let parent = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_static.as_ptr(),
                parent_title.as_ptr(),
                WS_POPUP,
                -32000,
                -32000,
                100,
                100,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null(),
            );
            assert!(!parent.is_null(), "parent WS_POPUP HWND creation must succeed");

            let child = CreateWindowExW(
                0,
                class_edit.as_ptr(),
                child_title.as_ptr(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                80,
                40,
                parent,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null(),
            );
            assert!(!child.is_null(), "child WS_CHILD HWND creation must succeed");

            assert_ne!(IsChild(parent, child), 0, "child must be descendant of parent");
            assert_eq!(GetAncestor(child, GA_ROOT), parent);
            assert!(
                !win32_frame::is_window_or_descendant_foreground(core::ptr::null_mut()),
                "null HWND must never be treated as foreground"
            );

            // Focus child HWND (simulating WebView2 Chrome_WidgetWin_0 stealing keyboard focus)
            let _ = SetFocus(child);
            if GetFocus() == child {
                assert!(
                    win32_frame::is_window_or_descendant_foreground(parent),
                    "SetFocus(child) must keep parent recognized as foreground/descendant-focused"
                );
            } else {
                // In sessions where SetFocus requires a visible active top-level window, bring
                // the off-screen toolwindow to foreground briefly and verify child focus tracking.
                let brought = win32_frame::bring_to_foreground(parent);
                let _ = SetFocus(child);
                if brought || GetFocus() == child {
                    assert!(
                        win32_frame::is_window_or_descendant_foreground(parent),
                        "foreground parent with focused child HWND must remain active"
                    );
                }
            }

            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn cocoa_visible_frame_conversion_excludes_menu_bar_and_dock_across_scales_and_monitors() {
        // Primary Retina MacBook Pro 14" (1512x982pt @ 2x):
        // Menu Bar + notch = 38pt at top, Dock = 68pt at bottom -> visibleFrame = (0, 68, 1512, 876).
        let primary_visible = CocoaRect {
            x: 0.0,
            y: 68.0,
            width: 1512.0,
            height: 876.0,
        };
        let (l, t, r, b) = cocoa_visible_frame_to_tao_work_area(primary_visible, 982.0, 2.0);
        assert_eq!((l, t, r, b), (0, 76, 3024, 1828));

        // Left-side Dock (70pt) + top Menu Bar (25pt) on 1440x900pt @ 2x:
        let left_dock_visible = CocoaRect {
            x: 70.0,
            y: 0.0,
            width: 1370.0,
            height: 875.0,
        };
        assert_eq!(
            cocoa_visible_frame_to_tao_work_area(left_dock_visible, 900.0, 2.0),
            (140, 50, 2880, 1800)
        );

        // Right-side Dock (70pt) + top Menu Bar (25pt) on 1440x900pt @ 2x:
        let right_dock_visible = CocoaRect {
            x: 0.0,
            y: 0.0,
            width: 1370.0,
            height: 875.0,
        };
        assert_eq!(
            cocoa_visible_frame_to_tao_work_area(right_dock_visible, 900.0, 2.0),
            (0, 50, 2740, 1800)
        );

        // Secondary external monitor (1920x1080 @ 1x) positioned to the left of primary (900pt tall),
        // top-aligned in top-left coords -> Cocoa origin y = 900 - 1080 = -180, Menu Bar = 25pt.
        let secondary_visible = CocoaRect {
            x: -1920.0,
            y: -180.0,
            width: 1920.0,
            height: 1055.0,
        };
        assert_eq!(
            cocoa_visible_frame_to_tao_work_area(secondary_visible, 900.0, 1.0),
            (-1920, 25, 0, 1080)
        );

        // Cursor position in Cocoa bottom-left points maps to tao top-left physical coordinates.
        assert_eq!(
            cocoa_point_to_tao_physical(CocoaPoint { x: 100.0, y: 900.0 }, 982.0, 2.0),
            (200, 164)
        );
    }

    #[test]
    fn approval_window_pos_adapts_to_macos_top_right_and_windows_bottom_right() {
        // macOS Retina work area (38pt menu bar -> top=76, 68pt dock -> bottom=1828), 360x184pt = 720x368px
        let mac_work = (0, 76, 3024, 1828);
        let (mx, my) = compute_approval_window_pos(mac_work, 720, 368, 2.0, true);
        assert_eq!(mx, 3024 - 720 - 32);
        assert_eq!(my, 76 + 32);
        assert!(my + 368 < 1828, "must remain well clear of bottom Dock");

        // macOS secondary negative monitor (-1920, 25, 0, 1080) @ 1x
        let mac_secondary = (-1920, 25, 0, 1080);
        let (sx, sy) = compute_approval_window_pos(mac_secondary, 360, 184, 1.0, true);
        assert_eq!(sx, -360 - 16);
        assert_eq!(sy, 25 + 16);

        // macOS tiny monitor smaller than window + margins clamps safely within work area
        let tiny_work = (100, 50, 500, 250);
        let (tx, ty) = compute_approval_window_pos(tiny_work, 720, 368, 2.0, true);
        assert_eq!(tx, 100 + 32);
        assert_eq!(ty, 50);

        // Windows/Linux bottom-right placement preserves 24*scale bottom-right margin above taskbar
        let win_work = (0, 0, 1920, 1040);
        let (wx, wy) = compute_approval_window_pos(win_work, 360, 184, 1.0, false);
        assert_eq!(wx, 1920 - 360 - 24);
        assert_eq!(wy, 1040 - 184 - 24);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_work_area_and_edit_menu_construction() {
        use objc2::rc::autoreleasepool;
        use objc2::{msg_send_id, ClassType};
        use objc2_app_kit::{NSEventModifierFlags, NSScreen};
        use objc2_foundation::NSArray;

        autoreleasepool(|_| {
            // 1. Live NSScreen work area query returns valid bounds when a screen is present.
            // SAFETY: `NSScreen.screens` returns an `NSArray<NSScreen>` (empty if headless).
            let screens: objc2::rc::Retained<NSArray<NSScreen>> =
                unsafe { msg_send_id![NSScreen::class(), screens] };
            if let Some(primary) = screens.first() {
                let work = macos_frame::query_work_area_for_point(0, 0)
                    .expect("work area must resolve when NSScreen is available");
                assert!(work.2 > work.0, "work right must exceed left: {work:?}");
                assert!(work.3 > work.1, "work bottom must exceed top: {work:?}");

                let scale = primary.backingScaleFactor().max(1.0);
                let frame = primary.frame();
                let screen_bounds = cocoa_visible_frame_to_tao_work_area(
                    CocoaRect {
                        x: frame.origin.x,
                        y: frame.origin.y,
                        width: frame.size.width,
                        height: frame.size.height,
                    },
                    frame.size.height,
                    scale,
                );
                assert!(work.0 >= screen_bounds.0);
                assert!(work.1 >= screen_bounds.1);
                assert!(work.2 <= screen_bounds.2);
                assert!(work.3 <= screen_bounds.3);
            }

            // 2. Main menu builder produces iwRemote, Edit, 视图, and Window submenus with
            // Preferences (`Cmd+,`), View shortcuts (`Cmd+1`/`2`/`3`), and editing actions.
            let menu = macos_frame::build_main_menu(None);
            // SAFETY: Inspecting items of the freshly constructed `NSMenu` tree on this thread.
            unsafe {
                let collect_items = |submenu: &objc2_app_kit::NSMenu| -> Vec<(String, String, NSEventModifierFlags)> {
                    let count = submenu.numberOfItems();
                    let mut items = Vec::new();
                    for i in 0..count {
                        let item = submenu.itemAtIndex(i).expect("menu item at index");
                        if item.isSeparatorItem() {
                            continue;
                        }
                        let act = item.action().expect("non-separator item must have action");
                        let key = item.keyEquivalent().to_string();
                        let mask = item.keyEquivalentModifierMask();
                        items.push((act.name().to_string(), key, mask));
                    }
                    items
                };

                assert_eq!(menu.numberOfItems(), 4, "expected App, Edit, 视图, Window submenus");

                let app_item = menu.itemAtIndex(0).expect("App menu item must exist");
                let app_submenu = app_item.submenu().expect("App item must have submenu");
                assert_eq!(app_submenu.title().to_string(), "iwRemote");

                let edit_item = menu.itemAtIndex(1).expect("Edit menu item must exist");
                let edit_submenu = edit_item.submenu().expect("Edit item must have submenu");
                assert_eq!(edit_submenu.title().to_string(), "Edit");

                let view_item = menu.itemAtIndex(2).expect("View menu item must exist");
                let view_submenu = view_item.submenu().expect("View item must have submenu");
                assert_eq!(view_submenu.title().to_string(), "视图");

                let win_item = menu.itemAtIndex(3).expect("Window menu item must exist");
                let win_submenu = win_item.submenu().expect("Window item must have submenu");
                assert_eq!(win_submenu.title().to_string(), "Window");

                let cmd = NSEventModifierFlags::NSEventModifierFlagCommand;
                let cmd_opt = cmd | NSEventModifierFlags::NSEventModifierFlagOption;
                let cmd_shift = cmd | NSEventModifierFlags::NSEventModifierFlagShift;
                let none = NSEventModifierFlags::empty();

                assert_eq!(
                    collect_items(&app_submenu),
                    vec![
                        ("openSettings:".to_string(), ",".to_string(), cmd),
                        ("hide:".to_string(), "h".to_string(), cmd),
                        ("hideOtherApplications:".to_string(), "h".to_string(), cmd_opt),
                        ("unhideAllApplications:".to_string(), String::new(), none),
                        ("terminate:".to_string(), "q".to_string(), cmd),
                    ]
                );
                assert_eq!(
                    collect_items(&edit_submenu),
                    vec![
                        ("undo:".to_string(), "z".to_string(), cmd),
                        ("redo:".to_string(), "z".to_string(), cmd_shift),
                        ("cut:".to_string(), "x".to_string(), cmd),
                        ("copy:".to_string(), "c".to_string(), cmd),
                        ("paste:".to_string(), "v".to_string(), cmd),
                        ("selectAll:".to_string(), "a".to_string(), cmd),
                    ]
                );
                assert_eq!(
                    collect_items(&view_submenu),
                    vec![
                        ("navHome:".to_string(), "1".to_string(), cmd),
                        ("navDevices:".to_string(), "2".to_string(), cmd),
                        ("openSettings:".to_string(), "3".to_string(), cmd),
                    ]
                );
                assert_eq!(
                    collect_items(&win_submenu),
                    vec![
                        ("performMiniaturize:".to_string(), "m".to_string(), cmd),
                        ("hideToTray:".to_string(), String::new(), none),
                        ("performClose:".to_string(), "w".to_string(), cmd),
                    ]
                );
            }
        });
    }

    #[test]
    fn init_script_injects_mac_transparent_css_only_when_requested_without_data_attr() {
        let opaque_script = format_init_script("{}", false);
        assert!(!opaque_script.contains("iwr-mac-transparent"));
        assert!(!opaque_script.contains("data-transparent"));

        let trans_script = format_init_script("{}", true);
        assert!(trans_script.contains("iwr-mac-transparent"));
        assert!(trans_script.contains("background: transparent !important; background-image: none !important;"));
        assert!(!trans_script.contains("data-transparent"));
    }

    #[test]
    fn retina_primary_height_points_prefers_nsscreen_and_cocoa_popover_placement_handles_menubar() {
        // Retina 2x: NSScreen primary height is 982pt while CGDisplay::pixels_high() is 1964px.
        // Must NEVER use 1964px as points!
        assert_eq!(resolve_primary_height_points(Some(982.0), 1964.0), 982.0);
        assert_eq!(resolve_primary_height_points(None, 982.0), 982.0);

        // Normal 1512x982pt Retina MacBook Pro:
        // Dock bottom = 68pt, menu bar top = 38pt -> visible_frame = (0, 68, 1512, 876)
        // Status item button at x=1320, y=944, w=26, h=38 -> btn_mid_x=1333, btn_bottom_y=944
        let (x, top_y) = compute_macos_popover_top_left_cocoa(
            (1320.0, 944.0, 26.0, 38.0),
            (0.0, 68.0, 1512.0, 876.0),
            (0.0, 0.0, 1512.0, 982.0),
            396.0,
            508.0,
        );
        // 1333 - 198 = 1135, clamped to 1512 - 396 - 8 = 1108
        assert_eq!(x, 1108.0);
        // 6pt below btn_bottom_y (944 - 6 = 938)
        assert_eq!(top_y, 938.0);

        // Centered button on wide display
        let (cx, ctop_y) = compute_macos_popover_top_left_cocoa(
            (900.0, 957.0, 26.0, 25.0),
            (0.0, 0.0, 1512.0, 957.0),
            (0.0, 0.0, 1512.0, 982.0),
            396.0,
            508.0,
        );
        assert_eq!(cx, 913.0 - 198.0);
        assert_eq!(ctop_y, 951.0);

        // Auto-hidden menu bar drops down over visible_frame (visible_frame top = 982, btn_bottom_y = 957):
        // popover MUST still sit 6pt below btn_bottom_y (951), NOT at 982 - 6 = 976!
        let (_ax, atop_y) = compute_macos_popover_top_left_cocoa(
            (1100.0, 957.0, 26.0, 25.0),
            (0.0, 0.0, 1512.0, 982.0),
            (0.0, 0.0, 1512.0, 982.0),
            396.0,
            508.0,
        );
        assert_eq!(atop_y, 951.0);
    }

    #[test]
    fn macos_tray_popover_dismiss_state_machine_prevents_auto_hide_and_races() {
        // 1. Before tray_had_foreground becomes true, !app_is_active MUST NOT dismiss (even after grace)
        assert!(!should_dismiss_macos_tray_popover(
            false, false, false, false, false, false, false, false, true,
        ));
        assert!(!should_dismiss_macos_tray_popover(
            false, false, false, false, true, false, false, false, true,
        ));

        // 2. Initial mouse press still held down on status item MUST NOT count as outside click
        assert!(!should_dismiss_macos_tray_popover(
            false, false, false, false, false, true, false, false, true,
        ));

        // 3. Explicit outside mouse click AFTER release dismisses IMMEDIATELY even within <150ms grace
        //    and even if tray_had_foreground was never true
        assert!(should_dismiss_macos_tray_popover(
            false, false, false, false, true, true, false, false, false,
        ));
        assert!(should_dismiss_macos_tray_popover(
            true, true, false, false, true, true, false, false, false,
        ));

        // 4. Clicking INSIDE popover or INSIDE status item with mouse down does NOT trigger outside-click dismiss
        assert!(!should_dismiss_macos_tray_popover(
            true, true, true, false, true, true, true, false, true,
        ));
        assert!(!should_dismiss_macos_tray_popover(
            true, true, false, false, true, true, false, true, true,
        ));

        // 5. Within <150ms grace (focus_loss_grace_elapsed == false), transient focus loss MUST NOT dismiss
        assert!(!should_dismiss_macos_tray_popover(
            true, false, false, false, true, false, false, false, false,
        ));
        assert!(!should_dismiss_macos_tray_popover(
            true, true, false, true, true, false, false, false, false,
        ));

        // 6. After tray_had_foreground == true AND focus_loss_grace_elapsed == true:
        //    - non-activating panel IS key over another app (!app_is_active && popover_is_key): MUST NOT dismiss
        assert!(!should_dismiss_macos_tray_popover(
            true, false, true, false, true, false, false, false, true,
        ));
        //    - once popover_is_key drops to false with !app_is_active (switched away / clicked outside), MUST dismiss
        assert!(should_dismiss_macos_tray_popover(
            true, false, false, false, true, false, false, false, true,
        ));
        //    - clicking MainWindow / ViewerWindow (other_managed_window_is_key) dismisses
        assert!(should_dismiss_macos_tray_popover(
            true, true, false, true, true, false, false, false, true,
        ));
        //    - IME candidate / <select> / context menu (app_is_active && !other_managed_window_is_key) MUST NOT dismiss
        assert!(!should_dismiss_macos_tray_popover(
            true, true, false, false, true, false, false, false, true,
        ));

        // 7. Unfocus handler rules:
        //    - within <150ms grace MUST NOT dismiss even after tray_had_foreground
        assert!(!should_dismiss_on_macos_unfocus(true, false, false, false, false));
        assert!(!should_dismiss_on_macos_unfocus(true, true, true, false, false));
        //    - status-item cursor hover on unfocus MUST NOT dismiss (prevents ToggleTrayPopover race)
        assert!(!should_dismiss_on_macos_unfocus(true, false, false, true, true));
        assert!(!should_dismiss_on_macos_unfocus(true, true, true, true, true));
        //    - app still active and no other managed window is key (IME/select) MUST NOT dismiss
        assert!(!should_dismiss_on_macos_unfocus(true, true, false, false, true));
        //    - never had foreground MUST NOT dismiss on unfocus
        assert!(!should_dismiss_on_macos_unfocus(false, false, false, false, true));
        //    - had foreground & grace elapsed & switched apps or clicked MainWindow MUST dismiss
        assert!(should_dismiss_on_macos_unfocus(true, false, false, false, true));
        assert!(should_dismiss_on_macos_unfocus(true, true, true, false, true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_floating_window_levels_and_collection_behaviors_match_magpie_spec() {
        use objc2_app_kit::{
            NSModalPanelWindowLevel, NSPopUpMenuWindowLevel, NSStatusWindowLevel,
            NSWindowCollectionBehavior,
        };

        assert_eq!(
            macos_frame::macos_floating_window_config(&WindowKind::TrayPopover),
            (
                NSPopUpMenuWindowLevel,
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Transient
                    | NSWindowCollectionBehavior::IgnoresCycle,
            )
        );
        assert_eq!(
            macos_frame::macos_floating_window_config(&WindowKind::TrayPopover),
            (
                NSPopUpMenuWindowLevel,
                crate::macos_tray_panel::tray_panel_collection_behavior(),
            )
        );
        assert_eq!(
            macos_frame::macos_floating_window_config(&WindowKind::Approval {
                session_id: "s1".to_string(),
            }),
            (
                NSModalPanelWindowLevel,
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary,
            )
        );
        assert_eq!(
            macos_frame::macos_floating_window_config(&WindowKind::ControlBar),
            (
                NSStatusWindowLevel,
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary,
            )
        );
    }

    #[test]
    fn control_bar_geometry_uses_constant_height_padded_canvas_on_macos_and_clamps_center() {
        #[cfg(target_os = "macos")]
        {
            assert_eq!(control_bar_logical_size(true), LogicalSize::new(584.0, 54.0));
            assert_eq!(control_bar_logical_size(false), LogicalSize::new(248.0, 54.0));
        }
        #[cfg(not(target_os = "macos"))]
        {
            assert_eq!(control_bar_logical_size(true), LogicalSize::new(540.0, 38.0));
            assert_eq!(control_bar_logical_size(false), LogicalSize::new(184.0, 32.0));
        }

        // Centered expansion/collapse preserves center_x on 1512pt screen
        assert_eq!(
            compute_macos_control_bar_x_cocoa(756.0, 248.0, 0.0, 1512.0),
            632.0
        );
        assert_eq!(
            compute_macos_control_bar_x_cocoa(756.0, 584.0, 0.0, 1512.0),
            464.0
        );
        // Near right edge: expanding from 248pt to 584pt clamps to 1512 - 584 - 8 = 920
        assert_eq!(
            compute_macos_control_bar_x_cocoa(1380.0, 584.0, 0.0, 1512.0),
            920.0
        );
        // Near left edge: clamps to vis_x + 8
        assert_eq!(
            compute_macos_control_bar_x_cocoa(100.0, 584.0, 0.0, 1512.0),
            8.0
        );
    }

    #[test]
    fn webview_navigation_allowlist_permits_app_origins_and_blocks_external_or_lookalike() {
        for allowed in [
            "about:blank",
            "iwr://localhost",
            "iwr://localhost/",
            "iwr://localhost/#/viewer",
            "http://iwr.localhost/#/settings",
            "https://iwr.localhost/?session=1",
        ] {
            assert!(
                is_allowed_webview_navigation(allowed),
                "expected allowed navigation URI: {allowed}"
            );
        }

        for rejected in [
            "https://evil.example",
            "http://evil.example/iwr://localhost",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<script>alert(1)</script>",
            "http://iwr.localhost.evil.com/",
            "https://iwr.localhost.evil.com/#/viewer",
            "iwr://localhost.evil.com/",
            "http://iwr.localhost:8080/",
            "http://iwr.localhost@evil.com/",
        ] {
            assert!(
                !is_allowed_webview_navigation(rejected),
                "expected rejected navigation URI: {rejected}"
            );
        }

        // Loopback origin mode (macOS SecureContext) locks navigation & IPC strictly to active port
        let active = Some("http://127.0.0.1:21129");
        assert_eq!(
            iwr_app_url_for_origin(active, "/viewer/abc"),
            "http://127.0.0.1:21129/#/viewer/abc"
        );
        for allowed in [
            "about:blank",
            "http://127.0.0.1:21129",
            "http://127.0.0.1:21129/",
            "http://127.0.0.1:21129/#/viewer/abc",
            "http://127.0.0.1:21129/?k=1",
        ] {
            assert!(
                is_allowed_webview_navigation_for_origin(allowed, active),
                "expected allowed loopback nav: {allowed}"
            );
        }
        assert!(!is_allowed_ipc_origin("about:blank", active));
        assert!(is_allowed_ipc_origin("http://127.0.0.1:21129/#/viewer/abc", active));
        for blocked in [
            "http://127.0.0.1:21130/",
            "http://127.0.0.1:211290/",
            "http://127.0.0.1:21129@evil.example/",
            "http://127.0.0.1:21129.evil.example/",
            "http://localhost:21129/",
            "iwr://localhost/",
            "https://evil.example/",
        ] {
            assert!(
                !is_allowed_webview_navigation_for_origin(blocked, active),
                "expected blocked loopback nav: {blocked}"
            );
            assert!(
                !is_allowed_ipc_origin(blocked, active),
                "expected blocked loopback IPC: {blocked}"
            );
        }
    }

    #[test]
    fn macos_offscreen_window_detection_rescues_unplugged_monitor_rects() {
        let monitors = [(0, 0, 1512, 982)];
        // Completely on unplugged secondary display to the right (x=2000..2740)
        assert!(!is_rect_visible_on_any_monitor((2000, 100, 2740, 570), &monitors));
        // Barely grazing edge (<80px overlap) -> treated as off-screen
        assert!(!is_rect_visible_on_any_monitor((1480, 100, 2220, 570), &monitors));
        // Healthy overlap (>=80x60) -> visible
        assert!(is_rect_visible_on_any_monitor((100, 100, 840, 570), &monitors));
    }

    #[test]
    fn close_behavior_ask_forces_close_on_eval_failure_or_double_click_within_2500ms() {
        let t0 = Instant::now();
        // First click with healthy JS does not force close
        assert!(!should_force_close_on_ask(None, t0, true));
        // Eval error immediately forces close
        assert!(should_force_close_on_ask(None, t0, false));
        // Second click within 2500ms forces close even if eval returns Ok
        assert!(should_force_close_on_ask(
            Some(t0),
            t0 + Duration::from_millis(1200),
            true
        ));
        // Second click after 2500ms restarts normal Ask prompt
        assert!(!should_force_close_on_ask(
            Some(t0),
            t0 + Duration::from_millis(3000),
            true
        ));
    }
}
