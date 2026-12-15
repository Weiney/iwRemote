use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use iwr_protocol::DisplayInfo;
use serde::{Deserialize, Serialize};

use super::macos_cg::{collect_cg_layer0_windows_opts, with_app_ax_windows, CgWinInfo};
use super::macos_ffi::{
    ax_set, is_calayerhost_app_pid, is_left_mouse_button_down, kCFBooleanFalse, kCFBooleanTrue,
    nudge_ax_window_compositor, rect_from_cg, set_ax_rect_for_app, AXIsProcessTrusted,
    CGDisplayBounds, CGMainDisplayID, CgPoint, CgSize,
};
use super::{
    clamp_rect_into_area, is_relocated_snug_tiled_window_on_physical,
    normalize_evacuated_window_rect_with_snug, physical_display_rects, virtual_display_rects,
    WindowRect,
};

fn load_snug_base_widths() -> Vec<i32> {
    crate::snug_bridge::load_snug_configured_screens()
        .into_iter()
        .filter_map(|s| s.base_width.map(|w| w.round() as i32))
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SavedMacWindow {
    pub window_id: Option<u32>,
    pub pid: i32,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub minimized: bool,
}

fn bounds_close(pt: CgPoint, sz: CgSize, r: WindowRect) -> bool {
    (pt.x - f64::from(r.x)).abs() <= 4.0
        && (pt.y - f64::from(r.y)).abs() <= 4.0
        && (sz.width - f64::from(r.width)).abs() <= 4.0
        && (sz.height - f64::from(r.height)).abs() <= 4.0
}

pub(super) fn merge_physical_windows(
    existing: &mut Vec<SavedMacWindow>,
    fresh: Vec<SavedMacWindow>,
) {
    for cand in fresh {
        let already_tracked = if let Some(wid) = cand.window_id {
            existing.iter().any(|e| e.window_id == Some(wid))
        } else {
            existing
                .iter()
                .any(|e| e.pid == cand.pid && !cand.title.is_empty() && e.title == cand.title)
        };
        if !already_tracked {
            existing.push(cand);
        }
    }
}

pub(super) fn capture_windows(displays: &[DisplayInfo]) -> Vec<SavedMacWindow> {
    // SAFETY: `AXIsProcessTrusted` requires no preconditions.
    if !unsafe { AXIsProcessTrusted() } {
        return Vec::new();
    }
    let (online_physical, primary_opt) = physical_display_rects(displays);
    let virtual_rects = virtual_display_rects(displays);
    let snug_widths = load_snug_base_widths();
    let mut by_pid: BTreeMap<i32, Vec<CgWinInfo>> = BTreeMap::new();
    for w in collect_cg_layer0_windows_opts(false) {
        let max_phys_area = online_physical
            .iter()
            .map(|p| w.rect.intersection_area(p))
            .max()
            .unwrap_or(0);
        let max_virt_area = virtual_rects
            .iter()
            .map(|v| w.rect.intersection_area(v))
            .max()
            .unwrap_or(0);
        if !online_physical.is_empty() {
            if max_phys_area == 0 || max_phys_area < max_virt_area {
                continue;
            }
        } else if max_virt_area > 0 {
            continue;
        }
        let host_phys = online_physical
            .iter()
            .copied()
            .max_by_key(|p| w.rect.intersection_area(p))
            .or(primary_opt);
        if let Some(area) = host_phys {
            let min_top = Some(area.y.saturating_add(28));
            if is_relocated_snug_tiled_window_on_physical(
                w.rect,
                &virtual_rects,
                &snug_widths,
                area,
                min_top,
            ) {
                continue;
            }
        }
        by_pid.entry(w.pid).or_default().push(w);
    }

    let mut saved = Vec::new();
    for (pid, candidates) in by_pid {
        with_app_ax_windows(pid, |ax_wins| {
            let mut used = vec![false; ax_wins.len()];
            for cand in &candidates {
                let matched_idx = ax_wins
                    .iter()
                    .enumerate()
                    .position(|(i, item)| {
                        !used[i] && cand.window_id.is_some() && item.window_id == cand.window_id
                    })
                    .or_else(|| {
                        ax_wins.iter().enumerate().position(|(i, item)| {
                            !used[i]
                                && bounds_close(item.pos, item.size, cand.rect)
                                && (cand.title.is_empty() || item.title == cand.title)
                        })
                    })
                    .or_else(|| {
                        ax_wins.iter().enumerate().position(|(i, item)| {
                            !used[i] && bounds_close(item.pos, item.size, cand.rect)
                        })
                    });
                if let Some(i) = matched_idx {
                    used[i] = true;
                    let item = &ax_wins[i];
                    saved.push(SavedMacWindow {
                        window_id: item.window_id.or(cand.window_id),
                        pid,
                        title: if item.title.is_empty() {
                            cand.title.clone()
                        } else {
                            item.title.clone()
                        },
                        x: item.pos.x,
                        y: item.pos.y,
                        width: item.size.width,
                        height: item.size.height,
                        minimized: item.minimized,
                    });
                }
            }
        });
    }
    saved
}

pub(super) fn restore_and_evacuate_windows(
    saved: &[SavedMacWindow],
    displays: &[DisplayInfo],
    include_virtual_resident: bool,
) {
    // SAFETY: `AXIsProcessTrusted` requires no preconditions.
    if !unsafe { AXIsProcessTrusted() } {
        return;
    }
    let (mut online_physical, primary_opt) = physical_display_rects(displays);
    let virtual_rects = virtual_display_rects(displays);
    let snug_widths = load_snug_base_widths();
    let primary = primary_opt.unwrap_or_else(|| {
        // SAFETY: CoreGraphics main display bounds fallback.
        rect_from_cg(unsafe { CGDisplayBounds(CGMainDisplayID()) })
    });
    if online_physical.is_empty() {
        online_physical.push(primary);
    }
    let menu_min_top = Some(primary.y.saturating_add(28));

    let mut by_pid: BTreeMap<i32, Vec<&SavedMacWindow>> = BTreeMap::new();
    for w in saved {
        by_pid.entry(w.pid).or_default().push(w);
    }

    let mut restored_wids: HashSet<(i32, u32)> = HashSet::new();
    let mut nudged_or_restored_wids: HashSet<(i32, u32)> = HashSet::new();
    let mut restored_ax_indices: BTreeMap<i32, Vec<usize>> = BTreeMap::new();

    for (pid, items) in by_pid {
        with_app_ax_windows(pid, |ax_wins| {
            let mut used = vec![false; ax_wins.len()];
            for s in &items {
                let idx_opt = ax_wins
                    .iter()
                    .enumerate()
                    .position(|(i, item)| {
                        !used[i] && s.window_id.is_some() && item.window_id == s.window_id
                    })
                    .or_else(|| {
                        ax_wins.iter().enumerate().position(|(i, item)| {
                            !used[i] && !s.title.is_empty() && item.title == s.title
                        })
                    })
                    .or_else(|| {
                        if items.len() != 1 {
                            return None;
                        }
                        let mut std_unused = ax_wins
                            .iter()
                            .enumerate()
                            .filter(|(i, item)| !used[*i] && item.subrole == "AXStandardWindow")
                            .map(|(i, _)| i);
                        if let Some(first_std) = std_unused.next() {
                            if std_unused.next().is_none() {
                                return Some(first_std);
                            }
                        }
                        used.iter()
                            .position(|u| !*u)
                            .filter(|_| ax_wins.len() == 1)
                    });
                let Some(idx) = idx_opt else { continue };
                used[idx] = true;
                restored_ax_indices.entry(pid).or_default().push(idx);
                let item = &ax_wins[idx];
                if let Some(wid) = item.window_id.or(s.window_id) {
                    restored_wids.insert((pid, wid));
                }

                let saved_rect = WindowRect {
                    x: s.x.round() as i32,
                    y: s.y.round() as i32,
                    width: s.width.round() as i32,
                    height: s.height.round() as i32,
                };
                let (tx, ty, tw, th) = if online_physical.iter().any(|p| saved_rect.intersects(p))
                {
                    (s.x, s.y, s.width, s.height)
                } else {
                    let c = clamp_rect_into_area(saved_rect, primary, menu_min_top);
                    (
                        f64::from(c.x),
                        f64::from(c.y),
                        f64::from(c.width),
                        f64::from(c.height),
                    )
                };
                let frame_changed = (item.pos.x - tx).abs() > 2.0
                    || (item.pos.y - ty).abs() > 2.0
                    || (item.size.width - tw).abs() > 2.0
                    || (item.size.height - th).abs() > 2.0;
                if !frame_changed && item.minimized == s.minimized {
                    if !item.minimized && is_calayerhost_app_pid(pid) {
                        let _ = nudge_ax_window_compositor(
                            item.ax_app,
                            item.ax_win,
                            item.size.width,
                            item.size.height,
                        );
                        if let Some(wid) = item.window_id.or(s.window_id) {
                            nudged_or_restored_wids.insert((pid, wid));
                        }
                    }
                    continue;
                }
                if item.minimized && !s.minimized {
                    // SAFETY: `kCFBooleanFalse` is a global CoreFoundation constant.
                    let _ = ax_set(item.ax_win, c"AXMinimized", unsafe { kCFBooleanFalse });
                }
                set_ax_rect_for_app(item.ax_app, item.ax_win, tx, ty, tw, th);
                if let Some(wid) = item.window_id.or(s.window_id) {
                    nudged_or_restored_wids.insert((pid, wid));
                }
                if !item.minimized && s.minimized {
                    // SAFETY: `kCFBooleanTrue` is a global CoreFoundation constant.
                    let _ = ax_set(item.ax_win, c"AXMinimized", unsafe { kCFBooleanTrue });
                }
            }
        });
    }

    // Pass 2: Evacuate unrecorded visible windows intersecting virtual displays, outside physical displays,
    // or already relocated onto a physical display while still clamped to Snug/virtual tiled dimensions.
    let mut stranded: BTreeMap<i32, Vec<CgWinInfo>> = BTreeMap::new();
    for w in collect_cg_layer0_windows_opts(true) {
        if w.window_id
            .is_some_and(|wid| restored_wids.contains(&(w.pid, wid)))
        {
            continue;
        }
        let on_virtual =
            include_virtual_resident && virtual_rects.iter().any(|v| w.rect.intersects(v));
        let outside_physical = !online_physical.iter().any(|p| w.rect.intersects(p));
        let host_phys = online_physical
            .iter()
            .copied()
            .max_by_key(|p| w.rect.intersection_area(p))
            .unwrap_or(primary);
        let host_min_top = Some(host_phys.y.saturating_add(28));
        let relocated_snug = include_virtual_resident
            && !outside_physical
            && is_relocated_snug_tiled_window_on_physical(
                w.rect,
                &virtual_rects,
                &snug_widths,
                host_phys,
                host_min_top,
            );
        if on_virtual || outside_physical || relocated_snug {
            stranded.entry(w.pid).or_default().push(w);
        }
    }
    for (pid, items) in stranded {
        let already_idxs = restored_ax_indices.get(&pid);
        with_app_ax_windows(pid, |ax_wins| {
            let mut evacuated = vec![false; ax_wins.len()];
            for cand in &items {
                let matched_idx = ax_wins
                    .iter()
                    .enumerate()
                    .position(|(i, item)| {
                        !evacuated[i]
                            && cand.window_id.is_some()
                            && item.window_id == cand.window_id
                    })
                    .or_else(|| {
                        ax_wins.iter().enumerate().position(|(i, item)| {
                            !evacuated[i]
                                && bounds_close(item.pos, item.size, cand.rect)
                                && (cand.title.is_empty() || item.title == cand.title)
                        })
                    });
                let Some(idx) = matched_idx else { continue };
                let item = &ax_wins[idx];
                if item
                    .window_id
                    .is_some_and(|wid| restored_wids.contains(&(pid, wid)))
                {
                    continue;
                }
                if cand.window_id.is_none()
                    && already_idxs.is_some_and(|idxs| idxs.contains(&idx))
                {
                    continue;
                }
                evacuated[idx] = true;
                let target = normalize_evacuated_window_rect_with_snug(
                    cand.rect,
                    &virtual_rects,
                    &snug_widths,
                    primary,
                    menu_min_top,
                );
                set_ax_rect_for_app(
                    item.ax_app,
                    item.ax_win,
                    f64::from(target.x),
                    f64::from(target.y),
                    f64::from(target.width),
                    f64::from(target.height),
                );
                if let Some(wid) = item.window_id.or(cand.window_id) {
                    nudged_or_restored_wids.insert((pid, wid));
                }
            }
        });
    }

    heal_calayerhost_windows_excluding(&nudged_or_restored_wids);
}

static WARNED_AX_UNTRUSTED: AtomicBool = AtomicBool::new(false);

fn ensure_ax_trusted_or_warn() -> bool {
    // SAFETY: [Category 8 — FFI boundary UB] `AXIsProcessTrusted` requires no preconditions.
    if unsafe { AXIsProcessTrusted() } {
        return true;
    }
    if !WARNED_AX_UNTRUSTED.swap(true, Ordering::Relaxed) {
        eprintln!(
            "[iwr-host] Accessibility permission not granted (AXIsProcessTrusted=false); skipping CALayerHost compositor heal"
        );
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CalayerWindowObservation {
    pub pid: i32,
    pub host_display_id: Option<u32>,
    pub rect: WindowRect,
}

/// Picks the `cg_id` whose `WindowRect` has the maximum positive `intersection_area` with `win_rect`
/// (tie-breaking by whether the window center lies inside the display, then lowest index).
pub(super) fn assign_host_display_id(
    win_rect: WindowRect,
    displays: &[(u32, WindowRect)],
) -> Option<u32> {
    let cx2 = i64::from(win_rect.x) * 2 + i64::from(win_rect.width.max(0));
    let cy2 = i64::from(win_rect.y) * 2 + i64::from(win_rect.height.max(0));
    displays
        .iter()
        .enumerate()
        .filter_map(|(idx, &(cg_id, disp))| {
            let area = win_rect.intersection_area(&disp);
            if area <= 0 {
                return None;
            }
            let center_inside = cx2 >= i64::from(disp.x) * 2
                && cx2 < i64::from(disp.right()) * 2
                && cy2 >= i64::from(disp.y) * 2
                && cy2 < i64::from(disp.bottom()) * 2;
            Some(((area, center_inside, Reverse(idx)), cg_id))
        })
        .max_by_key(|(score, _)| *score)
        .map(|(_, cg_id)| cg_id)
}

/// Returns sorted, deduplicated `(pid, wid)` pairs for CALayerHost windows that appeared,
/// crossed displays, or resized/moved beyond threshold since `prev`.
pub(super) fn detect_calayerhost_windows_needing_heal(
    prev: &BTreeMap<u32, CalayerWindowObservation>,
    curr: &BTreeMap<u32, CalayerWindowObservation>,
) -> Vec<(i32, u32)> {
    let mut targets = Vec::new();
    for (&wid, obs) in curr {
        let needs_heal = match prev.get(&wid) {
            None => true,
            Some(prev_obs) => {
                prev_obs.host_display_id != obs.host_display_id
                    || prev_obs.rect.width.abs_diff(obs.rect.width) > 12
                    || prev_obs.rect.height.abs_diff(obs.rect.height) > 12
                    || prev_obs.rect.x.abs_diff(obs.rect.x) > 24
                    || prev_obs.rect.y.abs_diff(obs.rect.y) > 24
            }
        };
        if needs_heal {
            targets.push((obs.pid, wid));
        }
    }
    targets.sort_unstable();
    targets.dedup();
    targets
}

#[cfg(not(test))]
fn snapshot_calayerhost_windows(
    displays: &[(u32, WindowRect)],
) -> BTreeMap<u32, CalayerWindowObservation> {
    let mut out = BTreeMap::new();
    for w in collect_cg_layer0_windows_opts(false) {
        if w.rect.width < 120 || w.rect.height < 120 {
            continue;
        }
        let Some(wid) = w.window_id else {
            continue;
        };
        if !is_calayerhost_app_pid(w.pid) {
            continue;
        }
        out.insert(
            wid,
            CalayerWindowObservation {
                pid: w.pid,
                host_display_id: assign_host_display_id(w.rect, displays),
                rect: w.rect,
            },
        );
    }
    out
}

#[cfg(not(test))]
fn heal_specific_calayerhost_windows(targets: &[(i32, u32)]) {
    if targets.is_empty() || !ensure_ax_trusted_or_warn() || is_left_mouse_button_down() {
        return;
    }
    let mut by_pid: BTreeMap<i32, HashSet<u32>> = BTreeMap::new();
    for &(pid, wid) in targets {
        by_pid.entry(pid).or_default().insert(wid);
    }
    for (pid, target_wids) in by_pid {
        with_app_ax_windows(pid, |ax_wins| {
            for item in ax_wins {
                if item.minimized
                    || !(item.subrole == "AXStandardWindow" || item.subrole.is_empty())
                    || item.size.width < 120.0
                    || item.size.height < 120.0
                {
                    continue;
                }
                let matches_target = match item.window_id {
                    Some(wid) => target_wids.contains(&wid),
                    None => true,
                };
                if !matches_target {
                    continue;
                }
                let _ = nudge_ax_window_compositor(
                    item.ax_app,
                    item.ax_win,
                    item.size.width,
                    item.size.height,
                );
            }
        });
    }
}

#[cfg(not(test))]
pub(super) fn heal_calayerhost_windows() {
    heal_calayerhost_windows_excluding(&HashSet::new());
}

fn heal_calayerhost_windows_excluding(excluded: &HashSet<(i32, u32)>) {
    if !ensure_ax_trusted_or_warn() || is_left_mouse_button_down() {
        return;
    }
    let mut pids = BTreeSet::new();
    for w in collect_cg_layer0_windows_opts(false) {
        if is_calayerhost_app_pid(w.pid) {
            pids.insert(w.pid);
        }
    }
    for pid in pids {
        with_app_ax_windows(pid, |ax_wins| {
            for item in ax_wins {
                if item.minimized
                    || !(item.subrole == "AXStandardWindow" || item.subrole.is_empty())
                    || item.size.width < 120.0
                    || item.size.height < 120.0
                {
                    continue;
                }
                if item.window_id.is_some_and(|wid| excluded.contains(&(pid, wid))) {
                    continue;
                }
                let _ = nudge_ax_window_compositor(
                    item.ax_app,
                    item.ax_win,
                    item.size.width,
                    item.size.height,
                );
            }
        });
    }
}

#[cfg(test)]
pub(super) fn ensure_display_compositor_healer_started() {}

#[cfg(test)]
pub(super) fn schedule_compositor_heal() {}

#[cfg(not(test))]
mod compositor_healer {
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use super::super::macos_ffi::{
        is_left_mouse_button_down, rect_from_cg, CGDisplayBounds,
        CGDisplayRegisterReconfigurationCallback, CGGetActiveDisplayList,
        K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG,
    };
    use super::super::WindowRect;
    use super::{
        detect_calayerhost_windows_needing_heal, heal_calayerhost_windows,
        heal_specific_calayerhost_windows, snapshot_calayerhost_windows, CalayerWindowObservation,
    };

    struct CompositorHealerState {
        gen: Mutex<u64>,
        cv: Condvar,
    }

    enum HealerWakeAction {
        FullHeal(u64),
        TargetedHeal(Vec<(i32, u32)>),
    }

    static COMPOSITOR_HEALER: OnceLock<Arc<CompositorHealerState>> = OnceLock::new();

    fn active_displays_with_bounds() -> Vec<(u32, WindowRect)> {
        let mut ids = [0u32; 16];
        let mut count = 0u32;
        // SAFETY: [Category 8 — FFI boundary UB / Category 10 — OOB] `ids` has capacity 16
        // matching `max_displays = 16`, and `count` is a valid mutable out pointer.
        let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
        if err != 0 {
            return Vec::new();
        }
        let n = usize::try_from(count).unwrap_or(0).min(ids.len());
        let mut out: Vec<(u32, WindowRect)> = ids[..n]
            .iter()
            .map(|&id| {
                // SAFETY: [Category 8 — FFI boundary UB] `id` was returned by `CGGetActiveDisplayList`.
                let bounds = unsafe { CGDisplayBounds(id) };
                (id, rect_from_cg(bounds))
            })
            .collect();
        out.sort_unstable_by_key(|(id, _)| *id);
        out
    }

    unsafe extern "C" fn on_display_reconfigured(
        _display: u32,
        flags: u32,
        _user_info: *mut c_void,
    ) {
        if (flags & K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG) == 0 {
            schedule_compositor_heal();
        }
    }

    pub(in super::super) fn schedule_compositor_heal() {
        let Some(state) = COMPOSITOR_HEALER.get() else {
            return;
        };
        let mut gen = state.gen.lock().unwrap_or_else(|e| e.into_inner());
        *gen = gen.wrapping_add(1);
        state.cv.notify_all();
    }

    pub(in super::super) fn ensure_display_compositor_healer_started() {
        COMPOSITOR_HEALER.get_or_init(|| {
            // Kick generation `1` on startup so launching iwRemote heals any already-broken
            // Electron/Chromium window after the initial debounce.
            let state = Arc::new(CompositorHealerState {
                gen: Mutex::new(1),
                cv: Condvar::new(),
            });
            // SAFETY: [Category 8 — FFI boundary UB] `on_display_reconfigured` has the exact
            // `CGDisplayReconfigurationCallBack` ABI and static lifetime; `user_info` is null.
            let _ = unsafe {
                CGDisplayRegisterReconfigurationCallback(
                    on_display_reconfigured,
                    std::ptr::null_mut(),
                )
            };
            let thread_state = Arc::clone(&state);
            let _ = std::thread::Builder::new()
                .name("iwr-macos-compositor-healer".to_string())
                .spawn(move || run_healer_loop(thread_state));
            state
        });
    }

    fn wait_until_deadline_or_gen(
        state: &CompositorHealerState,
        expected_gen: u64,
        wait_dur: Duration,
    ) -> bool {
        let mut gen = state.gen.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + wait_dur;
        loop {
            if *gen != expected_gen {
                return false;
            }
            let now = Instant::now();
            if now >= deadline {
                return true;
            }
            let (next_gen, _) = state
                .cv
                .wait_timeout(gen, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            gen = next_gen;
        }
    }

    fn run_healer_loop(state: Arc<CompositorHealerState>) {
        let mut last_seen_gen: u64 = 0;
        let mut last_active_displays = active_displays_with_bounds();
        let mut last_calayer_windows: BTreeMap<u32, CalayerWindowObservation> = BTreeMap::new();

        loop {
            let action = {
                let mut gen = state.gen.lock().unwrap_or_else(|e| e.into_inner());
                let mut targeted: Option<Vec<(i32, u32)>> = None;
                while *gen == last_seen_gen {
                    let (next_gen, timeout_res) = state
                        .cv
                        .wait_timeout(gen, Duration::from_millis(750))
                        .unwrap_or_else(|e| e.into_inner());
                    gen = next_gen;
                    if *gen == last_seen_gen && timeout_res.timed_out() {
                        let current_displays = active_displays_with_bounds();
                        if current_displays != last_active_displays {
                            let has_displays = !current_displays.is_empty();
                            last_active_displays = current_displays;
                            if has_displays {
                                *gen = gen.wrapping_add(1);
                            }
                        } else if !is_left_mouse_button_down() {
                            let curr_wins = snapshot_calayerhost_windows(&current_displays);
                            let targets = detect_calayerhost_windows_needing_heal(
                                &last_calayer_windows,
                                &curr_wins,
                            );
                            if targets.is_empty() {
                                last_calayer_windows = curr_wins;
                            } else {
                                targeted = Some(targets);
                                break;
                            }
                        }
                    }
                }

                if let Some(targets) = targeted {
                    HealerWakeAction::TargetedHeal(targets)
                } else {
                    let mut observed_gen = *gen;
                    let mut deadline = Instant::now() + Duration::from_millis(300);
                    loop {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        let (next_gen, _) = state
                            .cv
                            .wait_timeout(gen, deadline.saturating_duration_since(now))
                            .unwrap_or_else(|e| e.into_inner());
                        gen = next_gen;
                        if *gen != observed_gen {
                            observed_gen = *gen;
                            deadline = Instant::now() + Duration::from_millis(300);
                        }
                    }
                    last_seen_gen = observed_gen;
                    last_active_displays = active_displays_with_bounds();
                    HealerWakeAction::FullHeal(observed_gen)
                }
            };

            match action {
                HealerWakeAction::FullHeal(settled_gen) => {
                    heal_calayerhost_windows();
                    last_calayer_windows =
                        snapshot_calayerhost_windows(&active_displays_with_bounds());

                    if wait_until_deadline_or_gen(&state, settled_gen, Duration::from_millis(900)) {
                        heal_calayerhost_windows();
                        last_calayer_windows =
                            snapshot_calayerhost_windows(&active_displays_with_bounds());
                    }
                }
                HealerWakeAction::TargetedHeal(_initial_targets) => {
                    std::thread::sleep(Duration::from_millis(220));
                    let gen_changed = {
                        let gen = state.gen.lock().unwrap_or_else(|e| e.into_inner());
                        *gen != last_seen_gen
                    };
                    if gen_changed || is_left_mouse_button_down() {
                        continue;
                    }
                    let settled_displays = active_displays_with_bounds();
                    let settled_wins = snapshot_calayerhost_windows(&settled_displays);
                    let settled_targets = detect_calayerhost_windows_needing_heal(
                        &last_calayer_windows,
                        &settled_wins,
                    );
                    if settled_targets.is_empty() {
                        last_calayer_windows = settled_wins;
                        continue;
                    }
                    heal_specific_calayerhost_windows(&settled_targets);
                    last_calayer_windows =
                        snapshot_calayerhost_windows(&active_displays_with_bounds());

                    if wait_until_deadline_or_gen(&state, last_seen_gen, Duration::from_millis(700))
                        && !is_left_mouse_button_down()
                    {
                        heal_specific_calayerhost_windows(&settled_targets);
                        last_calayer_windows =
                            snapshot_calayerhost_windows(&active_displays_with_bounds());
                    }
                }
            }
        }
    }
}

#[cfg(not(test))]
pub(super) use compositor_healer::{
    ensure_display_compositor_healer_started, schedule_compositor_heal,
};
