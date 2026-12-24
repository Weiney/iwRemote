use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use iwr_host::screen_lock::{
    parse_service_pipe_request, perform_win32_unlock_on_current_thread,
    perform_win32_wake_on_current_thread, win32_is_lock_curtain_active,
    win32_is_session_locked_or_secure_desktop, ServicePipeAction, UNLOCK_PIPE_NAME,
};
use iwr_host::{
    encode_worker_capture_header, win32_sync_thread_input_desktop, HostCaptureBackend, InputBackend,
    RecordedInputOp, Win32CaptureBackend, Win32InputBackend,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE,
    ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    WaitNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenProcess, QueryFullProcessImageNameW, ResetEvent, SetEvent,
    WaitForMultipleObjects, WaitForSingleObject, INFINITE, PROCESS_QUERY_LIMITED_INFORMATION,
};

use super::win32::{launch_session_worker_process, to_wide_nul, STOP_REQUESTED};
use super::worker_proto::{
    parse_worker_pipe_request, resolve_target_session_id_with, validate_console_session_binding,
    validate_service_session_access, validate_worker_client_session, verify_exe_path_matches,
    worker_pipe_name, zeroize_string, ControlFallbackTokenStore, WorkerPipeRequest,
    DEFAULT_CONTROL_TOKEN_TTL_MS, WORKER_FAST_PIPE_TIMEOUT_MS, WORKER_UNLOCK_PIPE_TIMEOUT_MS,
};

const WORKER_IDLE_TIMEOUT_MS: u64 = 90_000;
const WORKER_LAUNCH_TIMEOUT: Duration = Duration::from_millis(1500);
const PIPE_IO_TIMEOUT_MS: u32 = WORKER_FAST_PIPE_TIMEOUT_MS;
const MAX_JSON_LINE: usize = 16 * 1024;
const MAX_ACTIVE_CLIENTS: usize = 8;
const MAX_WORKER_CLIENTS: usize = 16;
const WORKER_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)";

static SERVICE_STOP_EVENT: Mutex<Option<isize>> = Mutex::new(None);

struct EventGuard(HANDLE);

impl EventGuard {
    fn create_manual_reset(initial_state: bool) -> Option<Self> {
        // SAFETY: Creates an unnamed manual-reset Win32 event closed on Drop.
        let h = unsafe { CreateEventW(null(), 1, if initial_state { 1 } else { 0 }, null()) };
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

struct ActiveClientGuard(Arc<AtomicUsize>);

impl Drop for ActiveClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_client_slot(counter: &Arc<AtomicUsize>, limit: usize) -> Option<ActiveClientGuard> {
    let mut cur = counter.load(Ordering::Acquire);
    loop {
        if cur >= limit {
            return None;
        }
        match counter.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Some(ActiveClientGuard(Arc::clone(counter))),
            Err(next) => cur = next,
        }
    }
}

struct PipeSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl PipeSecurityDescriptor {
    fn create() -> Self {
        let sddl_w = to_wide_nul(WORKER_SDDL);
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: Converts constant SDDL string into a LocalAlloc security descriptor freed on Drop.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok != 0 {
            Self(sd)
        } else {
            Self(null_mut())
        }
    }

    fn as_attributes(&self) -> Option<SECURITY_ATTRIBUTES> {
        if self.0.is_null() {
            None
        } else {
            Some(SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0,
                bInheritHandle: 0,
            })
        }
    }
}

impl Drop for PipeSecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
            unsafe {
                let _ = LocalFree(self.0.cast());
            }
            self.0 = null_mut();
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn notify_named_pipe_stop(pipe_name: &str) {
    let pipe_w = to_wide_nul(pipe_name);
    // SAFETY: Opens and immediately closes the named pipe to unblock `ConnectNamedPipe`.
    unsafe {
        let h = CreateFileW(
            pipe_w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            null_mut(),
        );
        if h != INVALID_HANDLE_VALUE && !h.is_null() {
            let _ = CloseHandle(h);
        }
    }
}

pub(super) fn notify_pipe_stop() {
    {
        let guard = SERVICE_STOP_EVENT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(raw) = *guard {
            // SAFETY: `raw` is a live manual-reset event handle owned by `run_unlock_pipe_loop`.
            unsafe {
                let _ = SetEvent(raw as HANDLE);
            }
        }
    }
    notify_named_pipe_stop(UNLOCK_PIPE_NAME);
}

#[derive(Debug, Clone)]
struct PipeClientIdentity {
    pid: u32,
    sid: u32,
    exe_path: String,
}

fn current_installed_exe_path() -> Result<String, String> {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|e| format!("failed resolving current_exe: {e}"))
}

