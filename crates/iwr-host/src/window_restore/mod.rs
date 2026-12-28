#[cfg(any(target_os = "macos", test))]
mod healer_gate;
#[cfg(any(target_os = "macos", test))]
mod healer_loop;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_cg;
#[cfg(target_os = "macos")]
mod macos_ffi;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod win32_enum;

#[cfg(test)]
mod tests;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(target_os = "macos", test))]
use std::sync::Arc;
use std::sync::Mutex;

use iwr_input::DisplayBounds;
use iwr_protocol::{DisplayInfo, Platform};
use serde::{Deserialize, Serialize};

use crate::snug_bridge::is_snug_display;

static BASELINE_MARKER_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WindowRect {
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width.max(0))
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height.max(0))
    }

    pub fn intersects(self, other: &Self) -> bool {
        self.width > 0
            && self.height > 0
            && other.width > 0
            && other.height > 0
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub fn intersection_area(self, other: &Self) -> i64 {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        let w = i64::from(x1.saturating_sub(x0)).max(0);
        let h = i64::from(y1.saturating_sub(y0)).max(0);
        w * h
    }
}

pub fn clamp_rect_into_area(
    rect: WindowRect,
    area: WindowRect,
    min_top: Option<i32>,
) -> WindowRect {
    let area_top = min_top.map(|t| area.y.max(t)).unwrap_or(area.y);
    let avail_w = area.width.max(1);
    let avail_h = area.bottom().saturating_sub(area_top).max(1);
    let w = rect.width.max(1).min(avail_w);
    let h = rect.height.max(1).min(avail_h);
    let max_x = area.right().saturating_sub(w).max(area.x);
    let max_y = area.bottom().saturating_sub(h).max(area_top);
    WindowRect {
        x: rect.x.clamp(area.x, max_x),
        y: rect.y.clamp(area_top, max_y),
        width: w,
        height: h,
    }
}

pub fn displays_preferring_physical(
    displays: &[DisplayInfo],
    preferred_id: Option<&str>,
) -> Vec<DisplayInfo> {
    let Some(pref_id) = preferred_id else {
        return displays.to_vec();
    };
    let matches_physical = displays
        .iter()
        .any(|d| d.id == pref_id && d.is_virtual != Some(true) && !is_snug_display(d));
    if !matches_physical {
        return displays.to_vec();
    }
    let mut preferred = Vec::with_capacity(displays.len());
    let mut rest = Vec::with_capacity(displays.len());
    for d in displays {
        let mut cloned = d.clone();
        let is_phys = cloned.is_virtual != Some(true) && !is_snug_display(&cloned);
        if is_phys {
            cloned.primary = cloned.id == pref_id;
        }
        if is_phys && cloned.id == pref_id {
            preferred.push(cloned);
        } else {
            rest.push(cloned);
        }
    }
    preferred.extend(rest);
    preferred
}

pub fn physical_display_rects(displays: &[DisplayInfo]) -> (Vec<WindowRect>, Option<WindowRect>) {
    let platform = Platform::current();
    let mut rects = Vec::new();
    let mut primary = None;
    for d in displays {
        if d.is_virtual == Some(true) || is_snug_display(d) {
            continue;
        }
        let b = DisplayBounds::from_display_info_for_platform(d, platform);
        let r = WindowRect {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        };
        if d.primary && primary.is_none() {
            primary = Some(r);
        }
        rects.push(r);
    }
    if primary.is_none() {
        primary = rects.first().copied();
    }
    (rects, primary)
}

pub fn virtual_display_rects(displays: &[DisplayInfo]) -> Vec<WindowRect> {
    let platform = Platform::current();
    let mut rects = Vec::new();
    for d in displays {
        if d.is_virtual != Some(true) && !is_snug_display(d) {
            continue;
        }
        let b = DisplayBounds::from_display_info_for_platform(d, platform);
        rects.push(WindowRect {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        });
    }
    rects
}

