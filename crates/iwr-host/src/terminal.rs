mod io;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
mod unix_sys;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_sys;

use self::io::SessionTerminalInner;
pub(crate) use self::io::{short_thread_tag, ActiveTerminal, PtyExitHook, PtySpawnSpec};
#[cfg(unix)]
use self::unix::PlatformPty;
#[cfg(windows)]
use self::windows::PlatformPty;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iwr_protocol::{DirectControlMsg, SessionMode};
use tokio::sync::mpsc;

pub const MAX_TERMINALS_PER_SESSION: usize = 8;
pub const MIN_COLS: u16 = 20;
pub const MAX_COLS: u16 = 500;
pub const MIN_ROWS: u16 = 5;
pub const MAX_ROWS: u16 = 200;

pub(crate) const READ_CHUNK_BYTES: usize = 16 * 1024;
const MAX_QUEUED_STDIN_BYTES: usize = 4 * 1024 * 1024;
const RECENT_COMMAND_AUTH_GRACE: Duration = Duration::from_secs(15);

static TERMINAL_INSTANCE_SEQ: AtomicU64 = AtomicU64::new(1);

const fn clamp_u16(val: u16, min: u16, max: u16) -> u16 {
    if val < min {
        min
    } else if val > max {
        max
    } else {
        val
    }
}

pub const fn clamp_terminal_size(cols: u16, rows: u16) -> (u16, u16) {
    (
        clamp_u16(cols, MIN_COLS, MAX_COLS),
        clamp_u16(rows, MIN_ROWS, MAX_ROWS),
    )
}

#[derive(Debug, Clone)]
pub struct TerminalOpenRequest {
    pub id: String,
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<String>,
}

#[derive(Debug)]
pub enum TerminalOutbound {
    Data { payload: Vec<u8> },
    Control(DirectControlMsg),
}

pub const fn session_mode_str(mode: SessionMode) -> &'static str {
    match mode {
        SessionMode::Control => "control",
        SessionMode::View => "view",
        SessionMode::File => "file",
        SessionMode::Terminal => "terminal",
    }
}

#[derive(Clone)]
pub struct SessionTerminalState {
    inner: Arc<SessionTerminalInner>,
}

impl SessionTerminalState {
    pub fn new(out_tx: mpsc::Sender<TerminalOutbound>, session_mode: SessionMode) -> Self {
        Self {
            inner: Arc::new(SessionTerminalInner {
                terminals: Mutex::new(HashMap::new()),
                last_command_at: Mutex::new(None),
                out_tx,
                session_mode,
                shutting_down: AtomicBool::new(false),
            }),
        }
    }

    pub fn open_terminal(&self, req: TerminalOpenRequest) {
        if self.inner.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let TerminalOpenRequest {
            id,
            cols,
            rows,
            cwd,
        } = req;
        if id.is_empty() || id.len() > usize::from(u8::MAX) {
            self.send_term_error(id, "invalid terminal id".to_string());
            return;
        }
        if let Some(err) = self.check_slot_available(&id) {
            self.send_term_error(id, err);
            return;
        }

        let (clamped_cols, clamped_rows) = clamp_terminal_size(cols, rows);
        let spec = PtySpawnSpec {
            cols: clamped_cols,
            rows: clamped_rows,
            cwd,
            session_mode: session_mode_str(self.inner.session_mode),
        };
        let (pty, writer, reader, shell) = match PlatformPty::spawn(&spec) {
            Ok(parts) => parts,
            Err(err) => {
                self.send_term_error(id, err);
                return;
            }
        };

        let instance_id = TERMINAL_INSTANCE_SEQ.fetch_add(1, Ordering::Relaxed);
        let (entry, closed_by_host) = ActiveTerminal::new(&id, instance_id, pty, writer);
        let reject_reason = {
            let mut guard = self
                .inner
                .terminals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if self.inner.shutting_down.load(Ordering::Acquire) {
                drop(entry);
                return;
            }
            if guard.contains_key(&id) {
                drop(entry);
                Some("duplicate terminal id".to_string())
            } else if guard.len() >= MAX_TERMINALS_PER_SESSION {
                drop(entry);
                Some(format!(
                    "maximum concurrent terminals ({MAX_TERMINALS_PER_SESSION}) reached"
                ))
            } else {
                guard.insert(id.clone(), entry);
                None
            }
        };
        if let Some(err) = reject_reason {
            self.send_term_error(id, err);
            return;
        }
        *self
            .inner
            .last_command_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());

