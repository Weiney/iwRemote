use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_SERVICE_ALREADY_RUNNING, HANDLE, STILL_ACTIVE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, SetTokenInformation,
    TokenElevation, TokenPrimary, TokenSessionId, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID,
    TOKEN_ALL_ACCESS, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, CreateServiceW, OpenSCManagerW, OpenServiceW,
    QueryServiceStatus, RegisterServiceCtrlHandlerW, SetServiceStatus, StartServiceCtrlDispatcherW,
    StartServiceW, SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SERVICE_ACCEPT_STOP,
    SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_STOP_PENDING, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcessToken,
    WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

use super::win32_pipe::{notify_pipe_stop, run_unlock_pipe_loop};
use super::WinlogonServiceStatus;

const SERVICE_NAME: &str = "iwRemoteService";
const SERVICE_DISPLAY_NAME: &str = "iwRemote Winlogon Service";

static STATUS_HANDLE: AtomicIsize = AtomicIsize::new(0);
pub(super) static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

pub(super) fn to_wide_nul(s: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = s.encode_utf16().collect();
    wide.push(0);
    wide
}

pub(super) fn strip_verbatim_prefix(path: &std::path::Path) -> String {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

pub(super) fn is_current_process_elevated() -> bool {
    // SAFETY: Queries `TokenElevation` on the current process token and closes the opened handle.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return false;
        }
        let mut elev: TOKEN_ELEVATION = zeroed();
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elev as *mut TOKEN_ELEVATION).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        let _ = CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

pub fn auto_install_service_if_elevated() {
    if is_current_process_elevated() && !query_service_status().running {
        let _ = std::thread::Builder::new()
            .name("iwr-svc-autoinstall".to_string())
            .spawn(|| {
                let _ = run_install_service();
            });
    }
}

pub(super) fn launch_session_worker_process(sid: u32) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("failed resolving current_exe for session worker: {e}"))?;
    let exe_clean = strip_verbatim_prefix(&exe);
    let exe_w = to_wide_nul(&exe_clean);
    let mut cmd_w = to_wide_nul(&format!("\"{exe_clean}\" --winlogon-worker {sid}"));
    let mut desktop_w = to_wide_nul(r"WinSta0\Default");

    // SAFETY: Duplicates the service SYSTEM token, sets `TokenSessionId` to `sid`,
    // spawns `iwRemote.exe --winlogon-worker <sid>` hidden (`CREATE_NO_WINDOW`), and closes all handles.
    unsafe {
        let mut cur_token: HANDLE = null_mut();
        let access = TOKEN_QUERY
            | TOKEN_DUPLICATE
            | TOKEN_ASSIGN_PRIMARY
            | TOKEN_ADJUST_DEFAULT
            | TOKEN_ADJUST_SESSIONID;
        if OpenProcessToken(GetCurrentProcess(), access, &mut cur_token) == 0
            || cur_token.is_null()
        {
            return Err(format!("OpenProcessToken failed ({})", GetLastError()));
        }

        let mut dup_token: HANDLE = null_mut();
        let dup_ok = DuplicateTokenEx(
            cur_token,
            TOKEN_ALL_ACCESS,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut dup_token,
        );
        let dup_err = GetLastError();
        let _ = CloseHandle(cur_token);
        if dup_ok == 0 || dup_token.is_null() {
            return Err(format!("DuplicateTokenEx failed ({dup_err})"));
        }

        let set_ok = SetTokenInformation(
            dup_token,
            TokenSessionId,
            (&sid as *const u32).cast(),
            size_of::<u32>() as u32,
        );
        if set_ok == 0 {
            let err = GetLastError();
            let _ = CloseHandle(dup_token);
            return Err(format!("SetTokenInformation(TokenSessionId) failed ({err})"));
        }

        let mut si: STARTUPINFOW = zeroed();
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desktop_w.as_mut_ptr();
        let mut pi: PROCESS_INFORMATION = zeroed();

        let create_ok = CreateProcessAsUserW(
            dup_token,
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &si,
            &mut pi,
        );
        let create_err = GetLastError();
        let _ = CloseHandle(dup_token);
        if create_ok == 0 {
            return Err(format!(
                "CreateProcessAsUserW(--winlogon-worker {sid}) failed ({create_err})"
            ));
        }
        if !pi.hThread.is_null() {
            let _ = CloseHandle(pi.hThread);
        }
        if !pi.hProcess.is_null() {
            let _ = CloseHandle(pi.hProcess);
        }
    }
    Ok(())
}

pub fn query_service_status() -> WinlogonServiceStatus {
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return WinlogonServiceStatus {
                supported: true,
                installed: false,
                running: false,
                error: Some(format!("OpenSCManagerW failed ({})", GetLastError())),
            };
        }
        let name = to_wide_nul(SERVICE_NAME);
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_STATUS);
        if svc.is_null() {
            let _ = CloseServiceHandle(scm);
            return WinlogonServiceStatus {
                supported: true,
                installed: false,
                running: false,
                error: None,
            };
        }
        let mut st: SERVICE_STATUS = zeroed();
        let ok = QueryServiceStatus(svc, &mut st);
        let err = if ok == 0 { Some(GetLastError()) } else { None };
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        WinlogonServiceStatus {
            supported: true,
            installed: true,
            running: ok != 0 && st.dwCurrentState == SERVICE_RUNNING,
            error: err.map(|e| format!("QueryServiceStatus failed ({e})")),
        }
    }
}

