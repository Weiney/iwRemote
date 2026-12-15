use super::ScreenLockStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ForegroundWindowState {
    LockUi,
    NoForeground,
    UnlockedUserWindow,
}

pub(super) fn select_target_wts_session_id(
    current_process_sid: Option<u32>,
    active_console_sid: u32,
    wts_current_session_sentinel: u32,
) -> u32 {
    match current_process_sid {
        Some(0) | None => {
            if active_console_sid == u32::MAX {
                wts_current_session_sentinel
            } else {
                active_console_sid
            }
        }
        Some(sid) => sid,
    }
}

pub(super) fn interpret_wts_session_flags(
    session_flags: i32,
    is_win7_or_server2008r2: bool,
) -> Option<bool> {
    // Windows 7 / Server 2008 R2 (NT 6.1) reversed WTS_SESSIONSTATE_LOCK/UNLOCK values.
    if is_win7_or_server2008r2 {
        match session_flags {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    } else {
        match session_flags {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        }
    }
}

pub(super) fn is_lock_ui_exe_path(path: &str) -> bool {
    let filename = path.rsplit(['\\', '/']).next().unwrap_or(path);
    filename.eq_ignore_ascii_case("LockApp.exe") || filename.eq_ignore_ascii_case("LogonUI.exe")
}

pub(super) fn evaluate_win32_lock_status(
    allow_remote_unlock: bool,
    wts_locked: Option<bool>,
    can_access_input_desktop: bool,
    is_winlogon: bool,
    access_denied: bool,
    foreground: ForegroundWindowState,
    service_running: bool,
) -> ScreenLockStatus {
    let locked = if is_winlogon {
        true
    } else if !can_access_input_desktop {
        match wts_locked {
            Some(v) => v,
            None => access_denied,
        }
    } else {
        match wts_locked {
            Some(true) => foreground != ForegroundWindowState::UnlockedUserWindow,
            Some(false) | None => false,
        }
    };
    let requires_service = Some(!service_running && !can_access_input_desktop);
    let can_unlock = allow_remote_unlock && (service_running || can_access_input_desktop);
    ScreenLockStatus {
        locked,
        can_unlock,
        requires_service,
    }
}