        let ready = DirectControlMsg::TermReady {
            id: id.clone(),
            ok: true,
            shell: Some(shell),
            error: None,
        };
        if self
            .inner
            .out_tx
            .blocking_send(TerminalOutbound::Control(ready))
            .is_err()
        {
            self.close_terminal(&id);
            return;
        }
        reader.start(PtyExitHook {
            inner: Arc::downgrade(&self.inner),
            id,
            instance_id,
            closed_by_host,
            out_tx: self.inner.out_tx.clone(),
        });
    }

    pub fn write_input(&self, id: &str, data: &[u8]) {
        if data.is_empty() || self.inner.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let target = {
            let guard = self
                .inner
                .terminals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.get(id).and_then(|e| {
                e.stdin_tx
                    .as_ref()
                    .map(|tx| (tx.clone(), Arc::clone(&e.queued_stdin_bytes)))
            })
        };
        let Some((tx, queued)) = target else {
            return;
        };
        let prev = queued.fetch_add(data.len(), Ordering::AcqRel);
        if prev.saturating_add(data.len()) > MAX_QUEUED_STDIN_BYTES
            || tx.send(data.to_vec()).is_err()
        {
            queued.fetch_sub(data.len(), Ordering::AcqRel);
        } else if data.contains(&b'\r') || data.contains(&b'\n') {
            *self
                .inner
                .last_command_at
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        }
    }

    pub fn resize_terminal(&self, id: &str, cols: u16, rows: u16) {
        let (clamped_cols, clamped_rows) = clamp_terminal_size(cols, rows);
        let guard = self
            .inner
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get(id) {
            entry.pty.resize(clamped_cols, clamped_rows);
        }
    }

    pub fn close_terminal(&self, id: &str) -> bool {
        let (removed, is_empty) = {
            let mut guard = self
                .inner
                .terminals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let removed = guard.remove(id);
            (removed, guard.is_empty())
        };
        if is_empty {
            *self
                .inner
                .last_command_at
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
        if let Some(mut entry) = removed {
            entry.close();
            true
        } else {
            false
        }
    }

    pub fn close_all(&self) {
        let drained: Vec<(String, ActiveTerminal)> = self
            .inner
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        *self
            .inner
            .last_command_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        for (id, mut entry) in drained {
            entry.close();
            let _ = self.inner.out_tx.try_send(TerminalOutbound::Control(
                DirectControlMsg::TermExit {
                    id,
                    exit_code: None,
                    reason: Some("host_locked".to_string()),
                },
            ));
        }
    }

    pub fn shutdown_all(&self) {
        self.inner.shutting_down.store(true, Ordering::Release);
        let drained: Vec<ActiveTerminal> = self
            .inner
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, v)| v)
            .collect();
        *self
            .inner
            .last_command_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        for mut entry in drained {
            entry.close();
        }
    }

    pub fn should_intercept_host_auth_dialog(&self) -> bool {
        let has_active_fg = {
            let guard = self
                .inner
                .terminals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.is_empty() {
                return false;
            }
            guard
                .values()
                .any(|entry| entry.pty.has_active_foreground_job())
        };
        if has_active_fg {
            return true;
        }
        self.inner
            .last_command_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() < RECENT_COMMAND_AUTH_GRACE)
    }

    fn check_slot_available(&self, id: &str) -> Option<String> {
        let guard = self
            .inner
            .terminals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.contains_key(id) {
            Some("duplicate terminal id".to_string())
        } else if guard.len() >= MAX_TERMINALS_PER_SESSION {
            Some(format!(
                "maximum concurrent terminals ({MAX_TERMINALS_PER_SESSION}) reached"
            ))
        } else {
            None
        }
    }

    fn send_term_error(&self, id: String, error: String) {
        let msg = DirectControlMsg::TermReady {
            id,
            ok: false,
            shell: None,
            error: Some(error),
        };
        let _ = self
            .inner
            .out_tx
            .blocking_send(TerminalOutbound::Control(msg));
    }
}

