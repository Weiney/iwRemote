use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

pub const ABS_AUTOHIDE: u32 = 0x0000_0001;
pub const ABS_ALWAYSONTOP: u32 = 0x0000_0002;
const MARKER_FILENAME: &str = "win32-taskbar-autohide-restore.json";
static MARKER_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskbarAutoHideMarker { pub original_appbar_state: u32, pub engaged: bool }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorInfo { pub hmonitor: isize, pub device_name: String, pub is_primary: bool, pub rect: (i32, i32, i32, i32) }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskbarWindowInfo { pub hwnd: isize, pub class_name: String, pub monitor: isize, pub visible: bool, pub center: (i32, i32) }

pub trait TaskbarShellOps: Send {
    fn get_appbar_state(&self) -> u32;
    fn set_appbar_state(&mut self, state: u32);
    fn list_monitors(&self) -> Vec<MonitorInfo>;
    fn list_taskbar_windows(&self) -> Vec<TaskbarWindowInfo>;
    fn show_window(&mut self, hwnd: isize, show: bool);
}

#[cfg(windows)]
struct Win32TaskbarShell;
#[cfg(windows)]
impl TaskbarShellOps for Win32TaskbarShell {
    fn get_appbar_state(&self) -> u32 { super::win32_vdd::get_shell_appbar_state() }
    fn set_appbar_state(&mut self, state: u32) { super::win32_vdd::set_shell_appbar_state(state); }
    fn list_monitors(&self) -> Vec<MonitorInfo> { super::win32_vdd::list_taskbar_monitors() }
    fn list_taskbar_windows(&self) -> Vec<TaskbarWindowInfo> { super::win32_vdd::list_taskbar_windows() }
    fn show_window(&mut self, hwnd: isize, show: bool) { super::win32_vdd::show_taskbar_window(hwnd, show); }
}

pub fn resolve_taskbar_marker_path(snug_state_path: Option<&Path>) -> PathBuf {
    if let Some(p) = std::env::var("IWR_WIN32_TASKBAR_MARKER_PATH").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return PathBuf::from(p);
    }
    if let Some(parent) = snug_state_path.and_then(|p| p.parent()).filter(|p| !p.as_os_str().is_empty()) {
        return parent.join(MARKER_FILENAME);
    }
    #[cfg(windows)]
    if let Some(app) = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA")).filter(|v| !v.is_empty()) {
        return PathBuf::from(app).join("iwRemote").join(MARKER_FILENAME);
    }
    std::env::temp_dir().join(format!("iwRemote-{MARKER_FILENAME}"))
}

fn write_marker_atomic(path: &Path, marker: &TaskbarAutoHideMarker) -> io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec(marker).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let tmp = parent.join(format!(".{MARKER_FILENAME}.{}.{}.tmp", std::process::id(), MARKER_TMP_SEQ.fetch_add(1, Ordering::Relaxed)));
    if let Err(err) = fs::write(&tmp, bytes).and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn point_in_rect(pt: (i32, i32), rc: (i32, i32, i32, i32)) -> bool { pt.0 >= rc.0 && pt.0 < rc.2 && pt.1 >= rc.1 && pt.1 < rc.3 }

struct GuardInner { engaged_original_state: Option<u32>, hidden_hwnds: Vec<isize>, ops: Option<Box<dyn TaskbarShellOps>> }
pub struct WindowsTaskbarGuard { marker_path: Option<PathBuf>, inner: Mutex<GuardInner> }

impl WindowsTaskbarGuard {
    pub fn new(simulated: bool, snug_state_path: Option<&Path>) -> Self {
        #[cfg(windows)]
        if !simulated { return Self::with_ops(Some(resolve_taskbar_marker_path(snug_state_path)), Some(Box::new(Win32TaskbarShell))); }
        let _ = (simulated, snug_state_path);
        Self::with_ops(None, None)
    }

    pub fn with_ops(marker_path: Option<PathBuf>, ops: Option<Box<dyn TaskbarShellOps>>) -> Self {
        Self { marker_path, inner: Mutex::new(GuardInner { engaged_original_state: None, hidden_hwnds: Vec::new(), ops }) }
    }

    pub fn is_engaged(&self) -> bool {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.engaged_original_state.is_some() || !g.hidden_hwnds.is_empty()
    }