fn query_process_image_path(pid: u32) -> Result<String, String> {
    if pid == 0 {
        return Err("invalid client PID 0".to_string());
    }
    // SAFETY: Opens client process with limited query access to inspect its full image path and closes handle.
    unsafe {
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hproc.is_null() {
            return Err(format!(
                "OpenProcess({pid}) failed ({})",
                GetLastError()
            ));
        }
        let mut buf = [0u16; 1024];
        let mut len: u32 = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len);
        let err = GetLastError();
        let _ = CloseHandle(hproc);
        if ok == 0 {
            return Err(format!(
                "QueryFullProcessImageNameW({pid}) failed ({err})"
            ));
        }
        let used = (len as usize).min(buf.len());
        Ok(String::from_utf16_lossy(&buf[..used]))
    }
}

fn named_pipe_client_identity(pipe: HANDLE) -> Result<PipeClientIdentity, String> {
    let mut client_pid: u32 = 0;
    let mut client_sid: u32 = 0;
    // SAFETY: `pipe` is a connected Named Pipe handle.
    unsafe {
        if GetNamedPipeClientProcessId(pipe, &mut client_pid) == 0 || client_pid == 0 {
            return Err(format!(
                "GetNamedPipeClientProcessId failed ({})",
                GetLastError()
            ));
        }
        if ProcessIdToSessionId(client_pid, &mut client_sid) == 0 {
            return Err(format!(
                "ProcessIdToSessionId({client_pid}) failed ({})",
                GetLastError()
            ));
        }
    }
    let exe_path = query_process_image_path(client_pid)?;
    Ok(PipeClientIdentity {
        pid: client_pid,
        sid: client_sid,
        exe_path,
    })
}

fn verify_pipe_client_is_installed_binary(client: &PipeClientIdentity) -> Result<(), String> {
    let expected = current_installed_exe_path()?;
    if verify_exe_path_matches(&client.exe_path, &expected) {
        Ok(())
    } else {
        Err("pipe client executable does not match installed iwRemote binary".to_string())
    }
}

fn is_winlogon_input_desktop() -> bool {
    // SAFETY: Inspects active input desktop name in the worker's WTS session.
    unsafe {
        let hdesk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if hdesk.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut buf = [0u16; 128];
        let mut needed: u32 = 0;
        let ok = GetUserObjectInformationW(
            hdesk.cast(),
            UOI_NAME,
            buf.as_mut_ptr().cast(),
            (buf.len() * size_of::<u16>()) as u32,
            &mut needed,
        );
        let _ = CloseDesktop(hdesk);
        if ok == 0 {
            return false;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..end]);
        name.eq_ignore_ascii_case("Winlogon")
    }
}

enum ConnectOutcome {
    Connected,
    Stopped,
    Error,
}

fn connect_pipe_overlapped(
    pipe: HANDLE,
    connect_event: HANDLE,
    stop_event: HANDLE,
) -> ConnectOutcome {
    // SAFETY: `pipe` was created with `FILE_FLAG_OVERLAPPED`; `connect_event` and `stop_event` are valid events.
    unsafe {
        let _ = ResetEvent(connect_event);
        let mut ov: OVERLAPPED = zeroed();
        ov.hEvent = connect_event;
        if ConnectNamedPipe(pipe, &mut ov) != 0 {
            return ConnectOutcome::Connected;
        }
        match GetLastError() {
            ERROR_PIPE_CONNECTED => ConnectOutcome::Connected,
            ERROR_IO_PENDING => {
                let handles = [connect_event, stop_event];
                let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
                if wait == WAIT_OBJECT_0 {
                    let mut transferred: u32 = 0;
                    if GetOverlappedResult(pipe, &ov, &mut transferred, 0) != 0 {
                        ConnectOutcome::Connected
                    } else {
                        ConnectOutcome::Error
                    }
                } else {
                    let _ = CancelIoEx(pipe, &ov);
                    let mut transferred: u32 = 0;
                    let _ = GetOverlappedResult(pipe, &ov, &mut transferred, 1);
                    ConnectOutcome::Stopped
                }
            }
            _ => ConnectOutcome::Error,
        }
    }
}