pub fn is_virtual_squeezed_window_rect(
    rect: WindowRect,
    virtual_rects: &[WindowRect],
    snug_base_widths: &[i32],
    area: WindowRect,
    min_top: Option<i32>,
) -> bool {
    let area_top = min_top.map(|t| area.y.max(t)).unwrap_or(area.y);
    let avail_w = area.width.max(1);
    let avail_h = area.bottom().saturating_sub(area_top).max(1);

    // 1. Portrait strip on landscape physical screen
    if avail_w > avail_h
        && rect.height > rect.width
        && (i64::from(rect.width) * 100 < i64::from(avail_w) * 45
            || (i64::from(rect.width) * 100 < i64::from(avail_w) * 54
                && i64::from(rect.height) * 100 >= i64::from(avail_h) * 70))
    {
        return true;
    }

    // 2. Matches an active smaller virtual display's tiled/filled dimensions
    let phys_area = i64::from(avail_w) * i64::from(avail_h);
    for &v in virtual_rects {
        if v.width <= 0 || v.height <= 0 {
            continue;
        }
        let v_area = i64::from(v.width) * i64::from(v.height);
        if v_area * 100 < phys_area * 82 {
            if rect.intersects(&v) {
                if i64::from(rect.width) * 100 >= i64::from(v.width) * 80 {
                    return true;
                }
            } else if (rect.width - v.width).abs() <= 32
                && i64::from(rect.height) * 100 >= i64::from(v.height.min(avail_h)) * 75
            {
                return true;
            }
        }
    }

    // 3. Matches a configured Snug screen baseWidth with desktop-tall clamped height
    for &bw in snug_base_widths {
        if bw >= 300
            && i64::from(bw) * 100 < i64::from(avail_w) * 75
            && (rect.width - bw).abs() <= 24
            && i64::from(rect.height) * 100 >= i64::from(avail_h) * 75
        {
            return true;
        }
    }

    false
}

pub fn is_relocated_snug_tiled_window_on_physical(
    rect: WindowRect,
    virtual_rects: &[WindowRect],
    snug_base_widths: &[i32],
    area: WindowRect,
    min_top: Option<i32>,
) -> bool {
    let area_top = min_top.map(|t| area.y.max(t)).unwrap_or(area.y);
    let avail_w = area.width.max(1);
    let avail_h = area.bottom().saturating_sub(area_top).max(1);

    // Portrait strip on landscape physical screen with tall desktop-clamped height
    if avail_w > avail_h
        && rect.height > rect.width
        && i64::from(rect.width) * 100 < i64::from(avail_w) * 52
        && i64::from(rect.height) * 100 >= i64::from(avail_h) * 78
    {
        return true;
    }

    // 2b. Relocated window matching a smaller virtual display's tiled width & height
    let phys_area = i64::from(avail_w) * i64::from(avail_h);
    for &v in virtual_rects {
        if v.width <= 0 || v.height <= 0 {
            continue;
        }
        let v_area = i64::from(v.width) * i64::from(v.height);
        if v_area * 100 < phys_area * 82
            && (rect.width - v.width).abs() <= 32
            && i64::from(rect.height) * 100 >= i64::from(v.height.min(avail_h)) * 75
        {
            return true;
        }
    }

    // 3. Matches a configured Snug screen baseWidth with desktop-tall clamped height
    for &bw in snug_base_widths {
        if bw >= 300
            && i64::from(bw) * 100 < i64::from(avail_w) * 75
            && (rect.width - bw).abs() <= 24
            && i64::from(rect.height) * 100 >= i64::from(avail_h) * 75
        {
            return true;
        }
    }

    false
}

