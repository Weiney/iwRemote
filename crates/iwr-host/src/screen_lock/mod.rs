#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod rate_limit;
#[cfg(windows)]
mod win32;
#[cfg(any(windows, test))]
mod win32_logic;
mod win32_pipe;

#[cfg(test)]
mod tests;

use std::sync::Mutex;

use iwr_input::InputBackend;
use iwr_protocol::{AutoLockPolicy, DirectControlMsg};

use crate::privacy_curtain::SessionAuthKind;

use rate_limit::{PasswordZeroizeGuard, SimulatedLockState};
pub use rate_limit::{MAX_UNLOCK_ATTEMPTS, UNLOCK_COOLDOWN};
#[cfg(windows)]
pub use win32::{
    is_lock_curtain_active as win32_is_lock_curtain_active,
    is_session_locked_or_secure_desktop as win32_is_session_locked_or_secure_desktop,
    UNLOCK_PIPE_NAME,
};
pub use win32_pipe::{
    parse_service_pipe_request, ServicePipeAction, SERVICE_PIPE_IO_TIMEOUT_MS,
    SERVICE_UNLOCK_PIPE_TIMEOUT_MS,
};
#[cfg(windows)]
pub use win32_pipe::{
    clear_service_control_token, perform_win32_unlock_on_current_thread,
    perform_win32_wake_on_current_thread, register_service_control_token,
};

