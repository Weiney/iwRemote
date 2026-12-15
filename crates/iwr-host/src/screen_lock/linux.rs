pub(crate) fn parse_loginctl_locked_hint(raw: &str) -> Option<bool> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let val = if line.len() >= 11 && line[..11].eq_ignore_ascii_case("LockedHint=") {
        line[11..].trim()
    } else {
        line
    };
    if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") || val == "1" {
        Some(true)
    } else if val.eq_ignore_ascii_case("no") || val.eq_ignore_ascii_case("false") || val == "0" {
        Some(false)
    } else {
        None
    }
}

pub(crate) fn resolve_loginctl_session_target(xdg_session_id: Option<&str>) -> &str {
    match xdg_session_id.map(str::trim) {
        Some(id)
            if !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) =>
        {
            id
        }
        _ => "self",
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use std::io::Read;
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use iwr_input::InputBackend;

    use super::{parse_loginctl_locked_hint, resolve_loginctl_session_target};
    use crate::screen_lock::ScreenLockStatus;

    const LOGINCTL_TIMEOUT: Duration = Duration::from_millis(1200);

    fn wait_child_bounded(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(st)) => return Some(st),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(8)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
    }

    fn run_cmd_stdout(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let reader = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = (&mut stdout).take(256).read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });
        let status = wait_child_bounded(&mut child, timeout);
        let output = reader.join().ok()?;
        status.filter(ExitStatus::success).map(|_| output)
    }

    fn run_cmd_ok(program: &str, args: &[&str], timeout: Duration) -> bool {
        let Ok(mut child) = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        wait_child_bounded(&mut child, timeout).is_some_and(|st| st.success())
    }

    #[derive(Default)]
    pub struct LinuxScreenLockBackend;

    impl LinuxScreenLockBackend {
        pub const fn new() -> Self {
            Self
        }

        pub fn query_locked_state(&self) -> Option<bool> {
            let env_sid = std::env::var("XDG_SESSION_ID").ok();
            let target = resolve_loginctl_session_target(env_sid.as_deref());
            if let Some(out) = run_cmd_stdout(
                "loginctl",
                &["show-session", target, "-p", "LockedHint", "--value"],
                LOGINCTL_TIMEOUT,
            ) {
                if let Some(parsed) = parse_loginctl_locked_hint(&out) {
                    return Some(parsed);
                }
            }
            if target != "self" {
                if let Some(out) = run_cmd_stdout(
                    "loginctl",
                    &["show-session", "self", "-p", "LockedHint", "--value"],
                    LOGINCTL_TIMEOUT,
                ) {
                    return parse_loginctl_locked_hint(&out);
                }
            }
            None
        }

        pub fn detect_status(&self, allow_remote_unlock: bool) -> ScreenLockStatus {
            ScreenLockStatus {
                locked: self.query_locked_state().unwrap_or(false),
                can_unlock: allow_remote_unlock,
                requires_service: None,
            }
        }

        pub fn lock_now(&self, input: &dyn InputBackend) {
            let env_sid = std::env::var("XDG_SESSION_ID").ok();
            let target = resolve_loginctl_session_target(env_sid.as_deref());
            if target != "self"
                && run_cmd_ok("loginctl", &["lock-session", target], LOGINCTL_TIMEOUT)
            {
                return;
            }
            if run_cmd_ok("loginctl", &["lock-session"], LOGINCTL_TIMEOUT) {
                return;
            }
            if run_cmd_ok("xdg-screensaver", &["lock"], LOGINCTL_TIMEOUT) {
                return;
            }
            input.special(iwr_protocol::SpecialAction::LockScreen);
        }
    }
}

#[cfg(target_os = "linux")]
pub use sys::LinuxScreenLockBackend;