fn open_pipe_client(pipe_name: &str, busy_wait_ms: u32) -> Option<HANDLE> {
    let pipe_w = to_wide_nul(pipe_name);
    // SAFETY: Connects to an existing overlapped Named Pipe handle; caller closes non-null handles.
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

fn is_session_locked_or_secure_desktop() -> bool {
    is_winlogon_input_desktop() || win32_is_session_locked_or_secure_desktop()
}

fn should_send_curtain_dismiss_space() -> bool {
    static LAST_CURTAIN_SPACE_MS: AtomicU64 = AtomicU64::new(0);
    let now_ms = now_epoch_ms();
    let prev = LAST_CURTAIN_SPACE_MS.load(Ordering::Acquire);
    if prev != 0 && now_ms.saturating_sub(prev) < 400 {
        return false;
    }
    LAST_CURTAIN_SPACE_MS
        .compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

enum PipeReadChunk {
    Data(usize),
    EofOrBroken,
    Timeout,
    Error,
}

fn overlapped_read_chunk_detailed(
    handle: HANDLE,
    buf: &mut [u8],
    timeout_ms: u32,
) -> PipeReadChunk {
    if buf.is_empty() {
        return PipeReadChunk::Data(0);
    }
    let Some(event) = EventGuard::create_manual_reset(false) else {
        return PipeReadChunk::Error;
    };
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = event.0;
    let want = buf.len().min(u32::MAX as usize) as u32;
    let mut read_len: u32 = 0;
    // SAFETY: `handle` is overlapped; `ov` and `buf` stay alive until completion/cancel.
    let ok = unsafe { ReadFile(handle, buf.as_mut_ptr(), want, &mut read_len, &mut ov) };
    if ok != 0 {
        return if read_len == 0 {
            PipeReadChunk::EofOrBroken
        } else {
            PipeReadChunk::Data(read_len as usize)
        };
    }
    let err = unsafe { GetLastError() };
    if err == ERROR_MORE_DATA {
        return PipeReadChunk::Data(read_len as usize);
    }
    if err == ERROR_BROKEN_PIPE {
        return PipeReadChunk::EofOrBroken;
    }
    if err != ERROR_IO_PENDING {
        return PipeReadChunk::Error;
    }
    let wait = unsafe { WaitForSingleObject(event.0, timeout_ms) };
    if wait == WAIT_OBJECT_0 {
        let mut transferred: u32 = 0;
        let res = unsafe { GetOverlappedResult(handle, &ov, &mut transferred, 0) };
        let ov_err = unsafe { GetLastError() };
        if res != 0 || ov_err == ERROR_MORE_DATA {
            if transferred == 0 {
                PipeReadChunk::EofOrBroken
            } else {
                PipeReadChunk::Data(transferred as usize)
            }
        } else if ov_err == ERROR_BROKEN_PIPE {
            PipeReadChunk::EofOrBroken
        } else {
            PipeReadChunk::Error
        }
    } else {
        unsafe {
            let _ = CancelIoEx(handle, &ov);
            let mut transferred: u32 = 0;
            let _ = GetOverlappedResult(handle, &ov, &mut transferred, 1);
        }
        PipeReadChunk::Timeout
    }
}

fn overlapped_read_chunk(handle: HANDLE, buf: &mut [u8], timeout_ms: u32) -> Result<usize, bool> {
    match overlapped_read_chunk_detailed(handle, buf, timeout_ms) {
        PipeReadChunk::Data(n) => Ok(n),
        PipeReadChunk::EofOrBroken => Err(true),
        PipeReadChunk::Timeout | PipeReadChunk::Error => Err(false),
    }
}

fn pipe_write_all(handle: HANDLE, mut bytes: &[u8]) -> bool {
    let Some(event) = EventGuard::create_manual_reset(false) else {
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
        let len = bytes.len().min(u32::MAX as usize) as u32;
        // SAFETY: `handle` is an overlapped Named Pipe handle and `bytes` is valid until completion/cancel.
        let ok = unsafe { WriteFile(handle, bytes.as_ptr(), len, &mut written, &mut ov) };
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
    read_pipe_json_line_with_timeout(handle, PIPE_IO_TIMEOUT_MS)
}

fn read_pipe_json_line_with_timeout(handle: HANDLE, timeout_ms: u32) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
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

fn call_worker_json(sid: u32, req_json_line: &[u8]) -> Result<(), String> {
    call_worker_json_with_timeout(sid, req_json_line, PIPE_IO_TIMEOUT_MS)
}

fn call_worker_json_with_timeout(
    sid: u32,
    req_json_line: &[u8],
    timeout_ms: u32,
) -> Result<(), String> {
    let pipe_name = worker_pipe_name(sid);
    let handle = open_pipe_client(&pipe_name, 200)
        .ok_or_else(|| format!("failed connecting to winlogon worker pipe {pipe_name}"))?;
    let wrote = pipe_write_all(handle, req_json_line);
    let resp = if wrote {
        read_pipe_json_line_with_timeout(handle, timeout_ms)
    } else {
        None
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    let Some(mut line) = resp else {
        return Err("failed reading response from winlogon worker".to_string());
    };
    let parsed = serde_json::from_slice::<serde_json::Value>(&line)
        .map_err(|e| format!("invalid winlogon worker response: {e}"));
    line.fill(0);
    let val = parsed?;
    if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(())
    } else {
        Err(val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("winlogon worker request failed")
            .to_string())
    }
}

fn ping_worker_pipe(sid: u32) -> bool {
    call_worker_json(sid, b"{\"op\":\"ping\"}\n").is_ok()
}

fn resolve_target_session_id(session_id: Option<u32>) -> Result<u32, String> {
    // SAFETY: `WTSGetActiveConsoleSessionId` returns current physical console session ID or `u32::MAX`.
    let console_sid = unsafe { WTSGetActiveConsoleSessionId() };
    resolve_target_session_id_with(session_id, console_sid)
}

fn ensure_session_worker(sid: u32) -> Result<(), String> {
    static WORKER_LAUNCH_LOCK: Mutex<()> = Mutex::new(());
    let _guard = WORKER_LAUNCH_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    if ping_worker_pipe(sid) {
        return Ok(());
    }
    launch_session_worker_process(sid)?;
    let deadline = Instant::now() + WORKER_LAUNCH_TIMEOUT;
    while Instant::now() < deadline {
        if ping_worker_pipe(sid) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "timed out waiting for winlogon worker pipe in session {sid}"
    ))
}

pub(super) fn run_unlock_pipe_loop() {
    let pipe_w = to_wide_nul(UNLOCK_PIPE_NAME);
    let sd = PipeSecurityDescriptor::create();
    let sa_opt = sd.as_attributes();
    let Some(connect_event) = EventGuard::create_manual_reset(false) else {
        return;
    };
    let Some(stop_event) = EventGuard::create_manual_reset(STOP_REQUESTED.load(Ordering::Acquire))
    else {
        return;
    };
    {
        let mut guard = SERVICE_STOP_EVENT.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(stop_event.0 as isize);
        if STOP_REQUESTED.load(Ordering::Acquire) {
            unsafe {
                let _ = SetEvent(stop_event.0);
            }
        }
    }
    let active_clients = Arc::new(AtomicUsize::new(0));

    while !STOP_REQUESTED.load(Ordering::Acquire) {
        let pipe = unsafe {
            CreateNamedPipeW(
                pipe_w.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                1024,
                MAX_JSON_LINE as u32,
                0,
                sa_opt.as_ref().map_or(null(), |a| a as *const _),
            )
        };
        if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        match connect_pipe_overlapped(pipe, connect_event.0, stop_event.0) {
            ConnectOutcome::Connected => {}
            ConnectOutcome::Stopped => {
                unsafe {
                    let _ = CloseHandle(pipe);
                }
                break;
            }
            ConnectOutcome::Error => {
                unsafe {
                    let _ = CloseHandle(pipe);
                }
                continue;
            }
        }
        if STOP_REQUESTED.load(Ordering::Acquire) {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
            break;
        }
        let Some(slot_guard) = try_acquire_client_slot(&active_clients, MAX_ACTIVE_CLIENTS) else {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
            continue;
        };
        let pipe_raw = pipe as isize;
        if std::thread::Builder::new()
            .name("iwr-svc-pipe-client".to_string())
            .spawn(move || {
                let _slot = slot_guard;
                let pipe = pipe_raw as HANDLE;
                handle_service_pipe_client(pipe);
                unsafe {
                    let _ = DisconnectNamedPipe(pipe);
                    let _ = CloseHandle(pipe);
                }
            })
            .is_err()
        {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
        }
    }

    let mut guard = SERVICE_STOP_EVENT.lock().unwrap_or_else(|e| e.into_inner());
    *guard = None;
}

fn handle_service_pipe_client(pipe: HANDLE) {
    let client = match named_pipe_client_identity(pipe) {
        Ok(id) => id,
        Err(err) => {
            let reply = serde_json::to_vec(&serde_json::json!({ "ok": false, "error": err }))
                .map(|mut v| {
                    v.push(b'\n');
                    v
                })
                .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"client identity check failed\"}\n".to_vec());
            let _ = pipe_write_all(pipe, &reply);
            return;
        }
    };
    if let Err(err) = verify_pipe_client_is_installed_binary(&client) {
        let reply = serde_json::to_vec(&serde_json::json!({ "ok": false, "error": err }))
            .map(|mut v| {
                v.push(b'\n');
                v
            })
            .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"unauthorized pipe client\"}\n".to_vec());
        let _ = pipe_write_all(pipe, &reply);
        return;
    }
    let client_sid = client.sid;
    let Some(mut line) = read_pipe_json_line(pipe) else {
        return;
    };
    let res = match parse_service_pipe_request(&line) {
        Ok(ServicePipeAction::EnsureWorker { session_id }) => {
            validate_service_session_access(client_sid, session_id)
                .and_then(|()| resolve_target_session_id(session_id))
                .and_then(ensure_session_worker)
        }
        Ok(ServicePipeAction::Wake { session_id }) => {
            validate_service_session_access(client_sid, session_id)
                .and_then(|()| resolve_target_session_id(session_id))
                .and_then(|sid| {
                    ensure_session_worker(sid)?;
                    call_worker_json(sid, b"{\"op\":\"wake\"}\n")
                })
        }
        Ok(ServicePipeAction::WakeAndDismissCurtain { session_id }) => {
            validate_service_session_access(client_sid, session_id)
                .and_then(|()| resolve_target_session_id(session_id))
                .and_then(|sid| {
                    ensure_session_worker(sid)?;
                    call_worker_json(sid, b"{\"op\":\"wake_and_dismiss_curtain\"}\n")
                })
        }
        Ok(ServicePipeAction::RegisterControlToken {
            mut token,
            session_id,
            ttl_ms,
        }) => {
            let out = validate_service_session_access(client_sid, session_id)
                .and_then(|()| resolve_target_session_id(session_id))
                .and_then(|sid| {
                    let active_console_sid = unsafe { WTSGetActiveConsoleSessionId() };
                    validate_console_session_binding(client_sid, sid, active_console_sid)
                        .map_err(|e| format!("control token registration rejected: {e}"))?;
                    ensure_session_worker(sid)?;
                    let mut payload = serde_json::to_vec(&serde_json::json!({
                        "op": "set-control-token",
                        "token": token,
                        "ownerPid": client.pid,
                        "ttlMs": ttl_ms.unwrap_or(DEFAULT_CONTROL_TOKEN_TTL_MS),
                    }))
                    .map_err(|e| format!("failed serializing worker control token: {e}"))?;
                    payload.push(b'\n');
                    let res = call_worker_json(sid, &payload);
                    payload.fill(0);
                    res
                });
            zeroize_string(&mut token);
            out
        }
        Ok(ServicePipeAction::ClearControlToken { session_id }) => {
            validate_service_session_access(client_sid, session_id)
                .and_then(|()| resolve_target_session_id(session_id))
                .and_then(|sid| {
                    if !ping_worker_pipe(sid) {
                        return Ok(());
                    }
                    let mut payload = serde_json::to_vec(&serde_json::json!({
                        "op": "clear-control-token",
                        "ownerPid": client.pid,
                    }))
                    .map_err(|e| format!("failed serializing worker clear token: {e}"))?;
                    payload.push(b'\n');
                    let res = call_worker_json(sid, &payload);
                    payload.fill(0);
                    res
                })
        }
        Ok(ServicePipeAction::Unlock {
            mut password,
            session_id,
        }) => {
            let out = validate_service_session_access(client_sid, session_id)
                .and_then(|()| resolve_target_session_id(session_id))
                .and_then(|sid| {
                    ensure_session_worker(sid)?;
                    let mut payload = serde_json::to_vec(
                        &serde_json::json!({ "op": "unlock", "password": password }),
                    )
                    .map_err(|e| format!("failed serializing worker unlock request: {e}"))?;
                    payload.push(b'\n');
                    let res = call_worker_json_with_timeout(
                        sid,
                        &payload,
                        WORKER_UNLOCK_PIPE_TIMEOUT_MS,
                    );
                    payload.fill(0);
                    res
                });
            zeroize_string(&mut password);
            out
        }
        Err(e) => Err(format!("invalid unlock request: {e}")),
    };
    line.fill(0);

    let reply = match res {
        Ok(()) => b"{\"ok\":true}\n".to_vec(),
        Err(msg) => {
            let mut v = serde_json::to_vec(&serde_json::json!({ "ok": false, "error": msg }))
                .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"service request failed\"}".to_vec());
            v.push(b'\n');
            v
        }
    };
    let _ = pipe_write_all(pipe, &reply);
}

