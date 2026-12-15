use std::collections::HashSet;
use std::mem::size_of;
use std::ptr::null_mut;

use iwr_protocol::DisplayInfo;
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindow, IsZoomed, SetWindowPlacement, SetWindowPos, ShowWindow, SWP_NOACTIVATE,
    SWP_NOZORDER, SW_RESTORE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, WINDOWPLACEMENT,
};

use super::win32_enum::{
    capture_single_window as enum_single_window, enum_visible_user_windows,
    query_physical_work_areas, rect_to_win32, snapshot_hwnd,
};
use super::{
    clamp_rect_into_area, is_relocated_snug_tiled_window_on_physical,
    normalize_evacuated_window_rect_with_snug, virtual_display_rects, win32_narrow_virtual_widths,
    WindowRect,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SavedWin32Window {
    pub hwnd: isize,
    pub flags: u32,
    pub show_cmd: u32,
    pub pt_min: (i32, i32),
    pub pt_max: (i32, i32),
    pub rc_normal: WindowRect,
    pub rect: WindowRect,
}

pub(super) fn merge_physical_windows(
    existing: &mut Vec<SavedWin32Window>,
    fresh: Vec<SavedWin32Window>,
) {
    for cand in fresh {
        if !existing.iter().any(|e| e.hwnd == cand.hwnd) {
            existing.push(cand);
        }
    }
}

pub(super) fn capture_windows(displays: &[DisplayInfo]) -> Vec<SavedWin32Window> {
    let (monitors, primary_work) = query_physical_work_areas(displays);
    let virtual_rects = virtual_display_rects(displays);
    let narrow_widths = win32_narrow_virtual_widths(&virtual_rects, primary_work.width);
    enum_visible_user_windows()
        .into_iter()
        .filter(|w| {
            let check_rect = if unsafe { IsIconic(w.hwnd as HWND) } != 0 {
                w.rc_normal
            } else {
                w.rect
            };
            let on_physical =
                monitors.is_empty() || monitors.iter().any(|m| check_rect.intersects(m));
            let on_virtual = virtual_rects.iter().any(|v| check_rect.intersects(v));
            if !on_physical || on_virtual {
                return false;
            }
            if let Some(host_phys) = monitors
                .iter()
                .copied()
                .max_by_key(|m| check_rect.intersection_area(m))
            {
                let host_narrow = win32_narrow_virtual_widths(&virtual_rects, host_phys.width);
                if is_relocated_snug_tiled_window_on_physical(
                    check_rect,
                    &virtual_rects,
                    &host_narrow,
                    host_phys,
                    None,
                ) {
                    return false;
                }
            } else if is_relocated_snug_tiled_window_on_physical(
                check_rect,
                &virtual_rects,
                &narrow_widths,
                primary_work,
                None,
            ) {
                return false;
            }
            true
        })
        .collect()
}

pub(super) fn capture_single_window(window_id: &str) -> Option<SavedWin32Window> {
    enum_single_window(window_id)
}

pub(super) fn restore_and_evacuate_windows(
    saved: &[SavedWin32Window],
    displays: &[DisplayInfo],
    include_virtual_resident: bool,
) {
    let (monitors, primary_work) = query_physical_work_areas(displays);
    let virtual_rects = virtual_display_rects(displays);
    let mut restored_hwnds = HashSet::with_capacity(saved.len());

    for s in saved {
        let hwnd = s.hwnd as HWND;
        if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
            continue;
        }
        restored_hwnds.insert(s.hwnd);
        let Some(cur) = snapshot_hwnd(hwnd) else {
            continue;
        };
        if cur.show_cmd == s.show_cmd && cur.rc_normal == s.rc_normal && cur.rect == s.rect {
            continue;
        }
        let target_normal = if monitors.iter().any(|m| s.rc_normal.intersects(m)) {
            s.rc_normal
        } else {
            clamp_rect_into_area(s.rc_normal, primary_work, None)
        };
        let show_cmd = if s.show_cmd == SW_SHOWNORMAL as u32 {
            SW_SHOWNOACTIVATE as u32
        } else {
            s.show_cmd
        };
        let wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            flags: s.flags,
            showCmd: show_cmd,
            ptMinPosition: POINT {
                x: s.pt_min.0,
                y: s.pt_min.1,
            },
            ptMaxPosition: POINT {
                x: s.pt_max.0,
                y: s.pt_max.1,
            },
            rcNormalPosition: rect_to_win32(target_normal),
        };
        unsafe {
            if s.show_cmd == SW_SHOWNORMAL as u32 && IsZoomed(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetWindowPlacement(hwnd, &wp);
            if s.show_cmd == SW_SHOWNORMAL as u32
                && s.rect != s.rc_normal
                && monitors.iter().any(|m| s.rect.intersects(m))
            {
                let _ = SetWindowPos(
                    hwnd,
                    null_mut(),
                    s.rect.x,
                    s.rect.y,
                    s.rect.width,
                    s.rect.height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    // Pass 2: Evacuate unrecorded visible windows intersecting virtual displays, outside physical
    // monitors, or already relocated onto a physical monitor while squeezed to portrait virtual width.
    let narrow_widths = win32_narrow_virtual_widths(&virtual_rects, primary_work.width);
    for cur in enum_visible_user_windows() {
        if restored_hwnds.contains(&cur.hwnd) {
            continue;
        }
        let hwnd = cur.hwnd as HWND;
        if unsafe { IsIconic(hwnd) } != 0 {
            continue;
        }
        let on_virtual =
            include_virtual_resident && virtual_rects.iter().any(|v| cur.rect.intersects(v));
        let outside_physical = !monitors.iter().any(|m| cur.rect.intersects(m));
        let host_phys = monitors
            .iter()
            .copied()
            .max_by_key(|m| cur.rect.intersection_area(m))
            .unwrap_or(primary_work);
        let host_narrow = win32_narrow_virtual_widths(&virtual_rects, host_phys.width);
        let relocated_squeezed = include_virtual_resident
            && !outside_physical
            && is_relocated_snug_tiled_window_on_physical(
                cur.rect,
                &virtual_rects,
                &host_narrow,
                host_phys,
                None,
            );
        if on_virtual || outside_physical || relocated_squeezed {
            let c = normalize_evacuated_window_rect_with_snug(
                cur.rect,
                &virtual_rects,
                &narrow_widths,
                primary_work,
                None,
            );
            unsafe {
                if IsZoomed(hwnd) != 0 {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetWindowPos(
                    hwnd,
                    null_mut(),
                    c.x,
                    c.y,
                    c.width,
                    c.height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
}

fn apply_saved_win32_placement(
    hwnd: HWND,
    s: &SavedWin32Window,
    monitors: &[WindowRect],
    primary_work: WindowRect,
    activate: bool,
) {
    let target_normal = if monitors.iter().any(|m| s.rc_normal.intersects(m)) {
        s.rc_normal
    } else {
        clamp_rect_into_area(s.rc_normal, primary_work, None)
    };
    let show_cmd = if s.show_cmd == SW_SHOWNORMAL as u32 && !activate {
        SW_SHOWNOACTIVATE as u32
    } else {
        s.show_cmd
    };
    let wp = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        flags: s.flags,
        showCmd: show_cmd,
        ptMinPosition: POINT {
            x: s.pt_min.0,
            y: s.pt_min.1,
        },
        ptMaxPosition: POINT {
            x: s.pt_max.0,
            y: s.pt_max.1,
        },
        rcNormalPosition: rect_to_win32(target_normal),
    };
    let swp_flags = if activate {
        SWP_NOZORDER
    } else {
        SWP_NOZORDER | SWP_NOACTIVATE
    };
    unsafe {
        if s.show_cmd == SW_SHOWNORMAL as u32 && IsZoomed(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetWindowPlacement(hwnd, &wp);
        if s.show_cmd == SW_SHOWNORMAL as u32
            && s.rect != s.rc_normal
            && monitors.iter().any(|m| s.rect.intersects(m))
        {
            let _ = SetWindowPos(
                hwnd,
                null_mut(),
                s.rect.x,
                s.rect.y,
                s.rect.width,
                s.rect.height,
                swp_flags,
            );
        }
    }
}

pub(super) fn restore_single_window_entry(
    window_id: &str,
    saved: Option<&SavedWin32Window>,
    displays: &[DisplayInfo],
) -> Result<(), String> {
    let raw = window_id
        .strip_prefix("hwnd-")
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or_else(|| format!("invalid window id: {window_id}"))?;
    let hwnd = raw as HWND;
    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return Err("target window no longer exists".to_string());
    }
    let (monitors, primary_work) = query_physical_work_areas(displays);
    if let Some(s) = saved {
        apply_saved_win32_placement(hwnd, s, &monitors, primary_work, true);
        return Ok(());
    }
    let Some(cur) = snapshot_hwnd(hwnd) else {
        return Err("failed to query current window placement".to_string());
    };
    let virtual_rects = virtual_display_rects(displays);
    let narrow_widths = win32_narrow_virtual_widths(&virtual_rects, primary_work.width);
    let norm = normalize_evacuated_window_rect_with_snug(
        cur.rect,
        &virtual_rects,
        &narrow_widths,
        primary_work,
        None,
    );
    unsafe {
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetWindowPos(
            hwnd,
            null_mut(),
            norm.x,
            norm.y,
            norm.width,
            norm.height,
            SWP_NOZORDER,
        );
    }
    Ok(())
}

pub(super) fn restore_window_rect_before_close(
    window_id: &str,
    saved: Option<&SavedWin32Window>,
    displays: &[DisplayInfo],
) {
    let Some(raw) = window_id
        .strip_prefix("hwnd-")
        .and_then(|s| s.parse::<usize>().ok())
    else {
        return;
    };
    let hwnd = raw as HWND;
    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return;
    }
    let (monitors, primary_work) = query_physical_work_areas(displays);
    if let Some(s) = saved {
        apply_saved_win32_placement(hwnd, s, &monitors, primary_work, false);
        return;
    }
    let Some(cur) = snapshot_hwnd(hwnd) else {
        return;
    };
    let virtual_rects = virtual_display_rects(displays);
    let narrow_widths = win32_narrow_virtual_widths(&virtual_rects, primary_work.width);
    let on_virtual = virtual_rects.iter().any(|v| cur.rect.intersects(v));
    let is_narrow = narrow_widths
        .iter()
        .any(|&nw| (cur.rect.width - nw).abs() <= 32)
        || (i64::from(cur.rect.width) * 100 < i64::from(primary_work.width.max(1)) * 55
            && cur.rect.height > cur.rect.width);
    if on_virtual || is_narrow {
        let norm = normalize_evacuated_window_rect_with_snug(
            cur.rect,
            &virtual_rects,
            &narrow_widths,
            primary_work,
            None,
        );
        unsafe {
            if IsZoomed(hwnd) != 0 {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetWindowPos(
                hwnd,
                null_mut(),
                norm.x,
                norm.y,
                norm.width,
                norm.height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}
