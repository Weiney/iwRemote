use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

static DOCK_MARKER_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "macos")]
mod macos_dock_ffi {
    use std::time::Duration;
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" { fn _CGSDefaultConnection() -> u32; }
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CoreDockGetAutoHideEnabled() -> bool;
        fn CoreDockSetAutoHideEnabled(flag: bool) -> i32;
    }

    pub fn get_autohide_enabled() -> bool {
        // SAFETY: [Category 8 — FFI] Opens CGS default connection so CoreDock SPIs see `_gCGSDefaultConnection`.
        let _ = unsafe { _CGSDefaultConnection() };
        // SAFETY: [Category 8 — FFI] Queries macOS Dock autohide preference after CGS initialization.
        unsafe { CoreDockGetAutoHideEnabled() }
    }

    pub fn set_autohide_enabled(flag: bool) -> bool {
        // SAFETY: [Category 8 — FFI] Opens CGS default connection before updating CoreDock SPIs.
        let _ = unsafe { _CGSDefaultConnection() };
        // SAFETY: [Category 8 — FFI] Updates macOS Dock autohide preference; returns OSStatus (`0` on success).
        if unsafe { CoreDockSetAutoHideEnabled(flag) } != 0 { return false; }
        for attempt in 0..6 {
            if attempt > 0 { std::thread::sleep(Duration::from_millis(15)); }
            if get_autohide_enabled() == flag { return true; }
        }
        false
    }
}

#[derive(Serialize, Deserialize)]
struct DockAutoHideMarker { saved_autohide: bool }

#[cfg(any(target_os = "macos", test))]
fn resolve_dock_marker_path(snug_state_path: Option<&Path>) -> PathBuf {
    snug_state_path
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| std::env::temp_dir().join("iwRemote-snug-dock-autohide.json"), |p| p.join("snug-dock-autohide-restore.json"))
}

fn write_dock_marker(path: &Path, saved_autohide: bool) -> io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let payload = serde_json::to_vec(&DockAutoHideMarker { saved_autohide }).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let tmp = parent.join(format!(".dock-autohide.{}.{}.tmp", std::process::id(), DOCK_MARKER_TMP_SEQ.fetch_add(1, Ordering::Relaxed)));
    fs::write(&tmp, payload).and_then(|()| fs::rename(&tmp, path)).inspect_err(|_| { let _ = fs::remove_file(&tmp); })
}

fn remove_dock_marker(path: &Path) {
    if let Err(err) = fs::remove_file(path) {
        if err.kind() != io::ErrorKind::NotFound { eprintln!("[iwr-host] failed to remove dock marker {}: {err}", path.display()); }
    }
}

enum DockBackend {
    #[cfg(target_os = "macos")]
    Real,
    Simulated {
        autohide: bool,
        #[cfg(test)] set_history: Vec<bool>,
        #[cfg(test)] fail_next_set_false: usize,
    },
}

impl DockBackend {
    fn get(&self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Self::Real => macos_dock_ffi::get_autohide_enabled(),
            Self::Simulated { autohide, .. } => *autohide,
        }
    }

    fn set(&mut self, flag: bool) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Self::Real => macos_dock_ffi::set_autohide_enabled(flag),
            Self::Simulated { autohide, #[cfg(test)] set_history, #[cfg(test)] fail_next_set_false } => {
                #[cfg(test)]
                if !flag && *fail_next_set_false > 0 { *fail_next_set_false -= 1; return false; }
                *autohide = flag;
                #[cfg(test)] set_history.push(flag);
                true
            }
        }
    }
}

struct DockGuardInner { engaged: Option<bool>, pending_restore_to_false: bool, backend: DockBackend }

/// Session-scoped macOS Dock autohide guard with crash-recovery marker persistence.
pub struct MacosDockAutoHideGuard { marker_path: Option<PathBuf>, inner: Mutex<DockGuardInner> }

impl MacosDockAutoHideGuard {
    pub fn new(simulated: bool, snug_state_path: Option<&Path>) -> Self {
        let (marker_path, backend) = if simulated || cfg!(not(target_os = "macos")) {
            let sim = DockBackend::Simulated { autohide: false, #[cfg(test)] set_history: Vec::new(), #[cfg(test)] fail_next_set_false: 0 };
            (None, sim)
        } else {
            #[cfg(target_os = "macos")]
            { (Some(resolve_dock_marker_path(snug_state_path)), DockBackend::Real) }
            #[cfg(not(target_os = "macos"))]
            { let _ = snug_state_path; unreachable!() }
        };
        Self::from_parts(marker_path, backend)
    }

    fn from_parts(marker_path: Option<PathBuf>, mut backend: DockBackend) -> Self {
        let mut pending_restore_to_false = false;
        if let Some(ref path) = marker_path {
            if let Ok(raw) = fs::read_to_string(path) {
                match serde_json::from_str::<DockAutoHideMarker>(&raw) {
                    Ok(m) if !backend.set(m.saved_autohide) && !m.saved_autohide => pending_restore_to_false = true,
                    _ => remove_dock_marker(path),
                }
            }
        }
        Self { marker_path, inner: Mutex::new(DockGuardInner { engaged: None, pending_restore_to_false, backend }) }
    }

    pub fn reconcile(&self, any_snug_or_virtual_session_active: bool) {
        self.reconcile_with(|| any_snug_or_virtual_session_active);
    }

    pub fn reconcile_with<F: FnOnce() -> bool>(&self, compute_active: F) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if compute_active() {
            let was_pending = std::mem::take(&mut guard.pending_restore_to_false);
            if was_pending || guard.engaged.is_none() {
                let prev = if was_pending { false } else { guard.backend.get() };
                guard.engaged = Some(prev);
                if !prev {
                    if let Some(ref path) = self.marker_path { let _ = write_dock_marker(path, false); }
                    if !guard.backend.get() { let _ = guard.backend.set(true); }
                }
            } else if !guard.backend.get() {
                let _ = guard.backend.set(true);
            }
        } else if guard.engaged.take() == Some(false) || guard.pending_restore_to_false {
            if guard.backend.set(false) {
                guard.pending_restore_to_false = false;
                if let Some(ref path) = self.marker_path { remove_dock_marker(path); }
            } else {
                guard.pending_restore_to_false = true;
                if let Some(ref path) = self.marker_path { if !path.exists() { let _ = write_dock_marker(path, false); } }
            }
        }
    }