fn create_worker_pipe_instance(
    pipe_w: &[u16],
    sa_opt: Option<&SECURITY_ATTRIBUTES>,
) -> Option<HANDLE> {
    let pipe = unsafe {
        CreateNamedPipeW(
            pipe_w.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            1024 * 1024,
            64 * 1024,
            0,
            sa_opt.map_or(null(), |a| a as *const _),
        )
    };
    if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
        None
    } else {
        Some(pipe)
    }
}

pub(super) fn run_session_worker(sid: u32) -> i32 {
    if sid == 0 || sid == u32::MAX {
        return 1;
    }
    let pipe_name = worker_pipe_name(sid);
    let pipe_w = to_wide_nul(&pipe_name);
    let sd = PipeSecurityDescriptor::create();
    let sa_opt = sd.as_attributes();
    let Some(connect_event) = EventGuard::create_manual_reset(false) else {
        return 1;
    };
    let Some(stop_event) = EventGuard::create_manual_reset(false) else {
        return 1;
    };
    let stop_event_handle = Arc::new(Mutex::new(Some(stop_event.0 as isize)));

    let capture_backend = Arc::new(Win32CaptureBackend::new_gdi_secure_desktop_worker());
    let input_backend = Arc::new(Win32InputBackend::new_without_worker_fallback());
    let token_store = Arc::new(Mutex::new(ControlFallbackTokenStore::default()));
    let expected_exe_path = Arc::new(current_installed_exe_path().unwrap_or_default());
    let last_activity_ms = Arc::new(AtomicU64::new(now_epoch_ms()));
    let stop = Arc::new(AtomicBool::new(false));
    let active_clients = Arc::new(AtomicUsize::new(0));

    let wd_last = Arc::clone(&last_activity_ms);
    let wd_stop = Arc::clone(&stop);
    let wd_pipe_name = pipe_name.clone();
    let wd_stop_event = Arc::clone(&stop_event_handle);
    let _ = std::thread::Builder::new()
        .name(format!("iwr-wlw-wd-{sid}"))
        .spawn(move || {
            while !wd_stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_secs(1));
                let elapsed = now_epoch_ms().saturating_sub(wd_last.load(Ordering::Acquire));
                if elapsed >= WORKER_IDLE_TIMEOUT_MS {
                    wd_stop.store(true, Ordering::Release);
                    {
                        let guard = wd_stop_event.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(raw) = *guard {
                            unsafe {
                                let _ = SetEvent(raw as HANDLE);
                            }
                        }
                    }
                    notify_named_pipe_stop(&wd_pipe_name);
                    break;
                }
            }
        });

    let mut spare_pipe: Option<HANDLE> = create_worker_pipe_instance(&pipe_w, sa_opt.as_ref());

    while !stop.load(Ordering::Acquire) {
        let Some(pipe) = spare_pipe
            .take()
            .or_else(|| create_worker_pipe_instance(&pipe_w, sa_opt.as_ref()))
        else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        // Pre-create the next listening instance BEFORE waiting on `connect_pipe_overlapped`
        // so concurrent Capture + Input clients never observe zero listening instances (`ERROR_PIPE_BUSY`).
        if spare_pipe.is_none() {
            spare_pipe = create_worker_pipe_instance(&pipe_w, sa_opt.as_ref());
        }
        match connect_pipe_overlapped(pipe, connect_event.0, stop_event.0) {
            ConnectOutcome::Connected => {}
            ConnectOutcome::Stopped => {
                unsafe {
                    let _ = CloseHandle(pipe);
                }
                break;
            }
            ConnectOutcome::Error => {
                unsafe {
                    let _ = CloseHandle(pipe);
                }
                continue;
            }
        }
        if stop.load(Ordering::Acquire) {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
            break;
        }

        let Ok(client_id) = named_pipe_client_identity(pipe) else {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
            continue;
        };
        let valid_client = validate_worker_client_session(client_id.sid, sid).is_ok()
            && verify_exe_path_matches(&client_id.exe_path, &expected_exe_path);
        if !valid_client {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
            continue;
        }

        let Some(slot_guard) = try_acquire_client_slot(&active_clients, MAX_WORKER_CLIENTS) else {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
            continue;
        };

        last_activity_ms.store(now_epoch_ms(), Ordering::Release);
        let pipe_raw = pipe as isize;
        let cap = Arc::clone(&capture_backend);
        let inp = Arc::clone(&input_backend);
        let tokens = Arc::clone(&token_store);
        let expected_exe = Arc::clone(&expected_exe_path);
        let act = Arc::clone(&last_activity_ms);
        let conn_stop = Arc::clone(&stop);
        if std::thread::Builder::new()
            .name("iwr-wlw-conn".to_string())
            .spawn(move || {
                let _slot = slot_guard;
                handle_worker_connection(
                    pipe_raw as HANDLE,
                    sid,
                    &client_id,
                    &expected_exe,
                    &tokens,
                    &cap,
                    &inp,
                    &act,
                    &conn_stop,
                );
            })
            .is_err()
        {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
        }
    }

    if let Some(sp) = spare_pipe.take() {
        unsafe {
            let _ = CloseHandle(sp);
        }
    }
    {
        let mut guard = stop_event_handle.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
    0
}