pub fn install_service_elevated() -> WinlogonServiceStatus {
    let Ok(exe) = std::env::current_exe() else {
        return WinlogonServiceStatus {
            supported: true,
            installed: false,
            running: false,
            error: Some("failed to resolve executable path".to_string()),
        };
    };
    let verb_w = to_wide_nul("runas");
    let exe_clean = strip_verbatim_prefix(&exe);
    let exe_w = to_wide_nul(&exe_clean);
    let params_w = to_wide_nul("--install-service");
    let mut child_exit_code: Option<u32> = None;
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = zeroed();
        sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS;
        sei.lpVerb = verb_w.as_ptr();
        sei.lpFile = exe_w.as_ptr();
        sei.lpParameters = params_w.as_ptr();
        sei.nShow = 0;
        if ShellExecuteExW(&mut sei) == 0 {
            let err = GetLastError();
            let mut st = query_service_status();
            st.error = Some(format!("elevation failed ({err})"));
            return st;
        }
        if !sei.hProcess.is_null() {
            let wait = WaitForSingleObject(sei.hProcess, 5000);
            if wait == WAIT_OBJECT_0 {
                let mut exit_code: u32 = 0;
                if GetExitCodeProcess(sei.hProcess, &mut exit_code) != 0
                    && exit_code != STILL_ACTIVE as u32
                {
                    child_exit_code = Some(exit_code);
                }
            }
            let _ = CloseHandle(sei.hProcess);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let mut st = query_service_status();
        if st.running {
            return st;
        }
        if child_exit_code.is_some_and(|code| code != 0) || Instant::now() >= deadline {
            if st.error.is_none() {
                st.error = Some(match child_exit_code {
                    Some(code) if code != 0 => {
                        format!("elevated service installer exited with code {code}")
                    }
                    Some(_) if !st.installed => {
                        "elevated service installation did not register the service".to_string()
                    }
                    Some(_) => "service was installed but failed to reach running state".to_string(),
                    None if !st.installed => {
                        "elevated service installer timed out before completing".to_string()
                    }
                    None => "service did not reach running state in time".to_string(),
                });
            }
            return st;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

pub fn run_install_service() -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        return 1;
    };
    let exe_clean = strip_verbatim_prefix(&exe);
    let bin_path = format!("\"{exe_clean}\" --service-run");
    let name_w = to_wide_nul(SERVICE_NAME);
    let disp_w = to_wide_nul(SERVICE_DISPLAY_NAME);
    let bin_w = to_wide_nul(&bin_path);
    unsafe {
        let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE);
        if scm.is_null() {
            return 1;
        }
        let mut svc = OpenServiceW(scm, name_w.as_ptr(), SERVICE_ALL_ACCESS);
        if svc.is_null() {
            svc = CreateServiceW(
                scm,
                name_w.as_ptr(),
                disp_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
        } else {
            let _ = ChangeServiceConfigW(
                svc,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
                disp_w.as_ptr(),
            );
        }
        if svc.is_null() {
            let _ = CloseServiceHandle(scm);
            return 1;
        }
        let started =
            StartServiceW(svc, 0, null()) != 0 || GetLastError() == ERROR_SERVICE_ALREADY_RUNNING;
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
        if started { 0 } else { 1 }
    }
}

pub fn run_service_dispatcher() -> i32 {
    let mut name_w = to_wide_nul(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name_w.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok != 0 { 0 } else { 1 }
}

fn report_status(state: u32, controls: u32) {
    let raw = STATUS_HANDLE.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    let st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_START_PENDING { 3000 } else { 0 },
    };
    unsafe {
        let _ = SetServiceStatus(raw as SERVICE_STATUS_HANDLE, &st);
    }
}

unsafe extern "system" fn service_ctrl_handler(ctrl: u32) {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if ctrl == SERVICE_CONTROL_STOP {
            STOP_REQUESTED.store(true, Ordering::Release);
            report_status(SERVICE_STOP_PENDING, 0);
            notify_pipe_stop();
        }
    }));
    if res.is_err() {
        eprintln!("[iwr-desktop] panic caught in win32 service_ctrl_handler");
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let name_w = to_wide_nul(SERVICE_NAME);
        let handle = RegisterServiceCtrlHandlerW(name_w.as_ptr(), Some(service_ctrl_handler));
        if handle.is_null() {
            return;
        }
        STATUS_HANDLE.store(handle as isize, Ordering::Release);
        STOP_REQUESTED.store(false, Ordering::Release);
        report_status(SERVICE_START_PENDING, 0);
        report_status(SERVICE_RUNNING, SERVICE_ACCEPT_STOP);
        run_unlock_pipe_loop();
        report_status(SERVICE_STOPPED, 0);
    }));
    if res.is_err() {
        eprintln!("[iwr-desktop] panic caught in win32 service_main");
        report_status(SERVICE_STOPPED, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::strip_verbatim_prefix;
    use std::path::Path;

    #[test]
    fn strip_verbatim_prefix_normalizes_drive_and_unc_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Program Files\iwRemote\iwRemote.exe")),
            r"C:\Program Files\iwRemote\iwRemote.exe"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\iwRemote.exe")),
            r"\\server\share\iwRemote.exe"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\iwRemote\iwRemote.exe")),
            r"C:\iwRemote\iwRemote.exe"
        );
    }
}