pub fn normalize_evacuated_window_rect_with_snug(
    rect: WindowRect,
    virtual_rects: &[WindowRect],
    snug_base_widths: &[i32],
    area: WindowRect,
    min_top: Option<i32>,
) -> WindowRect {
    let area_top = min_top.map(|t| area.y.max(t)).unwrap_or(area.y);
    let avail_w = area.width.max(1);
    let avail_h = area.bottom().saturating_sub(area_top).max(1);
    if is_virtual_squeezed_window_rect(rect, virtual_rects, snug_base_widths, area, min_top) {
        let target_w =
            (((i64::from(avail_w) * 68) / 100) as i32).clamp(900.min(avail_w), 1440.min(avail_w));
        let target_h =
            (((i64::from(avail_h) * 76) / 100) as i32).clamp(640.min(avail_h), 960.min(avail_h));
        let x = area.x + (avail_w.saturating_sub(target_w)) / 2;
        let y = area_top + (avail_h.saturating_sub(target_h)) / 2;
        return WindowRect {
            x,
            y,
            width: target_w,
            height: target_h,
        };
    }
    if !rect.intersects(&area) {
        let w = rect.width.max(1).min(avail_w);
        let h = rect.height.max(1).min(avail_h);
        let x = area.x + (avail_w.saturating_sub(w)) / 2;
        let y = area_top + (avail_h.saturating_sub(h)) / 2;
        return WindowRect {
            x,
            y,
            width: w,
            height: h,
        };
    }
    clamp_rect_into_area(rect, area, min_top)
}

pub fn normalize_evacuated_window_rect(
    rect: WindowRect,
    virtual_rects: &[WindowRect],
    area: WindowRect,
    min_top: Option<i32>,
) -> WindowRect {
    normalize_evacuated_window_rect_with_snug(rect, virtual_rects, &[], area, min_top)
}

const COMMON_NARROW_VIRTUAL_WIDTHS: [i32; 8] = [393, 430, 540, 600, 720, 768, 900, 1080];

pub fn win32_narrow_virtual_widths(
    virtual_rects: &[WindowRect],
    physical_width: i32,
) -> Vec<i32> {
    let phys_w = physical_width.max(1);
    let mut widths = Vec::with_capacity(COMMON_NARROW_VIRTUAL_WIDTHS.len() + virtual_rects.len());
    for &w in &COMMON_NARROW_VIRTUAL_WIDTHS {
        if i64::from(w) * 100 < i64::from(phys_w) * 55 {
            widths.push(w);
        }
    }
    for r in virtual_rects {
        if r.width >= 300
            && i64::from(r.width) * 100 < i64::from(phys_w) * 55
            && !widths.contains(&r.width)
        {
            widths.push(r.width);
        }
    }
    widths
}

fn env_truthy(key: &str) -> bool {
    std::env::var(key)
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
        .unwrap_or(false)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct WindowBaseline {
    #[cfg(target_os = "macos")]
    entries: Vec<macos::SavedMacWindow>,
    #[cfg(windows)]
    entries: Vec<win32::SavedWin32Window>,
    #[cfg(not(any(target_os = "macos", windows)))]
    entries: Vec<()>,
}

impl WindowBaseline {
    fn merge_new_from(&mut self, fresh: Self) {
        #[cfg(target_os = "macos")]
        {
            macos::merge_physical_windows(&mut self.entries, fresh.entries);
        }
        #[cfg(windows)]
        {
            win32::merge_physical_windows(&mut self.entries, fresh.entries);
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = fresh;
        }
    }
}

pub fn resolve_window_baseline_marker_path(snug_state_path: Option<&Path>) -> PathBuf {
    if let Some(parent) = snug_state_path
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
    {
        return parent.join("window-baseline-restore.json");
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("iwRemote")
                .join("window-baseline-restore.json");
        }
    }
    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .filter(|v| !v.is_empty())
        {
            return PathBuf::from(local_app)
                .join("iwRemote")
                .join("window-baseline-restore.json");
        }
    }
    std::env::temp_dir().join("iwRemote-window-baseline-restore.json")
}

