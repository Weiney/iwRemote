use std::ffi::c_void;
use std::mem::{size_of, transmute, zeroed};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use iwr_input::InputBackend;
use iwr_protocol::SpecialAction;
use windows_sys::core::{s, w};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSFreeMemory, WTSGetActiveConsoleSessionId,
    WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW, WTS_CURRENT_SERVER_HANDLE,
    WTS_CURRENT_SESSION,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_READOBJECTS,
    DESKTOP_WRITEOBJECTS, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId,
};

use super::win32_logic::{
    classify_foreground_exe_path, evaluate_win32_lock_status, interpret_wts_session_flags,
    is_lock_curtain_visible, select_target_wts_session_id, ForegroundWindowState,
};
use super::win32_pipe::{
    inject_unlock_sequence, send_pipe_unlock_request, send_pipe_wake_and_dismiss_curtain_request,
    send_pipe_wake_request, wake_display_local, Win32PowerRequest,
};
use super::{ScreenLockStatus, UnlockAttemptOutcome};

pub const SERVICE_NAME: &str = "iwRemoteService";
pub const UNLOCK_PIPE_NAME: &str = r"\\.\pipe\iwr-service-unlock";

const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(120);
const LOCK_POLL_TIMEOUT: Duration = Duration::from_millis(6500);

#[repr(C)]
#[allow(non_snake_case)]
struct RtlOsVersionInfoW {
    dwOSVersionInfoSize: u32,
    dwMajorVersion: u32,
    dwMinorVersion: u32,
    dwBuildNumber: u32,
    dwPlatformId: u32,
    szCSDVersion: [u16; 128],
}

type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;

struct InputDesktopProbe {
    can_access_input_desktop: bool,
    is_winlogon: bool,
    access_denied: bool,
    foreground: ForegroundWindowState,
}

pub(super) fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    wide
}

fn is_win7_or_server2008r2() -> bool {
    static IS_WIN7_OR_2008R2: OnceLock<bool> = OnceLock::new();
    *IS_WIN7_OR_2008R2.get_or_init(|| {
        // SAFETY: Queries `RtlGetVersion` from already-loaded `ntdll.dll` into a zeroed
        // `RtlOsVersionInfoW` struct with `dwOSVersionInfoSize` set to its byte size.
        unsafe {
            let hmod = GetModuleHandleW(w!("ntdll.dll"));
            if hmod.is_null() {
                return false;
            }
            let Some(proc) = GetProcAddress(hmod, s!("RtlGetVersion")) else {
                return false;
            };
            let rtl_get_version =
                transmute::<unsafe extern "system" fn() -> isize, RtlGetVersionFn>(proc);
            let mut info: RtlOsVersionInfoW = zeroed();
            info.dwOSVersionInfoSize = size_of::<RtlOsVersionInfoW>() as u32;
            if rtl_get_version(&mut info) != 0 {
                return false;
            }
            info.dwMajorVersion == 6 && info.dwMinorVersion <= 1
        }
    })
}

pub fn is_windows_service_running() -> bool {
    // SAFETY: Queries local SCM for `iwRemoteService` status and closes opened handles.
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let name = to_wide_nul(SERVICE_NAME);
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_STATUS);
        if svc.is_null() {
            let _ = CloseServiceHandle(scm);
            return false;
        }
        let mut status: SERVICE_STATUS = zeroed();
        let ok = QueryServiceStatus(svc, &mut status);
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        ok != 0 && status.dwCurrentState == SERVICE_RUNNING
    }
}

fn query_wts_session_locked() -> Option<bool> {
    // SAFETY: Queries `WTSSessionInfoEx` on the host process's own WTS session
    // (or the active console session when running as a Session 0 service) and frees `buf`.
    unsafe {
        let mut process_sid: u32 = 0;
        let current_process_sid =
            if ProcessIdToSessionId(GetCurrentProcessId(), &mut process_sid) != 0 {
                Some(process_sid)
            } else {
                None
            };
        let active_console_sid = WTSGetActiveConsoleSessionId();
        let sid = select_target_wts_session_id(
            current_process_sid,
            active_console_sid,
            WTS_CURRENT_SESSION,
        );
        let mut buf: *mut u16 = null_mut();
        let mut bytes: u32 = 0;
        let ok = WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            sid,
            WTSSessionInfoEx,
            &mut buf,
            &mut bytes,
        );
        if ok == 0 || buf.is_null() {
            return None;
        }
        let out = if (bytes as usize) >= size_of::<WTSINFOEXW>() {
            let info = core::ptr::read_unaligned(buf.cast::<WTSINFOEXW>());
            if info.Level == 1 {
                interpret_wts_session_flags(
                    info.Data.WTSInfoExLevel1.SessionFlags,
                    is_win7_or_server2008r2(),
                )
            } else {
                None
            }
        } else {
            None
        };
        WTSFreeMemory(buf.cast::<c_void>());
        out
    }
}

