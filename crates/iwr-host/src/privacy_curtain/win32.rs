use std::cell::{Cell, RefCell};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetStockObject, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor,
    BLACK_BRUSH, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FW_NORMAL, HBRUSH, PAINTSTRUCT, PS_SOLID,
    TRANSPARENT,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RAWKEYBOARD, RAWMOUSE, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEKEYBOARD,
    RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DispatchMessageW, GetClientRect, PeekMessageW, RegisterClassExW,
    TranslateMessage, MSG, PM_REMOVE, RI_KEY_BREAK, WM_DISPLAYCHANGE, WM_INPUT, WM_KEYDOWN,
    WM_KEYUP, WM_PAINT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSEXW,
};

use super::detector::{CURTAIN_HUD_DURATION_MS, CURTAIN_HUD_HINT_TEXT};
use super::guardian::{
    compute_guardian_layout, GuardianRect, CURTAIN_GUARDIAN_TITLE, GUARDIAN_DRIFT_STEP_SECS,
};
use super::win32_keys::PhysicalKeyState;
use super::win32_overlay::{create_overlays, destroy_overlays};
use super::DesiredCurtainTarget;

pub(super) enum CurtainThreadCmd {
    SetEnabled {
        enabled: bool,
        epoch: u64,
        ack: Option<mpsc::Sender<bool>>,
    },
    Shutdown,
}

thread_local! {
    static DISPLAY_CHANGE_PENDING: Cell<bool> = const { Cell::new(false) };
    static RAW_INPUT_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static LOCAL_EXIT_PENDING: Cell<bool> = const { Cell::new(false) };
    static KEY_STATE: RefCell<PhysicalKeyState> = RefCell::new(PhysicalKeyState::new());
    static HUD_VISIBLE: Cell<bool> = const { Cell::new(false) };
    static HUD_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static HUD_REDRAW_PENDING: Cell<bool> = const { Cell::new(false) };
    static HUD_LAST_REFRESH_TICK: Cell<u32> = const { Cell::new(0) };
    static DRIFT_STEP: Cell<u64> = const { Cell::new(0) };
    static CURTAIN_STARTED_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn note_local_hud_activity() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount() -> u32;
    }
    // SAFETY: [Category 8 — FFI] `GetTickCount` reads monotonic ms since boot with zero syscall overhead.
    let now_tick = unsafe { GetTickCount() };
    if HUD_VISIBLE.with(|v| v.get()) {
        let prev_tick = HUD_LAST_REFRESH_TICK.with(|t| t.get());
        if now_tick.wrapping_sub(prev_tick) < 100 {
            return;
        }
    }
    HUD_LAST_REFRESH_TICK.with(|t| t.set(now_tick));
    let deadline = Instant::now() + Duration::from_millis(CURTAIN_HUD_DURATION_MS);
    HUD_DEADLINE.with(|d| d.set(Some(deadline)));
    if !HUD_VISIBLE.with(|v| v.replace(true)) {
        HUD_REDRAW_PENDING.with(|p| p.set(true));
    }
}

fn reset_hud_state() {
    HUD_VISIBLE.with(|v| v.set(false));
    HUD_DEADLINE.with(|d| d.set(None));
    HUD_REDRAW_PENDING.with(|p| p.set(false));
    HUD_LAST_REFRESH_TICK.with(|t| t.set(0));
    DRIFT_STEP.with(|s| s.set(0));
    CURTAIN_STARTED_AT.with(|s| s.set(None));
}

pub(super) fn set_raw_input_active(active: bool) -> bool {
    RAW_INPUT_ACTIVE.with(|flag| flag.replace(active))
}

pub(super) fn register_raw_keyboard_sink(hwnd: HWND) -> bool {
    let rids = [
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        },
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        },
    ];
    // SAFETY: [Category 8 — FFI Boundary UB] `rids` is a valid stack `[RAWINPUTDEVICE; 2]` targeting our
    // message-pumped curtain HWND on the current GUI thread.
    unsafe { RegisterRawInputDevices(rids.as_ptr(), rids.len() as u32, size_of::<RAWINPUTDEVICE>() as u32) != 0 }
}