pub const MAX_UNLOCK_PASSWORD_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnlockAttemptOutcome {
    Unlocked,
    ServiceNotRunning,
    WorkerUnavailable(String),
    CredentialOrLocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenLockStatus {
    pub locked: bool,
    pub can_unlock: bool,
    pub requires_service: Option<bool>,
}

pub fn is_windows_service_running() -> bool {
    #[cfg(windows)]
    {
        win32::is_windows_service_running()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub const fn should_auto_lock(policy: AutoLockPolicy, was_locked_on_connect: bool) -> bool {
    match policy {
        AutoLockPolicy::Always => true,
        AutoLockPolicy::IfWasLocked | AutoLockPolicy::Auto => was_locked_on_connect,
        AutoLockPolicy::Never => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoLockContext {
    pub was_locked_on_connect: bool,
    pub auth_kind: SessionAuthKind,
    pub unattended_curtain_activated: bool,
    pub session_curtain_active_at_end: bool,
    pub local_emergency_exit_triggered: bool,
    pub recent_genuine_local_input: bool,
    pub lock_screen_reachable: bool,
}

pub const fn should_auto_lock_with_context(
    policy: AutoLockPolicy,
    ctx: &AutoLockContext,
) -> bool {
    match policy {
        AutoLockPolicy::Never => false,
        AutoLockPolicy::Always => true,
        AutoLockPolicy::IfWasLocked => ctx.was_locked_on_connect,
        AutoLockPolicy::Auto => {
            if ctx.was_locked_on_connect {
                return true;
            }
            if matches!(ctx.auth_kind, SessionAuthKind::InteractiveApproval) {
                return false;
            }
            if ctx.local_emergency_exit_triggered || ctx.recent_genuine_local_input {
                return false;
            }
            if matches!(ctx.auth_kind, SessionAuthKind::TempPassword)
                && !ctx.session_curtain_active_at_end
            {
                return false;
            }
            if ctx.session_curtain_active_at_end || ctx.unattended_curtain_activated {
                return ctx.lock_screen_reachable;
            }
            false
        }
    }
}

pub fn is_lock_screen_reachable(fake_mode: bool) -> bool {
    if fake_mode {
        return true;
    }
    #[cfg(windows)]
    {
        is_windows_service_running()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn env_truthy(key: &str) -> bool {
    std::env::var(key)
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

pub struct ScreenLockController {
    fake_mode: bool,
    simulated: Mutex<SimulatedLockState>,
    limiter: rate_limit::UnlockRateLimiter,
    attempt_mutex: Mutex<()>,
}

impl ScreenLockController {
    pub fn new(fake_capture: bool) -> Self {
        Self {
            fake_mode: fake_capture || env_truthy("IWR_FAKE_CAPTURE"),
            simulated: Mutex::new(SimulatedLockState::default()),
            limiter: rate_limit::UnlockRateLimiter::default(),
            attempt_mutex: Mutex::new(()),
        }
    }

    pub fn is_fake_mode(&self) -> bool {
        self.fake_mode
    }

    pub fn set_simulated_locked(&self, locked: bool) {
        let mut guard = self.simulated.lock().unwrap_or_else(|e| e.into_inner());
        guard.locked = locked;
    }

    pub fn is_simulated_locked(&self) -> bool {
        self.simulated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .locked
    }

    pub fn set_simulated_password(&self, password: &str) {
        let mut guard = self.simulated.lock().unwrap_or_else(|e| e.into_inner());
        guard.password = Some(password.to_string());
    }

    pub fn clear_scope(&self, scope_key: &str) {
        self.limiter.clear_scope(scope_key);
    }

    pub fn remaining_attempts(&self, scope_key: &str) -> u8 {
        self.limiter.remaining_attempts(scope_key)
    }

    pub fn detect_status(&self, allow_remote_unlock: bool) -> ScreenLockStatus {
        if self.fake_mode {
            return ScreenLockStatus {
                locked: self.is_simulated_locked(),
                can_unlock: allow_remote_unlock,
                requires_service: if cfg!(windows) { Some(false) } else { None },
            };
        }
        #[cfg(target_os = "macos")]
        {
            macos::detect_status(allow_remote_unlock)
        }
        #[cfg(windows)]
        {
            win32::detect_status(allow_remote_unlock)
        }
        #[cfg(target_os = "linux")]
        {
            linux::LinuxScreenLockBackend::new().detect_status(allow_remote_unlock)
        }
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        {
            ScreenLockStatus {
                locked: false,
                can_unlock: allow_remote_unlock,
                requires_service: None,
            }
        }
    }

    pub fn lock_now(&self, input: &dyn InputBackend) {
        if self.fake_mode {
            self.set_simulated_locked(true);
            return;
        }
        #[cfg(target_os = "macos")]
        macos::lock_now(input);
        #[cfg(windows)]
        win32::lock_now(input);
        #[cfg(target_os = "linux")]
        linux::LinuxScreenLockBackend::new().lock_now(input);
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        input.special(iwr_protocol::SpecialAction::LockScreen);
    }

    pub fn is_display_asleep(&self) -> bool {
        if self.fake_mode {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            macos::is_display_asleep()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    pub fn wake_display(&self) {
        if !self.fake_mode {
            #[cfg(target_os = "macos")]
            macos::wake_display();
            #[cfg(windows)]
            win32::wake_display();
        }
    }

    pub fn set_session_keep_awake(&self, active: bool) {
        if !self.fake_mode {
            #[cfg(target_os = "macos")]
            macos::set_session_keep_awake(active);
            #[cfg(windows)]
            win32::set_session_keep_awake(active);
            #[cfg(not(any(target_os = "macos", windows)))]
            let _ = active;
        }
    }

    pub fn is_secure_desktop_unreadable(&self) -> bool {
        #[cfg(windows)]
        {
            !self.fake_mode && win32::is_secure_desktop_unreadable()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn attempt_unlock(
        &self,
        scope_key: &str,
        password: String,
        allow_remote_unlock: bool,
        input: &dyn InputBackend,
    ) -> DirectControlMsg {
        let guard_pw = PasswordZeroizeGuard(password);
        let _attempt_guard = self.attempt_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let status = self.detect_status(allow_remote_unlock);
        let remaining_now = self.remaining_attempts(scope_key);

        if remaining_now == 0 {
            return DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: status.locked,
                remaining_attempts: 0,
                error: Some(
                    "Too many failed attempts; please wait 30s before retrying.".to_string(),
                ),
            };
        }
        if !allow_remote_unlock {
            return DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: status.locked,
                remaining_attempts: remaining_now,
                error: Some("Remote unlock is disabled on this host.".to_string()),
            };
        }
        if guard_pw.0.is_empty() || guard_pw.0.len() > MAX_UNLOCK_PASSWORD_BYTES {
            return DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: status.locked,
                remaining_attempts: remaining_now,
                error: Some("Invalid password length.".to_string()),
            };
        }
        if !status.can_unlock {
            return DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: status.locked,
                remaining_attempts: remaining_now,
                error: Some(if status.requires_service == Some(true) {
                    "Windows 锁屏助手服务 (iwRemoteService) 未运行，请先在被控端以管理员身份启动或安装服务。".to_string()
                } else {
                    "Remote unlock is unavailable on this host.".to_string()
                }),
            };
        }
        if !status.locked {
            self.clear_scope(scope_key);
            return DirectControlMsg::UnlockOsResult {
                ok: true,
                locked: false,
                remaining_attempts: MAX_UNLOCK_ATTEMPTS,
                error: None,
            };
        }

        let outcome = if self.fake_mode {
            if self
                .simulated
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .try_unlock(&guard_pw.0)
            {
                UnlockAttemptOutcome::Unlocked
            } else {
                UnlockAttemptOutcome::CredentialOrLocked
            }
        } else {
            #[cfg(target_os = "macos")]
            {
                if macos::attempt_unlock_os(&guard_pw.0, allow_remote_unlock, input) {
                    UnlockAttemptOutcome::Unlocked
                } else {
                    UnlockAttemptOutcome::CredentialOrLocked
                }
            }
            #[cfg(windows)]
            {
                win32::attempt_unlock_os(&guard_pw.0, allow_remote_unlock, input)
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            {
                let _ = input;
                UnlockAttemptOutcome::CredentialOrLocked
            }
        };

        let still_locked = if matches!(outcome, UnlockAttemptOutcome::Unlocked) {
            false
        } else {
            self.detect_status(allow_remote_unlock).locked
        };
        self.finalize_unlock_outcome(scope_key, outcome, still_locked, cfg!(windows))
    }

    pub(crate) fn finalize_unlock_outcome(
        &self,
        scope_key: &str,
        outcome: UnlockAttemptOutcome,
        still_locked: bool,
        is_windows: bool,
    ) -> DirectControlMsg {
        match outcome {
            UnlockAttemptOutcome::Unlocked => {
                self.clear_scope(scope_key);
                DirectControlMsg::UnlockOsResult {
                    ok: true,
                    locked: false,
                    remaining_attempts: MAX_UNLOCK_ATTEMPTS,
                    error: None,
                }
            }
            UnlockAttemptOutcome::ServiceNotRunning => DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: still_locked,
                remaining_attempts: self.remaining_attempts(scope_key),
                error: Some(
                    "Windows 锁屏助手服务 (iwRemoteService) 未运行，请先在被控端以管理员身份启动或安装服务。"
                        .to_string(),
                ),
            },
            UnlockAttemptOutcome::WorkerUnavailable(_detail) => DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: still_locked,
                remaining_attempts: self.remaining_attempts(scope_key),
                error: Some("无法连接系统锁屏桌面助手，请检查被控端服务状态。".to_string()),
            },
            UnlockAttemptOutcome::CredentialOrLocked => {
                let remaining_after = self.limiter.record_failure(scope_key);
                let msg = if remaining_after == 0 {
                    if is_windows {
                        "解锁未成功，尝试次数过多，请等待 30 秒后重试（请确认输入的是 Windows PIN 码或账户密码）。"
                    } else {
                        "Incorrect password; locked out for 30 seconds."
                    }
                } else if is_windows {
                    "解锁未成功：请确认输入的是当前界面的登录凭据（Windows PIN 码或账户密码），或点击手动解锁查看屏幕提示。"
                } else {
                    "Incorrect password or screen remained locked."
                };
                DirectControlMsg::UnlockOsResult {
                    ok: false,
                    locked: still_locked,
                    remaining_attempts: remaining_after,
                    error: Some(msg.to_string()),
                }
            }
        }
    }
}

impl Drop for ScreenLockController {
    fn drop(&mut self) {
        self.set_session_keep_awake(false);
    }
}
