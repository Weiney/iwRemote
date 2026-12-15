pub const TRAY_TOOLTIP: &str = "iwRemote — 点击打开快捷远控面板";

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
use tao::event_loop::EventLoopProxy;

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
use crate::ipc::DesktopUiCmd;

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq <= f32::EPSILON {
        0.0
    } else {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    };
    let dx = px - (ax + t * vx);
    let dy = py - (ay + t * vy);
    (dx * dx + dy * dy).sqrt()
}

fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (half_w - r);
    let qy = (py - cy).abs() - (half_h - r);
    let out_x = qx.max(0.0);
    let out_y = qy.max(0.0);
    (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
}

fn circle_sdf(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    let dx = px - cx;
    let dy = py - cy;
    (dx * dx + dy * dy).sqrt() - r
}

fn blend_rgba(dst: &mut [f32; 4], sr: f32, sg: f32, sb: f32, sa: f32) {
    let sa = sa.clamp(0.0, 1.0);
    if sa <= 0.0001 {
        return;
    }
    let out_a = sa + dst[3] * (1.0 - sa);
    if out_a <= 0.0001 {
        return;
    }
    dst[0] = (sr * sa + dst[0] * dst[3] * (1.0 - sa)) / out_a;
    dst[1] = (sg * sa + dst[1] * dst[3] * (1.0 - sa)) / out_a;
    dst[2] = (sb * sa + dst[2] * dst[3] * (1.0 - sa)) / out_a;
    dst[3] = out_a;
}

