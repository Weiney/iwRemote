use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex, Weak};
use std::time::Instant;

use iwr_protocol::{DirectControlMsg, SessionMode, TerminalDataHeader};
use tokio::sync::mpsc;

use super::{PlatformPty, TerminalOutbound};

pub(crate) struct ActiveTerminal {
    pub(crate) instance_id: u64,
    pub(crate) closed_by_host: Arc<AtomicBool>,
    pub(crate) stdin_tx: Option<std_mpsc::Sender<Vec<u8>>>,
    pub(crate) queued_stdin_bytes: Arc<AtomicUsize>,
    pub(crate) pty: PlatformPty,
}

impl ActiveTerminal {
    pub(crate) fn close(&mut self) {
        self.closed_by_host.store(true, Ordering::Release);
        self.stdin_tx.take();
        self.pty.close();
    }
}

impl Drop for ActiveTerminal {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) struct SessionTerminalInner {
    pub(crate) terminals: Mutex<HashMap<String, ActiveTerminal>>,
    pub(crate) last_command_at: Mutex<Option<Instant>>,
    pub(crate) out_tx: mpsc::Sender<TerminalOutbound>,
    pub(crate) session_mode: SessionMode,
    pub(crate) shutting_down: AtomicBool,
}

pub(crate) struct PtySpawnSpec {
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<String>,
    pub session_mode: &'static str,
}

#[derive(Clone)]
pub(crate) struct PtyExitHook {
    pub(crate) inner: Weak<SessionTerminalInner>,
    pub(crate) id: String,
    pub(crate) instance_id: u64,
    pub(crate) closed_by_host: Arc<AtomicBool>,
    pub(crate) out_tx: mpsc::Sender<TerminalOutbound>,
}

impl PtyExitHook {
    pub(crate) fn is_closed(&self) -> bool {
        self.closed_by_host.load(Ordering::Acquire)
    }

    pub(crate) fn emit_output(&self, chunk: &[u8]) -> bool {
        if chunk.is_empty() {
            return !self.is_closed();
        }
        if self.is_closed() {
            return false;
        }
        let hdr = TerminalDataHeader {
            id: self.id.clone(),
        };
        let mut payload = Vec::with_capacity(1 + self.id.len() + chunk.len());
        if hdr.encode(&mut payload).is_err() {
            return false;
        }
        payload.extend_from_slice(chunk);
        self.out_tx
            .blocking_send(TerminalOutbound::Data { payload })
            .is_ok()
    }

    pub(crate) fn on_process_exit(self, exit_code: Option<i32>, reason: Option<String>) {
        if self.closed_by_host.load(Ordering::Acquire) {
            return;
        }
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        if inner.shutting_down.load(Ordering::Acquire) {
            return;
        }
        let (evicted, became_empty) = {
            let mut guard = inner.terminals.lock().unwrap_or_else(|e| e.into_inner());
            let removed = if guard
                .get(&self.id)
                .is_some_and(|e| e.instance_id == self.instance_id)
            {
                guard.remove(&self.id)
            } else {
                None
            };
            (removed, guard.is_empty())
        };
        if became_empty {
            *inner.last_command_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        let suppressed = self.closed_by_host.load(Ordering::Acquire)
            || inner.shutting_down.load(Ordering::Acquire);
        drop(evicted);
        if !suppressed {
            let _ =
                self.out_tx
                    .blocking_send(TerminalOutbound::Control(DirectControlMsg::TermExit {
                        id: self.id,
                        exit_code,
                        reason,
                    }));
        }
    }
}

pub(crate) fn short_thread_tag(id: &str) -> &str {
    let mut end = id.len().min(16);
    while end > 0 && !id.is_char_boundary(end) {
        end -= 1;
    }
    &id[..end]
}

pub(crate) fn spawn_stdin_writer<W: Write + Send + 'static>(
    id: &str,
    mut writer: W,
    queued_bytes: Arc<AtomicUsize>,
) -> std_mpsc::Sender<Vec<u8>> {
    let (tx, rx) = std_mpsc::channel::<Vec<u8>>();
    let _ = std::thread::Builder::new()
        .name(format!("iwr-pty-in-{}", short_thread_tag(id)))
        .spawn(move || {
            while let Ok(chunk) = rx.recv() {
                let len = chunk.len();
                let res = writer.write_all(&chunk).and_then(|()| writer.flush());
                queued_bytes.fetch_sub(len, Ordering::AcqRel);
                if res.is_err() {
                    break;
                }
            }
        });
    tx
}

impl ActiveTerminal {
    pub(crate) fn new(
        id: &str,
        instance_id: u64,
        pty: PlatformPty,
        writer: impl Write + Send + 'static,
    ) -> (Self, Arc<AtomicBool>) {
        let closed_by_host = Arc::new(AtomicBool::new(false));
        let queued_stdin_bytes = Arc::new(AtomicUsize::new(0));
        let stdin_tx = spawn_stdin_writer(id, writer, Arc::clone(&queued_stdin_bytes));
        (
            Self {
                instance_id,
                closed_by_host: Arc::clone(&closed_by_host),
                stdin_tx: Some(stdin_tx),
                queued_stdin_bytes,
                pty,
            },
            closed_by_host,
        )
    }
}
