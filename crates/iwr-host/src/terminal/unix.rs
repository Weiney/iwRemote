use core::ffi::c_int;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::ExitStatusExt;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::unix_sys::{
    create_wakeup_pipe, open_pty_pair, pty_foreground_pgid, resolve_unix_shell,
    resolve_working_dir, set_pty_winsize, signal_process_group, signal_process_group_only,
    spawn_shell_process, wait_pty_readable_or_stop, PtyReadPoll, UnixShellSpawn, SIGHUP, SIGKILL,
    SIGTERM, SIGWINCH,
};
use super::{short_thread_tag, PtyExitHook, PtySpawnSpec, READ_CHUNK_BYTES};

pub(crate) struct PlatformPty {
    master_ctl: Arc<Mutex<Option<File>>>,
    pending_child: Arc<Mutex<Option<Child>>>,
    child_exited: Arc<AtomicBool>,
    reader_stop: Arc<AtomicBool>,
    stop_tx: Arc<Mutex<Option<File>>>,
    child_pid: Option<c_int>,
    closed: AtomicBool,
}

pub(crate) struct PlatformPtyReader {
    master_reader: File,
    master_ctl: Arc<Mutex<Option<File>>>,
    pending_child: Arc<Mutex<Option<Child>>>,
    child_exited: Arc<AtomicBool>,
    reader_stop: Arc<AtomicBool>,
    stop_rx: Option<File>,
    stop_tx: Arc<Mutex<Option<File>>>,
    child_pid: Option<c_int>,
}

impl PlatformPty {
    pub(crate) fn spawn(
        spec: &PtySpawnSpec,
    ) -> Result<(Self, File, PlatformPtyReader, String), String> {
        let (master_fd, slave_file, slave_path) = open_pty_pair(spec.cols, spec.rows)?;
        let shell = resolve_unix_shell();
        let work_dir = resolve_working_dir(spec.cwd.as_deref());
        let child = spawn_shell_process(UnixShellSpawn {
            shell: &shell,
            work_dir: &work_dir,
            slave_file,
            slave_path: &slave_path,
            session_mode: spec.session_mode,
        })?;
        let child_pid = i32::try_from(child.id()).ok().filter(|&pid| pid > 1);

        let master_file = File::from(master_fd);
        let master_reader = master_file
            .try_clone()
            .map_err(|e| format!("failed to clone PTY master reader: {e}"))?;
        let master_writer = master_file
            .try_clone()
            .map_err(|e| format!("failed to clone PTY master writer: {e}"))?;

        let master_ctl = Arc::new(Mutex::new(Some(master_file)));
        let pending_child = Arc::new(Mutex::new(Some(child)));
        let child_exited = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::new(AtomicBool::new(false));
        let (stop_rx, stop_tx_file) = match create_wakeup_pipe() {
            Some((r, w)) => (Some(r), Some(w)),
            None => (None, None),
        };
        let stop_tx = Arc::new(Mutex::new(stop_tx_file));

        let pty = Self {
            master_ctl: Arc::clone(&master_ctl),
            pending_child: Arc::clone(&pending_child),
            child_exited: Arc::clone(&child_exited),
            reader_stop: Arc::clone(&reader_stop),
            stop_tx: Arc::clone(&stop_tx),
            child_pid,
            closed: AtomicBool::new(false),
        };
        let reader = PlatformPtyReader {
            master_reader,
            master_ctl,
            pending_child,
            child_exited,
            reader_stop,
            stop_rx,
            stop_tx,
            child_pid,
        };
        Ok((pty, master_writer, reader, shell))
    }