fn probe_foreground_window_state(on_winlogon: bool) -> ForegroundWindowState {
    // SAFETY: Inspects the foreground window's owning process image path using
    // `PROCESS_QUERY_LIMITED_INFORMATION` and always closes the opened process handle.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return ForegroundWindowState::NoForeground;
        }
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == 0 {
            return if on_winlogon {
                ForegroundWindowState::LockUi
            } else {
                ForegroundWindowState::ProtectedOrUnknown
            };
        }
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hproc.is_null() {
            return if on_winlogon {
                ForegroundWindowState::LockUi
            } else {
                ForegroundWindowState::ProtectedOrUnknown
            };
        }
        let mut buf = [0u16; 1024];
        let mut len: u32 = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(hproc, 0, buf.as_mut_ptr(), &mut len);
        let _ = CloseHandle(hproc);
        if ok == 0 {
            return if on_winlogon {
                ForegroundWindowState::LockUi
            } else {
                ForegroundWindowState::ProtectedOrUnknown
            };
        }
        let used = (len as usize).min(buf.len());
        let path = String::from_utf16_lossy(&buf[..used]);
        classify_foreground_exe_path(&path)
    }
}

fn probe_input_desktop() -> InputDesktopProbe {
    // SAFETY: Opens input desktop with minimal read/write access to inspect its name.
    unsafe {
        let mut hdesk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS);
        if hdesk.is_null() {
            hdesk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        }
        if hdesk.is_null() {
            let err = GetLastError();
            return InputDesktopProbe {
                can_access_input_desktop: false,
                is_winlogon: false,
                access_denied: err == ERROR_ACCESS_DENIED,
                foreground: ForegroundWindowState::LockUi,
            };
        }
        let mut name_buf = [0u16; 128];
        let mut needed: u32 = 0;
        let ok = GetUserObjectInformationW(
            hdesk.cast(),
            UOI_NAME,
            name_buf.as_mut_ptr().cast(),
            (name_buf.len() * size_of::<u16>()) as u32,
            &mut needed,
        );
        let _ = CloseDesktop(hdesk);
        let is_winlogon = if ok == 0 {
            false
        } else {
            let end = name_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(name_buf.len());
            let name = String::from_utf16_lossy(&name_buf[..end]);
            name.eq_ignore_ascii_case("Winlogon")
        };
        // Attach this thread to the active input desktop BEFORE calling `GetForegroundWindow()`
        // so both Winlogon (LockApp vs LogonUI) and Default (post-unlock return) query the live desktop.
        let synced = iwr_input::win32::sync_thread_input_desktop();
        let foreground = if synced {
            probe_foreground_window_state(is_winlogon)
        } else if is_winlogon {
            ForegroundWindowState::LockUi
        } else {
            ForegroundWindowState::ProtectedOrUnknown
        };
        InputDesktopProbe {
            can_access_input_desktop: true,
            is_winlogon,
            access_denied: false,
            foreground,
        }
    }
}

pub(super) fn detect_status(allow_remote_unlock: bool) -> ScreenLockStatus {
    let wts_locked = query_wts_session_locked();
    let probe = probe_input_desktop();
    let service_running = is_windows_service_running();
    let status = evaluate_win32_lock_status(
        allow_remote_unlock,
        wts_locked,
        probe.can_access_input_desktop,
        probe.is_winlogon,
        probe.access_denied,
        probe.foreground,
        service_running,
    );
    iwr_input::win32::set_session_locked_hint(status.locked);
    status
}

pub fn is_lock_curtain_active() -> bool {
    let probe = probe_input_desktop();
    if !probe.can_access_input_desktop {
        return false;
    }
    is_lock_curtain_visible(probe.is_winlogon, probe.foreground)
}

pub fn is_session_locked_or_secure_desktop() -> bool {
    let probe = probe_input_desktop();
    if probe.is_winlogon || probe.access_denied {
        return true;
    }
    if matches!(
        probe.foreground,
        ForegroundWindowState::LockAppCurtain
            | ForegroundWindowState::LogonUi
            | ForegroundWindowState::LockUi
    ) {
        return true;
    }
    query_wts_session_locked() == Some(true)
        && matches!(probe.foreground, ForegroundWindowState::NoForeground)
}

pub(super) fn lock_now(input: &dyn InputBackend) {
    input.special(SpecialAction::LockScreen);
}

pub(super) fn is_secure_desktop_unreadable() -> bool {
    let probe = probe_input_desktop();
    probe.is_winlogon || probe.access_denied
}

