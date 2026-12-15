use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, Once, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iwr_protocol::{Platform, SpecialAction};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA,
    ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, POINT,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Shutdown::LockWorkStation;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop,
    DESKTOP_CREATEMENU, DESKTOP_CREATEWINDOW, DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP,
    DESKTOP_WRITEOBJECTS, HDESK, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, GetCurrentThreadId, ResetEvent, WaitForSingleObject,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, MapVirtualKeyW, SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD,
    INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
    KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, VK_CAPITAL, VK_PAUSE,
    VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SetProcessDPIAware, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, XBUTTON1, XBUTTON2,
};

use crate::keymap::{
    build_win32_text_strokes_with, dom_code_to_win32, encode_ascii_vk_chord, special_action_chord,
    AsciiVkChord, Win32CharEncoding, Win32KeyStroke, WIN32_CAPS_LOCK_SCAN, WIN32_SHIFT_LEFT_SCAN,
};
use crate::{
    clamp_point_to_bounds, normalize_win32_axis, point_inside_bounds, win32_pen::Win32PenInjector,
    DisplayBounds, InputBackend, PenPhase, PenSample, RecordedInputOp,
};

const MAX_WHEEL_UNITS: i32 = 12_000;
const MAX_SEND_INPUT_BATCH: usize = 64;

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

static SESSION_LOCKED_HINT: AtomicBool = AtomicBool::new(false);

pub fn set_session_locked_hint(locked: bool) {
    SESSION_LOCKED_HINT.store(locked, Ordering::Release);
}

pub fn is_session_locked_hint() -> bool {
    SESSION_LOCKED_HINT.load(Ordering::Acquire)
}

pub fn ensure_caps_lock_off() {
    let _ = sync_thread_input_desktop();
    // SAFETY: `GetKeyState(VK_CAPITAL)` reads the active CapsLock toggle bit on the current desktop.
    let is_on = unsafe { (GetKeyState(i32::from(VK_CAPITAL)) & 1) != 0 };
    if !is_on {
        return;
    }
    let down = make_vk_scancode_input(VK_CAPITAL, WIN32_CAPS_LOCK_SCAN, true);
    let up = make_vk_scancode_input(VK_CAPITAL, WIN32_CAPS_LOCK_SCAN, false);
    send_inputs(&[down, up]);
    std::thread::sleep(Duration::from_millis(30));
}

pub struct Win32InputBackend {
    worker_fallback: bool,
    caps_lock_toggled: AtomicBool,
    pen: Win32PenInjector,
}

impl Default for Win32InputBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Win32InputBackend {
    pub fn new() -> Self {
        ensure_per_monitor_dpi_aware();
        Self {
            worker_fallback: true,
            caps_lock_toggled: AtomicBool::new(false),
            pen: Win32PenInjector::new(),
        }
    }

    pub fn new_without_worker_fallback() -> Self {
        ensure_per_monitor_dpi_aware();
        Self {
            worker_fallback: false,
            caps_lock_toggled: AtomicBool::new(false),
            pen: Win32PenInjector::new(),
        }
    }

    fn should_prefer_worker(&self) -> bool {
        self.worker_fallback && (is_session_locked_hint() || !sync_thread_input_desktop())
    }

    fn restore_caps_lock_if_toggled(&self) {
        if !self.caps_lock_toggled.swap(false, Ordering::AcqRel) {
            return;
        }
        // SAFETY: `GetKeyState(VK_CAPITAL)` reads the active CapsLock toggle bit.
        let is_on = unsafe { (GetKeyState(i32::from(VK_CAPITAL)) & 1) != 0 };
        if !is_on {
            return;
        }
        if self.should_prefer_worker() {
            let down_ok = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "kind": "key",
                    "code": "CapsLock",
                    "down": true,
                }),
                false,
            );
            let up_ok = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "kind": "key",
                    "code": "CapsLock",
                    "down": false,
                }),
                false,
            );
            if down_ok && up_ok {
                return;
            }
            if !sync_thread_input_desktop() {
                return;
            }
        }
        if let (Some(down_in), Some(up_in)) = (
            make_scancode_input("CapsLock", true),
            make_scancode_input("CapsLock", false),
        ) {
            send_inputs(&[down_in, up_in]);
        }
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
    // SAFETY: `handle` was opened with `FILE_FLAG_OVERLAPPED`; `ov` and `buf` live until completion/cancel.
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
        // SAFETY: `handle` is an overlapped Named Pipe handle and `bytes` is valid until completion/cancel.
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
    let ok = serde_json::from_slice::<serde_json::Value>(&line)
        .ok()
        .and_then(|v| v.get("ok").and_then(|b| b.as_bool()))
        == Some(true);
    line.fill(0);
    ok
}

