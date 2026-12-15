use core::ffi::{c_char, c_int, c_short, c_ulong, CStr};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(not(target_os = "linux"))]
use std::sync::Mutex;

#[cfg(target_os = "macos")]
const O_RDWR: c_int = 0x0002;
#[cfg(target_os = "macos")]
pub(super) const O_NOCTTY: c_int = 0x20000;
#[cfg(target_os = "macos")]
const TIOCSCTTY: c_ulong = 0x2000_7461;
#[cfg(target_os = "macos")]
const TIOCSWINSZ: c_ulong = 0x8008_7467;
#[cfg(target_os = "macos")]
const TIOCPTYGNAME: c_ulong = 0x4080_7453;

#[cfg(not(target_os = "macos"))]
const O_RDWR: c_int = 0o2;
#[cfg(not(target_os = "macos"))]
pub(super) const O_NOCTTY: c_int = 0o400;
#[cfg(not(target_os = "macos"))]
const TIOCSCTTY: c_ulong = 0x540E;
#[cfg(not(target_os = "macos"))]
const TIOCSWINSZ: c_ulong = 0x5414;

const F_SETFD: c_int = 2;
const FD_CLOEXEC: c_int = 1;
pub(super) const SIGHUP: c_int = 1;
pub(super) const SIGKILL: c_int = 9;
pub(super) const SIGTERM: c_int = 15;
pub(super) const SIGWINCH: c_int = 28;