fn dispatch_worker_input(input_backend: &Win32InputBackend, op: RecordedInputOp) -> bool {
    if !win32_sync_thread_input_desktop() {
        return false;
    }
    match op {
        RecordedInputOp::MoveAbs {
            x,
            y,
            virtual_bounds,
        } => input_backend.move_abs(x, y, virtual_bounds),
        RecordedInputOp::MoveRel { dx, dy } => input_backend.move_rel(dx, dy),
        RecordedInputOp::MouseButton { button, down } => input_backend.mouse_button(button, down),
        RecordedInputOp::Wheel { dx, dy } => input_backend.wheel(dx, dy),
        RecordedInputOp::Key { code, down } => input_backend.key(&code, down),
        RecordedInputOp::TypeText { text } => input_backend.type_text(&text),
        RecordedInputOp::Special { action } => input_backend.special(action),
        RecordedInputOp::Pen {
            sample,
            display,
            virtual_bounds,
        } => input_backend.pen_event(sample, display, virtual_bounds),
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn process_worker_request(
    raw_line: &[u8],
    pipe: HANDLE,
    worker_sid: u32,
    client: &PipeClientIdentity,
    expected_exe_path: &str,
    token_store: &Mutex<ControlFallbackTokenStore>,
    capture_backend: &Win32CaptureBackend,
    input_backend: &Win32InputBackend,
) -> bool {
    let parsed = parse_worker_pipe_request(raw_line);
    match parsed {
        Ok(WorkerPipeRequest::Ping) => pipe_write_all(pipe, b"{\"ok\":true}\n"),
        Ok(WorkerPipeRequest::Wake) => {
            let reply = match perform_win32_wake_on_current_thread() {
                Ok(()) => b"{\"ok\":true}\n".to_vec(),
                Err(msg) => {
                    let mut v =
                        serde_json::to_vec(&serde_json::json!({ "ok": false, "error": msg }))
                            .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"wake failed\"}".to_vec());
                    v.push(b'\n');
                    v
                }
            };
            pipe_write_all(pipe, &reply)
        }
        Ok(WorkerPipeRequest::WakeAndDismissCurtain) => {
            let wake_res = perform_win32_wake_on_current_thread();
            if wake_res.is_ok()
                && win32_is_lock_curtain_active()
                && is_session_locked_or_secure_desktop()
                && should_send_curtain_dismiss_space()
                && win32_sync_thread_input_desktop()
            {
                input_backend.key("Space", true);
                input_backend.key("Space", false);
            }
            let reply = match wake_res {
                Ok(()) => b"{\"ok\":true}\n".to_vec(),
                Err(msg) => {
                    let mut v =
                        serde_json::to_vec(&serde_json::json!({ "ok": false, "error": msg }))
                            .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"wake failed\"}".to_vec());
                    v.push(b'\n');
                    v
                }
            };
            pipe_write_all(pipe, &reply)
        }
        Ok(WorkerPipeRequest::Unlock { mut password }) => {
            let out = perform_win32_unlock_on_current_thread(&password);
            zeroize_string(&mut password);
            let reply = match out {
                Ok(()) => b"{\"ok\":true}\n".to_vec(),
                Err(msg) => {
                    let mut v = serde_json::to_vec(
                        &serde_json::json!({ "ok": false, "error": msg }),
                    )
                    .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"unlock failed\"}".to_vec());
                    v.push(b'\n');
                    v
                }
            };
            pipe_write_all(pipe, &reply)
        }
        Ok(WorkerPipeRequest::SetControlToken {
            mut token,
            owner_pid,
            ttl_ms,
        }) => {
            // Only the Session 0 iwRemoteService process (same installed binary) may mint/update tokens.
            if client.sid != 0 || !verify_exe_path_matches(&client.exe_path, expected_exe_path) {
                zeroize_string(&mut token);
                return pipe_write_all(
                    pipe,
                    b"{\"ok\":false,\"error\":\"unauthorized_token_registrar\"}\n",
                );
            }
            let mut guard = token_store.lock().unwrap_or_else(|e| e.into_inner());
            match guard.set_token(owner_pid, worker_sid, token, now_epoch_ms(), ttl_ms) {
                Ok(()) => pipe_write_all(pipe, b"{\"ok\":true}\n"),
                Err(err) => {
                    let mut v = serde_json::to_vec(
                        &serde_json::json!({ "ok": false, "error": err }),
                    )
                    .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"invalid_token\"}".to_vec());
                    v.push(b'\n');
                    pipe_write_all(pipe, &v)
                }
            }
        }
        Ok(WorkerPipeRequest::ClearControlToken { owner_pid }) => {
            if client.sid != 0 && owner_pid != Some(client.pid) {
                return pipe_write_all(
                    pipe,
                    b"{\"ok\":false,\"error\":\"unauthorized_token_clear\"}\n",
                );
            }
            let filter = if client.sid == 0 {
                owner_pid
            } else {
                Some(client.pid)
            };
            token_store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear(filter);
            pipe_write_all(pipe, b"{\"ok\":true}\n")
        }
        Ok(WorkerPipeRequest::Capture) => {
            if !is_session_locked_or_secure_desktop() {
                return pipe_write_all(pipe, &[0u8]);
            }
            let _ = win32_sync_thread_input_desktop();
            match capture_backend.capture_rgba("primary") {
                Ok(frame) => {
                    let Ok(rgba_len) = u32::try_from(frame.rgba.len()) else {
                        return pipe_write_all(pipe, &[0u8]);
                    };
                    let hdr = encode_worker_capture_header(frame.width, frame.height, rgba_len);
                    let mut packet = Vec::with_capacity(hdr.len() + frame.rgba.len());
                    packet.extend_from_slice(&hdr);
                    packet.extend_from_slice(&frame.rgba);
                    pipe_write_all(pipe, &packet)
                }
                Err(_) => pipe_write_all(pipe, &[0u8]),
            }
        }
        Ok(WorkerPipeRequest::Input {
            op,
            uipi_fallback,
            mut control_token,
        }) => {
            let locked_or_secure = is_session_locked_or_secure_desktop();
            if !locked_or_secure {
                if !uipi_fallback {
                    if let Some(ref mut tok) = control_token {
                        zeroize_string(tok);
                    }
                    return pipe_write_all(
                        pipe,
                        b"{\"ok\":false,\"error\":\"worker input restricted to locked or secure desktop\"}\n",
                    );
                }
                let active_console_sid = unsafe { WTSGetActiveConsoleSessionId() };
                let auth_res = token_store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .authorize_uipi_fallback(
                        client.pid,
                        client.sid,
                        worker_sid,
                        active_console_sid,
                        &client.exe_path,
                        expected_exe_path,
                        control_token.as_deref(),
                        now_epoch_ms(),
                    );
                if let Some(ref mut tok) = control_token {
                    zeroize_string(tok);
                }
                if let Err(reason) = auth_res {
                    let mut v = serde_json::to_vec(&serde_json::json!({
                        "ok": false,
                        "error": format!("unauthorized_uipi_fallback:{reason}"),
                    }))
                    .unwrap_or_else(|_| {
                        b"{\"ok\":false,\"error\":\"unauthorized_uipi_fallback\"}".to_vec()
                    });
                    v.push(b'\n');
                    return pipe_write_all(pipe, &v);
                }
            } else if let Some(ref mut tok) = control_token {
                zeroize_string(tok);
            }
            if dispatch_worker_input(input_backend, op) {
                pipe_write_all(pipe, b"{\"ok\":true}\n")
            } else {
                pipe_write_all(
                    pipe,
                    b"{\"ok\":false,\"error\":\"failed attaching to input desktop\"}\n",
                )
            }
        }
        Err(msg) => {
            let mut v = serde_json::to_vec(&serde_json::json!({ "ok": false, "error": msg }))
                .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"invalid request\"}".to_vec());
            v.push(b'\n');
            pipe_write_all(pipe, &v)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_worker_connection(
    pipe: HANDLE,
    worker_sid: u32,
    client: &PipeClientIdentity,
    expected_exe_path: &str,
    token_store: &Mutex<ControlFallbackTokenStore>,
    capture_backend: &Win32CaptureBackend,
    input_backend: &Win32InputBackend,
    last_activity_ms: &AtomicU64,
    stop: &AtomicBool,
) {
    let mut pending = Vec::<u8>::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    'conn: loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let read_timeout_ms = if pending.is_empty() {
            1000
        } else {
            PIPE_IO_TIMEOUT_MS
        };
        match overlapped_read_chunk_detailed(pipe, &mut chunk, read_timeout_ms) {
            PipeReadChunk::EofOrBroken => {
                chunk.fill(0);
                if !pending.is_empty() {
                    last_activity_ms.store(now_epoch_ms(), Ordering::Release);
                    let _ = process_worker_request(
                        &pending,
                        pipe,
                        worker_sid,
                        client,
                        expected_exe_path,
                        token_store,
                        capture_backend,
                        input_backend,
                    );
                    pending.fill(0);
                    pending.clear();
                }
                break;
            }
            PipeReadChunk::Timeout => {
                if pending.is_empty() && !stop.load(Ordering::Acquire) {
                    continue;
                }
                chunk.fill(0);
                pending.fill(0);
                pending.clear();
                break;
            }
            PipeReadChunk::Error => {
                chunk.fill(0);
                pending.fill(0);
                pending.clear();
                break;
            }
            PipeReadChunk::Data(read_len) => {
                if pending.len().saturating_add(read_len) > MAX_JSON_LINE {
                    chunk[..read_len].fill(0);
                    pending.fill(0);
                    pending.clear();
                    break;
                }
                pending.extend_from_slice(&chunk[..read_len]);
                chunk[..read_len].fill(0);
            }
        }

        loop {
            if let Some(nl) = pending.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = pending.drain(..=nl).collect();
                let ok_write = {
                    let trimmed = line.trim_ascii();
                    if trimmed.is_empty() {
                        true
                    } else {
                        last_activity_ms.store(now_epoch_ms(), Ordering::Release);
                        process_worker_request(
                            trimmed,
                            pipe,
                            worker_sid,
                            client,
                            expected_exe_path,
                            token_store,
                            capture_backend,
                            input_backend,
                        )
                    }
                };
                line.fill(0);
                if !ok_write {
                    pending.fill(0);
                    break 'conn;
                }
            } else if !pending.is_empty()
                && pending.trim_ascii_end().ends_with(b"}")
                && serde_json::from_slice::<serde_json::Value>(&pending).is_ok()
            {
                let mut req = std::mem::take(&mut pending);
                last_activity_ms.store(now_epoch_ms(), Ordering::Release);
                let ok_write = process_worker_request(
                    &req,
                    pipe,
                    worker_sid,
                    client,
                    expected_exe_path,
                    token_store,
                    capture_backend,
                    input_backend,
                );
                req.fill(0);
                if !ok_write {
                    break 'conn;
                }
            } else {
                break;
            }
        }
    }

    unsafe {
        let _ = DisconnectNamedPipe(pipe);
        let _ = CloseHandle(pipe);
    }
}
