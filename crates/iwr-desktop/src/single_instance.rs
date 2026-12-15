use std::path::Path;

use serde::{Deserialize, Serialize};

pub const SINGLE_INSTANCE_COPYDATA_MAGIC: usize = 0x4957_5231; // "IWR1"
pub const TRAY_WINDOW_CLASS: &str = "iwRemoteTrayMessageWindow\0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SingleInstancePayload {
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

fn canonicalize_best_effort(path: &Path) -> std::path::PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut missing = Vec::new();
    let mut cur = abs.as_path();
    while !cur.exists() {
        let Some(name) = cur.file_name() else {
            break;
        };
        missing.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
    }
    if let Ok(mut base) = cur.canonicalize() {
        for part in missing.into_iter().rev() {
            base.push(part);
        }
        base
    } else {
        abs
    }
}

fn normalize_path_for_tag(data_dir: &Path) -> String {
    let abs = canonicalize_best_effort(data_dir);
    let raw = abs.to_string_lossy().into_owned();
    let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw
    };
    #[cfg(target_os = "windows")]
    {
        stripped
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        stripped.trim_end_matches('/').to_string()
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub fn compute_instance_tag(data_dir: &Path) -> String {
    let normalized = normalize_path_for_tag(data_dir);
    let hash = fnv1a_64(normalized.as_bytes());
    format!("iwr-{hash:016x}")
}

pub enum SingleInstanceAcquire {
    Primary(SingleInstanceGuard),
    AlreadyRunning,
}

pub struct SingleInstanceGuard {
    instance_tag: String,
    #[cfg(target_os = "windows")]
    mutex_handle: std::sync::atomic::AtomicIsize,
    #[cfg(unix)]
    unix_state: Option<unix_ipc::UnixSingleInstance>,
}

impl SingleInstanceGuard {
    pub fn instance_tag(&self) -> &str {
        &self.instance_tag
    }

    pub fn cleanup(&self) {
        #[cfg(target_os = "windows")]
        {
            let raw = self
                .mutex_handle
                .swap(0, std::sync::atomic::Ordering::AcqRel);
            if raw != 0 {
                unsafe {
                    let _ = windows_sys::Win32::Foundation::CloseHandle(
                        raw as windows_sys::Win32::Foundation::HANDLE,
                    );
                }
            }
        }
        #[cfg(unix)]
        if let Some(ref state) = self.unix_state {
            state.cleanup();
        }
    }

    pub fn attach_ui_proxy(
        &self,
        proxy: tao::event_loop::EventLoopProxy<crate::ipc::DesktopUiCmd>,
    ) {
        #[cfg(unix)]
        if let Some(ref state) = self.unix_state {
            state.set_handler(std::sync::Arc::new(move |raw_link| {
                let _ = proxy.send_event(crate::ipc::DesktopUiCmd::ActivateExistingInstance {
                    raw_link,
                });
            }));
        }
        #[cfg(not(unix))]
        let _ = proxy;
    }

    pub fn acquire(data_dir: &Path, raw_link: Option<&str>) -> SingleInstanceAcquire {
        let instance_tag = compute_instance_tag(data_dir);

        #[cfg(target_os = "windows")]
        {
            use std::ptr::null;
            use windows_sys::Win32::Foundation::{
                CloseHandle, GetLastError, ERROR_ALREADY_EXISTS,
            };
            use windows_sys::Win32::System::Threading::CreateMutexW;

            let mutex_name: Vec<u16> = format!("Local\\iwRemote_GUI_{instance_tag}\0")
                .encode_utf16()
                .collect();

            unsafe {
                let handle = CreateMutexW(null(), 0, mutex_name.as_ptr());
                let last_err = GetLastError();
                if !handle.is_null() && last_err == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    win32_notify::notify_existing_instance(&instance_tag, raw_link);
                    return SingleInstanceAcquire::AlreadyRunning;
                }
                SingleInstanceAcquire::Primary(Self {
                    instance_tag,
                    mutex_handle: std::sync::atomic::AtomicIsize::new(if handle.is_null() {
                        0
                    } else {
                        handle as isize
                    }),
                })
            }
        }

        #[cfg(unix)]
        {
            match unix_ipc::acquire_unix_single_instance(data_dir, &instance_tag, raw_link) {
                Ok(Some(unix_state)) => SingleInstanceAcquire::Primary(Self {
                    instance_tag,
                    unix_state: Some(unix_state),
                }),
                Ok(None) => SingleInstanceAcquire::AlreadyRunning,
                Err(_) => SingleInstanceAcquire::Primary(Self {
                    instance_tag,
                    unix_state: None,
                }),
            }
        }
    }
}