const POLLIN: c_short = 0x0001;
const POLLERR: c_short = 0x0008;
const POLLHUP: c_short = 0x0010;
const POLLNVAL: c_short = 0x0020;

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[repr(C)]
struct Winsize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct Passwd {
    pw_name: *mut c_char,
    pw_passwd: *mut c_char,
    pw_uid: u32,
    pw_gid: u32,
    pw_change: core::ffi::c_long,
    pw_class: *mut c_char,
    pw_gecos: *mut c_char,
    pw_dir: *mut c_char,
    pw_shell: *mut c_char,
    pw_expire: core::ffi::c_long,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct Passwd {
    pw_name: *mut c_char,
    pw_passwd: *mut c_char,
    pw_uid: u32,
    pw_gid: u32,
    pw_gecos: *mut c_char,
    pw_dir: *mut c_char,
    pw_shell: *mut c_char,
}

extern "C" {
    fn posix_openpt(flags: c_int) -> c_int;
    fn grantpt(fd: c_int) -> c_int;
    fn unlockpt(fd: c_int) -> c_int;
    #[cfg(not(target_os = "linux"))]
    fn ptsname(fd: c_int) -> *mut c_char;
    #[cfg(target_os = "linux")]
    fn ptsname_r(fd: c_int, buf: *mut c_char, buflen: usize) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn setsid() -> c_int;
    fn tcgetpgrp(fd: c_int) -> c_int;
    fn kill(pid: c_int, sig: c_int) -> c_int;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn getuid() -> u32;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn getpwuid_r(
        uid: u32,
        pwd: *mut Passwd,
        buf: *mut c_char,
        buflen: usize,
        result: *mut *mut Passwd,
    ) -> c_int;
}

#[cfg(not(target_os = "linux"))]
static PTSNAME_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn create_wakeup_pipe() -> Option<(File, File)> {
    let mut fds = [-1 as c_int; 2];
    // SAFETY: [Category 8/12 — FFI] `pipe` initializes `fds[0..2]` on success (0).
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: [Category 12 — Resource Ownership] Both descriptors are newly created unowned pipe FDs.
    let (read_fd, write_fd) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // SAFETY: [Category 8 — FFI] Set `FD_CLOEXEC` on both valid pipe FDs.
    unsafe {
        let _ = fcntl(read_fd.as_raw_fd(), F_SETFD, FD_CLOEXEC);
        let _ = fcntl(write_fd.as_raw_fd(), F_SETFD, FD_CLOEXEC);
    }
    Some((File::from(read_fd), File::from(write_fd)))
}

pub(super) enum PtyReadPoll {
    Readable,
    StopOrEof,
}

pub(super) fn wait_pty_readable_or_stop(master_fd: RawFd, stop_rx_fd: Option<RawFd>) -> PtyReadPoll {
    let Some(stop_fd) = stop_rx_fd else {
        return PtyReadPoll::Readable;
    };
    loop {
        let mut fds = [
            PollFd {
                fd: master_fd,
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: stop_fd,
                events: POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: [Category 8 — FFI] `fds` is a valid stack array of 2 `PollFd` entries.
        let rc = unsafe { poll(fds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return PtyReadPoll::StopOrEof;
        }
        if fds[1].revents != 0 {
            return PtyReadPoll::StopOrEof;
        }
        if (fds[0].revents & POLLIN) != 0 {
            return PtyReadPoll::Readable;
        }
        if (fds[0].revents & (POLLHUP | POLLERR | POLLNVAL)) != 0 {
            return PtyReadPoll::StopOrEof;
        }
    }
}

pub(super) fn open_pty_pair(cols: u16, rows: u16) -> Result<(OwnedFd, File, PathBuf), String> {
    // SAFETY: [Category 8 — FFI] `posix_openpt` takes integer flags only and returns a new fd or -1.
    let raw_fd = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
    if raw_fd < 0 {
        return Err(format!(
            "posix_openpt failed: {}",
            io::Error::last_os_error()
        ));
    }
    // SAFETY: [Category 12 — Resource Ownership] `raw_fd` was just returned >= 0 by `posix_openpt` and is unowned.
    let master_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    // SAFETY: [Category 8 — FFI] `fcntl(fd, F_SETFD, FD_CLOEXEC)` sets close-on-exec on valid `master_fd`.
    let _ = unsafe { fcntl(master_fd.as_raw_fd(), F_SETFD, FD_CLOEXEC) };
    // SAFETY: [Category 8 — FFI] `grantpt` operates on valid `master_fd`.
    if unsafe { grantpt(master_fd.as_raw_fd()) } != 0 {
        return Err(format!("grantpt failed: {}", io::Error::last_os_error()));
    }
    // SAFETY: [Category 8 — FFI] `unlockpt` operates on valid `master_fd`.
    if unsafe { unlockpt(master_fd.as_raw_fd()) } != 0 {
        return Err(format!("unlockpt failed: {}", io::Error::last_os_error()));
    }
    let slave_path = resolve_slave_pty_path(master_fd.as_raw_fd())?;
    let slave_file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NOCTTY)
        .open(&slave_path)
        .map_err(|e| format!("failed to open slave PTY {}: {e}", slave_path.display()))?;
    set_pty_winsize(master_fd.as_raw_fd(), cols, rows)?;
    Ok((master_fd, slave_file, slave_path))
}

pub(super) fn set_pty_winsize(fd: c_int, cols: u16, rows: u16) -> Result<(), String> {
    let ws = Winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: [Category 8 — FFI] `TIOCSWINSZ` reads a valid `#[repr(C)] Winsize` pointer on open PTY `fd`.
    if unsafe { ioctl(fd, TIOCSWINSZ, &ws as *const Winsize) } != 0 {
        return Err(format!(
            "ioctl TIOCSWINSZ failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn resolve_slave_pty_path(master_fd: c_int) -> Result<PathBuf, String> {
    #[cfg(target_os = "macos")]
    {
        let mut buf = [0u8; 128];
        // SAFETY: [Category 8 — FFI] `TIOCPTYGNAME` writes a NUL-terminated path of <= 128 bytes into `buf`.
        if unsafe { ioctl(master_fd, TIOCPTYGNAME, buf.as_mut_ptr()) } == 0 {
            if let Ok(cstr) = CStr::from_bytes_until_nul(&buf) {
                return Ok(PathBuf::from(OsStr::from_bytes(cstr.to_bytes())));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut buf = [0 as c_char; 256];
        // SAFETY: [Category 8 — FFI] `ptsname_r` writes a NUL-terminated slave path into `buf` of length `buf.len()`.
        if unsafe { ptsname_r(master_fd, buf.as_mut_ptr(), buf.len()) } == 0 {
            // SAFETY: [Category 8 — FFI] `ptsname_r` succeeded, guaranteeing `buf` contains a NUL-terminated C string.
            let bytes = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_bytes();
            return Ok(PathBuf::from(OsStr::from_bytes(bytes)));
        }
        Err(format!("ptsname_r failed: {}", io::Error::last_os_error()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _guard = PTSNAME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: [Category 2 — Data Race] `PTSNAME_LOCK` serializes access to `ptsname`'s static buffer.
        let ptr = unsafe { ptsname(master_fd) };
        if ptr.is_null() {
            return Err(format!("ptsname failed: {}", io::Error::last_os_error()));
        }
        // SAFETY: [Category 8 — FFI] Non-null `ptr` from `ptsname` points to a valid NUL-terminated string while locked.
        let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
        Ok(PathBuf::from(OsStr::from_bytes(bytes)))
    }
}

pub(super) struct UnixShellSpawn<'a> {
    pub shell: &'a str,
    pub work_dir: &'a Path,
    pub slave_file: File,
    pub slave_path: &'a Path,
    pub session_mode: &'a str,
}

pub(super) fn spawn_shell_process(spawn: UnixShellSpawn<'_>) -> Result<Child, String> {
    let stdin_fd = spawn
        .slave_file
        .try_clone()
        .map_err(|e| format!("failed to clone slave stdin: {e}"))?;
    let stdout_fd = spawn
        .slave_file
        .try_clone()
        .map_err(|e| format!("failed to clone slave stdout: {e}"))?;
    let mut cmd = Command::new(spawn.shell);
    let shell_base = Path::new(spawn.shell)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if matches!(shell_base, "zsh" | "bash" | "fish" | "sh") {
        cmd.arg("-l");
    }
    cmd.current_dir(spawn.work_dir)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("SHELL", spawn.shell)
        .env("GPG_TTY", spawn.slave_path)
        .env("IWR_TERMINAL", "1")
        .env("IWR_SESSION_MODE", spawn.session_mode)
        .stdin(Stdio::from(stdin_fd))
        .stdout(Stdio::from(stdout_fd))
        .stderr(Stdio::from(spawn.slave_file));

    if std::env::var_os("LANG").is_none_or(|v| v.is_empty()) {
        cmd.env("LANG", "en_US.UTF-8");
    }
    if std::env::var_os("HOME").is_none_or(|v| v.is_empty()) {
        if let Some(home) = passwd_home_and_shell().0 {
            cmd.env("HOME", home);
        }
    }
    // SAFETY: [Category 8 — FFI] Only async-signal-safe syscalls (`setsid`, `ioctl`) run between `fork` and `exec`.
    unsafe {
        cmd.pre_exec(|| {
            if setsid() < 0 || ioctl(0, TIOCSCTTY, 0 as c_int) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
        .map_err(|e| format!("failed to spawn shell {}: {e}", spawn.shell))
}

fn is_executable_file(path: &str) -> bool {
    !path.is_empty()
        && fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

pub(super) fn resolve_unix_shell() -> String {
    if let Ok(env_shell) = std::env::var("SHELL") {
        let trimmed = env_shell.trim();
        if is_executable_file(trimmed) {
            return trimmed.to_string();
        }
    }
    if let Some(pw_shell) = passwd_home_and_shell().1.filter(|s| is_executable_file(s)) {
        return pw_shell;
    }
    #[cfg(target_os = "macos")]
    let fallbacks = ["/bin/zsh", "/bin/bash", "/bin/sh"];
    #[cfg(not(target_os = "macos"))]
    let fallbacks = ["/bin/bash", "/bin/zsh", "/bin/sh"];
    fallbacks
        .into_iter()
        .find(|c| is_executable_file(c))
        .unwrap_or("/bin/sh")
        .to_string()
}

pub(super) fn resolve_working_dir(cwd: Option<&str>) -> PathBuf {
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let p = Path::new(dir);
        if p.is_dir() {
            return p.to_path_buf();
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        if home.is_dir() {
            return home;
        }
    }
    if let Some(pw_home) = passwd_home_and_shell().0.filter(|p| p.is_dir()) {
        return pw_home;
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
}

fn passwd_home_and_shell() -> (Option<PathBuf>, Option<String>) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let mut pwd = core::mem::MaybeUninit::<Passwd>::zeroed();
        let mut buf = [0 as c_char; 2048];
        let mut res: *mut Passwd = core::ptr::null_mut();
        // SAFETY: [Category 8 — FFI] `getuid` has no preconditions.
        let uid = unsafe { getuid() };
        // SAFETY: [Category 8 — FFI] `pwd`, `buf`, and `res` are valid out-buffers owned by this stack frame.
        let rc =
            unsafe { getpwuid_r(uid, pwd.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut res) };
        if rc == 0 && !res.is_null() {
            // SAFETY: [Category 4 — Uninitialized Memory] `getpwuid_r` returned 0 with non-null `res`, initializing `pwd`.
            let entry = unsafe { pwd.assume_init() };
            let home = (!entry.pw_dir.is_null()).then(|| {
                // SAFETY: [Category 8 — FFI] `pw_dir` points into `buf` as a NUL-terminated C string.
                PathBuf::from(OsStr::from_bytes(
                    unsafe { CStr::from_ptr(entry.pw_dir) }.to_bytes(),
                ))
            });
            let shell = if entry.pw_shell.is_null() {
                None
            } else {
                // SAFETY: [Category 8 — FFI] `pw_shell` points into `buf` as a NUL-terminated C string.
                unsafe { CStr::from_ptr(entry.pw_shell) }
                    .to_str()
                    .ok()
                    .map(str::to_owned)
            };
            return (home, shell);
        }
    }
    (None, None)
}

pub(super) fn pty_foreground_pgid(master_fd: RawFd) -> Option<c_int> {
    // SAFETY: [Category 8 — FFI] `tcgetpgrp` reads the foreground process group of an open
    // PTY master fd and returns -1 on error without writing to any caller pointer.
    let pgid = unsafe { tcgetpgrp(master_fd) };
    (pgid > 0).then_some(pgid)
}

pub(super) fn signal_process_group_only(pgid: c_int, sig: c_int) {
    if pgid > 1 {
        if let Some(neg_pgrp) = pgid.checked_neg() {
            // SAFETY: [Category 8 — FFI] `pgid > 1` ensures `neg_pgrp < -1`, targeting only the child's process group.
            let _ = unsafe { kill(neg_pgrp, sig) };
        }
    }
}

pub(super) fn signal_process_group(pid: c_int, sig: c_int) {
    if pid > 1 {
        signal_process_group_only(pid, sig);
        // SAFETY: [Category 8 — FFI] Also signal `pid > 1` directly in case `setsid` has not completed yet.
        let _ = unsafe { kill(pid, sig) };
    }
}