/// Renders the 32×32 Blinky Pebble tray sprite (obsidian pebble body, subtle light rim,
/// crisp white pill eyes, and emerald antenna orb) as straight RGBA bytes.
pub fn create_pebble_rgba_32() -> Vec<u8> {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let mut acc = [0.0f32; 4];

            // Subtle light halo behind stem + pebble so dark sprite stays sharp on dark taskbars
            let stem_d = dist_to_segment(px, py, 16.0, 7.2, 16.0, 11.4) - 1.15;
            let body_d = rounded_box_sdf(px, py, 16.0, 19.5, 12.5, 9.0, 7.8);
            let outer_rim_d = body_d.min(stem_d) - 0.9;
            let outer_rim_a = (0.5 - outer_rim_d).clamp(0.0, 1.0) * 0.32;
            blend_rgba(&mut acc, 250.0, 250.0, 249.0, outer_rim_a);

            // Antenna stem (#18181B)
            let stem_a = (0.5 - stem_d).clamp(0.0, 1.0);
            blend_rgba(&mut acc, 24.0, 24.0, 27.0, stem_a);

            // Obsidian pebble body (#18181B) with delicate inner highlight rim
            let body_a = (0.5 - body_d).clamp(0.0, 1.0);
            if body_a > 0.001 {
                let inner_rim = if body_d > -1.25 && body_d < 0.0 {
                    0.26 * ((1.25 + body_d) / 1.25).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let br = 24.0 + (250.0 - 24.0) * inner_rim;
                let bg = 24.0 + (250.0 - 24.0) * inner_rim;
                let bb = 27.0 + (249.0 - 27.0) * inner_rim;
                blend_rgba(&mut acc, br, bg, bb, body_a);
            }

            // Two crisp paper-white pill eyes (#FAFAF9)
            let left_eye_d = rounded_box_sdf(px, py, 11.8, 19.5, 1.85, 3.5, 1.85);
            let right_eye_d = rounded_box_sdf(px, py, 20.2, 19.5, 1.85, 3.5, 1.85);
            let eye_a = (0.5 - left_eye_d.min(right_eye_d)).clamp(0.0, 1.0);
            blend_rgba(&mut acc, 250.0, 250.0, 249.0, eye_a);

            // Mint emerald antenna orb (#10B981)
            let orb_d = circle_sdf(px, py, 16.0, 5.0, 3.0);
            let orb_a = (0.5 - orb_d).clamp(0.0, 1.0);
            blend_rgba(&mut acc, 16.0, 185.0, 129.0, orb_a);

            let idx = (y * SIZE + x) * 4;
            rgba[idx] = acc[0].round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (acc[3] * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    rgba
}

/// Renders the full Blinky Pebble squircle app icon at any square `size` (e.g. 64×64) as straight RGBA.
pub fn create_blinky_app_rgba(size: usize) -> Vec<u8> {
    let size = size.max(16);
    let mut rgba = vec![0u8; size * size * 4];
    let s = size as f32;
    let inv = 1.0 / s;

    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 + 0.5) * inv;
            let ny = (y as f32 + 0.5) * inv;
            let mut acc = [0.0f32; 4];

            // Warm ceramic rounded squircle (#FAFAF9) with subtle dark border
            let sq_d = rounded_box_sdf(nx, ny, 0.5, 0.5, 0.46, 0.46, 0.22) * s;
            let sq_a = (0.5 - sq_d).clamp(0.0, 1.0);
            if sq_a > 0.001 {
                let border = if sq_d > -1.3 && sq_d < 0.0 {
                    0.12 * ((1.3 + sq_d) / 1.3).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let r = 250.0 * (1.0 - border) + 24.0 * border;
                let g = 250.0 * (1.0 - border) + 24.0 * border;
                let b = 249.0 * (1.0 - border) + 27.0 * border;
                blend_rgba(&mut acc, r, g, b, sq_a);
            }

            // Antenna stem (#18181B)
            let stem_d = (dist_to_segment(nx, ny, 0.50, 0.22, 0.50, 0.39) - 0.024) * s;
            blend_rgba(&mut acc, 24.0, 24.0, 27.0, (0.5 - stem_d).clamp(0.0, 1.0));

            // Matte obsidian pebble sprite body (#18181B)
            let body_d = rounded_box_sdf(nx, ny, 0.50, 0.60, 0.31, 0.22, 0.19) * s;
            blend_rgba(&mut acc, 24.0, 24.0, 27.0, (0.5 - body_d).clamp(0.0, 1.0));

            // Crisp paper-white pill eyes (#FAFAF9)
            let left_eye = rounded_box_sdf(nx, ny, 0.39, 0.59, 0.046, 0.095, 0.046) * s;
            let right_eye = rounded_box_sdf(nx, ny, 0.61, 0.59, 0.046, 0.095, 0.046) * s;
            blend_rgba(
                &mut acc,
                250.0,
                250.0,
                249.0,
                (0.5 - left_eye.min(right_eye)).clamp(0.0, 1.0),
            );

            // Mint emerald antenna orb (#10B981)
            let orb_d = circle_sdf(nx, ny, 0.50, 0.19, 0.068) * s;
            blend_rgba(&mut acc, 16.0, 185.0, 129.0, (0.5 - orb_d).clamp(0.0, 1.0));

            let idx = (y * size + x) * 4;
            rgba[idx] = acc[0].round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (acc[3] * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    rgba
}

#[cfg(target_os = "windows")]
mod win32_tray {
    use core::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Once};

    use tao::event_loop::EventLoopProxy;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
        NIM_DELETE, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, CopyIcon, CreateIconIndirect, CreateWindowExW,
        DefWindowProcW, DestroyIcon, DestroyWindow, GetCursorPos, GetWindowLongPtrW, KillTimer,
        LoadIconW, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
        SetWindowLongPtrW, GWLP_USERDATA, HICON, ICONINFO, IDI_APPLICATION, MSGFLT_ALLOW, WM_APP,
        WM_COPYDATA, WM_LBUTTONUP, WM_NCDESTROY, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };

    use crate::ipc::DesktopUiCmd;
    use crate::single_instance::{
        SingleInstancePayload, SINGLE_INSTANCE_COPYDATA_MAGIC, TRAY_WINDOW_CLASS,
    };

    pub const TRAY_CALLBACK_MSG: u32 = WM_APP + 42;
    pub const TRAY_ICON_ID: u32 = 1;
    pub use super::TRAY_TOOLTIP;

    const MAX_COPYDATA_BYTES: u32 = 64 * 1024;
    const TRAY_RETRY_TIMER_ID: usize = 1;
    const TRAY_RETRY_INTERVAL_MS: u32 = 2000;

    struct TrayWndState {
        proxy: EventLoopProxy<DesktopUiCmd>,
        hicon: HICON,
        taskbar_created_msg: u32,
        instance_tag: String,
        icon_registered: Arc<AtomicBool>,
    }

    fn render_pebble_pixels() -> ([u32; 32 * 32], [u8; 32 * 4]) {
        const SIZE: usize = 32;
        let rgba = super::create_pebble_rgba_32();
        let mut bgra = [0u32; SIZE * SIZE];
        let mut mask = [0u8; SIZE * 4];

        for y in 0..SIZE {
            for x in 0..SIZE {
                let idx = (y * SIZE + x) * 4;
                let r = rgba[idx] as f32;
                let g = rgba[idx + 1] as f32;
                let b = rgba[idx + 2] as f32;
                let a = rgba[idx + 3] as u32;

                if a == 0 {
                    // Transparent pixel: set AND mask bit to 1
                    mask[y * 4 + (x / 8)] |= 1u8 << (7 - (x % 8));
                    continue;
                }

                let af = a as f32 / 255.0;
                // Premultiplied BGRA for crisp alpha-blended Win32 tray rendering
                let pr = (r * af).round().clamp(0.0, 255.0) as u32;
                let pg = (g * af).round().clamp(0.0, 255.0) as u32;
                let pb = (b * af).round().clamp(0.0, 255.0) as u32;

                bgra[y * SIZE + x] = (a << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }

        (bgra, mask)
    }

    fn fallback_application_hicon() -> HICON {
        unsafe {
            let shared = LoadIconW(null_mut(), IDI_APPLICATION);
            if shared.is_null() {
                return null_mut();
            }
            CopyIcon(shared)
        }
    }

    /// Creates a crisp 32×32 ARGB rounded `#18181B` pebble icon with a white `↗` arrow.
    /// Falls back gracefully to `IDI_APPLICATION` if GDI allocation fails.
    pub fn create_pebble_hicon() -> HICON {
        let (pixels, mask_bits) = render_pebble_pixels();

        unsafe {
            let mut bmi: BITMAPINFO = core::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 32,
                biHeight: -32, // top-down 32-bit DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };

            let hdc = GetDC(null_mut());
            let mut bits_ptr: *mut c_void = null_mut();
            let hbm_color = CreateDIBSection(
                hdc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                null_mut(),
                0,
            );
            if !hdc.is_null() {
                ReleaseDC(null_mut(), hdc);
            }

            if hbm_color.is_null() || bits_ptr.is_null() {
                if !hbm_color.is_null() {
                    DeleteObject(hbm_color);
                }
                return fallback_application_hicon();
            }

            core::ptr::copy_nonoverlapping(
                pixels.as_ptr(),
                bits_ptr.cast::<u32>(),
                pixels.len(),
            );

            let hbm_mask = CreateBitmap(32, 32, 1, 1, mask_bits.as_ptr().cast::<c_void>());
            if hbm_mask.is_null() {
                DeleteObject(hbm_color);
                return fallback_application_hicon();
            }

            let icon_info = ICONINFO {
                fIcon: 1,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: hbm_mask,
                hbmColor: hbm_color,
            };
            let hicon = CreateIconIndirect(&icon_info);
            DeleteObject(hbm_color);
            DeleteObject(hbm_mask);

            if hicon.is_null() {
                fallback_application_hicon()
            } else {
                hicon
            }
        }
    }

    pub fn build_notify_icon_data(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { core::mem::zeroed() };
        nid.cbSize = core::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = TRAY_CALLBACK_MSG;
        nid.hIcon = hicon;

        let max_chars = nid.szTip.len().saturating_sub(1);
        for (dst, ch) in nid.szTip.iter_mut().zip(TRAY_TOOLTIP.encode_utf16().take(max_chars)) {
            *dst = ch;
        }
        nid
    }

    fn query_tray_anchor(hwnd: HWND) -> (i32, i32) {
        unsafe {
            let mut ident: NOTIFYICONIDENTIFIER = core::mem::zeroed();
            ident.cbSize = core::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32;
            ident.hWnd = hwnd;
            ident.uID = TRAY_ICON_ID;

            let mut rect: RECT = core::mem::zeroed();
            let hr = Shell_NotifyIconGetRect(&ident, &mut rect);
            if hr == 0 && rect.right > rect.left && rect.bottom > rect.top {
                let cx = rect.left + (rect.right - rect.left) / 2;
                let cy = rect.top + (rect.bottom - rect.top) / 2;
                return (cx, cy);
            }

            let mut pt: POINT = core::mem::zeroed();
            if GetCursorPos(&mut pt) != 0 {
                return (pt.x, pt.y);
            }
            (0, 0)
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayWndState;

            if umsg == TRAY_CALLBACK_MSG {
                let mouse_msg = (lparam & 0xFFFF) as u32;
                if mouse_msg == WM_LBUTTONUP || mouse_msg == WM_RBUTTONUP {
                    // Acquire Win32 foreground rights synchronously inside the tray message handler
                    // before handing off to the tao event loop to display the TrayPopover.
                    let _ = SetForegroundWindow(hwnd);
                    if !state_ptr.is_null() {
                        let state = &*state_ptr;
                        let (anchor_x, anchor_y) = query_tray_anchor(hwnd);
                        let _ = state.proxy.send_event(DesktopUiCmd::ToggleTrayPopover {
                            anchor_x,
                            anchor_y,
                        });
                    }
                    return 0;
                }
            } else if umsg == WM_COPYDATA {
                if !state_ptr.is_null() && lparam != 0 {
                    let state = &*state_ptr;
                    let cds = &*(lparam as *const COPYDATASTRUCT);
                    if cds.dwData == SINGLE_INSTANCE_COPYDATA_MAGIC
                        && !cds.lpData.is_null()
                        && cds.cbData > 0
                        && cds.cbData <= MAX_COPYDATA_BYTES
                    {
                        let raw = core::slice::from_raw_parts(
                            cds.lpData.cast::<u8>(),
                            cds.cbData as usize,
                        );
                        if let Ok(payload) = serde_json::from_slice::<SingleInstancePayload>(raw) {
                            if payload.tag == state.instance_tag {
                                let _ = SetForegroundWindow(hwnd);
                                let _ = state.proxy.send_event(
                                    DesktopUiCmd::ActivateExistingInstance {
                                        raw_link: payload.link,
                                    },
                                );
                                return 1;
                            }
                        }
                    }
                }
                return 0;
            } else if umsg == WM_TIMER && wparam == TRAY_RETRY_TIMER_ID {
                if !state_ptr.is_null() {
                    let state = &*state_ptr;
                    if state.icon_registered.load(Ordering::Acquire) {
                        let _ = KillTimer(hwnd, TRAY_RETRY_TIMER_ID);
                    } else {
                        let nid = build_notify_icon_data(hwnd, state.hicon);
                        if Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
                            state.icon_registered.store(true, Ordering::Release);
                            let _ = KillTimer(hwnd, TRAY_RETRY_TIMER_ID);
                        }
                    }
                }
                return 0;
            } else if umsg == WM_NCDESTROY {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut TrayWndState;
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr));
                }
            } else if !state_ptr.is_null() {
                let state = &*state_ptr;
                if state.taskbar_created_msg != 0 && umsg == state.taskbar_created_msg {
                    let nid = build_notify_icon_data(hwnd, state.hicon);
                    if Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
                        state.icon_registered.store(true, Ordering::Release);
                        let _ = KillTimer(hwnd, TRAY_RETRY_TIMER_ID);
                    } else {
                        state.icon_registered.store(false, Ordering::Release);
                        let _ = SetTimer(hwnd, TRAY_RETRY_TIMER_ID, TRAY_RETRY_INTERVAL_MS, None);
                    }
                    return 0;
                }
            }

            DefWindowProcW(hwnd, umsg, wparam, lparam)
        }));
        match res {
            Ok(v) => v,
            Err(_) => {
                eprintln!("[iwr-desktop] panic caught in win32 tray_wnd_proc");
                DefWindowProcW(hwnd, umsg, wparam, lparam)
            }
        }
    }

    fn ensure_tray_window_class(hinstance: *mut c_void) -> Vec<u16> {
        static REGISTER_ONCE: Once = Once::new();
        let class_wide: Vec<u16> = TRAY_WINDOW_CLASS.encode_utf16().collect();
        REGISTER_ONCE.call_once(|| {
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_wide.as_ptr(),
            };
            unsafe {
                let _ = RegisterClassW(&wc);
            }
        });
        class_wide
    }

    pub struct SystemTray {
        hwnd: HWND,
        hicon: HICON,
        icon_registered: Arc<AtomicBool>,
    }

    impl SystemTray {
        pub fn new(proxy: EventLoopProxy<DesktopUiCmd>, instance_tag: String) -> Option<Self> {
            unsafe {
                let hinstance = GetModuleHandleW(null());
                let class_wide = ensure_tray_window_class(hinstance);
                let title_wide: Vec<u16> = "iwRemoteTray\0".encode_utf16().collect();
                let taskbar_msg_wide: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
                let taskbar_created_msg = RegisterWindowMessageW(taskbar_msg_wide.as_ptr());

                let hicon = create_pebble_hicon();
                if hicon.is_null() {
                    return None;
                }

                // Invisible top-level popup (NOT HWND_MESSAGE): can receive TaskbarCreated
                // broadcasts and hold Win32 foreground permission on tray icon clicks.
                // Never call ShowWindow on this HWND.
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    class_wide.as_ptr(),
                    title_wide.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    null_mut(),
                    null_mut(),
                    hinstance,
                    null(),
                );
                if hwnd.is_null() {
                    let _ = DestroyIcon(hicon);
                    return None;
                }
                let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, null_mut());

                let icon_registered = Arc::new(AtomicBool::new(false));
                let state_raw = Box::into_raw(Box::new(TrayWndState {
                    proxy,
                    hicon,
                    taskbar_created_msg,
                    instance_tag,
                    icon_registered: icon_registered.clone(),
                }));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_raw as isize);

                let nid = build_notify_icon_data(hwnd, hicon);
                let added = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
                if added {
                    icon_registered.store(true, Ordering::Release);
                } else {
                    // Keep the hidden message window alive even if Explorer's shell tray isn't ready
                    // yet during early --autostart login so single-instance WM_COPYDATA works and
                    // periodic retries + TaskbarCreated can register the icon once the shell boots.
                    let _ = SetTimer(hwnd, TRAY_RETRY_TIMER_ID, TRAY_RETRY_INTERVAL_MS, None);
                }

                Some(Self {
                    hwnd,
                    hicon,
                    icon_registered,
                })
            }
        }

        pub fn is_active(&self) -> bool {
            self.icon_registered.load(Ordering::Acquire)
        }
    }

    impl Drop for SystemTray {
        fn drop(&mut self) {
            unsafe {
                if !self.hwnd.is_null() {
                    let _ = KillTimer(self.hwnd, TRAY_RETRY_TIMER_ID);
                    if self.icon_registered.swap(false, Ordering::AcqRel) {
                        let mut nid: NOTIFYICONDATAW = core::mem::zeroed();
                        nid.cbSize = core::mem::size_of::<NOTIFYICONDATAW>() as u32;
                        nid.hWnd = self.hwnd;
                        nid.uID = TRAY_ICON_ID;
                        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                    }
                    let _ = DestroyWindow(self.hwnd);
                    self.hwnd = null_mut();
                }
                if !self.hicon.is_null() {
                    let _ = DestroyIcon(self.hicon);
                    self.hicon = null_mut();
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn pebble_hicon_creates_and_destroys_cleanly_and_nid_is_valid() {
            let hicon = create_pebble_hicon();
            assert!(!hicon.is_null(), "32x32 pebble HICON must be non-null");

            let fake_hwnd = 0x1234usize as HWND;
            let nid = build_notify_icon_data(fake_hwnd, hicon);
            assert_eq!(
                nid.cbSize,
                core::mem::size_of::<NOTIFYICONDATAW>() as u32,
                "NOTIFYICONDATAW.cbSize must equal struct size"
            );
            assert_eq!(nid.hWnd, fake_hwnd);
            assert_eq!(nid.uID, TRAY_ICON_ID);
            assert_eq!(nid.uFlags, NIF_MESSAGE | NIF_ICON | NIF_TIP);
            assert_eq!(nid.uCallbackMessage, WM_APP + 42);
            assert_eq!(nid.hIcon, hicon);

            let tip_len = nid
                .szTip
                .iter()
                .position(|&c| c == 0)
                .expect("szTip must be NUL-terminated");
            let tip_str = String::from_utf16(&nid.szTip[..tip_len]).expect("valid UTF-16 szTip");
            assert_eq!(tip_str, TRAY_TOOLTIP);

            let destroyed = unsafe { DestroyIcon(hicon) };
            assert_ne!(destroyed, 0, "DestroyIcon must succeed on pebble HICON");
        }
    }
}

#[cfg(target_os = "windows")]
pub use win32_tray::{
    build_notify_icon_data, create_pebble_hicon, SystemTray, TRAY_CALLBACK_MSG,
};

#[cfg(target_os = "macos")]
mod macos_tray {
    use std::cell::RefCell;

    use core_graphics::display::CGDisplay;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::AnyObject;
    use objc2::{declare_class, msg_send, msg_send_id, mutability, sel, ClassType, DeclaredClass};
    use objc2_app_kit::{
        NSApplication, NSBitmapFormat, NSBitmapImageRep, NSCalibratedRGBColorSpace, NSEvent,
        NSEventMask, NSEventModifierFlags, NSEventType, NSImage, NSMenu, NSMenuItem, NSScreen,
        NSStatusBar, NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength,
    };
    use objc2_foundation::{
        MainThreadMarker, NSArray, NSInteger, NSObject, NSObjectProtocol, NSSize, NSString,
    };
    use tao::event_loop::EventLoopProxy;

    use crate::ipc::DesktopUiCmd;

    thread_local! {
        static STATUS_ITEM_REF: RefCell<Option<Retained<NSStatusItem>>> =
            const { RefCell::new(None) };
        static LAST_CLICKED_STATUS_RECT: RefCell<Option<(f64, f64, f64, f64)>> =
            const { RefCell::new(None) };
    }

    pub fn is_point_in_cocoa_rect(
        px: f64,
        py: f64,
        rx: f64,
        ry: f64,
        rw: f64,
        rh: f64,
    ) -> bool {
        rw > 0.0 && rh > 0.0 && px >= rx && px < rx + rw && py >= ry && py < ry + rh
    }

    pub fn query_status_item_screen_rect_cocoa() -> Option<(f64, f64, f64, f64)> {
        let mtm = MainThreadMarker::new()?;
        STATUS_ITEM_REF.with(|cell| {
            let borrow = cell.try_borrow().ok()?;
            let status_item = borrow.as_ref()?;
            // SAFETY: `status_item.button(mtm)` is called on the main thread.
            let button = unsafe { status_item.button(mtm) }?;
            let btn_win = button.window()?;
            let rect = btn_win.convertRectToScreen(button.bounds());
            Some((
                rect.origin.x,
                rect.origin.y,
                rect.size.width,
                rect.size.height,
            ))
        })
    }

    pub fn effective_status_item_screen_rect_cocoa() -> Option<(f64, f64, f64, f64)> {
        LAST_CLICKED_STATUS_RECT
            .with(|cell| cell.try_borrow().ok().and_then(|b| *b))
            .or_else(query_status_item_screen_rect_cocoa)
    }

    pub fn is_point_in_macos_status_item(cocoa_x_pt: f64, cocoa_y_pt: f64) -> bool {
        if query_status_item_screen_rect_cocoa().is_some_and(|(rx, ry, rw, rh)| {
            is_point_in_cocoa_rect(cocoa_x_pt, cocoa_y_pt, rx, ry, rw, rh)
        }) {
            return true;
        }
        LAST_CLICKED_STATUS_RECT.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|b| *b)
                .is_some_and(|(rx, ry, rw, rh)| {
                    is_point_in_cocoa_rect(cocoa_x_pt, cocoa_y_pt, rx, ry, rw, rh)
                })
        })
    }

    pub(crate) type CocoaRectTuple = (f64, f64, f64, f64);

    pub(crate) fn resolve_effective_status_item_rect_cocoa(
        raw_btn_rect: Option<CocoaRectTuple>,
        mouse_pt: (f64, f64),
        screens_frame_and_visible: &[(CocoaRectTuple, CocoaRectTuple)],
    ) -> Option<CocoaRectTuple> {
        let matched = screens_frame_and_visible
            .iter()
            .find(|(frame, _)| {
                mouse_pt.0 >= frame.0
                    && mouse_pt.0 < frame.0 + frame.2
                    && mouse_pt.1 >= frame.1
                    && mouse_pt.1 < frame.1 + frame.3
            })
            .or_else(|| {
                screens_frame_and_visible
                    .iter()
                    .filter(|(frame, _)| frame.2 > 0.0 && frame.3 > 0.0)
                    .min_by(|(a, _), (b, _)| {
                        let dx_a = if mouse_pt.0 < a.0 {
                            a.0 - mouse_pt.0
                        } else if mouse_pt.0 > a.0 + a.2 {
                            mouse_pt.0 - (a.0 + a.2)
                        } else {
                            0.0
                        };
                        let dx_b = if mouse_pt.0 < b.0 {
                            b.0 - mouse_pt.0
                        } else if mouse_pt.0 > b.0 + b.2 {
                            mouse_pt.0 - (b.0 + b.2)
                        } else {
                            0.0
                        };
                        let dy_a = if mouse_pt.1 < a.1 {
                            a.1 - mouse_pt.1
                        } else if mouse_pt.1 > a.1 + a.3 {
                            mouse_pt.1 - (a.1 + a.3)
                        } else {
                            0.0
                        };
                        let dy_b = if mouse_pt.1 < b.1 {
                            b.1 - mouse_pt.1
                        } else if mouse_pt.1 > b.1 + b.3 {
                            mouse_pt.1 - (b.1 + b.3)
                        } else {
                            0.0
                        };
                        dx_a.total_cmp(&dx_b).then_with(|| dy_a.total_cmp(&dy_b))
                    })
            });

        let Some(&(frame, vis)) = matched else {
            return raw_btn_rect;
        };

        if let Some((bx, by, bw, bh)) = raw_btn_rect {
            if bw > 0.0 && bh > 0.0 {
                let btn_mid_x = bx + bw * 0.5;
                if btn_mid_x >= frame.0
                    && btn_mid_x <= frame.0 + frame.2
                    && (mouse_pt.0 - btn_mid_x).abs() <= bw.max(28.0) + 24.0
                {
                    return Some((bx, by, bw, bh));
                }
            }
        }

        let frame_top = frame.1 + frame.3;
        let vis_top = vis.1 + vis.3;
        let bar_h = (frame_top - vis_top).max(24.0);
        let bar_bottom_y = vis_top.min(frame_top - bar_h);
        if mouse_pt.1 < bar_bottom_y - 8.0 {
            Some((mouse_pt.0 - 16.0, mouse_pt.1 - 12.0, 32.0, 24.0))
        } else {
            Some((mouse_pt.0 - 16.0, bar_bottom_y, 32.0, bar_h))
        }
    }

    pub(crate) fn status_item_action_mask() -> NSEventMask {
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown
    }

    pub(crate) fn is_status_item_right_click(
        event_type: NSEventType,
        modifiers: NSEventModifierFlags,
    ) -> bool {
        matches!(
            event_type,
            NSEventType::RightMouseDown | NSEventType::RightMouseUp
        ) || (matches!(
            event_type,
            NSEventType::LeftMouseDown | NSEventType::LeftMouseUp
        ) && modifiers.contains(NSEventModifierFlags::NSEventModifierFlagControl))
    }

    pub(crate) fn resolve_primary_height_points(
        nss_primary_h: Option<f64>,
        cg_display_h: f64,
    ) -> f64 {
        nss_primary_h
            .filter(|h| *h > 0.0)
            .unwrap_or(if cg_display_h > 0.0 { cg_display_h } else { 900.0 })
    }

    fn all_screens() -> Vec<Retained<NSScreen>> {
        // SAFETY: `NSScreen.screens` returns an `NSArray<NSScreen>` (iterated via
        // `objectEnumerator` to avoid Swift `_ContiguousArrayStorage` `count` encoding traps).
        unsafe {
            let screens: Retained<NSArray<NSScreen>> = msg_send_id![NSScreen::class(), screens];
            let enumerator: Retained<AnyObject> = msg_send_id![&*screens, objectEnumerator];
            let mut out = Vec::new();
            while let Some(screen) = msg_send_id![&*enumerator, nextObject] {
                out.push(screen);
            }
            out
        }
    }

    pub fn create_pebble_nsimage() -> Option<Retained<NSImage>> {
        const SIZE: usize = 32;
        let rgba = super::create_pebble_rgba_32();

        // SAFETY: `NSBitmapImageRep::alloc()` + `initWithBitmapDataPlanes:...` with `planes = null`
        // allocates a 32x32 4-channel RGBA buffer owned by the returned `NSBitmapImageRep`.
        let rep = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                core::ptr::null_mut(),
                SIZE as NSInteger,
                SIZE as NSInteger,
                8,
                4,
                true,
                false,
                NSCalibratedRGBColorSpace,
                NSBitmapFormat::AlphaNonpremultiplied,
                (SIZE * 4) as NSInteger,
                32,
            )
        }?;

        // SAFETY: `rep.bitmapData()` points to `SIZE * SIZE * 4` writable bytes allocated by
        // `NSBitmapImageRep`; `rgba` has exact length `SIZE * SIZE * 4` and does not overlap.
        unsafe {
            let dst = rep.bitmapData();
            if dst.is_null() {
                return None;
            }
            core::ptr::copy_nonoverlapping(rgba.as_ptr(), dst, rgba.len());
        }

        // SAFETY: `NSImage::initWithSize:` initializes a valid `NSImage` at 18x18 logical points,
        // backed by the 32x32 Retina `NSBitmapImageRep` with `setTemplate(false)` for full color.
        let image = unsafe {
            let img = NSImage::initWithSize(NSImage::alloc(), NSSize::new(18.0, 18.0));
            img.addRepresentation(&rep);
            img.setTemplate(false);
            img
        };
        Some(image)
    }

    pub fn status_item_frame_to_tao_anchor(
        origin_x: f64,
        origin_y: f64,
        width: f64,
        primary_height_pt: f64,
        scale_factor: f64,
    ) -> (i32, i32) {
        let scale = scale_factor.max(1.0);
        let center_x_pt = origin_x + width * 0.5;
        let bottom_top_left_pt = primary_height_pt - origin_y;
        (
            (center_x_pt * scale).round() as i32,
            (bottom_top_left_pt * scale).round() as i32,
        )
    }

    fn activate_app(app: &NSApplication) {
        // Menu-bar status items must forcefully activate across apps on macOS 14+ (Sonoma/Sequoia),
        // where cooperative `-[NSApplication activate]` is ignored by WindowServer when another app is frontmost.
        #[expect(
            deprecated,
            reason = "NSApplication.activateIgnoringOtherApps: is required for menu-bar status items on macOS 14+"
        )]
        app.activateIgnoringOtherApps(true);
    }

    fn anchor_from_effective_rect(
        button: Option<&NSStatusBarButton>,
        effective_rect: Option<(f64, f64, f64, f64)>,
        screens: &[Retained<NSScreen>],
    ) -> (i32, i32) {
        if let Some((rx, ry, rw, rh)) = effective_rect {
            let mid_x = rx + rw * 0.5;
            let mid_y = ry + rh * 0.5;
            let matched = screens.iter().find(|s| {
                let f = s.frame();
                mid_x >= f.origin.x
                    && mid_x <= f.origin.x + f.size.width
                    && mid_y >= f.origin.y
                    && mid_y <= f.origin.y + f.size.height
            });
            let scale = matched
                .map(|s| s.backingScaleFactor())
                .or_else(|| button.and_then(|b| b.window()).map(|w| w.backingScaleFactor()))
                .unwrap_or(1.0)
                .max(1.0);
            let nss_primary_h = screens.first().map(|s| s.frame().size.height);
            let cg_bounds_h = CGDisplay::main().bounds().size.height;
            let primary_h = resolve_primary_height_points(nss_primary_h, cg_bounds_h);
            return status_item_frame_to_tao_anchor(rx, ry, rw, primary_h, scale);
        }
        (0, 0)
    }

    struct TrayTargetIvars {
        proxy: EventLoopProxy<DesktopUiCmd>,
        status_item: Retained<NSStatusItem>,
        menu: Retained<NSMenu>,
    }

    declare_class!(
        struct TrayTarget;

        // SAFETY:
        // - `NSObject` has no subclassing requirements.
        // - `MainThreadOnly` matches AppKit `NSStatusBarButton` / `NSMenu` callbacks on the main thread.
        // - `TrayTarget` does not implement `Drop` manually.
        unsafe impl ClassType for TrayTarget {
            type Super = NSObject;
            type Mutability = mutability::MainThreadOnly;
            const NAME: &'static str = "IwRemoteTrayTarget";
        }

        impl DeclaredClass for TrayTarget {
            type Ivars = TrayTargetIvars;
        }

        unsafe impl NSObjectProtocol for TrayTarget {}

        unsafe impl TrayTarget {
            #[method(onStatusItemClick:)]
            fn on_status_item_click(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let Some(mtm) = MainThreadMarker::new() else {
                        return;
                    };
                    let app = NSApplication::sharedApplication(mtm);
                    let is_right_click = app.currentEvent().is_some_and(|ev| {
                        // SAFETY: `ev` is the current AppKit `NSEvent` on the main thread.
                        let (ty, mods) = unsafe { (ev.r#type(), ev.modifierFlags()) };
                        is_status_item_right_click(ty, mods)
                    });

                    let ivars = self.ivars();
                    // SAFETY: `status_item.button(mtm)` and `NSEvent::mouseLocation()` are invoked on
                    // the verified main thread inside AppKit's status-item click action.
                    let button = unsafe { ivars.status_item.button(mtm) };
                    let raw_btn_rect = button.as_deref().and_then(|btn| {
                        let btn_win = btn.window()?;
                        let rect = btn_win.convertRectToScreen(btn.bounds());
                        Some((
                            rect.origin.x,
                            rect.origin.y,
                            rect.size.width,
                            rect.size.height,
                        ))
                    });
                    let screens = all_screens();
                    let screen_rects: Vec<_> = screens
                        .iter()
                        .map(|s| {
                            let f = s.frame();
                            let v = s.visibleFrame();
                            (
                                (f.origin.x, f.origin.y, f.size.width, f.size.height),
                                (v.origin.x, v.origin.y, v.size.width, v.size.height),
                            )
                        })
                        .collect();
                    // SAFETY: `NSEvent::mouseLocation()` is a class getter returning global Cocoa coords.
                    let mouse_pt = unsafe { NSEvent::mouseLocation() };
                    let effective_rect = resolve_effective_status_item_rect_cocoa(
                        raw_btn_rect,
                        (mouse_pt.x, mouse_pt.y),
                        &screen_rects,
                    );
                    LAST_CLICKED_STATUS_RECT.with(|cell| {
                        if let Ok(mut slot) = cell.try_borrow_mut() {
                            *slot = effective_rect;
                        }
                    });

                    if is_right_click {
                        crate::windows::hide_macos_tray_window_immediately();
                        let _ = ivars.proxy.send_event(DesktopUiCmd::HideToTray {
                            webview_id: "tray".to_string(),
                        });
                        // SAFETY: `popUpStatusItemMenu:` shows the context menu on right-click without
                        // permanently setting `statusItem.menu` so left-click triggers the button action.
                        #[expect(
                            deprecated,
                            reason = "popUpStatusItemMenu: is required to show a right-click-only menu while preserving left-click action"
                        )]
                        unsafe {
                            ivars.status_item.popUpStatusItemMenu(&ivars.menu);
                        }
                        return;
                    }

                    let (anchor_x, anchor_y) =
                        anchor_from_effective_rect(button.as_deref(), effective_rect, &screens);
                    let _ = ivars.proxy.send_event(DesktopUiCmd::ToggleTrayPopover {
                        anchor_x,
                        anchor_y,
                    });
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwRemoteTrayTarget::onStatusItemClick:");
                }
            }

            #[method(onOpenMainWindow:)]
            fn on_open_main_window(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some(mtm) = MainThreadMarker::new() {
                        let app = NSApplication::sharedApplication(mtm);
                        activate_app(&app);
                    }
                    let _ = self.ivars().proxy.send_event(DesktopUiCmd::OpenMainWindow);
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwRemoteTrayTarget::onOpenMainWindow:");
                }
            }

            #[method(onQuitApp:)]
            fn on_quit_app(&self, _sender: Option<&AnyObject>) {
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = self.ivars().proxy.send_event(DesktopUiCmd::QuitApp);
                }));
                if res.is_err() {
                    eprintln!("[iwr-desktop] panic caught in IwRemoteTrayTarget::onQuitApp:");
                }
            }
        }
    );

    impl TrayTarget {
        fn new(
            proxy: EventLoopProxy<DesktopUiCmd>,
            status_item: Retained<NSStatusItem>,
            menu: Retained<NSMenu>,
            mtm: MainThreadMarker,
        ) -> Retained<Self> {
            let this = mtm.alloc().set_ivars(TrayTargetIvars {
                proxy,
                status_item,
                menu,
            });
            // SAFETY: Initializing `NSObject` subclass on the main thread.
            unsafe { msg_send_id![super(this), init] }
        }
    }

    fn build_context_menu(mtm: MainThreadMarker) -> (Retained<NSMenu>, Retained<NSMenuItem>, Retained<NSMenuItem>) {
        // SAFETY: Creating `NSMenu` and `NSMenuItem` instances on the main thread.
        unsafe {
            let menu = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("iwRemote"));
            let open_item = NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str("打开主界面"),
                Some(sel!(onOpenMainWindow:)),
                &NSString::from_str(""),
            );
            let sep = NSMenuItem::separatorItem(mtm);
            let quit_item = NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str("退出 iwRemote"),
                Some(sel!(onQuitApp:)),
                &NSString::from_str(""),
            );
            menu.addItem(&open_item);
            menu.addItem(&sep);
            menu.addItem(&quit_item);
            (menu, open_item, quit_item)
        }
    }

    pub struct SystemTray {
        status_item: Retained<NSStatusItem>,
        _target: Retained<TrayTarget>,
        active: bool,
    }

    impl SystemTray {
        pub fn new(proxy: EventLoopProxy<DesktopUiCmd>, _instance_tag: String) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            autoreleasepool(|_| {
                let image = create_pebble_nsimage()?;
                // SAFETY: `NSStatusBar::systemStatusBar()` and `statusItemWithLength:` are invoked
                // on the verified main thread.
                let status_item = unsafe {
                    let bar = NSStatusBar::systemStatusBar();
                    bar.statusItemWithLength(NSVariableStatusItemLength)
                };
                // SAFETY: `status_item.button(mtm)` returns the `NSStatusBarButton` on the main thread.
                let button = unsafe { status_item.button(mtm) }?;

                let (menu, open_item, quit_item) = build_context_menu(mtm);
                let target = TrayTarget::new(proxy, status_item.clone(), menu, mtm);
                // SAFETY: `target` is an Objective-C `NSObject` subclass (`TrayTarget`), so its
                // pointer is a valid `AnyObject` reference for the lifetime of `SystemTray`.
                let target_obj: &AnyObject =
                    unsafe { &*(Retained::as_ptr(&target).cast::<AnyObject>()) };

                // SAFETY: Configuring `NSStatusBarButton` image, tooltip, action mask, target/action,
                // and menu item targets on the main thread. `menu` is NOT assigned to `status_item`.
                unsafe {
                    button.setImage(Some(&image));
                    button.setToolTip(Some(&NSString::from_str(super::TRAY_TOOLTIP)));
                    let acc_label = NSString::from_str("iwRemote");
                    let _: () = msg_send![&*button, setAccessibilityLabel: &*acc_label];
                    button.sendActionOn(status_item_action_mask());
                    button.setTarget(Some(target_obj));
                    button.setAction(Some(sel!(onStatusItemClick:)));
                    open_item.setTarget(Some(target_obj));
                    quit_item.setTarget(Some(target_obj));
                }

                STATUS_ITEM_REF.with(|cell| {
                    if let Ok(mut slot) = cell.try_borrow_mut() {
                        *slot = Some(status_item.clone());
                    }
                });

                Some(Self {
                    status_item,
                    _target: target,
                    active: true,
                })
            })
        }

        pub fn is_active(&self) -> bool {
            self.active
        }
    }

    impl Drop for SystemTray {
        fn drop(&mut self) {
            STATUS_ITEM_REF.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    *slot = None;
                }
            });
            LAST_CLICKED_STATUS_RECT.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    *slot = None;
                }
            });
            if let Some(mtm) = MainThreadMarker::new() {
                // SAFETY: Detaching target/action and removing the status item from the system
                // status bar on the main thread before `self._target` is dropped.
                unsafe {
                    if let Some(button) = self.status_item.button(mtm) {
                        button.setTarget(None);
                        button.setAction(None);
                    }
                    let bar = NSStatusBar::systemStatusBar();
                    bar.removeStatusItem(&self.status_item);
                }
            }
            self.active = false;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn pebble_nsimage_and_tray_target_class_setup_are_valid() {
            autoreleasepool(|_| {
                let image = create_pebble_nsimage().expect("32x32 pebble NSImage must build");
                // SAFETY: Querying immutable `NSImage` properties immediately after creation.
                unsafe {
                    assert!(image.isValid(), "NSImage must be valid");
                    assert!(!image.isTemplate(), "Blinky NSImage must remain full color");
                    assert_eq!(image.size(), NSSize::new(18.0, 18.0));
                    assert_eq!(image.representations().len(), 1);
                }

                // Verify Objective-C target class registration and action selectors
                let cls = TrayTarget::class();
                assert!(cls.instance_method(sel!(onStatusItemClick:)).is_some());
                assert!(cls.instance_method(sel!(onOpenMainWindow:)).is_some());
                assert!(cls.instance_method(sel!(onQuitApp:)).is_some());

                // Verify Cocoa bottom-left status bar frame -> tao top-left anchor conversion
                // 1512x982pt Retina @ 2x, status item at x=1320, y=957, w=26 -> center=1333pt, bottom=25pt
                assert_eq!(
                    status_item_frame_to_tao_anchor(1320.0, 957.0, 26.0, 982.0, 2.0),
                    (2666, 50)
                );
            });
        }

        #[test]
        fn macos_status_item_uses_mouse_down_mask_and_prefers_nsscreen_points() {
            assert_eq!(
                status_item_action_mask(),
                NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown,
                "status bar button must fire immediately on MouseDown"
            );
            assert!(is_status_item_right_click(
                NSEventType::RightMouseDown,
                NSEventModifierFlags::empty()
            ));
            assert!(is_status_item_right_click(
                NSEventType::LeftMouseDown,
                NSEventModifierFlags::NSEventModifierFlagControl
            ));
            assert!(!is_status_item_right_click(
                NSEventType::LeftMouseDown,
                NSEventModifierFlags::empty()
            ));
            assert_eq!(
                resolve_primary_height_points(Some(982.0), 1964.0),
                982.0,
                "primary height must use NSScreen Cocoa points (982pt), not Retina pixels (1964px)"
            );
        }

        #[test]
        fn effective_status_item_rect_handles_primary_secondary_overflow_and_bartender_rows() {
            let screens = [
                ((-540.0, 130.0, 540.0, 950.0), (-540.0, 130.0, 540.0, 925.0)),
                ((0.0, 0.0, 1920.0, 1080.0), (0.0, 0.0, 1920.0, 1055.0)),
                ((1920.0, 407.0, 976.0, 673.0), (1920.0, 407.0, 976.0, 648.0)),
            ];

            // (a) Primary screen direct icon click returns exact raw_btn_rect
            let primary_raw = Some((1720.0, 1055.0, 26.0, 25.0));
            assert_eq!(
                resolve_effective_status_item_rect_cocoa(primary_raw, (1733.0, 1068.0), &screens),
                primary_raw
            );

            // (b) Secondary display replica click (mouse_pt on Display 3 while raw_btn_rect is on Display 2)
            assert_eq!(
                resolve_effective_status_item_rect_cocoa(primary_raw, (2500.0, 1068.0), &screens),
                Some((2484.0, 1055.0, 32.0, 25.0))
            );

            // Edge: mouse_pt at top edge of Display 2 (y == 1080.0) with raw_btn_rect on Display 1
            let display1_raw = Some((-100.0, 1055.0, 26.0, 25.0));
            assert_eq!(
                resolve_effective_status_item_rect_cocoa(display1_raw, (1500.0, 1080.0), &screens),
                Some((1484.0, 1055.0, 32.0, 25.0))
            );

            // (c1) Crowded primary menu-bar overflow (raw_btn_rect.0 = -621.0 outside Display 1 [-540, 0])
            let overflow_raw = Some((-621.0, 1050.0, 81.0, 22.0));
            assert_eq!(
                resolve_effective_status_item_rect_cocoa(overflow_raw, (-200.0, 1066.0), &screens),
                Some((-216.0, 1055.0, 32.0, 25.0))
            );

            // (c2) Bartender/Ice floating second row below menu bar (mouse_pt.1 < bar_bottom_y - 8.0)
            assert_eq!(
                resolve_effective_status_item_rect_cocoa(primary_raw, (1600.0, 1020.0), &screens),
                Some((1584.0, 1008.0, 32.0, 24.0))
            );
        }

        #[test]
        fn effective_status_item_rect_handles_secondary_fullscreen_slid_down_menu_bar() {
            let screens = [
                ((0.0, 0.0, 1512.0, 982.0), (0.0, 68.0, 1512.0, 876.0)),
                ((1512.0, 0.0, 2560.0, 1440.0), (1512.0, 0.0, 2560.0, 1440.0)),
            ];
            let primary_raw = Some((1320.0, 944.0, 26.0, 38.0));
            assert_eq!(
                resolve_effective_status_item_rect_cocoa(primary_raw, (3900.0, 1435.0), &screens),
                Some((3884.0, 1416.0, 32.0, 24.0))
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos_tray::{
    effective_status_item_screen_rect_cocoa, is_point_in_cocoa_rect, is_point_in_macos_status_item,
    SystemTray,
};

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub struct SystemTray;

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
impl SystemTray {
    pub fn new(_proxy: EventLoopProxy<DesktopUiCmd>, _instance_tag: String) -> Option<Self> {
        None
    }

    pub fn is_active(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod rgba_tests {
    use super::*;

    #[test]
    fn pebble_rgba_32_has_valid_dimensions_opaque_interior_and_transparent_corners() {
        let rgba = create_pebble_rgba_32();
        assert_eq!(rgba.len(), 32 * 32 * 4);

        let px_at = |buf: &[u8], sz: usize, x: usize, y: usize| {
            let i = (y * sz + x) * 4;
            (buf[i], buf[i + 1], buf[i + 2], buf[i + 3])
        };

        // Four outer corners outside Blinky sprite are fully transparent
        assert_eq!(px_at(&rgba, 32, 0, 0).3, 0);
        assert_eq!(px_at(&rgba, 32, 31, 0).3, 0);
        assert_eq!(px_at(&rgba, 32, 0, 31).3, 0);
        assert_eq!(px_at(&rgba, 32, 31, 31).3, 0);

        // Mint emerald antenna orb at top center (16, 5)
        let orb = px_at(&rgba, 32, 16, 5);
        assert!(orb.3 > 200, "emerald orb must be opaque, got {:?}", orb);
        assert!(orb.1 > orb.0 + 40 && orb.1 > 140, "expected emerald orb green, got {:?}", orb);

        // Two crisp white pill eyes at (12, 19) and (20, 19) separated by obsidian bridge at (16, 19)
        let left_eye = px_at(&rgba, 32, 12, 19);
        let right_eye = px_at(&rgba, 32, 20, 19);
        let bridge = px_at(&rgba, 32, 16, 19);
        assert_eq!(left_eye.3, 255);
        assert!(left_eye.0 > 220 && left_eye.1 > 220 && left_eye.2 > 220, "left eye white: {:?}", left_eye);
        assert_eq!(right_eye.3, 255);
        assert!(right_eye.0 > 220 && right_eye.1 > 220 && right_eye.2 > 220, "right eye white: {:?}", right_eye);
        assert_eq!(bridge.3, 255);
        assert!(bridge.0 < 60 && bridge.1 < 60 && bridge.2 < 65, "obsidian bridge dark: {:?}", bridge);

        let opaque_count = rgba.as_chunks::<4>().0.iter().filter(|px| px[3] == 255).count();
        assert!(opaque_count > 300, "expected substantial opaque Blinky interior, got {opaque_count}");

        // 64x64 Blinky squircle app icon
        let app64 = create_blinky_app_rgba(64);
        assert_eq!(app64.len(), 64 * 64 * 4);
        assert_eq!(px_at(&app64, 64, 0, 0).3, 0);
        let tile = px_at(&app64, 64, 14, 14);
        assert_eq!(tile.3, 255);
        assert!(tile.0 > 235 && tile.1 > 235 && tile.2 > 235, "ceramic white squircle: {:?}", tile);
        let app_orb = px_at(&app64, 64, 32, 12);
        assert!(app_orb.3 == 255 && app_orb.1 > app_orb.0 + 40, "app emerald orb: {:?}", app_orb);
        let app_body = px_at(&app64, 64, 32, 38);
        assert!(app_body.3 == 255 && app_body.0 < 50, "app obsidian body: {:?}", app_body);
    }
}