    pub fn recover_on_startup(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref path) = self.marker_path {
            if let Ok(raw) = fs::read_to_string(path) {
                if let (Ok(m), Some(ops)) = (serde_json::from_str::<TaskbarAutoHideMarker>(&raw), g.ops.as_mut()) {
                    if m.engaged { ops.set_appbar_state(m.original_appbar_state); }
                }
                let _ = fs::remove_file(path);
            }
        }
        if let Some(ops) = g.ops.as_mut() {
            for w in ops.list_taskbar_windows() {
                if w.class_name == "Shell_SecondaryTrayWnd" || (w.class_name == "Shell_TrayWnd" && !w.visible) {
                    ops.show_window(w.hwnd, true);
                }
            }
        }
    }

    pub fn reconcile(&self, should_engage: bool, virtual_device_names: &[String]) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !should_engage {
            let hidden = core::mem::take(&mut g.hidden_hwnds);
            let orig = g.engaged_original_state.take();
            if let Some(ops) = g.ops.as_mut() {
                for hwnd in hidden { ops.show_window(hwnd, true); }
                if let Some(o) = orig.filter(|o| (o & ABS_AUTOHIDE) == 0) { ops.set_appbar_state(o); }
            }
            if orig.is_some() { if let Some(ref path) = self.marker_path { let _ = fs::remove_file(path); } }
            return;
        }
        let GuardInner { engaged_original_state, hidden_hwnds, ops } = &mut *g;
        let Some(ops) = ops.as_mut() else {
            if engaged_original_state.is_none() { *engaged_original_state = Some(ABS_ALWAYSONTOP); }
            return;
        };
        let cur_state = ops.get_appbar_state();
        match *engaged_original_state {
            None => {
                *engaged_original_state = Some(cur_state);
                if let Some(ref path) = self.marker_path {
                    let _ = write_marker_atomic(path, &TaskbarAutoHideMarker { original_appbar_state: cur_state, engaged: true });
                }
                if (cur_state & ABS_AUTOHIDE) == 0 { ops.set_appbar_state(cur_state | ABS_AUTOHIDE); }
            }
            Some(orig) if (cur_state & ABS_AUTOHIDE) == 0 => ops.set_appbar_state(orig | ABS_AUTOHIDE),
            Some(_) => {}
        }
        let monitors = ops.list_monitors();
        let vmons: Vec<&MonitorInfo> = monitors.iter().filter(|m| virtual_device_names.iter().any(|n| n.eq_ignore_ascii_case(&m.device_name))).collect();
        let has_phys_primary = monitors.iter().any(|m| m.is_primary && !vmons.iter().any(|vm| vm.hmonitor == m.hmonitor));
        let matched: Vec<TaskbarWindowInfo> = ops.list_taskbar_windows().into_iter().filter(|w| {
            (w.class_name == "Shell_SecondaryTrayWnd" || (w.class_name == "Shell_TrayWnd" && !has_phys_primary))
                && vmons.iter().any(|m| (w.monitor != 0 && m.hmonitor == w.monitor) || (w.monitor == 0 && point_in_rect(w.center, m.rect)))
        }).collect();
        hidden_hwnds.retain(|&hwnd| {
            let keep = matched.iter().any(|w| w.hwnd == hwnd);
            if !keep { ops.show_window(hwnd, true); }
            keep
        });
        for w in matched {
            if w.visible || !hidden_hwnds.contains(&w.hwnd) {
                ops.show_window(w.hwnd, false);
                if !hidden_hwnds.contains(&w.hwnd) { hidden_hwnds.push(w.hwnd); }
            }
        }
    }
}