pub(super) fn unregister_raw_keyboard_sink() {
    let rids = [
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: null_mut(),
        },
        RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: null_mut(),
        },
    ];
    // SAFETY: [Category 8 — FFI Boundary UB] Unregisters the thread's Raw Input keyboard/mouse sinks cleanly.
    unsafe {
        let _ = RegisterRawInputDevices(
            rids.as_ptr(),
            rids.len() as u32,
            size_of::<RAWINPUTDEVICE>() as u32,
        );
    }
}

unsafe extern "system" fn curtain_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        curtain_wnd_proc_inner(hwnd, msg, wparam, lparam)
    }))
    .unwrap_or(0)
}

unsafe fn curtain_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DISPLAYCHANGE => {
            DISPLAY_CHANGE_PENDING.with(|flag| flag.set(true));
        }
        WM_INPUT => {
            let hraw = lparam as HRAWINPUT;
            let hdr_size = size_of::<RAWINPUTHEADER>() as u32;
            let mut size: u32 = 0;
            // SAFETY: [Category 8/10 — FFI & Bounds] Queries required `RAWINPUT` byte size and reads
            // at most 256 bytes into an 8-byte aligned stack buffer before inspecting `RAWKEYBOARD`.
            let ok = unsafe { GetRawInputData(hraw, RID_INPUT, null_mut(), &mut size, hdr_size) };
            if ok == 0 && size > 0 && (size as usize) <= 256 {
                let mut buf = [0u64; 32];
                let mut written = size;
                // SAFETY: [Category 10 — Bounds] `buf` is 256 bytes (`>= written`) and 8-byte aligned.
                let copied = unsafe {
                    GetRawInputData(
                        hraw,
                        RID_INPUT,
                        buf.as_mut_ptr().cast(),
                        &mut written,
                        hdr_size,
                    )
                };
                let min_kb_bytes = size_of::<RAWINPUTHEADER>() + size_of::<RAWKEYBOARD>();
                let min_mouse_bytes = size_of::<RAWINPUTHEADER>() + size_of::<RAWMOUSE>();
                if copied != u32::MAX && (copied as usize) >= size_of::<RAWINPUTHEADER>() {
                    // SAFETY: [Category 6 — Alignment & Bounds] `buf` is `[u64; 32]` (8-byte aligned)
                    // and `copied >= sizeof(RAWINPUTHEADER)`.
                    let raw = unsafe { &*(buf.as_ptr().cast::<RAWINPUT>()) };
                    // Physical HID devices have non-null `hDevice`; `SendInput` has `hDevice == null`.
                    if !raw.header.hDevice.is_null() {
                        if raw.header.dwType == RIM_TYPEKEYBOARD
                            && (copied as usize) >= min_kb_bytes
                        {
                            // SAFETY: [Category 5 — Union Field] `dwType == RIM_TYPEKEYBOARD` and size checked.
                            let kb = unsafe { raw.data.keyboard };
                            if (kb.Flags & (RI_KEY_BREAK as u16)) == 0 {
                                note_local_hud_activity();
                            }
                            let triggered = KEY_STATE
                                .with(|st| st.borrow_mut().handle_raw_keyboard(kb.VKey, kb.Flags));
                            if triggered {
                                LOCAL_EXIT_PENDING.with(|flag| flag.set(true));
                            }
                        } else if raw.header.dwType == RIM_TYPEMOUSE
                            && (copied as usize) >= min_mouse_bytes
                        {
                            // SAFETY: [Category 5 — Union Field] `dwType == RIM_TYPEMOUSE` and size checked.
                            let mouse = unsafe { raw.data.mouse };
                            let btn_flags = unsafe { mouse.Anonymous.Anonymous.usButtonFlags };
                            if btn_flags != 0 || mouse.lLastX != 0 || mouse.lLastY != 0 {
                                note_local_hud_activity();
                            }
                        }
                    }
                }
            }
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
            if !RAW_INPUT_ACTIVE.with(|flag| flag.get()) =>
        {
            let is_down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            if is_down {
                note_local_hud_activity();
            }
            let vkey = (wparam & 0xffff) as u16;
            let triggered =
                KEY_STATE.with(|st| st.borrow_mut().handle_key_event(vkey, is_down, 1));
            if triggered {
                LOCAL_EXIT_PENDING.with(|flag| flag.set(true));
            }
        }
        WM_PAINT => {
            // SAFETY: [Category 8 — FFI] Standard Win32 `BeginPaint` / `EndPaint` on curtain HWND.
            unsafe {
                let mut ps: PAINTSTRUCT = zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_null() {
                    let mut rc: RECT = zeroed();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let black_brush = GetStockObject(BLACK_BRUSH) as HBRUSH;
                    let _ = FillRect(hdc, &rc, black_brush);

                    let screen_w = (rc.right - rc.left).max(0) as f64;
                    let screen_h = (rc.bottom - rc.top).max(0) as f64;
                    let layout = compute_guardian_layout(
                        screen_w,
                        screen_h,
                        DRIFT_STEP.with(|s| s.get()),
                    );
                    let to_win_rect = |r: GuardianRect| -> (i32, i32, i32, i32) {
                        let left = rc.left + r.x.round() as i32;
                        let top = rc.top + r.y.round() as i32;
                        (left, top, left + r.w.round() as i32, top + r.h.round() as i32)
                    };
                    let paint_round = |r: GuardianRect, ell: i32, fill: u32, stroke: u32| {
                        let (left, top, right, bottom) = to_win_rect(r);
                        let brush = CreateSolidBrush(fill);
                        let pen = CreatePen(PS_SOLID, 1, stroke);
                        let old_brush = SelectObject(hdc, brush.cast());
                        let old_pen = SelectObject(hdc, pen.cast());
                        let _ = RoundRect(hdc, left, top, right, bottom, ell, ell);
                        let _ = SelectObject(hdc, old_brush);
                        let _ = SelectObject(hdc, old_pen);
                        let _ = DeleteObject(brush.cast());
                        let _ = DeleteObject(pen.cast());
                    };
                    paint_round(layout.stem, 4, 0x0028_2524, 0x0028_2524);
                    paint_round(layout.orb, 10, 0x0046_5E0D, 0x0046_5E0D);
                    paint_round(layout.head, 40, 0x0016_1412, 0x0028_2524);
                    paint_round(layout.left_visor, 4, 0x0056_7A12, 0x0056_7A12);
                    paint_round(layout.right_visor, 4, 0x0056_7A12, 0x0056_7A12);

                    let (cap_l, cap_t, cap_r, cap_b) = to_win_rect(layout.caption);
                    let mut cap_rc = RECT {
                        left: cap_l,
                        top: cap_t,
                        right: cap_r,
                        bottom: cap_b,
                    };
                    let mut cap_face: Vec<u16> = "Microsoft YaHei UI".encode_utf16().collect();
                    cap_face.push(0);
                    let cap_font = CreateFontW(
                        -12,
                        0,
                        0,
                        0,
                        FW_NORMAL as i32,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        cap_face.as_ptr(),
                    );
                    let old_cap_font = if !cap_font.is_null() {
                        SelectObject(hdc, cap_font.cast())
                    } else {
                        null_mut()
                    };
                    let _ = SetBkMode(hdc, TRANSPARENT as i32);
                    let _ = SetTextColor(hdc, 0x0078_706B);
                    let title_w: Vec<u16> = CURTAIN_GUARDIAN_TITLE.encode_utf16().collect();
                    let _ = DrawTextW(
                        hdc,
                        title_w.as_ptr(),
                        title_w.len() as i32,
                        &mut cap_rc,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    if !cap_font.is_null() {
                        let _ = SelectObject(hdc, old_cap_font);
                        let _ = DeleteObject(cap_font.cast());
                    }

                    if HUD_VISIBLE.with(|v| v.get()) {
                        let w = rc.right - rc.left;
                        let pill_w = 460.min((w - 32).max(180));
                        let pill_h = 34;
                        let left = rc.left + ((w - pill_w) / 2).max(0);
                        let bottom = (rc.bottom - 72).max(rc.top + pill_h + 16).min(rc.bottom - 8);
                        let top = bottom - pill_h;
                        let mut pill_rc = RECT {
                            left,
                            top,
                            right: left + pill_w,
                            bottom,
                        };
                        let pill_brush = CreateSolidBrush(0x0016_1414);
                        let pill_pen = CreatePen(PS_SOLID, 1, 0x002C_2828);
                        let old_brush = SelectObject(hdc, pill_brush.cast());
                        let old_pen = SelectObject(hdc, pill_pen.cast());
                        let _ = RoundRect(
                            hdc,
                            pill_rc.left,
                            pill_rc.top,
                            pill_rc.right,
                            pill_rc.bottom,
                            18,
                            18,
                        );
                        let _ = SelectObject(hdc, old_brush);
                        let _ = SelectObject(hdc, old_pen);
                        let _ = DeleteObject(pill_brush.cast());
                        let _ = DeleteObject(pill_pen.cast());

                        let mut face: Vec<u16> = "Microsoft YaHei UI".encode_utf16().collect();
                        face.push(0);
                        let font = CreateFontW(
                            -13,
                            0,
                            0,
                            0,
                            FW_NORMAL as i32,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            face.as_ptr(),
                        );
                        let old_font = if !font.is_null() {
                            SelectObject(hdc, font.cast())
                        } else {
                            null_mut()
                        };
                        let _ = SetBkMode(hdc, TRANSPARENT as i32);
                        let _ = SetTextColor(hdc, 0x0098_8F8A);
                        let text_w: Vec<u16> = CURTAIN_HUD_HINT_TEXT.encode_utf16().collect();
                        let _ = DrawTextW(
                            hdc,
                            text_w.as_ptr(),
                            text_w.len() as i32,
                            &mut pill_rc,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        if !font.is_null() {
                            let _ = SelectObject(hdc, old_font);
                            let _ = DeleteObject(font.cast());
                        }
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
            }
            return 0;
        }
        _ => {}
    }
    // SAFETY: [Category 8 — FFI Boundary UB] Standard Win32 default window procedure fallback.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub(super) fn run_curtain_gui_thread(
    rx: mpsc::Receiver<CurtainThreadCmd>,
    desired_target: Arc<DesiredCurtainTarget>,
    on_local_exit: Arc<dyn Fn() + Send + Sync>,
) {
    let mut class_name: Vec<u16> = "IwrPrivacyCurtainOverlay".encode_utf16().collect();
    class_name.push(0);

    // SAFETY: [Category 8 — FFI Boundary UB] `GetStockObject(BLACK_BRUSH)` returns a static GDI brush.
    let black_brush: HBRUSH = unsafe { GetStockObject(BLACK_BRUSH) as HBRUSH };
    // SAFETY: [Category 4/8 — Uninitialized Memory & FFI] Zeroed `WNDCLASSEXW` with `cbSize` and valid
    // NUL-terminated `class_name` registered once for this thread's overlay windows.
    unsafe {
        let mut wc: WNDCLASSEXW = zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(curtain_wnd_proc);
        wc.hbrBackground = black_brush;
        wc.lpszClassName = class_name.as_ptr();
        let _ = RegisterClassExW(&wc);
    }

    let mut overlays: Vec<HWND> = Vec::new();
    let mut active = false;

    let apply_cmd = |cmd: CurtainThreadCmd, active: &mut bool, overlays: &mut Vec<HWND>| -> bool {
        match cmd {
            CurtainThreadCmd::SetEnabled {
                enabled: true,
                epoch,
                ack,
            } => {
                if !desired_target.should_apply_enable(epoch) {
                    if !desired_target.is_desired() {
                        *active = false;
                        reset_hud_state();
                        destroy_overlays(overlays);
                    }
                    if let Some(reply) = ack {
                        let _ = reply.send(false);
                    }
                    return true;
                }
                KEY_STATE.with(|st| st.borrow_mut().reset());
                LOCAL_EXIT_PENDING.with(|f| f.set(false));
                DISPLAY_CHANGE_PENDING.with(|f| f.set(false));
                reset_hud_state();
                let created = create_overlays(&class_name, overlays);
                if created {
                    CURTAIN_STARTED_AT.with(|s| s.set(Some(Instant::now())));
                }
                *active = created;
                if let Some(reply) = ack {
                    let _ = reply.send(created);
                }
                true
            }
            CurtainThreadCmd::SetEnabled {
                enabled: false,
                epoch,
                ack,
            } => {
                if !desired_target.should_apply_disable(epoch) {
                    if let Some(reply) = ack {
                        let _ = reply.send(*active);
                    }
                    return true;
                }
                *active = false;
                LOCAL_EXIT_PENDING.with(|f| f.set(false));
                DISPLAY_CHANGE_PENDING.with(|f| f.set(false));
                reset_hud_state();
                destroy_overlays(overlays);
                if let Some(reply) = ack {
                    let _ = reply.send(false);
                }
                true
            }
            CurtainThreadCmd::Shutdown => {
                *active = false;
                reset_hud_state();
                destroy_overlays(overlays);
                false
            }
        }
    };

    loop {
        if !active {
            match rx.recv() {
                Ok(cmd) => {
                    if !apply_cmd(cmd, &mut active, &mut overlays) {
                        return;
                    }
                }
                Err(_) => break,
            }
        } else {
            while let Ok(cmd) = rx.try_recv() {
                if !apply_cmd(cmd, &mut active, &mut overlays) {
                    return;
                }
            }
        }

        if !active {
            continue;
        }

        // SAFETY: [Category 8 — FFI Boundary UB] Standard Win32 message pump for current thread.
        unsafe {
            let mut msg: MSG = zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }

        if LOCAL_EXIT_PENDING.with(|flag| flag.replace(false)) {
            active = false;
            reset_hud_state();
            destroy_overlays(&mut overlays);
            on_local_exit();
            continue;
        }

        if DISPLAY_CHANGE_PENDING.with(|flag| flag.replace(false))
            && !create_overlays(&class_name, &mut overlays)
        {
            active = false;
            reset_hud_state();
            on_local_exit();
            continue;
        }

        if HUD_VISIBLE.with(|v| v.get())
            && HUD_DEADLINE.with(|d| d.get().is_some_and(|dl| Instant::now() >= dl))
        {
            HUD_VISIBLE.with(|v| v.set(false));
            HUD_DEADLINE.with(|d| d.set(None));
            HUD_REDRAW_PENDING.with(|p| p.set(true));
        }

        if let Some(started) = CURTAIN_STARTED_AT.with(|s| s.get()) {
            let next_step = started.elapsed().as_secs() / GUARDIAN_DRIFT_STEP_SECS;
            if DRIFT_STEP.with(|s| s.get()) != next_step {
                DRIFT_STEP.with(|s| s.set(next_step));
                HUD_REDRAW_PENDING.with(|p| p.set(true));
            }
        }

        if HUD_REDRAW_PENDING.with(|p| p.replace(false)) {
            for &hwnd in &overlays {
                if !hwnd.is_null() {
                    // SAFETY: [Category 8 — FFI] Invalidating owned overlay HWND on GUI thread.
                    unsafe {
                        let _ = InvalidateRect(hwnd, null(), 0);
                    }
                }
            }
        }

        match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(cmd) => {
                if !apply_cmd(cmd, &mut active, &mut overlays) {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    destroy_overlays(&mut overlays);
}