struct PersistentWorkerPipe {
    sid: u32,
    handle: isize,
}

impl Drop for PersistentWorkerPipe {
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

static WORKER_INPUT_PIPE: Mutex<Option<PersistentWorkerPipe>> = Mutex::new(None);
static PENDING_MOUSE_MOVE: Mutex<Option<(u32, serde_json::Value)>> = Mutex::new(None);

fn send_on_persistent_pipe(
    slot: &mut Option<PersistentWorkerPipe>,
    sid: u32,
    payload: &serde_json::Value,
) -> bool {
    let Ok(mut bytes) = serde_json::to_vec(payload) else {
        return false;
    };
    bytes.push(b'\n');

    let worker_pipe = format!(r"\\.\pipe\iwr-winlogon-worker-{sid}");
    let mut succeeded = false;
    for attempt in 0..2 {
        let need_open = match slot.as_ref() {
            Some(p) => p.sid != sid || p.handle == 0,
            None => true,
        };
        if need_open {
            *slot = None;
            let handle = match open_pipe_client(&worker_pipe, 30) {
                Some(h) => h,
                None => {
                    if attempt > 0 || !ensure_winlogon_worker_throttled(sid) {
                        break;
                    }
                    let Some(h) = open_pipe_client(&worker_pipe, 150) else {
                        break;
                    };
                    h
                }
            };
            *slot = Some(PersistentWorkerPipe {
                sid,
                handle: handle as isize,
            });
        }

        let handle = slot
            .as_ref()
            .map(|p| p.handle as HANDLE)
            .unwrap_or(null_mut());
        if handle.is_null() {
            *slot = None;
            continue;
        }
        if pipe_write_all(handle, &bytes) {
            if let Some(mut line) = read_pipe_json_line(handle) {
                let ack = serde_json::from_slice::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|v| v.get("ok").and_then(|b| b.as_bool()))
                    == Some(true);
                line.fill(0);
                succeeded = ack;
                break;
            }
        }
        // Pipe write or read failed (broken/closed); drop and retry once.
        *slot = None;
    }
    bytes.fill(0);
    succeeded
}

fn try_forward_input_to_worker(payload: serde_json::Value, coalesce_move: bool) -> bool {
    let Some(sid) = current_wts_session_id() else {
        return false;
    };
    if coalesce_move {
        let mut guard = match WORKER_INPUT_PIPE.try_lock() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let mut pending = PENDING_MOUSE_MOVE.lock().unwrap_or_else(|e| e.into_inner());
                *pending = Some((sid, payload));
                return true;
            }
        };
        {
            // This fresh move supersedes any earlier queued move.
            let mut pending = PENDING_MOUSE_MOVE.lock().unwrap_or_else(|e| e.into_inner());
            *pending = None;
        }
        let mut ok = send_on_persistent_pipe(&mut guard, sid, &payload);
        loop {
            let next = {
                let mut pending = PENDING_MOUSE_MOVE.lock().unwrap_or_else(|e| e.into_inner());
                pending.take()
            };
            let Some((next_sid, next_payload)) = next else {
                break;
            };
            ok = send_on_persistent_pipe(&mut guard, next_sid, &next_payload);
        }
        return ok;
    }

    let mut guard = WORKER_INPUT_PIPE.lock().unwrap_or_else(|e| e.into_inner());
    let pending_move = {
        let mut pending = PENDING_MOUSE_MOVE.lock().unwrap_or_else(|e| e.into_inner());
        pending.take()
    };
    if let Some((move_sid, move_payload)) = pending_move {
        let _ = send_on_persistent_pipe(&mut guard, move_sid, &move_payload);
    }
    send_on_persistent_pipe(&mut guard, sid, &payload)
}

fn send_inputs(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    let _ = sync_thread_input_desktop();
    // SAFETY: `inputs` is a contiguous slice of valid Win32 `INPUT` records.
    unsafe {
        let _ = SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        );
    }
}