    pub fn has_pending_restore(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).pending_restore_to_false
    }

    #[cfg(test)]
    pub(crate) fn test_snapshot(&self) -> (Option<bool>, bool, Vec<bool>) {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &guard.backend {
            DockBackend::Simulated { autohide, set_history, .. } => (guard.engaged, *autohide, set_history.clone()),
            #[cfg(target_os = "macos")]
            DockBackend::Real => (guard.engaged, false, Vec::new()),
        }
    }
    #[cfg(test)]
    pub(crate) fn test_set_fail_next_set_false(&self, count: usize) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &mut guard.backend {
            DockBackend::Simulated { fail_next_set_false, .. } => *fail_next_set_false = count,
            #[cfg(target_os = "macos")]
            DockBackend::Real => {}
        }
    }
    #[cfg(test)]
    fn test_set_autohide(&self, next: bool) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match &mut guard.backend {
            DockBackend::Simulated { autohide, .. } => *autohide = next,
            #[cfg(target_os = "macos")]
            DockBackend::Real => {}
        }
    }
}

impl Drop for MacosDockAutoHideGuard {
    fn drop(&mut self) { self.reconcile(false); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(label: &str, autohide: bool, seed_false: bool, fail_next_set_false: usize) -> (PathBuf, PathBuf, MacosDockAutoHideGuard) {
        let seq = DOCK_MARKER_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("iwr-dock-guard-{label}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        let marker = resolve_dock_marker_path(Some(&dir.join("snug-observation.json")));
        if seed_false { write_dock_marker(&marker, false).expect("seed stale marker"); }
        let guard = MacosDockAutoHideGuard::from_parts(Some(marker.clone()), DockBackend::Simulated { autohide, set_history: Vec::new(), fail_next_set_false });
        (dir, marker, guard)
    }

    #[test]
    fn macos_dock_autohide_guard_state_machine_and_crash_recovery() {
        let (dir, marker, recovered) = setup("state", true, true, 0);
        assert_eq!(marker, dir.join("snug-dock-autohide-restore.json"));
        assert!(!marker.exists() && recovered.test_snapshot() == (None, false, vec![false]));

        let (_d2, m2, already_on) = setup("on", true, false, 0);
        already_on.reconcile(true);
        assert_eq!(already_on.test_snapshot(), (Some(true), true, vec![]));
        already_on.reconcile(false);
        assert!(!m2.exists() && already_on.test_snapshot() == (None, true, vec![]));

        let (d3, m3, guard) = setup("off", false, false, 0);
        guard.reconcile(true);
        assert_eq!(guard.test_snapshot(), (Some(false), true, vec![true]));
        let parsed: serde_json::Value = serde_json::from_str(&fs::read_to_string(&m3).unwrap()).unwrap();
        assert_eq!(parsed["saved_autohide"], false);
        guard.test_set_autohide(false);
        guard.reconcile(true);
        guard.reconcile(false);
        assert!(!m3.exists() && guard.test_snapshot() == (None, false, vec![true, true, false]));

        guard.reconcile(true);
        assert!(m3.exists());
        drop(guard);
        assert!(!m3.exists());
        let _ = (fs::remove_dir_all(&dir), fs::remove_dir_all(&_d2), fs::remove_dir_all(&d3));
    }

    #[test]
    fn failed_restore_preserves_marker_and_recovers_across_reengage_and_retry() {
        let (dir, marker, guard) = setup("retry", false, false, 0);
        guard.reconcile(true);
        guard.test_set_fail_next_set_false(1);
        guard.reconcile(false);
        assert!(marker.exists() && guard.has_pending_restore());

        guard.reconcile(true);
        assert_eq!(guard.test_snapshot().0, Some(false));
        assert!(!guard.has_pending_restore());

        guard.reconcile(false);
        assert!(!guard.has_pending_restore() && !guard.test_snapshot().1 && !marker.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_recovery_retains_marker_when_initial_restore_fails() {
        let (dir, marker, guard) = setup("startup-fail", true, true, 1);
        assert!(marker.exists() && guard.has_pending_restore());
        guard.reconcile(false);
        assert!(!guard.has_pending_restore() && !guard.test_snapshot().1 && !marker.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
