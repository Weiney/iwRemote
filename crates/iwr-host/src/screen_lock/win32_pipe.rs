#[cfg(any(windows, test))]
use std::time::Duration;

#[cfg(any(windows, test))]
use iwr_input::InputBackend;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServicePipeAction {
    Wake {
        session_id: Option<u32>,
    },
    WakeAndDismissCurtain {
        session_id: Option<u32>,
    },
    Unlock {
        password: String,
        session_id: Option<u32>,
    },
    EnsureWorker {
        session_id: Option<u32>,
    },
}

pub fn parse_service_pipe_request(raw: &[u8]) -> Result<ServicePipeAction, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RawServicePipeReq {
        #[serde(default)]
        op: Option<String>,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        session_id: Option<u32>,
    }

    let mut req: RawServicePipeReq =
        serde_json::from_slice(raw).map_err(|e| format!("invalid request JSON: {e}"))?;
    let zeroize_opt_pw = |opt_pw: Option<String>| {
        if let Some(mut pw) = opt_pw {
            // SAFETY: Overwriting UTF-8 bytes with ASCII NUL preserves valid UTF-8 before clear.
            unsafe {
                pw.as_bytes_mut().fill(0);
            }
            pw.clear();
        }
    };
    match req.op.as_deref() {
        Some("wake") => {
            zeroize_opt_pw(req.password.take());
            Ok(ServicePipeAction::Wake {
                session_id: req.session_id,
            })
        }
        Some("wake_and_dismiss_curtain") => {
            zeroize_opt_pw(req.password.take());
            Ok(ServicePipeAction::WakeAndDismissCurtain {
                session_id: req.session_id,
            })
        }
        Some("ensure-worker") => {
            zeroize_opt_pw(req.password.take());
            Ok(ServicePipeAction::EnsureWorker {
                session_id: req.session_id,
            })
        }
        Some("unlock") | None => match req.password.take() {
            Some(password) => Ok(ServicePipeAction::Unlock {
                password,
                session_id: req.session_id,
            }),
            None => Err("missing password for unlock request".to_string()),
        },
        Some(other) => {
            zeroize_opt_pw(req.password.take());
            Err(format!("unsupported pipe op: {other}"))
        }
    }
}

#[cfg(any(windows, test))]
pub(super) fn drive_win32_unlock_sequence_with<FWinlogon, FSync, FCaps, FSleep>(
    password: &str,
    input: &dyn InputBackend,
    mut is_winlogon_fn: FWinlogon,
    mut sync_desktop_fn: FSync,
    mut ensure_caps_off_fn: FCaps,
    mut sleep_fn: FSleep,
) where
    FWinlogon: FnMut() -> bool,
    FSync: FnMut() -> bool,
    FCaps: FnMut(),
    FSleep: FnMut(Duration),
{
    let _ = sync_desktop_fn();
    if !is_winlogon_fn() {
        // Never send Escape here: on Windows 10/11 LockApp, Space lifts the Clock Curtain
        // to reveal LogonUI without closing an already-focused <PasswordBox>.
        input.key("Space", true);
        input.key("Space", false);

        let mut elapsed_ms = 0u64;
        let mut sent_second_space = false;
        let mut switched = false;
        while elapsed_ms < 1800 {
            sleep_fn(Duration::from_millis(75));
            elapsed_ms += 75;
            if is_winlogon_fn() {
                let _ = sync_desktop_fn();
                sleep_fn(Duration::from_millis(240));
                switched = true;
                break;
            }
            if !sent_second_space && elapsed_ms >= 750 {
                sent_second_space = true;
                input.key("Space", true);
                input.key("Space", false);
            }
        }
        if !switched {
            let _ = sync_desktop_fn();
        }
    } else {
        let _ = sync_desktop_fn();
        sleep_fn(Duration::from_millis(80));
    }

    ensure_caps_off_fn();

    input.key("ControlLeft", true);
    input.key("KeyA", true);
    input.key("KeyA", false);
    input.key("ControlLeft", false);
    sleep_fn(Duration::from_millis(40));
    input.key("Backspace", true);
    input.key("Backspace", false);
    sleep_fn(Duration::from_millis(50));

    let mut buf = [0u8; 4];
    for ch in password.chars() {
        input.type_text(ch.encode_utf8(&mut buf));
        sleep_fn(Duration::from_millis(18));
    }
    sleep_fn(Duration::from_millis(40));
    input.key("Enter", true);
    input.key("Enter", false);
}

#[cfg(any(windows, test))]
#[allow(dead_code)]
pub(super) fn drive_win32_unlock_sequence(
    password: &str,
    input: &dyn InputBackend,
    sleep_fn: fn(Duration),
) {
    drive_win32_unlock_sequence_with(
        password,
        input,
        || false,
        || true,
        || input.ensure_caps_lock_off(),
        sleep_fn,
    );
}

#[cfg(windows)]
mod os {
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use iwr_input::InputBackend;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FlushFileBuffers, ReadFile, WriteFile, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Power::{
        PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired,
        PowerRequestSystemRequired, PowerSetRequest, SetThreadExecutionState, ES_DISPLAY_REQUIRED,
        ES_SYSTEM_REQUIRED,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SC_MONITORPOWER, SMTO_ABORTIFHUNG, WM_SYSCOMMAND,
    };