fn write_baseline_marker_atomic(path: &Path, baseline: &WindowBaseline) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let bytes = serde_json::to_vec(baseline)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "window-baseline-restore.json".to_string());
    let seq = BASELINE_MARKER_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)?;
        io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn remove_baseline_marker(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// RAII guard keeping the macOS compositor healer active while an authenticated
/// remote visual session (`Control` or `View`) is live. Dropping the last guard
/// transitions the healer into a bounded cooldown window before returning to idle.
pub struct VisualSessionHealerGuard {
    #[cfg(any(target_os = "macos", test))]
    _inner: healer_gate::VisualSessionGuardInner,
}

impl VisualSessionHealerGuard {
    fn noop() -> Self {
        Self {
            #[cfg(any(target_os = "macos", test))]
            _inner: healer_gate::VisualSessionGuardInner::noop(),
        }
    }
}

pub struct WindowRestoreManager {
    fake_mode: bool,
    marker_path: Option<PathBuf>,
    marker_io_lock: Mutex<()>,
    pending_crash_baseline: Mutex<Option<WindowBaseline>>,
    baseline: Mutex<Option<WindowBaseline>>,
    #[cfg(any(target_os = "macos", test))]
    healer_gate: Option<Arc<healer_gate::CompositorHealerGate>>,
}

impl WindowRestoreManager {
    pub fn new(fake_mode: bool) -> Self {
        Self::new_with_marker_path(fake_mode, None)
    }

    pub fn new_with_snug_path(fake_mode: bool, snug_state_path: Option<&Path>) -> Self {
        let is_fake =
            fake_mode || env_truthy("IWR_FAKE_CAPTURE") || env_truthy("IWR_FAKE_WINDOWS");
        let marker_path = (!is_fake).then(|| resolve_window_baseline_marker_path(snug_state_path));
        Self::new_with_marker_path(fake_mode, marker_path)
    }

    pub fn new_with_marker_path(fake_mode: bool, marker_path: Option<PathBuf>) -> Self {
        let is_fake =
            fake_mode || env_truthy("IWR_FAKE_CAPTURE") || env_truthy("IWR_FAKE_WINDOWS");
        let effective_marker = if is_fake { None } else { marker_path };
        let pending_crash_baseline = effective_marker.as_ref().and_then(|path| {
            let raw = fs::read_to_string(path).ok()?;
            match serde_json::from_str::<WindowBaseline>(&raw) {
                Ok(base) => Some(base),
                Err(_) => {
                    let _ = remove_baseline_marker(path);
                    None
                }
            }
        });
        #[cfg(all(target_os = "macos", not(test)))]
        let healer_gate = (!is_fake).then(macos::compositor_healer_gate);
        #[cfg(test)]
        let healer_gate = (!is_fake).then(|| {
            Arc::new(healer_gate::CompositorHealerGate::new(
                healer_gate::COMPOSITOR_HEALER_COOLDOWN,
            ))
        });
        Self {
            fake_mode,
            marker_path: effective_marker,
            marker_io_lock: Mutex::new(()),
            pending_crash_baseline: Mutex::new(pending_crash_baseline),
            baseline: Mutex::new(None),
            #[cfg(any(target_os = "macos", test))]
            healer_gate,
        }
    }

    pub fn acquire_visual_session_guard(&self) -> VisualSessionHealerGuard {
        if self.is_fake() {
            return VisualSessionHealerGuard::noop();
        }
        #[cfg(any(target_os = "macos", test))]
        if let Some(ref gate) = self.healer_gate {
            return VisualSessionHealerGuard {
                _inner: gate.acquire_visual_session(),
            };
        }
        VisualSessionHealerGuard::noop()
    }

    pub fn schedule_compositor_heal(&self) {
        if self.is_fake() {
            return;
        }
        #[cfg(any(target_os = "macos", test))]
        if let Some(ref gate) = self.healer_gate {
            let _ = gate.schedule_heal_if_active();
        }
    }

    fn enter_compositor_heal_cooldown_and_schedule(&self) {
        if self.is_fake() {
            return;
        }
        #[cfg(any(target_os = "macos", test))]
        if let Some(ref gate) = self.healer_gate {
            gate.enter_cooldown_and_schedule_heal();
        }
    }

    fn persist_marker(&self, base: &WindowBaseline) {
        let Some(ref path) = self.marker_path else {
            return;
        };
        if self.is_fake() {
            return;
        }
        let _io = self.marker_io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = write_baseline_marker_atomic(path, base);
    }

    fn clear_marker(&self) {
        let Some(ref path) = self.marker_path else {
            return;
        };
        let _io = self.marker_io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _ = remove_baseline_marker(path);
    }

    pub fn has_pending_crash_marker(&self) -> bool {
        self.pending_crash_baseline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub fn recover_from_crash_marker(&self, displays: &[DisplayInfo]) -> bool {
        if self.is_fake() {
            return false;
        }
        self.recover_from_crash_marker_with(|base| {
            Self::restore_platform(&base.entries, displays, true);
        })
    }

    fn recover_from_crash_marker_with<F: FnOnce(&WindowBaseline)>(&self, restore: F) -> bool {
        let taken = self
            .pending_crash_baseline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let Some(base) = taken else {
            return false;
        };
        restore(&base);
        self.clear_marker();
        self.enter_compositor_heal_cooldown_and_schedule();
        true
    }

    fn is_fake(&self) -> bool {
        self.fake_mode || env_truthy("IWR_FAKE_CAPTURE") || env_truthy("IWR_FAKE_WINDOWS")
    }

    pub fn capture_if_empty(&self, physical_displays: &[DisplayInfo]) {
        if self.is_fake() {
            return;
        }
        self.capture_if_empty_with(|| Self::capture_platform(physical_displays));
    }

    pub fn observe_physical_windows(&self, displays: &[DisplayInfo]) {
        if self.is_fake() {
            return;
        }
        self.observe_physical_windows_with(|| Self::capture_platform(displays));
    }

    fn observe_physical_windows_with<F: FnOnce() -> WindowBaseline>(&self, capture: F) {
        let fresh = capture();
        let snapshot = {
            let mut guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            match *guard {
                None => {
                    *guard = Some(fresh);
                }
                Some(ref mut base) => {
                    base.merge_new_from(fresh);
                }
            }
            guard.clone()
        };
        if let Some(ref base) = snapshot {
            self.persist_marker(base);
        }
    }

    fn capture_if_empty_with<F: FnOnce() -> WindowBaseline>(&self, capture: F) -> bool {
        {
            let guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_some() {
                return false;
            }
        }
        let captured = capture();
        let persisted = {
            let mut guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(captured);
                guard.clone()
            } else {
                None
            }
        };
        if let Some(ref base) = persisted {
            self.persist_marker(base);
            true
        } else {
            false
        }
    }

    pub fn has_saved_window(&self, window_id: &str) -> bool {
        #[cfg(windows)]
        {
            let Some(hwnd_val) = window_id
                .strip_prefix("hwnd-")
                .and_then(|s| s.parse::<usize>().ok())
            else {
                return false;
            };
            let target = hwnd_val as isize;
            let guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .is_some_and(|b| b.entries.iter().any(|w| w.hwnd == target))
        }
        #[cfg(not(windows))]
        {
            let _ = window_id;
            false
        }
    }

    pub fn record_before_mutation(&self, window_id: &str, physical_displays: &[DisplayInfo]) {
        if self.is_fake() {
            return;
        }
        self.observe_physical_windows(physical_displays);
        #[cfg(windows)]
        {
            let virtual_rects = virtual_display_rects(physical_displays);
            let updated = {
                let mut guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
                let mut changed = None;
                if let Some(ref mut base) = *guard {
                    if let Some(hwnd_val) = window_id
                        .strip_prefix("hwnd-")
                        .and_then(|s| s.parse::<usize>().ok())
                    {
                        let target = hwnd_val as isize;
                        if !base.entries.iter().any(|w| w.hwnd == target) {
                            if let Some(win) = win32::capture_single_window(window_id) {
                                let on_virtual =
                                    virtual_rects.iter().any(|v| win.rect.intersects(v));
                                if !on_virtual {
                                    base.entries.push(win);
                                    changed = Some(base.clone());
                                }
                            }
                        }
                    }
                }
                changed
            };
            if let Some(ref base) = updated {
                self.persist_marker(base);
            }
        }
        #[cfg(not(windows))]
        let _ = window_id;
    }

    pub fn restore_single_window(
        &self,
        window_id: &str,
        all_displays: &[DisplayInfo],
    ) -> Result<(), String> {
        if self.is_fake() {
            return Ok(());
        }
        #[cfg(windows)]
        {
            let target_hwnd = window_id
                .strip_prefix("hwnd-")
                .and_then(|s| s.parse::<usize>().ok())
                .ok_or_else(|| format!("invalid window id: {window_id}"))?
                as isize;
            let saved = {
                let mut guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
                guard.as_mut().and_then(|base| {
                    base.entries
                        .iter()
                        .position(|w| w.hwnd == target_hwnd)
                        .map(|idx| base.entries.remove(idx))
                })
            };
            win32::restore_single_window_entry(window_id, saved.as_ref(), all_displays)
        }
        #[cfg(not(windows))]
        {
            let _ = (window_id, all_displays);
            Err("window restore unsupported on this OS".to_string())
        }
    }

    pub fn restore_before_close(&self, window_id: &str, all_displays: &[DisplayInfo]) {
        if self.is_fake() {
            return;
        }
        #[cfg(windows)]
        {
            let Some(target_hwnd) = window_id
                .strip_prefix("hwnd-")
                .and_then(|s| s.parse::<usize>().ok())
                .map(|v| v as isize)
            else {
                return;
            };
            let saved = {
                let mut guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
                guard.as_mut().and_then(|base| {
                    base.entries
                        .iter()
                        .position(|w| w.hwnd == target_hwnd)
                        .map(|idx| base.entries.remove(idx))
                })
            };
            win32::restore_window_rect_before_close(window_id, saved.as_ref(), all_displays);
        }
        #[cfg(not(windows))]
        let _ = (window_id, all_displays);
    }

    pub fn evacuate_and_restore_preserving_baseline(
        &self,
        all_displays: &[DisplayInfo],
        preferred_physical_id: Option<&str>,
    ) {
        if self.is_fake() {
            return;
        }
        let adjusted = displays_preferring_physical(all_displays, preferred_physical_id);
        let entries = {
            let guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .map(|b| b.entries.clone())
                .unwrap_or_default()
        };
        Self::restore_platform(&entries, &adjusted, true);
        self.enter_compositor_heal_cooldown_and_schedule();
    }

    pub fn evacuate_and_restore_before_teardown(
        &self,
        all_displays: &[DisplayInfo],
        preferred_physical_id: Option<&str>,
    ) {
        self.evacuate_and_restore_preserving_baseline(all_displays, preferred_physical_id);
    }

    pub fn restore_and_clear(&self, displays: &[DisplayInfo]) {
        if self.is_fake() {
            let mut guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            *guard = None;
            return;
        }
        self.restore_and_clear_with(|taken| {
            Self::restore_platform(&taken.entries, displays, true);
        });
        self.enter_compositor_heal_cooldown_and_schedule();
    }

    pub fn restore_and_clear_to(
        &self,
        displays: &[DisplayInfo],
        preferred_physical_id: Option<&str>,
    ) {
        let adjusted = displays_preferring_physical(displays, preferred_physical_id);
        self.restore_and_clear(&adjusted);
    }

    fn restore_and_clear_with<F: FnOnce(WindowBaseline)>(&self, restore: F) {
        let taken = {
            let mut guard = self.baseline.lock().unwrap_or_else(|e| e.into_inner());
            guard.take().unwrap_or_default()
        };
        restore(taken);
        self.clear_marker();
    }

    #[cfg(target_os = "macos")]
    fn restore_platform(
        entries: &[macos::SavedMacWindow],
        displays: &[DisplayInfo],
        include_virtual_resident: bool,
    ) {
        macos::restore_and_evacuate_windows(entries, displays, include_virtual_resident);
    }

    #[cfg(windows)]
    fn restore_platform(
        entries: &[win32::SavedWin32Window],
        displays: &[DisplayInfo],
        include_virtual_resident: bool,
    ) {
        win32::restore_and_evacuate_windows(entries, displays, include_virtual_resident);
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn restore_platform(entries: &[()], displays: &[DisplayInfo], include_virtual_resident: bool) {
        let _ = (entries, displays, include_virtual_resident);
    }

    fn capture_platform(physical_displays: &[DisplayInfo]) -> WindowBaseline {
        #[cfg(target_os = "macos")]
        {
            WindowBaseline {
                entries: macos::capture_windows(physical_displays),
            }
        }
        #[cfg(windows)]
        {
            WindowBaseline {
                entries: win32::capture_windows(physical_displays),
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = physical_displays;
            WindowBaseline {
                entries: Vec::new(),
            }
        }
    }
}
