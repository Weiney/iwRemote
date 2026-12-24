use super::ScreenLockStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundWindowState {
    /// Windows 10/11 LockApp.exe clock/Spotlight curtain (runs on WinSta0\Winlogon!).
    LockAppCurtain,
    /// LogonUI.exe credential input UI.
    LogonUi,
    /// Legacy/generic lock UI state when specific lock process is not distinguished.
    LockUi,
    /// No foreground window (e.g. desktop wallpaper or transitional state).
    NoForeground,
    /// Foreground window belongs to a protected/elevated process whose image path could not
    /// be queried by an unelevated process on the Default desktop.
    ProtectedOrUnknown,
    /// Regular unlocked user application window.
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

#[cfg(test)]
pub(super) fn is_lock_ui_exe_path(path: &str) -> bool {
    matches!(
        classify_foreground_exe_path(path),
        ForegroundWindowState::LockAppCurtain | ForegroundWindowState::LogonUi
    )
}

pub(super) fn classify_foreground_exe_path(path: &str) -> ForegroundWindowState {
    let filename = path.rsplit(['\\', '/']).next().unwrap_or(path);
    if filename.eq_ignore_ascii_case("LockApp.exe") {
        ForegroundWindowState::LockAppCurtain
    } else if filename.eq_ignore_ascii_case("LogonUI.exe") {
        ForegroundWindowState::LogonUi
    } else {
        ForegroundWindowState::UnlockedUserWindow
    }
}

/// Returns `true` when the Windows 10/11 LockApp clock/Spotlight curtain still covers
/// the LogonUI credential box and must be dismissed (e.g. via Space) before typing.
///
/// Crucially, on Windows 10/11 `LockApp.exe` runs inside `WinSta0\Winlogon`, so
/// `is_winlogon == true` alone does NOT mean `LogonUI.exe` has focus!
pub(super) fn is_lock_curtain_visible(is_winlogon: bool, fg: ForegroundWindowState) -> bool {
    match fg {
        ForegroundWindowState::LockAppCurtain => true,
        ForegroundWindowState::LogonUi | ForegroundWindowState::UnlockedUserWindow => false,
        ForegroundWindowState::LockUi | ForegroundWindowState::ProtectedOrUnknown => false,
        ForegroundWindowState::NoForeground => !is_winlogon,
    }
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
            Some(true) => matches!(
                foreground,
                ForegroundWindowState::LockAppCurtain
                    | ForegroundWindowState::LogonUi
                    | ForegroundWindowState::LockUi
                    | ForegroundWindowState::NoForeground
            ),
            Some(false) | None => false,
        }
    };
    // On Windows 10/11, unlocking a locked session requires injecting credentials onto the
    // `WinSta0\Winlogon` secure desktop. A standard (non-SYSTEM) process on `Default` cannot
    // follow the transition to `Winlogon` once LockApp lifts, so remote unlock requires
    // `iwRemoteService` unless this process itself can access `Winlogon`.
    let can_reach_secure_desktop = service_running || (can_access_input_desktop && is_winlogon);
    let requires_service = if locked {
        Some(!can_reach_secure_desktop)
    } else {
        Some(!service_running && !can_access_input_desktop)
    };
    let can_unlock = allow_remote_unlock && if locked {
        can_reach_secure_desktop
    } else {
        service_running || can_access_input_desktop
    };
    ScreenLockStatus {
        locked,
        can_unlock,
        requires_service,
    }
}
