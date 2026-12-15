use core::ffi::c_void;
use core::mem::{size_of, zeroed};
use core::ptr::{null, null_mut};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{CloseHandle, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Console::{ClosePseudoConsole, COORD, HPCON};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
    UpdateProcThreadAttribute, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
    STARTUPINFOEXW,
};

#[link(name = "kernel32")]
extern "system" {
    fn CreatePipe(
        hreadpipe: *mut HANDLE,
        hwritepipe: *mut HANDLE,
        lppipeattributes: *const SECURITY_ATTRIBUTES,
        nsize: u32,
    ) -> BOOL;
}

pub(super) struct OwnedHandle(HANDLE);

// SAFETY: [Category 9 — Send/Sync] Win32 kernel `HANDLE`s are process-wide descriptors safe to send across OS threads.
unsafe impl Send for OwnedHandle {}
// SAFETY: [Category 9 — Send/Sync] Shared references only read the immutable kernel `HANDLE` value.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    pub(super) fn new(raw: HANDLE) -> Option<Self> {
        (!raw.is_null() && raw != INVALID_HANDLE_VALUE).then_some(Self(raw))
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: [Category 12 — Resource Ownership] `OwnedHandle` exclusively owns `self.0` and closes it once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub(super) struct OwnedHpcon(pub(super) HPCON);

impl OwnedHpcon {
    pub(super) fn raw(&self) -> HPCON {
        self.0
    }
}

impl Drop for OwnedHpcon {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: [Category 12 — Resource Ownership] `self.0` was created by `CreatePseudoConsole` and is closed once.
            unsafe {
                ClosePseudoConsole(self.0);
            }
        }
    }
}

pub(super) struct AttrListGuard {
    buf: Vec<u8>,
    initialized: bool,
}

impl AttrListGuard {
    pub(super) fn new(hpc: HPCON) -> Result<Self, String> {
        let mut required_bytes: usize = 0;
        // SAFETY: [Category 8 — FFI] Null probe queries the required byte size for 1 thread attribute.
        unsafe {
            let _ = InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut required_bytes);
        }
        if required_bytes == 0 {
            return Err("InitializeProcThreadAttributeList size query failed".to_string());
        }
        let mut buf = vec![0u8; required_bytes];
        let ptr: LPPROC_THREAD_ATTRIBUTE_LIST = buf.as_mut_ptr().cast::<c_void>();
        // SAFETY: [Category 8 — FFI] `buf` is allocated to `required_bytes` bytes and lives inside `Self`.
        let ok = unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut required_bytes) };
        if ok == FALSE {
            return Err(format!(
                "InitializeProcThreadAttributeList failed: {}",
                io::Error::last_os_error()
            ));
        }
        let guard = Self {
            buf,
            initialized: true,
        };
        // SAFETY: [Category 8 — FFI] `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` expects `HPCON` value cast to `LPCVOID` with `size_of::<HPCON>()`.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                guard.as_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc as *const c_void,
                size_of::<HPCON>(),
                null_mut(),
                null(),
            )
        };
        if updated == FALSE {
            return Err(format!(
                "UpdateProcThreadAttribute(PSEUDOCONSOLE) failed: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(guard)
    }

    pub(super) fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.buf.as_ptr().cast_mut().cast::<c_void>()
    }
}

impl Drop for AttrListGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: [Category 12 — Resource Ownership] Attribute list was initialized and is deleted once before `buf` drops.
            unsafe {
                DeleteProcThreadAttributeList(self.as_ptr());
            }
        }
    }
}

pub(crate) struct PipeWriter {
    pub(super) pipe: OwnedHandle,
}

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let to_write = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut written: u32 = 0;
        // SAFETY: [Category 8 — FFI] `buf` is valid for `to_write` bytes and `self.pipe` is an open pipe handle.
        let ok = unsafe {
            WriteFile(
                self.pipe.raw(),
                buf.as_ptr(),
                to_write,
                &mut written,
                null_mut(),
            )
        };
        if ok == FALSE {
            return Err(io::Error::last_os_error());
        }
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn create_anonymous_pipe() -> Result<(OwnedHandle, OwnedHandle), String> {
    let mut read_h: HANDLE = null_mut();
    let mut write_h: HANDLE = null_mut();
    // SAFETY: [Category 8 — FFI] Null `SECURITY_ATTRIBUTES` creates non-inheritable anonymous pipe handles.
    let ok = unsafe { CreatePipe(&mut read_h, &mut write_h, null(), 0) };
    if ok == FALSE {
        return Err(format!("CreatePipe failed: {}", io::Error::last_os_error()));
    }
    match (OwnedHandle::new(read_h), OwnedHandle::new(write_h)) {
        (Some(rh), Some(wh)) => Ok((rh, wh)),
        _ => Err("CreatePipe returned invalid handle".to_string()),
    }
}