    use super::super::win32::{is_winlogon_desktop, to_wide_nul, UNLOCK_PIPE_NAME};
    use super::drive_win32_unlock_sequence_with;

    const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
    const WAKE_HOLD_DURATION: Duration = Duration::from_secs(2);

    pub(in super::super) struct Win32PowerRequest {
        handle: isize,
        active: bool,
    }

    impl Win32PowerRequest {
        pub(in super::super) fn create(reason: &str) -> Option<Self> {
            let mut reason_w = to_wide_nul(reason);
            let ctx = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: reason_w.as_mut_ptr(),
                },
            };
            // SAFETY: `reason_w` stays alive and NUL-terminated for the duration of `PowerCreateRequest`.
            let handle = unsafe { PowerCreateRequest(&ctx) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self {
                    handle: handle as isize,
                    active: false,
                })
            }
        }

        pub(in super::super) fn set_active(&mut self, active: bool) {
            if self.active == active {
                return;
            }
            let h = self.handle as HANDLE;
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                self.active = false;
                return;
            }
            // SAFETY: `h` is a valid non-null handle created by `PowerCreateRequest`.
            unsafe {
                if active {
                    let _ = PowerSetRequest(h, PowerRequestSystemRequired);
                    let _ = PowerSetRequest(h, PowerRequestDisplayRequired);
                } else {
                    let _ = PowerClearRequest(h, PowerRequestDisplayRequired);
                    let _ = PowerClearRequest(h, PowerRequestSystemRequired);
                }
            }
            self.active = active;
        }
    }

    impl Drop for Win32PowerRequest {
        fn drop(&mut self) {
            self.set_active(false);
            let h = self.handle as HANDLE;
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                // SAFETY: `self` exclusively owns `h` from `PowerCreateRequest`.
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
            self.handle = 0;
        }
    }

    struct WakeHoldState {
        until: Option<Instant>,
        power_req: Option<Win32PowerRequest>,
    }

    struct WakeHoldWorker {
        state: Mutex<WakeHoldState>,
        cv: Condvar,
    }

    static WAKE_HOLD_WORKER: OnceLock<Option<Arc<WakeHoldWorker>>> = OnceLock::new();

    fn wake_hold_worker() -> Option<&'static Arc<WakeHoldWorker>> {
        WAKE_HOLD_WORKER
            .get_or_init(|| {
                let shared = Arc::new(WakeHoldWorker {
                    state: Mutex::new(WakeHoldState {
                        until: None,
                        power_req: None,
                    }),
                    cv: Condvar::new(),
                });
                let bg = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name("iwr-win32-wake-hold".to_string())
                    .spawn(move || loop {
                        let mut guard = bg.state.lock().unwrap_or_else(|e| e.into_inner());
                        while guard.until.is_none() {
                            guard = bg.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                        loop {
                            let Some(deadline) = guard.until else {
                                break;
                            };
                            let now = Instant::now();
                            if now >= deadline {
                                guard.until = None;
                                let req = guard.power_req.take();
                                drop(guard);
                                drop(req);
                                break;
                            }
                            let (next_guard, _) = bg
                                .cv
                                .wait_timeout(guard, deadline.saturating_duration_since(now))
                                .unwrap_or_else(|e| e.into_inner());
                            guard = next_guard;
                        }
                    })
                    .ok()?;
                Some(shared)
            })
            .as_ref()
    }

    fn pulse_display_wake_hold() {
        let deadline = Instant::now() + WAKE_HOLD_DURATION;
        if let Some(worker) = wake_hold_worker() {
            let mut guard = worker.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.power_req.is_none() {
                let mut req = Win32PowerRequest::create("iwRemote display wake");
                if let Some(ref mut r) = req {
                    r.set_active(true);
                }
                guard.power_req = req;
            } else if let Some(ref mut r) = guard.power_req {
                r.set_active(true);
            }
            guard.until = Some(deadline);
            worker.cv.notify_all();
        }
    }

    pub fn perform_win32_unlock_on_current_thread(password: &str) -> Result<(), String> {
        if !iwr_input::win32::sync_thread_input_desktop() {
            return Err("failed to attach thread to active input desktop".to_string());
        }
        let backend = iwr_input::win32::Win32InputBackend::new_without_worker_fallback();
        inject_unlock_sequence(password, &backend);
        Ok(())
    }

    pub fn perform_win32_wake_on_current_thread() -> Result<(), String> {
        if !wake_display_local() {
            return Err("failed to attach thread to active input desktop".to_string());
        }
        Ok(())
    }

    pub(in super::super) fn wake_display_local() -> bool {
        // Hold PowerRequestDisplayRequired + PowerRequestSystemRequired for 2s so Modern Standby /
        // VIDEOCONLOCK finishes powering the panel back on even while the session is locked.
        pulse_display_wake_hold();
        // SAFETY: [Category 8 — FFI Boundary UB] Requests display/system wake state on the current
        // worker thread and broadcasts `SC_MONITORPOWER (-1)` with an abort timeout.
        unsafe {
            let _ = SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SYSCOMMAND,
                SC_MONITORPOWER as usize,
                -1isize,
                SMTO_ABORTIFHUNG,
                200,
                null_mut(),
            );
        }
        if !iwr_input::win32::sync_thread_input_desktop() {
            return false;
        }
        let inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 1,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: -1,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_MOVE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];
        // SAFETY: [Category 8 — FFI Boundary UB] `inputs` is a contiguous 2-element stack array of `INPUT`.
        unsafe {
            let _ = SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<INPUT>() as i32,
            );
        }
        true
    }

    pub(in super::super) fn inject_unlock_sequence(password: &str, input: &dyn InputBackend) {
        let _ = wake_display_local();
        drive_win32_unlock_sequence_with(
            password,
            input,
            is_winlogon_desktop,
            iwr_input::win32::sync_thread_input_desktop,
            iwr_input::win32::ensure_caps_lock_off,
            std::thread::sleep,
        );
    }

    fn send_pipe_payload(mut payload: Vec<u8>) -> Result<(), String> {
        let pipe_w = to_wide_nul(UNLOCK_PIPE_NAME);
        // SAFETY: [Category 8 — FFI Boundary UB] Connects to local service Named Pipe and closes handle before returning.
        let handle = unsafe {
            let mut h = CreateFileW(
                pipe_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if h == INVALID_HANDLE_VALUE && GetLastError() == ERROR_PIPE_BUSY {
                let _ = WaitNamedPipeW(pipe_w.as_ptr(), 1000);
                h = CreateFileW(
                    pipe_w.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                );
            }
            h
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            payload.fill(0);
            return Err("failed to connect to iwRemoteService unlock pipe".to_string());
        }

        let mut written: u32 = 0;
        let write_ok = unsafe {
            WriteFile(
                handle,
                payload.as_ptr(),
                payload.len() as u32,
                &mut written,
                null_mut(),
            )
        };
        let payload_len = payload.len();
        payload.fill(0);
        if write_ok == 0 || written as usize != payload_len {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err("failed writing request to service pipe".to_string());
        }
        unsafe {
            let _ = FlushFileBuffers(handle);
        }

        let mut resp_buf = [0u8; 512];
        let mut read_len: u32 = 0;
        let read_ok = unsafe {
            ReadFile(
                handle,
                resp_buf.as_mut_ptr(),
                resp_buf.len() as u32,
                &mut read_len,
                null_mut(),
            )
        };
        unsafe {
            let _ = CloseHandle(handle);
        }
        if read_ok == 0 || read_len == 0 {
            return Err("failed reading response from service pipe".to_string());
        }
        let val: serde_json::Value = serde_json::from_slice(&resp_buf[..read_len as usize])
            .map_err(|e| format!("invalid service pipe response: {e}"))?;
        if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            Ok(())
        } else {
            Err(val
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("service request failed")
                .to_string())
        }
    }

    fn current_process_session_id() -> Option<u32> {
        let mut sid: u32 = 0;
        // SAFETY: `ProcessIdToSessionId` writes current process WTS session ID.
        let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut sid) };
        if ok != 0 && sid != 0 {
            Some(sid)
        } else {
            None
        }
    }

    pub(in super::super) fn send_pipe_unlock_request(password: &str) -> Result<(), String> {
        let mut body = serde_json::json!({ "password": password });
        if let Some(sid) = current_process_session_id() {
            body["sessionId"] = serde_json::json!(sid);
        }
        let mut payload = serde_json::to_vec(&body)
            .map_err(|e| format!("failed serializing unlock request: {e}"))?;
        payload.push(b'\n');
        send_pipe_payload(payload)
    }

    pub(in super::super) fn send_pipe_wake_request() -> Result<(), String> {
        let mut body = serde_json::json!({ "op": "wake" });
        if let Some(sid) = current_process_session_id() {
            body["sessionId"] = serde_json::json!(sid);
        }
        let mut payload = serde_json::to_vec(&body)
            .map_err(|e| format!("failed serializing wake request: {e}"))?;
        payload.push(b'\n');
        send_pipe_payload(payload)
    }

    pub(in super::super) fn send_pipe_wake_and_dismiss_curtain_request() -> Result<(), String> {
        let mut body = serde_json::json!({ "op": "wake_and_dismiss_curtain" });
        if let Some(sid) = current_process_session_id() {
            body["sessionId"] = serde_json::json!(sid);
        }
        let mut payload = serde_json::to_vec(&body)
            .map_err(|e| format!("failed serializing wake_and_dismiss_curtain request: {e}"))?;
        payload.push(b'\n');
        send_pipe_payload(payload)
    }
}

#[cfg(windows)]
pub(super) use os::{
    inject_unlock_sequence, send_pipe_unlock_request, send_pipe_wake_and_dismiss_curtain_request,
    send_pipe_wake_request, wake_display_local, Win32PowerRequest,
};
#[cfg(windows)]
pub use os::{perform_win32_unlock_on_current_thread, perform_win32_wake_on_current_thread};