pub(super) fn wake_display() {
    let local_ok = wake_display_local();
    let status = detect_status(true);
    if is_windows_service_running() {
        if status.locked {
            let _ = send_pipe_wake_and_dismiss_curtain_request();
        } else if !local_ok {
            let _ = send_pipe_wake_request();
        }
    } else if status.locked && local_ok {
        let probe = probe_input_desktop();
        if probe.can_access_input_desktop && !probe.is_winlogon {
            let backend = iwr_input::win32::Win32InputBackend::new_without_worker_fallback();
            backend.key("Space", true);
            backend.key("Space", false);
        }
    }
}

struct KeepAwakeWorker {
    active: Mutex<bool>,
    cv: Condvar,
}

static KEEP_AWAKE_WORKER: OnceLock<Option<Arc<KeepAwakeWorker>>> = OnceLock::new();

fn keep_awake_worker() -> Option<&'static Arc<KeepAwakeWorker>> {
    KEEP_AWAKE_WORKER
        .get_or_init(|| {
            let shared = Arc::new(KeepAwakeWorker {
                active: Mutex::new(false),
                cv: Condvar::new(),
            });
            let bg = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("iwr-win32-keep-awake".to_string())
                .spawn(move || loop {
                    let mut guard = bg.active.lock().unwrap_or_else(|e| e.into_inner());
                    while !*guard {
                        guard = bg.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                    let mut power_req = Win32PowerRequest::create("iwRemote active session");
                    if let Some(ref mut req) = power_req {
                        req.set_active(true);
                    }
                    while *guard {
                        if let Some(ref mut req) = power_req {
                            req.set_active(true);
                        }
                        // SAFETY: [Category 8 — FFI Boundary UB] Per-thread Win32 power assertion
                        // kept alive on this dedicated thread until deactivated below.
                        unsafe {
                            let _ = SetThreadExecutionState(
                                ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED,
                            );
                        }
                        let (next_guard, _) = bg
                            .cv
                            .wait_timeout(guard, Duration::from_secs(20))
                            .unwrap_or_else(|e| e.into_inner());
                        guard = next_guard;
                    }
                    // SAFETY: [Category 8 — FFI Boundary UB] Clears continuous execution state on
                    // the exact thread that originally acquired it.
                    unsafe {
                        let _ = SetThreadExecutionState(ES_CONTINUOUS);
                    }
                    if let Some(mut req) = power_req.take() {
                        req.set_active(false);
                        drop(req);
                    }
                })
                .ok()?;
            Some(shared)
        })
        .as_ref()
}

pub(super) fn set_session_keep_awake(active: bool) {
    if !active && KEEP_AWAKE_WORKER.get().is_none() {
        return;
    }
    if let Some(worker) = keep_awake_worker() {
        let mut guard = worker.active.lock().unwrap_or_else(|e| e.into_inner());
        if *guard != active {
            *guard = active;
            worker.cv.notify_all();
        }
    }
}

pub(super) fn attempt_unlock_os(
    password: &str,
    allow_remote_unlock: bool,
    input: &dyn InputBackend,
) -> UnlockAttemptOutcome {
    if !detect_status(allow_remote_unlock).locked {
        iwr_input::win32::set_session_locked_hint(false);
        return UnlockAttemptOutcome::Unlocked;
    }
    let service_running = is_windows_service_running();
    if service_running {
        if let Err(err) = send_pipe_unlock_request(password) {
            return UnlockAttemptOutcome::WorkerUnavailable(err);
        }
    } else if iwr_input::win32::sync_thread_input_desktop() {
        let probe = probe_input_desktop();
        if probe.can_access_input_desktop
            && !probe.is_winlogon
            && probe.foreground == ForegroundWindowState::UnlockedUserWindow
        {
            iwr_input::win32::set_session_locked_hint(false);
            return UnlockAttemptOutcome::Unlocked;
        }
        if !probe.is_winlogon {
            // Without iwRemoteService, lifting LockApp switches to WinSta0\Winlogon which this
            // unelevated process cannot access.
            return UnlockAttemptOutcome::ServiceNotRunning;
        }
        if inject_unlock_sequence(password, input).is_err() {
            return UnlockAttemptOutcome::ServiceNotRunning;
        }
    } else {
        return UnlockAttemptOutcome::ServiceNotRunning;
    }

    let deadline = Instant::now() + LOCK_POLL_TIMEOUT;
    loop {
        std::thread::sleep(LOCK_POLL_INTERVAL);
        let status = detect_status(allow_remote_unlock);
        if !status.locked {
            iwr_input::win32::set_session_locked_hint(false);
            return UnlockAttemptOutcome::Unlocked;
        }
        if Instant::now() >= deadline {
            if !service_running {
                let probe = probe_input_desktop();
                if status.requires_service == Some(true)
                    || probe.access_denied
                    || (!probe.is_winlogon
                        && probe.foreground != ForegroundWindowState::UnlockedUserWindow)
                {
                    return UnlockAttemptOutcome::ServiceNotRunning;
                }
            }
            return UnlockAttemptOutcome::CredentialOrLocked;
        }
    }
}
