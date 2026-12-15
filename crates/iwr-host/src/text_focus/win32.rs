use std::mem::{size_of, zeroed};

use iwr_capture::CaptureBackend;
use iwr_protocol::{DisplayInfo, NormalizedRect, RemoteCursorShape};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetClientRect, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, ES_READONLY, GUITHREADINFO, GUI_CARETBLINKING,
    GWL_STYLE,
};

use super::{
    caret_rect_around_click_norm, classify_win32_caret_present, classify_win32_class,
    fallback_rect_around_click, is_win32_style_writable, normalize_screen_rect,
    TextFocusProbeResult, Win32ClassKind,
};

fn read_window_class_name(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    let mut buf = [0u16; 256];
    // SAFETY: `hwnd` is non-null and `buf` is a writable UTF-16 stack buffer of length 256.
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn resolve_win32_display_bounds(
    capture: &dyn CaptureBackend,
    active_display: Option<&DisplayInfo>,
) -> (f64, f64, f64, f64, f64) {
    if let Some(d) = active_display {
        let scale = if d.scale_factor.is_finite() {
            d.scale_factor.clamp(1.0, 4.0)
        } else {
            1.0
        };
        return (
            f64::from(d.x),
            f64::from(d.y),
            f64::from(d.width.max(1)),
            f64::from(d.height.max(1)),
            scale,
        );
    }
    let displays = capture.list_displays();
    if let Some(d) = displays.iter().find(|d| d.primary).or_else(|| displays.first()) {
        let scale = if d.scale_factor.is_finite() {
            d.scale_factor.clamp(1.0, 4.0)
        } else {
            1.0
        };
        return (
            f64::from(d.x),
            f64::from(d.y),
            f64::from(d.width.max(1)),
            f64::from(d.height.max(1)),
            scale,
        );
    }
    (0.0, 0.0, 1920.0, 1080.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn client_rect_to_normalized(
    hwnd: HWND,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    disp_x: f64,
    disp_y: f64,
    disp_w: f64,
    disp_h: f64,
) -> Option<NormalizedRect> {
    if hwnd.is_null() {
        return None;
    }
    let mut tl = POINT { x: left, y: top };
    let mut br = POINT {
        x: right,
        y: bottom,
    };
    // SAFETY: `hwnd` is non-null and `tl`/`br` are valid stack POINTs.
    unsafe {
        if ClientToScreen(hwnd, &mut tl) == 0 || ClientToScreen(hwnd, &mut br) == 0 {
            return None;
        }
    }
    let w = f64::from((br.x - tl.x).max(2));
    let h = f64::from((br.y - tl.y).max(16));
    normalize_screen_rect(
        f64::from(tl.x),
        f64::from(tl.y),
        w,
        h,
        disp_x,
        disp_y,
        disp_w,
        disp_h,
    )
}

#[allow(clippy::too_many_arguments)]
fn window_or_client_rect_around_click(
    hwnd: HWND,
    disp_x: f64,
    disp_y: f64,
    disp_w: f64,
    disp_h: f64,
    scale: f64,
    click_norm_y: f64,
) -> Option<NormalizedRect> {
    if hwnd.is_null() {
        return None;
    }
    let mut wr: RECT = unsafe { zeroed() };
    // SAFETY: `hwnd` is non-null and `wr` is a valid stack RECT.
    let has_wr = unsafe { GetWindowRect(hwnd, &mut wr) } != 0
        && wr.right > wr.left
        && wr.bottom > wr.top;
    let screen_rect = if has_wr {
        Some((
            f64::from(wr.left),
            f64::from(wr.top),
            f64::from(wr.right - wr.left),
            f64::from(wr.bottom - wr.top),
        ))
    } else {
        let mut cr: RECT = unsafe { zeroed() };
        // SAFETY: `hwnd` is non-null and `cr` is a valid stack RECT.
        if unsafe { GetClientRect(hwnd, &mut cr) } != 0 && cr.right > cr.left && cr.bottom > cr.top
        {
            let mut tl = POINT {
                x: cr.left,
                y: cr.top,
            };
            let mut br = POINT {
                x: cr.right,
                y: cr.bottom,
            };
            // SAFETY: `hwnd` is non-null and `tl`/`br` are valid stack POINTs.
            if unsafe { ClientToScreen(hwnd, &mut tl) != 0 && ClientToScreen(hwnd, &mut br) != 0 } {
                Some((
                    f64::from(tl.x),
                    f64::from(tl.y),
                    f64::from((br.x - tl.x).max(1)),
                    f64::from((br.y - tl.y).max(1)),
                ))
            } else {
                None
            }
        } else {
            None
        }
    }?;

    let click_y_px = disp_y
        + if click_norm_y.is_finite() {
            click_norm_y.clamp(0.0, 1.0)
        } else {
            0.5
        } * disp_h;
    let (rx, ry, rw, rh) = fallback_rect_around_click(
        screen_rect.0,
        screen_rect.1,
        screen_rect.2,
        screen_rect.3,
        click_y_px,
        120.0 * scale,
        28.0 * scale,
    )?;
    normalize_screen_rect(rx, ry, rw, rh, disp_x, disp_y, disp_w, disp_h)
}

pub(super) fn probe(
    capture: &dyn CaptureBackend,
    active_display: Option<&DisplayInfo>,
    click_norm_x: f64,
    click_norm_y: f64,
) -> Option<TextFocusProbeResult> {
    // SAFETY: `GetForegroundWindow` takes no arguments.
    let fg_hwnd = unsafe { GetForegroundWindow() };
    if fg_hwnd.is_null() {
        return None;
    }

    let mut pid: u32 = 0;
    // SAFETY: `fg_hwnd` is non-null and `pid` is a valid stack pointer.
    let fg_tid = unsafe { GetWindowThreadProcessId(fg_hwnd, &mut pid) };
    if fg_tid == 0 {
        return None;
    }

    let mut gui: GUITHREADINFO = unsafe { zeroed() };
    gui.cbSize = size_of::<GUITHREADINFO>() as u32;
    // SAFETY: `gui.cbSize` is initialized to `size_of::<GUITHREADINFO>()`.
    let _gui_ok = unsafe { GetGUIThreadInfo(fg_tid, &mut gui) } != 0;

    let (disp_x, disp_y, disp_w, disp_h, scale) =
        resolve_win32_display_bounds(capture, active_display);

    // 1. Native Caret check
    if classify_win32_caret_present(
        gui.flags,
        GUI_CARETBLINKING,
        !gui.hwndCaret.is_null(),
        gui.rcCaret.left,
        gui.rcCaret.top,
        gui.rcCaret.right,
        gui.rcCaret.bottom,
    ) {
        let id_hwnd = if !gui.hwndFocus.is_null() {
            gui.hwndFocus
        } else {
            gui.hwndCaret
        };
        let element_id = Some(format!("win32-caret:{pid}:{id_hwnd:?}"));
        let has_caret_rect = !gui.hwndCaret.is_null()
            && (gui.rcCaret.bottom > gui.rcCaret.top || gui.rcCaret.right > gui.rcCaret.left);
        let caret_rect = if has_caret_rect {
            client_rect_to_normalized(
                gui.hwndCaret,
                gui.rcCaret.left,
                gui.rcCaret.top,
                gui.rcCaret.right,
                gui.rcCaret.bottom,
                disp_x,
                disp_y,
                disp_w,
                disp_h,
            )
        } else {
            None
        }
        .or_else(|| {
            let target = if !gui.hwndCaret.is_null() {
                gui.hwndCaret
            } else {
                id_hwnd
            };
            window_or_client_rect_around_click(
                target,
                disp_x,
                disp_y,
                disp_w,
                disp_h,
                scale,
                click_norm_y,
            )
        })
        .or_else(|| Some(caret_rect_around_click_norm(click_norm_x, click_norm_y)));

        return Some(TextFocusProbeResult {
            editable: true,
            element_id,
            caret_rect,
        });
    }

    // 2. Standard Win32 Editable Control check
    let focus_class = read_window_class_name(gui.hwndFocus);
    if !gui.hwndFocus.is_null() {
        if let Some(ref cls) = focus_class {
            if classify_win32_class(cls) == Win32ClassKind::StandardEditable {
                // SAFETY: `gui.hwndFocus` is non-null.
                let style = unsafe { GetWindowLongW(gui.hwndFocus, GWL_STYLE) } as u32;
                if is_win32_style_writable(style, ES_READONLY as u32) {
                    let caret_rect = window_or_client_rect_around_click(
                        gui.hwndFocus,
                        disp_x,
                        disp_y,
                        disp_w,
                        disp_h,
                        scale,
                        click_norm_y,
                    );
                    return Some(TextFocusProbeResult {
                        editable: true,
                        element_id: Some(format!("win32-edit:{pid}:{:?}", gui.hwndFocus)),
                        caret_rect,
                    });
                }
                return Some(TextFocusProbeResult::default());
            }
        }
    }

    // 3. Modern Chromium / Electron / WebView2 / Firefox / WPF Fallback
    let (target_hwnd, target_class) = if focus_class
        .as_deref()
        .is_some_and(|cls| classify_win32_class(cls) == Win32ClassKind::CustomRendered)
    {
        (gui.hwndFocus, focus_class)
    } else {
        (fg_hwnd, read_window_class_name(fg_hwnd))
    };

    if target_class
        .as_deref()
        .is_some_and(|cls| classify_win32_class(cls) == Win32ClassKind::CustomRendered)
        && capture.query_cursor_shape() == RemoteCursorShape::Text
    {
        return Some(TextFocusProbeResult {
            editable: true,
            element_id: Some(format!("win32-ibeam:{pid}:{target_hwnd:?}")),
            caret_rect: Some(caret_rect_around_click_norm(click_norm_x, click_norm_y)),
        });
    }

    None
}
