use core::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{FALSE, HANDLE, S_OK, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::ReadFile;
use windows_sys::Win32::System::Console::{CreatePseudoConsole, ResizePseudoConsole, HPCON};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, TerminateProcess, WaitForSingleObject, INFINITE,
};

use super::windows_sys::{
    build_unicode_env_block, create_anonymous_pipe, resolve_windows_cwd, spawn_windows_shell,
    to_coord, AttrListGuard, OwnedHandle, OwnedHpcon, PipeWriter,
};
use super::{short_thread_tag, PtyExitHook, PtySpawnSpec, READ_CHUNK_BYTES};

const STILL_ACTIVE_CODE: u32 = 259;

pub(crate) struct PlatformPty {
    hpcon: Arc<Mutex<Option<OwnedHpcon>>>,
    process: Arc<OwnedHandle>,
    closed: AtomicBool,
}

pub(crate) struct PlatformPtyReader {
    out_read: OwnedHandle,
    hpcon: Arc<Mutex<Option<OwnedHpcon>>>,
    process: Arc<OwnedHandle>,
    observed_exit_code: Arc<Mutex<Option<i32>>>,
}

impl PlatformPty {
    pub(crate) fn spawn(
        spec: &PtySpawnSpec,
    ) -> Result<(Self, PipeWriter, PlatformPtyReader, String), String> {
        let (in_read, in_write) = create_anonymous_pipe()?;
        let (out_read, out_write) = create_anonymous_pipe()?;

        let coord = to_coord(spec.cols, spec.rows);
        let mut raw_hpc: HPCON = 0;
        // SAFETY: [Category 8 — FFI] `in_read` and `out_write` are valid pipe handles duplicated by `CreatePseudoConsole`.
        let hr =
            unsafe { CreatePseudoConsole(coord, in_read.raw(), out_write.raw(), 0, &mut raw_hpc) };
        drop(in_read);
        drop(out_write);
        if hr != S_OK || raw_hpc == 0 {
            return Err(format!(
                "CreatePseudoConsole failed with HRESULT 0x{hr:08x}"
            ));
        }
        let hpcon = OwnedHpcon(raw_hpc);
        let attr_list = AttrListGuard::new(hpcon.raw())?;

        let cwd = resolve_windows_cwd(spec.cwd.as_deref());
        let env_block = build_unicode_env_block(spec.session_mode);
        let (process_handle, shell_name) =
            spawn_windows_shell(&attr_list, cwd.as_deref(), &env_block)?;

        let shared_hpcon = Arc::new(Mutex::new(Some(hpcon)));
        let shared_process = Arc::new(process_handle);
        let observed_exit_code = Arc::new(Mutex::new(None));

        let pty = Self {
            hpcon: Arc::clone(&shared_hpcon),
            process: Arc::clone(&shared_process),
            closed: AtomicBool::new(false),
        };
        let writer = PipeWriter { pipe: in_write };
        let reader = PlatformPtyReader {
            out_read,
            hpcon: shared_hpcon,
            process: shared_process,
            observed_exit_code,
        };
        Ok((pty, writer, reader, shell_name))
    }

    pub(crate) fn has_active_foreground_job(&self) -> bool {
        false
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) {
        let guard = self.hpcon.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref hpc) = *guard {
            let coord = to_coord(cols, rows);
            // SAFETY: [Category 8 — FFI] `hpc` is an active ConPTY handle guarded by `self.hpcon`.
            unsafe {
                let _ = ResizePseudoConsole(hpc.raw(), coord);
            }
        }
    }

    pub(crate) fn close(&mut self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.hpcon.lock().unwrap_or_else(|e| e.into_inner()).take();
        let proc_handle = Arc::clone(&self.process);
        let _ = std::thread::Builder::new()
            .name("iwr-pty-reaper".to_string())
            .spawn(move || {
                // SAFETY: [Category 8 — FFI] `proc_handle` stays valid for the lifetime of `Arc<OwnedHandle>`.
                let wait_rc = unsafe { WaitForSingleObject(proc_handle.raw(), 300) };
                if wait_rc != WAIT_OBJECT_0 {
                    // SAFETY: [Category 8 — FFI] Terminates lingering shell if it ignored ConPTY teardown.
                    unsafe {
                        let _ = TerminateProcess(proc_handle.raw(), 1);
                    }
                    // SAFETY: [Category 8 — FFI] Bounded wait ensures process resources finalize cleanly.
                    unsafe {
                        let _ = WaitForSingleObject(proc_handle.raw(), 2000);
                    }
                }
            });
    }
}

impl PlatformPtyReader {
    pub(crate) fn start(self, hook: PtyExitHook) {
        let watch_proc = Arc::clone(&self.process);
        let watch_hpcon = Arc::clone(&self.hpcon);
        let watch_code = Arc::clone(&self.observed_exit_code);
        let _ = std::thread::Builder::new()
            .name(format!("iwr-pty-wait-{}", short_thread_tag(&hook.id)))
            .spawn(move || {
                // SAFETY: [Category 8 — FFI] `watch_proc` is a valid process handle kept alive by `Arc<OwnedHandle>`.
                let rc = unsafe { WaitForSingleObject(watch_proc.raw(), INFINITE) };
                if rc == WAIT_OBJECT_0 {
                    if let Some(code) = query_process_exit_code(watch_proc.raw()) {
                        *watch_code.lock().unwrap_or_else(|e| e.into_inner()) = Some(code);
                    }
                }
                let _ = watch_hpcon.lock().unwrap_or_else(|e| e.into_inner()).take();
            });

        let _ = std::thread::Builder::new()
            .name(format!("iwr-pty-out-{}", short_thread_tag(&hook.id)))
            .spawn(move || {
                let mut buf = [0u8; READ_CHUNK_BYTES];
                let chunk_cap = u32::try_from(buf.len()).unwrap_or(16_384);
                loop {
                    let mut bytes_read: u32 = 0;
                    // SAFETY: [Category 8 — FFI] `buf` is valid for `chunk_cap` bytes and `out_read` is owned by this thread.
                    let ok = unsafe {
                        ReadFile(
                            self.out_read.raw(),
                            buf.as_mut_ptr(),
                            chunk_cap,
                            &mut bytes_read,
                            null_mut(),
                        )
                    };
                    if ok == FALSE
                        || bytes_read == 0
                        || !hook.emit_output(&buf[..bytes_read as usize])
                    {
                        break;
                    }
                }
                drop(self.out_read);
                if hook.is_closed() {
                    return;
                }
                let code = (*self
                    .observed_exit_code
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()))
                .or_else(|| {
                    // SAFETY: [Category 8 — FFI] Brief wait for exit code propagation after pipe EOF.
                    unsafe {
                        let _ = WaitForSingleObject(self.process.raw(), 250);
                    }
                    query_process_exit_code(self.process.raw())
                });
                hook.on_process_exit(code, None);
            });
    }
}

fn query_process_exit_code(proc_handle: HANDLE) -> Option<i32> {
    let mut raw_code: u32 = 0;
    // SAFETY: [Category 8 — FFI] `proc_handle` is a valid process handle with `PROCESS_QUERY_INFORMATION` access.
    let ok = unsafe { GetExitCodeProcess(proc_handle, &mut raw_code) };
    if ok == FALSE || raw_code == STILL_ACTIVE_CODE {
        None
    } else {
        Some(raw_code as i32)
    }
}