pub(super) fn to_coord(cols: u16, rows: u16) -> COORD {
    COORD {
        X: i16::try_from(cols).unwrap_or(80),
        Y: i16::try_from(rows).unwrap_or(24),
    }
}

fn encode_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

pub(super) fn resolve_windows_cwd(cwd: Option<&str>) -> Option<PathBuf> {
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(dir);
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = PathBuf::from(profile.trim());
        if p.is_dir() {
            return Some(p);
        }
    }
    std::env::current_dir().ok()
}

pub(super) fn build_unicode_env_block(session_mode: &str) -> Vec<u16> {
    let mut pairs: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            !k.eq_ignore_ascii_case("TERM")
                && !k.eq_ignore_ascii_case("COLORTERM")
                && !k.eq_ignore_ascii_case("IWR_TERMINAL")
                && !k.eq_ignore_ascii_case("IWR_SESSION_MODE")
        })
        .collect();
    pairs.push(("TERM".to_string(), "xterm-256color".to_string()));
    pairs.push(("COLORTERM".to_string(), "truecolor".to_string()));
    pairs.push(("IWR_TERMINAL".to_string(), "1".to_string()));
    pairs.push(("IWR_SESSION_MODE".to_string(), session_mode.to_string()));
    pairs.sort_by_key(|(a, _)| a.to_ascii_uppercase());

    let mut block = Vec::with_capacity(1024);
    for (k, v) in pairs {
        if !k.contains('\0') && !v.contains('\0') {
            block.extend(k.encode_utf16());
            block.push(u16::from(b'='));
            block.extend(v.encode_utf16());
            block.push(0);
        }
    }
    block.push(0);
    block
}

fn windows_shell_candidates() -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(4);
    if let Ok(sys_root) = std::env::var("SystemRoot") {
        let ps = PathBuf::from(sys_root.trim())
            .join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        if ps.is_file() {
            out.push((
                format!("\"{}\" -NoLogo", ps.to_string_lossy()),
                "powershell.exe".to_string(),
            ));
        }
    }
    out.push((
        "powershell.exe -NoLogo".to_string(),
        "powershell.exe".to_string(),
    ));
    if let Ok(comspec) = std::env::var("COMSPEC") {
        let trimmed = comspec.trim();
        if !trimmed.is_empty() {
            out.push((format!("\"{trimmed}\""), trimmed.to_string()));
        }
    }
    out.push(("cmd.exe".to_string(), "cmd.exe".to_string()));
    out
}

pub(super) fn spawn_windows_shell(
    attr_list: &AttrListGuard,
    cwd: Option<&Path>,
    env_block: &[u16],
) -> Result<(OwnedHandle, String), String> {
    let cwd_wide = cwd.map(|p| encode_wide_nul(&p.to_string_lossy()));
    let cwd_ptr = cwd_wide.as_ref().map_or(null(), |v| v.as_ptr());
    let mut last_err = String::new();

    for (cmd_line, label) in windows_shell_candidates() {
        let mut cmd_wide = encode_wide_nul(&cmd_line);
        // SAFETY: [Category 5 — Valid Values] `STARTUPINFOEXW` is a plain C POD struct where all-zero is valid.
        let mut si_ex: STARTUPINFOEXW = unsafe { zeroed() };
        si_ex.StartupInfo.cb = u32::try_from(size_of::<STARTUPINFOEXW>()).unwrap_or(0);
        si_ex.lpAttributeList = attr_list.as_ptr();
        // SAFETY: [Category 5 — Valid Values] `PROCESS_INFORMATION` is a C POD struct of handles and integer IDs.
        let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };

        // SAFETY: [Category 8 — FFI] `cmd_wide` is a mutable NUL-terminated UTF-16 buffer, `env_block` is double-NUL UTF-16, and `si_ex` holds a valid ConPTY attribute list.
        let ok = unsafe {
            CreateProcessW(
                null(),
                cmd_wide.as_mut_ptr(),
                null(),
                null(),
                FALSE,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_block.as_ptr().cast::<c_void>(),
                cwd_ptr,
                &si_ex.StartupInfo,
                &mut pi,
            )
        };
        if ok != FALSE {
            drop(OwnedHandle::new(pi.hThread));
            return OwnedHandle::new(pi.hProcess)
                .map(|h| (h, label))
                .ok_or_else(|| "CreateProcessW succeeded with null process handle".to_string());
        }
        last_err = format!(
            "CreateProcessW({label}) failed: {}",
            io::Error::last_os_error()
        );
    }
    Err(last_err)
}