fn make_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_keyboard_input(scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_vk_input(vk: u16, down: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if down { 0 } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_vk_scancode_input(vk: u16, scan: u16, down: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: if down { 0 } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn make_scancode_input(code: &str, down: bool) -> Option<INPUT> {
    if code == "Pause" {
        return Some(make_vk_input(VK_PAUSE, down));
    }
    let mapping = dom_code_to_win32(code)?;
    let mut flags = KEYEVENTF_SCANCODE;
    if mapping.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    Some(make_keyboard_input(mapping.scan, flags))
}

fn resolve_win32_char_encoding(ch: char) -> Win32CharEncoding {
    if let Ok(unit) = u16::try_from(ch as u32) {
        // SAFETY: `VkKeyScanW` queries the active keyboard layout with no pointer arguments.
        let mapped = unsafe { VkKeyScanW(unit) };
        if mapped != -1 {
            let raw = mapped as u16;
            let vk = raw & 0x00ff;
            let shift_state = (raw >> 8) & 0x00ff;
            if vk != 0 && vk != 0xff {
                if (shift_state & 0x06) != 0 {
                    // Character requires Ctrl/Alt (e.g. AltGr); fall back to Unicode input.
                    return Win32CharEncoding::Unicode;
                }
                let shift = (shift_state & 0x01) != 0;
                // SAFETY: `MapVirtualKeyW` maps a virtual-key code to a hardware scancode.
                let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) as u16 };
                let resolved_scan = if scan != 0 {
                    scan
                } else {
                    encode_ascii_vk_chord(ch).map_or(0, |c| c.scan)
                };
                return Win32CharEncoding::VkChord(AsciiVkChord {
                    vk,
                    scan: resolved_scan,
                    shift,
                });
            }
        }
    }
    if let Some(chord) = encode_ascii_vk_chord(ch) {
        return Win32CharEncoding::VkChord(chord);
    }
    Win32CharEncoding::Unicode
}

fn build_type_text_batches(text: &str) -> Vec<Vec<INPUT>> {
    // SAFETY: `MapVirtualKeyW` queries hardware scancode for `VK_SHIFT`.
    let shift_scan = unsafe {
        let s = MapVirtualKeyW(u32::from(VK_SHIFT), MAPVK_VK_TO_VSC) as u16;
        if s != 0 {
            s
        } else {
            WIN32_SHIFT_LEFT_SCAN
        }
    };
    let stroke_batches = build_win32_text_strokes_with(
        text,
        MAX_SEND_INPUT_BATCH,
        shift_scan,
        resolve_win32_char_encoding,
    );
    stroke_batches
        .into_iter()
        .map(|batch| {
            batch
                .into_iter()
                .map(|stroke| match stroke {
                    Win32KeyStroke::Scancode {
                        scan,
                        extended,
                        down,
                    } => {
                        let mut flags = KEYEVENTF_SCANCODE;
                        if extended {
                            flags |= KEYEVENTF_EXTENDEDKEY;
                        }
                        if !down {
                            flags |= KEYEVENTF_KEYUP;
                        }
                        make_keyboard_input(scan, flags)
                    }
                    Win32KeyStroke::Vk { vk, scan, down } => make_vk_scancode_input(vk, scan, down),
                    Win32KeyStroke::Unicode { unit, down } => {
                        let flags = if down {
                            KEYEVENTF_UNICODE
                        } else {
                            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                        };
                        make_keyboard_input(unit, flags)
                    }
                })
                .collect()
        })
        .collect()
}

fn query_virtual_screen_bounds() -> DisplayBounds {
    // SAFETY: `GetSystemMetrics` reads standard Win32 virtual screen metrics.
    unsafe {
        DisplayBounds {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

fn make_mouse_button_input(button: u8, down: bool) -> Option<INPUT> {
    let (flags, data) = match (button, down) {
        (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (0, false) => (MOUSEEVENTF_LEFTUP, 0),
        (1, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (1, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (2, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (2, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (3, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON1)),
        (3, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
        (4, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON2)),
        (4, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
        _ => return None,
    };
    Some(make_mouse_input(0, 0, data, flags))
}

impl InputBackend for Win32InputBackend {
    fn move_abs(&self, x: i32, y: i32, virtual_bounds: DisplayBounds) {
        ensure_per_monitor_dpi_aware();
        let os_bounds = query_virtual_screen_bounds();
        let vb = if os_bounds.width > 0 && os_bounds.height > 0 {
            os_bounds
        } else {
            virtual_bounds
        };
        if self.should_prefer_worker() {
            let forwarded = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "kind": "move_abs",
                    "x": x,
                    "y": y,
                    "screen_x": vb.x,
                    "screen_y": vb.y,
                    "width": vb.width,
                    "height": vb.height,
                }),
                true,
            );
            if forwarded || !sync_thread_input_desktop() {
                return;
            }
        }
        let nx = normalize_win32_axis(x, vb.x, vb.width);
        let ny = normalize_win32_axis(y, vb.y, vb.height);
        let input = make_mouse_input(
            nx,
            ny,
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        );
        send_inputs(&[input]);
    }

    fn move_rel(&self, dx: i32, dy: i32) {
        if self.should_prefer_worker() {
            let forwarded = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "kind": "move_rel",
                    "dx": dx,
                    "dy": dy,
                }),
                true,
            );
            if forwarded || !sync_thread_input_desktop() {
                return;
            }
        }
        let input = make_mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE);
        send_inputs(&[input]);
    }

    fn move_rel_clamped(
        &self,
        dx: i32,
        dy: i32,
        clamp_bounds: Option<DisplayBounds>,
        virtual_bounds: DisplayBounds,
    ) {
        let Some(bounds) = clamp_bounds.filter(|b| b.width > 0 && b.height > 0) else {
            self.move_rel(dx, dy);
            return;
        };
        if self.should_prefer_worker() {
            self.move_rel(dx, dy);
            return;
        }
        let mut pt: POINT = unsafe { zeroed() };
        // SAFETY: `pt` is valid stack storage for `GetCursorPos`.
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            let next_x = pt.x.saturating_add(dx);
            let next_y = pt.y.saturating_add(dy);
            let (cx, cy) = clamp_point_to_bounds(next_x, next_y, bounds);
            if !point_inside_bounds(pt.x, pt.y, bounds) || (cx, cy) != (next_x, next_y) {
                self.move_abs(cx, cy, virtual_bounds);
                return;
            }
        }
        let input = make_mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE);
        send_inputs(&[input]);
    }

    fn mouse_button(&self, button: u8, down: bool) {
        if let Some(input) = make_mouse_button_input(button, down) {
            if self.should_prefer_worker() {
                let forwarded = try_forward_input_to_worker(
                    serde_json::json!({
                        "op": "input",
                        "kind": "mouse_btn",
                        "button": button,
                        "down": down,
                    }),
                    false,
                );
                if forwarded || !sync_thread_input_desktop() {
                    return;
                }
            }
            send_inputs(&[input]);
        }
    }

    fn wheel(&self, dx: i32, dy: i32) {
        if self.should_prefer_worker() {
            let forwarded = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "kind": "wheel",
                    "dx": dx,
                    "dy": dy,
                }),
                false,
            );
            if forwarded || !sync_thread_input_desktop() {
                return;
            }
        }
        let mut batch = Vec::with_capacity(2);
        let v = dy.clamp(-MAX_WHEEL_UNITS, MAX_WHEEL_UNITS);
        let h = dx.clamp(-MAX_WHEEL_UNITS, MAX_WHEEL_UNITS);
        if v != 0 {
            batch.push(make_mouse_input(0, 0, v as u32, MOUSEEVENTF_WHEEL));
        }
        if h != 0 {
            batch.push(make_mouse_input(0, 0, h as u32, MOUSEEVENTF_HWHEEL));
        }
        send_inputs(&batch);
    }

    fn key(&self, code: &str, down: bool) {
        if let Some(input) = make_scancode_input(code, down) {
            if code == "CapsLock" && down {
                let _ = self.caps_lock_toggled.fetch_nand(true, Ordering::AcqRel);
            }
            if self.should_prefer_worker() {
                let forwarded = try_forward_input_to_worker(
                    serde_json::json!({
                        "op": "input",
                        "kind": "key",
                        "code": code,
                        "down": down,
                    }),
                    false,
                );
                if forwarded || !sync_thread_input_desktop() {
                    return;
                }
            }
            send_inputs(&[input]);
        }
    }

    fn type_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.should_prefer_worker() {
            let forwarded = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "kind": "type_text",
                    "text": text,
                }),
                false,
            );
            if forwarded || !sync_thread_input_desktop() {
                return;
            }
        }
        for batch in build_type_text_batches(text) {
            send_inputs(&batch);
        }
    }

    fn pen_event(&self, sample: PenSample, display: DisplayBounds, virtual_bounds: DisplayBounds) {
        ensure_per_monitor_dpi_aware();
        if self.should_prefer_worker() {
            let coalesce = matches!(sample.phase, PenPhase::Hover | PenPhase::Move);
            let forwarded = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "event": RecordedInputOp::Pen {
                        sample,
                        display,
                        virtual_bounds,
                    },
                }),
                coalesce,
            );
            if forwarded || !sync_thread_input_desktop() {
                return;
            }
        }
        let _ = sync_thread_input_desktop();
        if self.pen.inject(sample) {
            return;
        }
        let button = if sample.barrel { 2 } else { 0 };
        match sample.phase {
            PenPhase::Hover | PenPhase::Move => {
                self.move_abs(sample.x, sample.y, virtual_bounds);
            }
            PenPhase::Down => {
                self.move_abs(sample.x, sample.y, virtual_bounds);
                self.mouse_button(button, true);
            }
            PenPhase::Up | PenPhase::Cancel => {
                self.mouse_button(button, false);
            }
        }
    }

    fn special(&self, action: SpecialAction) {
        if action == SpecialAction::LockScreen {
            // SAFETY: `LockWorkStation` takes no pointers and locks the interactive session.
            let ok = unsafe { LockWorkStation() };
            if ok != 0 {
                return;
            }
        }
        if self.should_prefer_worker() {
            let forwarded = try_forward_input_to_worker(
                serde_json::json!({
                    "op": "input",
                    "kind": "special",
                    "action": action,
                }),
                false,
            );
            if forwarded || !sync_thread_input_desktop() {
                return;
            }
        }
        let chord = special_action_chord(Platform::Windows, action);
        let mut batch = Vec::with_capacity(chord.len() * 2);
        for &code in chord {
            if let Some(inp) = make_scancode_input(code, true) {
                batch.push(inp);
            }
        }
        for &code in chord.iter().rev() {
            if let Some(inp) = make_scancode_input(code, false) {
                batch.push(inp);
            }
        }
        send_inputs(&batch);
    }

    fn reset_caps_lock(&self) {
        self.restore_caps_lock_if_toggled();
    }

    fn ensure_caps_lock_off(&self) {
        if !self.worker_fallback || !is_session_locked_hint() || sync_thread_input_desktop() {
            ensure_caps_lock_off();
        }
    }

    fn reset_state(&self) {
        self.pen.reset();
        self.restore_caps_lock_if_toggled();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_scancode_input_sets_extended_and_keyup_flags_accurately() {
        let a_down = make_scancode_input("KeyA", true).expect("KeyA down");
        assert_eq!(a_down.r#type, INPUT_KEYBOARD);
        unsafe {
            assert_eq!(a_down.Anonymous.ki.wVk, 0);
            assert_eq!(a_down.Anonymous.ki.wScan, 0x1e);
            assert_eq!(a_down.Anonymous.ki.dwFlags, KEYEVENTF_SCANCODE);
        }

        let a_up = make_scancode_input("KeyA", false).expect("KeyA up");
        unsafe {
            assert_eq!(a_up.Anonymous.ki.wScan, 0x1e);
            assert_eq!(
                a_up.Anonymous.ki.dwFlags,
                KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP
            );
        }

        let up_down = make_scancode_input("ArrowUp", true).expect("ArrowUp down");
        unsafe {
            assert_eq!(up_down.Anonymous.ki.wScan, 0x48);
            assert_eq!(
                up_down.Anonymous.ki.dwFlags,
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY
            );
        }

        let up_up = make_scancode_input("ArrowUp", false).expect("ArrowUp up");
        unsafe {
            assert_eq!(up_up.Anonymous.ki.wScan, 0x48);
            assert_eq!(
                up_up.Anonymous.ki.dwFlags,
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
            );
        }

        let pause_down = make_scancode_input("Pause", true).expect("Pause down");
        let pause_up = make_scancode_input("Pause", false).expect("Pause up");
        let numlock_down = make_scancode_input("NumLock", true).expect("NumLock down");
        unsafe {
            assert_eq!(pause_down.Anonymous.ki.wVk, VK_PAUSE);
            assert_eq!(pause_down.Anonymous.ki.wScan, 0);
            assert_eq!(pause_down.Anonymous.ki.dwFlags, 0);
            assert_eq!(pause_up.Anonymous.ki.wVk, VK_PAUSE);
            assert_eq!(pause_up.Anonymous.ki.wScan, 0);
            assert_eq!(pause_up.Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(numlock_down.Anonymous.ki.wScan, 0x45);
            assert_eq!(
                numlock_down.Anonymous.ki.dwFlags,
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY
            );
        }

        assert!(make_scancode_input("NotARealDomCode", true).is_none());
    }

    #[test]
    fn build_type_text_batches_chunks_at_64_inputs_and_preserves_surrogate_pairs() {
        // 31 ASCII chars (62 INPUTs) + 1 emoji (2 UTF-16 surrogates = 4 INPUTs) + 40 ASCII chars:
        // The emoji must start in batch 2 so its surrogate pair is never split across batches!
        let mut text = "a".repeat(31);
        text.push('🚀');
        text.push_str(&"b".repeat(40));

        let batches = build_type_text_batches(&text);
        assert_eq!(batches.len(), 3);
        assert!(batches
            .iter()
            .all(|b| !b.is_empty() && b.len() <= MAX_SEND_INPUT_BATCH));
        // Batch 1 holds the 31 ASCII chars (62 INPUTs).
        assert_eq!(batches[0].len(), 62);
        // Batch 2 starts with the complete 2-unit surrogate pair (4 INPUTs) + 30 'b's (60 INPUTs) = 64 INPUTs.
        assert_eq!(batches[1].len(), 64);
        unsafe {
            assert_eq!(batches[1][0].Anonymous.ki.wScan, 0xd83d);
            assert_eq!(batches[1][1].Anonymous.ki.wScan, 0xd83d);
            assert_eq!(batches[1][2].Anonymous.ki.wScan, 0xde80);
            assert_eq!(batches[1][3].Anonymous.ki.wScan, 0xde80);
        }
        // Batch 3 holds the remaining 10 'b's (20 INPUTs).
        assert_eq!(batches[2].len(), 20);
    }

    #[test]
    fn build_type_text_batches_uses_vk_events_for_ascii_passwords() {
        let batches = build_type_text_batches("Abc!@#123_+");
        assert_eq!(batches.len(), 1);
        for inp in &batches[0] {
            unsafe {
                assert_eq!(
                    inp.Anonymous.ki.dwFlags & KEYEVENTF_UNICODE,
                    0,
                    "printable ASCII must not emit KEYEVENTF_UNICODE"
                );
                assert_ne!(inp.Anonymous.ki.wVk, 0, "must populate hardware wVk");
            }
        }
    }

    #[test]
    fn mouse_button_mapping_covers_0_through_4_and_ignores_out_of_range() {
        let cases = [
            (0u8, true, MOUSEEVENTF_LEFTDOWN, 0u32),
            (0, false, MOUSEEVENTF_LEFTUP, 0),
            (1, true, MOUSEEVENTF_MIDDLEDOWN, 0),
            (1, false, MOUSEEVENTF_MIDDLEUP, 0),
            (2, true, MOUSEEVENTF_RIGHTDOWN, 0),
            (2, false, MOUSEEVENTF_RIGHTUP, 0),
            (3, true, MOUSEEVENTF_XDOWN, u32::from(XBUTTON1)),
            (3, false, MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
            (4, true, MOUSEEVENTF_XDOWN, u32::from(XBUTTON2)),
            (4, false, MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
        ];
        for (button, down, expected_flags, expected_data) in cases {
            let inp = make_mouse_button_input(button, down)
                .unwrap_or_else(|| panic!("button {button} down={down} should map"));
            assert_eq!(inp.r#type, INPUT_MOUSE);
            unsafe {
                assert_eq!(inp.Anonymous.mi.dwFlags, expected_flags);
                assert_eq!(inp.Anonymous.mi.mouseData, expected_data);
            }
        }

        assert!(make_mouse_button_input(5, true).is_none());
        assert!(make_mouse_button_input(5, false).is_none());
        assert!(make_mouse_button_input(255, true).is_none());

        // Calling backend with out-of-range button is a safe no-op (never calls SendInput).
        let backend = Win32InputBackend::new();
        backend.mouse_button(5, true);
        backend.mouse_button(255, false);
    }

    #[test]
    fn query_virtual_screen_bounds_returns_positive_extent() {
        ensure_per_monitor_dpi_aware();
        let bounds = query_virtual_screen_bounds();
        assert!(bounds.width > 0, "virtual screen width must be positive");
        assert!(bounds.height > 0, "virtual screen height must be positive");
    }
}