    pub(crate) fn has_active_foreground_job(&self) -> bool {
        if self.closed.load(Ordering::Acquire) || self.child_exited.load(Ordering::Acquire) {
            return false;
        }
        let Some(shell_pid) = self.child_pid else {
            return false;
        };
        let guard = self.master_ctl.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .and_then(|master| pty_foreground_pgid(master.as_raw_fd()))
            .is_some_and(|pgid| pgid != shell_pid)
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) {
        let guard = self.master_ctl.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref master) = *guard {
            let _ = set_pty_winsize(master.as_raw_fd(), cols, rows);
            if let Some(pid) = self.child_pid {
                signal_process_group(pid, SIGWINCH);
            }
        }
    }

    pub(crate) fn close(&mut self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        self.reader_stop.store(true, Ordering::Release);
        let _ = self.stop_tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        let _ = self
            .master_ctl
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if !self.child_exited.load(Ordering::Acquire) {
            if let Some(pid) = self.child_pid {
                if self
                    .pending_child
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some()
                {
                    signal_process_group(pid, SIGHUP);
                    signal_process_group(pid, SIGTERM);
                } else {
                    signal_process_group_only(pid, SIGHUP);
                    signal_process_group_only(pid, SIGTERM);
                }
            }
        }

        let pending = Arc::clone(&self.pending_child);
        let child_exited = Arc::clone(&self.child_exited);
        let pid = self.child_pid;
        let _ = std::thread::Builder::new()
            .name("iwr-pty-reaper".to_string())
            .spawn(move || {
                let mut child_opt = pending.lock().unwrap_or_else(|e| e.into_inner()).take();
                let deadline = Instant::now() + Duration::from_millis(300);
                while Instant::now() < deadline {
                    if child_exited.load(Ordering::Acquire) {
                        return;
                    }
                    if let Some(ref mut c) = child_opt {
                        if matches!(c.try_wait(), Ok(Some(_))) {
                            child_exited.store(true, Ordering::Release);
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                if !child_exited.load(Ordering::Acquire) {
                    if let Some(p) = pid {
                        if child_opt.is_some() {
                            signal_process_group(p, SIGKILL);
                        } else {
                            signal_process_group_only(p, SIGKILL);
                        }
                    }
                }
                if let Some(mut c) = child_opt {
                    let _ = c.wait();
                    child_exited.store(true, Ordering::Release);
                }
            });
    }
}

impl PlatformPtyReader {
    pub(crate) fn start(mut self, hook: PtyExitHook) {
        let tag = short_thread_tag(&hook.id).to_string();
        let observed_code: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));
        let reader_done = Arc::new(AtomicBool::new(false));
        let shared_hook: Arc<Mutex<Option<PtyExitHook>>> = Arc::new(Mutex::new(Some(hook)));

        if let Some(mut child) = self
            .pending_child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let wait_exited = Arc::clone(&self.child_exited);
            let wait_code = Arc::clone(&observed_code);
            let wait_reader_done = Arc::clone(&reader_done);
            let wait_hook = Arc::clone(&shared_hook);
            let wait_ctl = Arc::clone(&self.master_ctl);
            let wait_stop = Arc::clone(&self.reader_stop);
            let wait_stop_tx = Arc::clone(&self.stop_tx);
            let pid = self.child_pid;
            let _ = std::thread::Builder::new()
                .name(format!("iwr-pty-wait-{tag}"))
                .spawn(move || {
                    let code = child
                        .wait()
                        .ok()
                        .and_then(|st| st.code().or_else(|| st.signal().map(|s| 128 + s)));
                    *wait_code.lock().unwrap_or_else(|e| e.into_inner()) = code;
                    wait_exited.store(true, Ordering::Release);

                    if let Some(p) = pid {
                        signal_process_group_only(p, SIGHUP);
                    }
                    for _ in 0..20 {
                        if wait_reader_done.load(Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if let Some(p) = pid {
                        signal_process_group_only(p, SIGKILL);
                    }
                    let _ = wait_ctl.lock().unwrap_or_else(|e| e.into_inner()).take();
                    for _ in 0..5 {
                        if wait_reader_done.load(Ordering::Acquire) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    wait_stop.store(true, Ordering::Release);
                    let _ = wait_stop_tx
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    if let Some(h) = wait_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        h.on_process_exit(code, None);
                    }
                });
        }

        let reader_stop = Arc::clone(&self.reader_stop);
        let stop_rx = self.stop_rx.take();
        let _ = std::thread::Builder::new()
            .name(format!("iwr-pty-out-{tag}"))
            .spawn(move || {
                let mut buf = [0u8; READ_CHUNK_BYTES];
                let master_fd = self.master_reader.as_raw_fd();
                let stop_fd = stop_rx.as_ref().map(|f| f.as_raw_fd());
                loop {
                    if reader_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if matches!(
                        wait_pty_readable_or_stop(master_fd, stop_fd),
                        PtyReadPoll::StopOrEof
                    ) {
                        break;
                    }
                    match self.master_reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let hook_opt = shared_hook
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            let ok = hook_opt.is_some_and(|h| h.emit_output(&buf[..n]));
                            if !ok {
                                break;
                            }
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                drop(stop_rx);
                drop(self.master_reader);
                reader_done.store(true, Ordering::Release);

                for _ in 0..20 {
                    if self.child_exited.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let code = *observed_code.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(h) = shared_hook.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    h.on_process_exit(code, None);
                }
            });
    }
}