#[cfg(unix)]
mod unix_ipc {
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, ErrorKind, Read, Write};
    use std::net::Shutdown;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use super::SingleInstancePayload;

    const MAX_UNIX_PAYLOAD_BYTES: usize = 64 * 1024;
    const MAX_UNIX_SOCK_PATH_BYTES: usize = 100;

    pub type ActivationHandler = Arc<dyn Fn(Option<String>) + Send + Sync>;

    #[derive(Default)]
    struct ActivationSlot {
        handler: Option<ActivationHandler>,
        pending: Vec<Option<String>>,
    }

    pub struct UnixSingleInstance {
        lock_file: File,
        sock_path: PathBuf,
        shutdown: Arc<AtomicBool>,
        cleaned_up: AtomicBool,
        wake_write_fd: OwnedFd,
        slot: Arc<Mutex<ActivationSlot>>,
        listener_thread: Mutex<Option<JoinHandle<()>>>,
    }

    impl UnixSingleInstance {
        pub fn set_handler(&self, handler: ActivationHandler) {
            let pending = {
                let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
                guard.handler = Some(handler.clone());
                std::mem::take(&mut guard.pending)
            };
            for link in pending {
                handler(link);
            }
        }

        pub fn cleanup(&self) {
            if self.cleaned_up.swap(true, Ordering::AcqRel) {
                return;
            }
            self.shutdown.store(true, Ordering::Release);
            let byte: u8 = 1;
            // SAFETY: `wake_write_fd` is a valid owned pipe write end and `byte` is a valid 1-byte buffer.
            unsafe {
                let _ = libc::write(
                    self.wake_write_fd.as_raw_fd(),
                    (&byte as *const u8).cast::<libc::c_void>(),
                    1,
                );
            }
            if let Some(handle) = self
                .listener_thread
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = handle.join();
            }
            let _ = fs::remove_file(&self.sock_path);
            // SAFETY: `self.lock_file` is an open file descriptor owned exclusively by `self`.
            unsafe {
                let _ = libc::flock(self.lock_file.as_raw_fd(), libc::LOCK_UN);
            }
        }

        #[cfg(test)]
        pub fn sock_path(&self) -> &Path {
            &self.sock_path
        }
    }

    impl Drop for UnixSingleInstance {
        fn drop(&mut self) {
            self.cleanup();
        }
    }

    fn resolve_socket_path(data_dir: &Path, instance_tag: &str) -> PathBuf {
        let candidate = data_dir.join(format!("{instance_tag}.sock"));
        if candidate.as_os_str().len() <= MAX_UNIX_SOCK_PATH_BYTES {
            candidate
        } else {
            PathBuf::from("/tmp").join(format!("{instance_tag}.sock"))
        }
    }

    fn create_wake_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
        let mut fds = [-1 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element array for `pipe(2)`.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe(2)` returned 0 and populated both `fds[0]` and `fds[1]` as fresh owned FDs.
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        // SAFETY: `fds[1]` is the distinct write end returned by `pipe(2)`.
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        Ok((read_fd, write_fd))
    }

    pub fn acquire_unix_single_instance(
        data_dir: &Path,
        instance_tag: &str,
        raw_link: Option<&str>,
    ) -> io::Result<Option<UnixSingleInstance>> {
        fs::create_dir_all(data_dir)?;
        let lock_path = data_dir.join(format!("{instance_tag}.lock"));
        let sock_path = resolve_socket_path(data_dir, instance_tag);

        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;

        // SAFETY: `lock_file.as_raw_fd()` is a valid open file descriptor for the duration of the call.
        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            let raw = err.raw_os_error();
            if raw == Some(libc::EWOULDBLOCK) || raw == Some(libc::EAGAIN) {
                let _ = notify_existing_instance(&sock_path, instance_tag, raw_link);
                return Ok(None);
            }
            return Err(err);
        }

        let _ = fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path)?;
        listener.set_nonblocking(true)?;
        let (wake_read_fd, wake_write_fd) = create_wake_pipe()?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(Mutex::new(ActivationSlot::default()));

        let thread_shutdown = shutdown.clone();
        let thread_slot = slot.clone();
        let expected_tag = instance_tag.to_string();
        let listener_thread = std::thread::Builder::new()
            .name("iwr-single-instance".to_string())
            .spawn(move || {
                while !thread_shutdown.load(Ordering::Acquire) {
                    let mut poll_fds = [
                        libc::pollfd {
                            fd: listener.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: wake_read_fd.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    // SAFETY: `poll_fds` references 2 live FDs owned by this thread (`listener`, `wake_read_fd`).
                    let ready = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, -1) };
                    if ready < 0 {
                        if io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if (poll_fds[1].revents & libc::POLLIN) != 0
                        || thread_shutdown.load(Ordering::Acquire)
                    {
                        break;
                    }
                    if (poll_fds[0].revents & libc::POLLIN) == 0 {
                        continue;
                    }

                    let Ok((mut stream, _)) = listener.accept() else {
                        continue;
                    };
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut buf = Vec::new();
                    let mut limited = (&mut stream).take((MAX_UNIX_PAYLOAD_BYTES + 1) as u64);
                    if limited.read_to_end(&mut buf).is_err() || buf.len() > MAX_UNIX_PAYLOAD_BYTES
                    {
                        continue;
                    }
                    if let Ok(payload) = serde_json::from_slice::<SingleInstancePayload>(&buf) {
                        if payload.tag == expected_tag {
                            let handler_opt = {
                                let mut guard =
                                    thread_slot.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(ref h) = guard.handler {
                                    Some(h.clone())
                                } else {
                                    guard.pending.push(payload.link.clone());
                                    None
                                }
                            };
                            if let Some(handler) = handler_opt {
                                handler(payload.link);
                            }
                            let _ = stream.write_all(b"1");
                            let _ = stream.flush();
                        }
                    }
                }
            })?;

        Ok(Some(UnixSingleInstance {
            lock_file,
            sock_path,
            shutdown,
            cleaned_up: AtomicBool::new(false),
            wake_write_fd,
            slot,
            listener_thread: Mutex::new(Some(listener_thread)),
        }))
    }

    fn notify_existing_instance(
        sock_path: &Path,
        instance_tag: &str,
        raw_link: Option<&str>,
    ) -> bool {
        let payload = SingleInstancePayload {
            tag: instance_tag.to_string(),
            link: raw_link.map(ToOwned::to_owned),
        };
        let Ok(json_bytes) = serde_json::to_vec(&payload) else {
            return false;
        };

        for attempt in 0..15 {
            if let Ok(mut stream) = UnixStream::connect(sock_path) {
                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                if stream.write_all(&json_bytes).is_ok() {
                    let _ = stream.flush();
                    let _ = stream.shutdown(Shutdown::Write);
                    let mut ack = [0u8; 1];
                    let _ = stream.read(&mut ack);
                    return true;
                }
            }
            if attempt < 14 {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        false
    }
}

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[cfg(target_os = "windows")]
mod win32_notify {
    use core::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowExW, GetWindowThreadProcessId, SendMessageTimeoutW,
        SMTO_ABORTIFHUNG, WM_COPYDATA,
    };

    use super::{SingleInstancePayload, SINGLE_INSTANCE_COPYDATA_MAGIC, TRAY_WINDOW_CLASS};

    pub fn notify_existing_instance(instance_tag: &str, raw_link: Option<&str>) -> bool {
        let payload = SingleInstancePayload {
            tag: instance_tag.to_string(),
            link: raw_link.map(ToOwned::to_owned),
        };
        let Ok(json_bytes) = serde_json::to_vec(&payload) else {
            return false;
        };
        let class_w: Vec<u16> = TRAY_WINDOW_CLASS.encode_utf16().collect();

        for attempt in 0..15 {
            if send_copydata_to_matching_tray(&class_w, &json_bytes) {
                return true;
            }
            if attempt < 14 {
                std::thread::sleep(Duration::from_millis(60));
            }
        }
        false
    }

    fn send_copydata_to_matching_tray(class_w: &[u16], json_bytes: &[u8]) -> bool {
        unsafe {
            let mut prev: HWND = null_mut();
            loop {
                let hwnd = FindWindowExW(null_mut(), prev, class_w.as_ptr(), null());
                if hwnd.is_null() {
                    return false;
                }
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid != 0 {
                    let _ = AllowSetForegroundWindow(pid);
                }
                let cds = COPYDATASTRUCT {
                    dwData: SINGLE_INSTANCE_COPYDATA_MAGIC,
                    cbData: json_bytes.len() as u32,
                    lpData: json_bytes.as_ptr() as *mut c_void,
                };
                let mut result: usize = 0;
                let ok = SendMessageTimeoutW(
                    hwnd,
                    WM_COPYDATA,
                    0,
                    (&cds as *const COPYDATASTRUCT) as LPARAM,
                    SMTO_ABORTIFHUNG,
                    2000,
                    &mut result,
                );
                if ok != 0 && result != 0 {
                    return true;
                }
                prev = hwnd;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn instance_tag_is_deterministic_and_distinct_per_data_dir() {
        let a = PathBuf::from("C:/tmp/iwr-instance-a");
        let b = PathBuf::from("C:/tmp/iwr-instance-b");
        let tag_a1 = compute_instance_tag(&a);
        let tag_a2 = compute_instance_tag(&a);
        let tag_b = compute_instance_tag(&b);

        assert_eq!(tag_a1, tag_a2);
        assert!(tag_a1.starts_with("iwr-"));
        assert_eq!(tag_a1.len(), 20);
        assert_ne!(tag_a1, tag_b);

        #[cfg(target_os = "windows")]
        {
            let a_upper = PathBuf::from(r"C:\TMP\IWR-INSTANCE-A\");
            assert_eq!(compute_instance_tag(&a_upper), tag_a1);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn mutex_guard_blocks_duplicate_instance_and_releases_on_drop() {
        let dir = std::env::temp_dir().join(format!(
            "iwr-single-instance-test-{}",
            std::process::id()
        ));

        let guard = match SingleInstanceGuard::acquire(&dir, None) {
            SingleInstanceAcquire::Primary(g) => g,
            SingleInstanceAcquire::AlreadyRunning => panic!("first acquisition must be Primary"),
        };
        assert_eq!(guard.instance_tag(), compute_instance_tag(&dir));

        match SingleInstanceGuard::acquire(&dir, Some("iwr://connect?addr=127.0.0.1:21120")) {
            SingleInstanceAcquire::AlreadyRunning => {}
            SingleInstanceAcquire::Primary(_) => {
                panic!("second acquisition while held must report AlreadyRunning");
            }
        }

        drop(guard);

        match SingleInstanceGuard::acquire(&dir, None) {
            SingleInstanceAcquire::Primary(_) => {}
            SingleInstanceAcquire::AlreadyRunning => {
                panic!("acquisition after drop must succeed as Primary");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_flock_blocks_duplicate_forwards_payload_and_releases_on_drop() {
        use std::sync::{Arc, Mutex};

        let dir = std::env::temp_dir().join(format!("iwr-si-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        let guard = match SingleInstanceGuard::acquire(&dir, None) {
            SingleInstanceAcquire::Primary(g) => g,
            SingleInstanceAcquire::AlreadyRunning => panic!("first acquisition must be Primary"),
        };
        assert_eq!(guard.instance_tag(), compute_instance_tag(&dir));

        let received: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let received_cb = received.clone();
        if let Some(ref unix_state) = guard.unix_state {
            unix_state.set_handler(Arc::new(move |link| {
                received_cb.lock().unwrap().push(link);
            }));
        }

        let deep_link = "iwr://connect?addr=127.0.0.1:21120&fp=0123456789abcdef";
        match SingleInstanceGuard::acquire(&dir, Some(deep_link)) {
            SingleInstanceAcquire::AlreadyRunning => {}
            SingleInstanceAcquire::Primary(_) => {
                panic!("second acquisition while flock is held must report AlreadyRunning");
            }
        }

        let delivered = received.lock().unwrap().clone();
        assert_eq!(delivered, vec![Some(deep_link.to_string())]);

        drop(guard);

        match SingleInstanceGuard::acquire(&dir, None) {
            SingleInstanceAcquire::Primary(_) => {}
            SingleInstanceAcquire::AlreadyRunning => {
                panic!("acquisition after drop must succeed as Primary");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_removes_unix_socket_before_drop() {
        let dir = std::env::temp_dir().join(format!("iwr-si-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());

        let guard = match SingleInstanceGuard::acquire(&dir, None) {
            SingleInstanceAcquire::Primary(g) => g,
            SingleInstanceAcquire::AlreadyRunning => panic!("first acquisition must be Primary"),
        };

        let sock_path = guard
            .unix_state
            .as_ref()
            .expect("unix_state must be present")
            .sock_path()
            .to_path_buf();
        assert!(
            sock_path.exists(),
            "unix socket {} must exist while guard is active",
            sock_path.display()
        );

        guard.cleanup();
        assert!(
            !sock_path.exists(),
            "guard.cleanup() must delete unix socket {} before Drop",
            sock_path.display()
        );
        guard.cleanup();

        match SingleInstanceGuard::acquire(&dir, None) {
            SingleInstanceAcquire::Primary(_) => {}
            SingleInstanceAcquire::AlreadyRunning => {
                panic!("acquisition after guard.cleanup() must succeed even before guard drops");
            }
        }
    }
}