impl Drop for SessionTerminalState {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            self.shutdown_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_terminal_size_enforces_20_to_500_cols_and_5_to_200_rows() {
        assert_eq!(clamp_terminal_size(0, 0), (20, 5));
        assert_eq!(clamp_terminal_size(19, 4), (20, 5));
        assert_eq!(clamp_terminal_size(20, 5), (20, 5));
        assert_eq!(clamp_terminal_size(80, 24), (80, 24));
        assert_eq!(clamp_terminal_size(500, 200), (500, 200));
        assert_eq!(clamp_terminal_size(501, 201), (500, 200));
        assert_eq!(clamp_terminal_size(u16::MAX, u16::MAX), (500, 200));
    }

    #[test]
    fn should_intercept_host_auth_dialog_gates_on_open_terminals_and_recent_commands() {
        let (tx, mut rx) = mpsc::channel(32);
        let state = SessionTerminalState::new(tx, SessionMode::Terminal);
        assert!(!state.should_intercept_host_auth_dialog());

        state.open_terminal(TerminalOpenRequest {
            id: "t-gate".to_string(),
            cols: 80,
            rows: 24,
            cwd: None,
        });
        let ready = rx.blocking_recv().expect("TermReady");
        assert!(matches!(
            ready,
            TerminalOutbound::Control(DirectControlMsg::TermReady { ok: true, .. })
        ));
        assert!(state.should_intercept_host_auth_dialog());

        *state
            .inner
            .last_command_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Instant::now().checked_sub(RECENT_COMMAND_AUTH_GRACE + Duration::from_secs(1));

        // Even with an open terminal, once the grace window expires and no foreground job is active,
        // interception must become false. (Wait briefly if login shell rc is still finishing.)
        let settle_deadline = Instant::now() + Duration::from_secs(3);
        while state.should_intercept_host_auth_dialog() && Instant::now() < settle_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !state.should_intercept_host_auth_dialog(),
            "idle shell past grace period should not intercept host auth dialogs"
        );

        state.write_input("t-gate", b"echo hi\r");
        assert!(state.should_intercept_host_auth_dialog());

        assert!(state.close_terminal("t-gate"));
        assert!(!state.should_intercept_host_auth_dialog());
    }

    #[cfg(unix)]
    #[test]
    fn unix_pty_foreground_job_transitions_with_child_process() {
        let (tx, mut rx) = mpsc::channel(64);
        let state = SessionTerminalState::new(tx, SessionMode::Terminal);
        state.open_terminal(TerminalOpenRequest {
            id: "t-fg".to_string(),
            cols: 80,
            rows: 24,
            cwd: None,
        });
        let ready = rx.blocking_recv().expect("TermReady");
        assert!(matches!(
            ready,
            TerminalOutbound::Control(DirectControlMsg::TermReady { ok: true, .. })
        ));

        let has_fg = || {
            state
                .inner
                .terminals
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get("t-fg")
                .is_some_and(|e| e.pty.has_active_foreground_job())
        };

        let settle_deadline = Instant::now() + Duration::from_secs(3);
        while has_fg() && Instant::now() < settle_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!has_fg(), "idle shell should have no foreground job");

        state.write_input("t-fg", b"sleep 1\r");
        let start_deadline = Instant::now() + Duration::from_secs(3);
        while !has_fg() && Instant::now() < start_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            has_fg(),
            "foreground sleep job must set has_active_foreground_job() to true"
        );

        // Clear recent-command grace so interception depends solely on foreground job.
        *state
            .inner
            .last_command_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        assert!(state.should_intercept_host_auth_dialog());

        let exit_deadline = Instant::now() + Duration::from_secs(4);
        while has_fg() && Instant::now() < exit_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !has_fg(),
            "has_active_foreground_job() must return to false once child exits"
        );
        assert!(!state.should_intercept_host_auth_dialog());

        assert!(state.close_terminal("t-fg"));
    }
}