impl Drop for WindowsTaskbarGuard { fn drop(&mut self) { self.reconcile(false, &[]); } }

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as StdMutex};

    #[derive(Default)]
    struct MockState { appbar: u32, seen: Vec<Option<TaskbarAutoHideMarker>>, mons: Vec<MonitorInfo>, wins: Vec<TaskbarWindowInfo> }
    struct MockShell(Option<PathBuf>, Arc<StdMutex<MockState>>);
    impl TaskbarShellOps for MockShell {
        fn get_appbar_state(&self) -> u32 { self.1.lock().unwrap().appbar }
        fn set_appbar_state(&mut self, state: u32) {
            let mut s = self.1.lock().unwrap();
            s.appbar = state;
            let seen = self.0.as_ref().and_then(|p| fs::read_to_string(p).ok()).and_then(|r| serde_json::from_str(&r).ok());
            s.seen.push(seen);
        }
        fn list_monitors(&self) -> Vec<MonitorInfo> { self.1.lock().unwrap().mons.clone() }
        fn list_taskbar_windows(&self) -> Vec<TaskbarWindowInfo> { self.1.lock().unwrap().wins.clone() }
        fn show_window(&mut self, hwnd: isize, show: bool) { if let Some(w) = self.1.lock().unwrap().wins.iter_mut().find(|w| w.hwnd == hwnd) { w.visible = show; } }
    }
    fn mon(h: isize, dev: &str, prim: bool, rect: (i32, i32, i32, i32)) -> MonitorInfo { MonitorInfo { hmonitor: h, device_name: dev.into(), is_primary: prim, rect } }
    fn win(h: isize, cls: &str, m: isize, vis: bool, center: (i32, i32)) -> TaskbarWindowInfo { TaskbarWindowInfo { hwnd: h, class_name: cls.into(), monitor: m, visible: vis, center } }
    fn temp_marker(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("iwr-tb-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join(MARKER_FILENAME)
    }

    #[test]
    fn marker_written_before_mutation_reapplies_explorer_reset_and_restores_on_disengage() {
        let marker = temp_marker("lifecycle");
        assert_eq!(resolve_taskbar_marker_path(Some(&marker)), marker.parent().unwrap().join(MARKER_FILENAME));
        let st = Arc::new(StdMutex::new(MockState { appbar: ABS_ALWAYSONTOP, ..Default::default() }));
        let guard = WindowsTaskbarGuard::with_ops(Some(marker.clone()), Some(Box::new(MockShell(Some(marker.clone()), st.clone()))));
        guard.reconcile(true, &[]);
        assert_eq!(st.lock().unwrap().appbar, ABS_ALWAYSONTOP | ABS_AUTOHIDE);
        assert_eq!(st.lock().unwrap().seen, vec![Some(TaskbarAutoHideMarker { original_appbar_state: ABS_ALWAYSONTOP, engaged: true })]);
        assert!(marker.exists());
        st.lock().unwrap().appbar = ABS_ALWAYSONTOP;
        guard.reconcile(true, &[]);
        assert_eq!(st.lock().unwrap().appbar, ABS_ALWAYSONTOP | ABS_AUTOHIDE);
        guard.reconcile(false, &[]);
        assert_eq!(st.lock().unwrap().appbar, ABS_ALWAYSONTOP);
        assert!(!marker.exists());
        let _ = fs::remove_dir_all(marker.parent().unwrap());
    }

    #[test]
    fn startup_crash_recovery_restores_appbar_and_unhides_primary_and_secondary_taskbars() {
        let marker = temp_marker("crash");
        write_marker_atomic(&marker, &TaskbarAutoHideMarker { original_appbar_state: ABS_ALWAYSONTOP, engaged: true }).unwrap();
        let st = Arc::new(StdMutex::new(MockState {
            appbar: ABS_ALWAYSONTOP | ABS_AUTOHIDE,
            wins: vec![win(101, "Shell_TrayWnd", 1, false, (500, 1060)), win(202, "Shell_SecondaryTrayWnd", 2, false, (2400, 1880))],
            ..Default::default()
        }));
        WindowsTaskbarGuard::with_ops(Some(marker.clone()), Some(Box::new(MockShell(Some(marker.clone()), st.clone())))).recover_on_startup();
        let s = st.lock().unwrap();
        assert_eq!(s.appbar, ABS_ALWAYSONTOP);
        assert!(!marker.exists());
        assert!(s.wins.iter().all(|w| w.visible));
        let _ = fs::remove_dir_all(marker.parent().unwrap());
    }

    #[test]
    fn hides_virtual_secondary_and_headless_primary_never_physical_primary() {
        let st = Arc::new(StdMutex::new(MockState {
            appbar: ABS_ALWAYSONTOP,
            mons: vec![mon(1, r"\\.\DISPLAY1", true, (0, 0, 1920, 1080)), mon(2, r"\\.\DISPLAY2", false, (1920, 0, 3000, 1900))],
            wins: vec![win(11, "Shell_TrayWnd", 1, true, (960, 1060)), win(22, "Shell_SecondaryTrayWnd", 2, true, (2460, 1880))],
            ..Default::default()
        }));
        let guard = WindowsTaskbarGuard::with_ops(None, Some(Box::new(MockShell(None, st.clone()))));
        let vdevs = vec![r"\\.\DISPLAY2".to_string()];
        guard.reconcile(true, &vdevs);
        assert!(st.lock().unwrap().wins[0].visible && !st.lock().unwrap().wins[1].visible);
        st.lock().unwrap().wins[1].visible = true;
        guard.reconcile(true, &vdevs);
        assert!(!st.lock().unwrap().wins[1].visible);
        {
            let mut s = st.lock().unwrap();
            s.mons = vec![mon(1, r"\\.\DISPLAY1", true, (0, 0, 1080, 1900))];
            s.wins = vec![win(11, "Shell_TrayWnd", 0, true, (540, 1880))];
        }
        guard.reconcile(true, &[r"\\.\DISPLAY1".to_string()]);
        assert!(!st.lock().unwrap().wins[0].visible);
        guard.reconcile(false, &[]);
        assert!(st.lock().unwrap().wins[0].visible);
    }
}
