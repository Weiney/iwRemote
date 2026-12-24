use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Duration;

#[path = "win_taskbar_guard.rs"]
pub mod win_taskbar_guard;

use iwr_capture::{CaptureBackend, RawRgbaFrame};
use iwr_protocol::{
    DisplayInfo, VirtualDisplayClarity, VirtualDisplayDriver, VirtualDisplayPreset,
};
use serde::{Deserialize, Serialize};
use win_taskbar_guard::WindowsTaskbarGuard;

pub const VDD_IOCTL_ADD: u32 = 0x0022_e004;
pub const VDD_IOCTL_REMOVE: u32 = 0x0022_a008;
pub const VDD_IOCTL_UPDATE: u32 = 0x0022_a00c;
pub const VDD_IOCTL_VERSION: u32 = 0x0022_e010;

pub const MAX_VIRTUAL_DISPLAYS: usize = 4;

/// Structured failure reasons for virtual display creation/resize so callers can surface
/// accurate diagnostics and user notices instead of misreporting every failure as "driver not installed".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualDisplayError {
    DriverNotInstalled,
    ScreenLocked,
    DriverHandleStale { win32_error: Option<u32> },
    ActivationTimeout { driver: VirtualDisplayDriver },
    PipePermissionOrBusy { win32_error: Option<u32> },
    MaxDisplaysReached,
    ResizeFailed { win32_error: Option<u32> },
    BackendUnavailable { detail: String },
}

impl VirtualDisplayError {
    pub fn stage(&self) -> &'static str {
        match self {
            Self::DriverNotInstalled => "driver_not_installed",
            Self::ScreenLocked => "screen_locked",
            Self::DriverHandleStale { .. } => "driver_handle_stale",
            Self::ActivationTimeout { .. } => "activation_timeout",
            Self::PipePermissionOrBusy { .. } => "pipe_permission_or_busy",
            Self::MaxDisplaysReached => "max_displays_reached",
            Self::ResizeFailed { .. } => "resize_failed",
            Self::BackendUnavailable { .. } => "backend_unavailable",
        }
    }

    pub fn win32_error(&self) -> Option<u32> {
        match self {
            Self::DriverHandleStale { win32_error }
            | Self::PipePermissionOrBusy { win32_error }
            | Self::ResizeFailed { win32_error } => *win32_error,
            _ => None,
        }
    }
}

impl fmt::Display for VirtualDisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DriverNotInstalled => write!(f, "virtual display driver not installed"),
            Self::ScreenLocked => write!(f, "host screen is locked"),
            Self::DriverHandleStale { win32_error } => {
                write!(f, "virtual display driver handle stale (err={win32_error:?})")
            }
            Self::ActivationTimeout { driver } => {
                write!(f, "virtual display activation timed out (driver={driver:?})")
            }
            Self::PipePermissionOrBusy { win32_error } => {
                write!(f, "virtual display control pipe error (err={win32_error:?})")
            }
            Self::MaxDisplaysReached => write!(f, "maximum virtual displays reached"),
            Self::ResizeFailed { win32_error } => {
                write!(f, "virtual display resize failed (err={win32_error:?})")
            }
            Self::BackendUnavailable { detail } => {
                write!(f, "virtual display backend unavailable: {detail}")
            }
        }
    }
}

impl std::error::Error for VirtualDisplayError {}

/// Waits for MttVDD's named pipe (`\\.\pipe\MTTVirtualDisplayPipe`) to come back after
/// `RELOAD_DRIVER` before issuing `SETDISPLAYCOUNT 1`.
///
/// Gives the driver an initial settle window so we do not race against the closing pipe
/// instance, then polls until the pipe accepts connections or the 3s budget expires.
pub fn wait_for_mtt_pipe_after_reload_with<F, S>(mut probe_fn: F, mut sleep_fn: S) -> bool
where
    F: FnMut() -> bool,
    S: FnMut(Duration),
{
    const INITIAL_SETTLE_MS: u64 = 250;
    const POLL_STEP_MS: u64 = 100;
    const MAX_POLL_STEPS: usize = 30;

    sleep_fn(Duration::from_millis(INITIAL_SETTLE_MS));
    for _ in 0..MAX_POLL_STEPS {
        if probe_fn() {
            return true;
        }
        sleep_fn(Duration::from_millis(POLL_STEP_MS));
    }
    probe_fn()
}

/// Pure helper that selects companion/virtual displays from a capture display list.
/// Prefers non-primary virtual displays, but falls back to verified primary virtual displays
/// (e.g. headless hosts or closed-lid laptops where Windows promotes the virtual adapter to primary).
pub fn select_companion_displays(displays: &[DisplayInfo]) -> Vec<DisplayInfo> {
    let is_virtual_candidate = |d: &DisplayInfo| {
        d.is_virtual == Some(true)
            || matches_companion_name(&d.name)
            || matches_companion_name(&d.id)
    };
    let non_primary: Vec<DisplayInfo> = displays
        .iter()
        .filter(|d| !d.primary && is_virtual_candidate(d))
        .cloned()
        .collect();
    if !non_primary.is_empty() {
        return non_primary;
    }
    displays
        .iter()
        .filter(|d| d.primary && is_virtual_candidate(d))
        .cloned()
        .collect()
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VddReprobeAction {
    NoChange,
    PromoteToVdd,
    RefreshVddPath,
    DowngradeToFallback,
}

/// Pure state transition logic for `reprobe()`, covering both initial discovery
/// (`CompanionFallback -> Vdd`) and stale device-path recovery (`Vdd -> Vdd` / `CompanionFallback`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn evaluate_vdd_reprobe(
    current_is_vdd: bool,
    current_handle_healthy: bool,
    reprobed_path_present: bool,
    has_active_entries: bool,
) -> VddReprobeAction {
    if !current_is_vdd {
        if reprobed_path_present {
            VddReprobeAction::PromoteToVdd
        } else {
            VddReprobeAction::NoChange
        }
    } else if current_handle_healthy {
        VddReprobeAction::NoChange
    } else if reprobed_path_present {
        VddReprobeAction::RefreshVddPath
    } else if !has_active_entries {
        VddReprobeAction::DowngradeToFallback
    } else {
        VddReprobeAction::NoChange
    }
}

pub fn build_parsec_vdd_ioctl_buffers(data: Option<&[u8]>) -> ([u8; 32], [u8; 4]) {
    let mut in_buf = [0u8; 32];
    if let Some(bytes) = data {
        let len = bytes.len().min(32);
        in_buf[..len].copy_from_slice(&bytes[..len]);
    }
    (in_buf, [0u8; 4])
}

pub fn preset_dimensions(
    preset: VirtualDisplayPreset,
    clarity: Option<VirtualDisplayClarity>,
) -> (u32, u32, f64) {
    let sharpest = matches!(clarity, Some(VirtualDisplayClarity::Sharpest));
    match preset {
        VirtualDisplayPreset::Phone => {
            if sharpest {
                (1320, 2322, 2.0)
            } else {
                (1080, 1900, 2.0)
            }
        }
        VirtualDisplayPreset::Tablet => {
            if sharpest {
                (2360, 1640, 2.0)
            } else {
                (1920, 1440, 2.0)
            }
        }
        VirtualDisplayPreset::Desktop => {
            if sharpest {
                (2560, 1440, 1.5)
            } else {
                (1920, 1080, 1.0)
            }
        }
        VirtualDisplayPreset::Auto | VirtualDisplayPreset::Custom => (1280, 720, 1.0),
    }
}

pub fn resolve_preset_dimensions_with_clarity(
    preset: VirtualDisplayPreset,
    clarity: Option<VirtualDisplayClarity>,
    width: Option<u32>,
    height: Option<u32>,
    scale: Option<f64>,
) -> (u32, u32, f64) {
    let (def_w, def_h, def_scale) = preset_dimensions(preset, clarity);
    let w = width.unwrap_or(def_w).clamp(240, 7680);
    let h = height.unwrap_or(def_h).clamp(240, 7680);
    let s = scale
        .filter(|v| v.is_finite())
        .unwrap_or(def_scale)
        .clamp(0.5, 4.0);
    (w, h, s)
}

pub fn resolve_preset_dimensions(
    preset: VirtualDisplayPreset,
    width: Option<u32>,
    height: Option<u32>,
    scale: Option<f64>,
) -> (u32, u32, f64) {
    resolve_preset_dimensions_with_clarity(preset, None, width, height, scale)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateDisplayMode {
    pub phys_w: u32,
    pub phys_h: u32,
    pub hz: u32,
    pub orientation: u32,
}

#[derive(Debug, Clone, Copy)]
struct VirtualDisplayTarget {
    width: u32,
    height: u32,
    scale_factor: f64,
    #[cfg_attr(not(windows), allow(dead_code))]
    position_x: Option<i32>,
}

const WIN32_DPI_STEPS: [u32; 7] = [100, 125, 150, 175, 200, 225, 250];
const WIN32_CCD_DPI_TABLE: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

pub fn desired_virtual_physical_size(target_w: u32, target_h: u32, target_scale: f64) -> (u32, u32) {
    let w = target_w.max(240);
    let h = target_h.max(240);
    let scale = if target_scale.is_finite() && target_scale > 1.0 {
        target_scale.clamp(1.0, 4.0)
    } else {
        1.0
    };
    let (mut pw, mut ph) = if w.max(h) < 1000 && scale > 1.2 {
        (
            (f64::from(w) * scale).round() as u32,
            (f64::from(h) * scale).round() as u32,
        )
    } else {
        (w, h)
    };
    let long_edge = pw.max(ph);
    if long_edge > 3200 {
        let ratio = 3200.0 / f64::from(long_edge);
        pw = (f64::from(pw) * ratio).round() as u32;
        ph = (f64::from(ph) * ratio).round() as u32;
    }
    let portrait = ph > pw;
    let min_w = if portrait { 480 } else { 640 };
    let min_h = if portrait { 640 } else { 480 };
    pw = (pw & !1).max(min_w);
    ph = (ph & !1).max(min_h);
    (pw, ph)
}

pub const STANDARD_SNUG_MODES: &[(u32, u32, u32)] = &[
    (1080, 1900, 60),
    (1320, 2322, 60),
    (1080, 1850, 60),
    (1179, 2070, 60),
    (1080, 1920, 60),
    (1440, 2560, 60),
    (1900, 1080, 60),
    (2322, 1320, 60),
    (1920, 1440, 60),
    (2360, 1640, 60),
    (1920, 1200, 60),
    (1920, 1080, 60),
    (2560, 1440, 60),
];

pub fn build_snug_mode_table(desired_w: u32, desired_h: u32) -> Vec<(u32, u32, u32)> {
    let mut out = Vec::with_capacity(STANDARD_SNUG_MODES.len() + 2);
    let mut push_unique = |w: u32, h: u32, hz: u32| {
        if w >= 240 && h >= 240 && hz > 0 && !out.contains(&(w, h, hz)) {
            out.push((w, h, hz));
        }
    };
    push_unique(desired_w, desired_h, 60);
    push_unique(desired_h, desired_w, 60);
    for &(w, h, hz) in STANDARD_SNUG_MODES {
        push_unique(w, h, hz);
    }
    out
}

fn extract_xml_tag_u32(block: &str, tag: &str) -> Option<u32> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let lower = block.to_ascii_lowercase();
    let start = lower.find(&open)? + open.len();
    let rest = &block[start..];
    let rest_lower = &lower[start..];
    let end = rest_lower.find(&close)?;
    let raw = rest[..end].trim();
    raw.parse::<u32>()
        .ok()
        .or_else(|| raw.parse::<f64>().ok().map(|v| v.round() as u32))
}

fn extract_xml_attr_u32(tag_str: &str, attr: &str) -> Option<u32> {
    let lower = tag_str.to_ascii_lowercase();
    let attr_lower = attr.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(&attr_lower) {
        let pos = search_from + rel;
        let before_ok = pos == 0
            || tag_str.as_bytes()[pos - 1].is_ascii_whitespace();
        let after_idx = pos + attr_lower.len();
        search_from = after_idx;
        if !before_ok {
            continue;
        }
        let rest = tag_str[after_idx..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            continue;
        };
        let after_eq = after_eq.trim_start();
        let quote = after_eq.as_bytes().first().copied();
        let Some(q) = quote.filter(|&c| c == b'"' || c == b'\'') else {
            continue;
        };
        let inner = &after_eq[1..];
        let Some(end_q) = inner.find(q as char) else {
            continue;
        };
        let raw = inner[..end_q].trim();
        if let Some(val) = raw
            .parse::<u32>()
            .ok()
            .or_else(|| raw.parse::<f64>().ok().map(|v| v.round() as u32))
        {
            return Some(val);
        }
    }
    None
}

pub fn merge_mtt_vdd_settings_xml(xml: &str, modes: &[(u32, u32, u32)]) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let eol = if xml.contains("\r\n") { "\r\n" } else { "\n" };

    let mut unique_modes: Vec<(u32, u32, u32)> = Vec::new();
    for &(w, h, hz) in modes {
        if w > 0 && h > 0 && hz > 0 && !unique_modes.iter().any(|&(uw, uh, _)| uw == w && uh == h) {
            unique_modes.push((w, h, hz));
        }
    }
    if unique_modes.is_empty() {
        return None;
    }

    if let (Some(res_open_pos), Some(res_close_pos)) =
        (lower.find("<resolutions>"), lower.find("</resolutions>"))
    {
        if res_close_pos < res_open_pos {
            return None;
        }
        let section = &xml[res_open_pos..res_close_pos];
        let section_lower = &lower[res_open_pos..res_close_pos];
        let mut existing: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
        let mut scan = 0usize;
        let mut sample_res_indent: Option<&str> = None;
        let mut sample_child_indent: Option<&str> = None;

        while let Some(rel_start) = section_lower[scan..].find("<resolution") {
            let abs_start = scan + rel_start;
            let after_tag_name = abs_start + "<resolution".len();
            let next_byte = section_lower.as_bytes().get(after_tag_name).copied();
            let is_res_tag = next_byte
                .is_some_and(|b| b == b'>' || b == b'/' || b.is_ascii_whitespace());
            if !is_res_tag {
                scan = after_tag_name;
                continue;
            }
            let Some(rel_gt) = section_lower[after_tag_name..].find('>') else {
                break;
            };
            let open_tag_end = after_tag_name + rel_gt + 1;
            let open_tag = &section[abs_start..open_tag_end];
            let self_closing = section[abs_start..open_tag_end - 1].trim_end().ends_with('/');

            if sample_res_indent.is_none() {
                let line_start = section[..abs_start]
                    .rfind('\n')
                    .map(|p| p + 1)
                    .unwrap_or(0);
                let indent = &section[line_start..abs_start];
                if indent.chars().all(|c| c == ' ' || c == '\t') {
                    sample_res_indent = Some(indent);
                }
            }

            if self_closing {
                if let (Some(w), Some(h)) = (
                    extract_xml_attr_u32(open_tag, "width"),
                    extract_xml_attr_u32(open_tag, "height"),
                ) {
                    existing.insert((w, h));
                }
                scan = open_tag_end;
                continue;
            }

            let Some(rel_end) = section_lower[open_tag_end..].find("</resolution>") else {
                break;
            };
            let abs_end = open_tag_end + rel_end + "</resolution>".len();
            let block = &section[abs_start..abs_end];

            if sample_child_indent.is_none() {
                if let Some(w_pos) = block.to_ascii_lowercase().find("<width>") {
                    let line_start = block[..w_pos].rfind('\n').map(|p| p + 1).unwrap_or(0);
                    let indent = &block[line_start..w_pos];
                    if indent.chars().all(|c| c == ' ' || c == '\t') {
                        sample_child_indent = Some(indent);
                    }
                }
            }

            if let (Some(w), Some(h)) = (
                extract_xml_attr_u32(open_tag, "width").or_else(|| extract_xml_tag_u32(block, "width")),
                extract_xml_attr_u32(open_tag, "height").or_else(|| extract_xml_tag_u32(block, "height")),
            ) {
                existing.insert((w, h));
            }
            scan = abs_end;
        }

        let missing: Vec<(u32, u32, u32)> = unique_modes
            .into_iter()
            .filter(|&(w, h, _)| !existing.contains(&(w, h)))
            .collect();
        if missing.is_empty() {
            return None;
        }

        let line_before_close_start = xml[..res_close_pos]
            .rfind('\n')
            .map(|p| p + 1)
            .unwrap_or(res_close_pos);
        let close_indent = &xml[line_before_close_start..res_close_pos];
        let close_indent = if close_indent.chars().all(|c| c == ' ' || c == '\t') {
            close_indent
        } else {
            "    "
        };
        let default_res_indent = if close_indent.contains('\t') {
            format!("{close_indent}\t")
        } else {
            format!("{close_indent}    ")
        };
        let res_indent = sample_res_indent.unwrap_or(&default_res_indent);
        let default_child_indent = if res_indent.contains('\t') {
            format!("{res_indent}\t")
        } else {
            format!("{res_indent}    ")
        };
        let child_indent = sample_child_indent.unwrap_or(&default_child_indent);

        let mut inserted = String::new();
        let prefix = &xml[..line_before_close_start];
        if !prefix.ends_with('\n') && !prefix.is_empty() {
            inserted.push_str(eol);
        }
        for (w, h, hz) in missing {
            inserted.push_str(&format!(
                "{res_indent}<resolution>{eol}\
                 {child_indent}<width>{w}</width>{eol}\
                 {child_indent}<height>{h}</height>{eol}\
                 {child_indent}<refresh_rate>{hz}</refresh_rate>{eol}\
                 {res_indent}</resolution>{eol}"
            ));
        }

        let mut out = String::with_capacity(xml.len() + inserted.len());
        out.push_str(&xml[..line_before_close_start]);
        out.push_str(&inserted);
        out.push_str(&xml[line_before_close_start..]);
        return Some(out);
    }

    if let Some(root_close) = lower.find("</vdd_settings>") {
        let line_start = xml[..root_close]
            .rfind('\n')
            .map(|p| p + 1)
            .unwrap_or(root_close);
        let mut block = String::new();
        if !xml[..line_start].ends_with('\n') && line_start > 0 {
            block.push_str(eol);
        }
        block.push_str(&format!("    <resolutions>{eol}"));
        for (w, h, hz) in unique_modes {
            block.push_str(&format!(
                "        <resolution>{eol}\
                 \x20           <width>{w}</width>{eol}\
                 \x20           <height>{h}</height>{eol}\
                 \x20           <refresh_rate>{hz}</refresh_rate>{eol}\
                 \x20       </resolution>{eol}"
            ));
        }
        block.push_str(&format!("    </resolutions>{eol}"));

        let mut out = String::with_capacity(xml.len() + block.len());
        out.push_str(&xml[..line_start]);
        out.push_str(&block);
        out.push_str(&xml[line_start..]);
        return Some(out);
    }

    None
}

pub fn merge_idd_sample_option_txt(txt: &str, modes: &[(u32, u32, u32)]) -> Option<String> {
    let eol = if txt.contains("\r\n") { "\r\n" } else { "\n" };
    let mut existing: Vec<(u32, u32, u32)> = Vec::new();
    for line in txt.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
            continue;
        }
        let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if parts.len() >= 3 {
            if let (Ok(w), Ok(h), Ok(hz)) = (
                parts[0].parse::<u32>(),
                parts[1].parse::<u32>(),
                parts[2].parse::<u32>(),
            ) {
                existing.push((w, h, hz));
            }
        }
    }

    let mut missing: Vec<(u32, u32, u32)> = Vec::new();
    for &(w, h, hz) in modes {
        if w > 0
            && h > 0
            && hz > 0
            && !existing.contains(&(w, h, hz))
            && !missing.contains(&(w, h, hz))
        {
            missing.push((w, h, hz));
        }
    }
    if missing.is_empty() {
        return None;
    }

    let mut out = String::from(txt);
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str(eol);
    }
    for (w, h, hz) in missing {
        out.push_str(&format!("{w}, {h}, {hz}{eol}"));
    }
    Some(out)
}

pub fn encode_mtt_pipe_command(cmd: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity((cmd.len() + 1) * 2);
    for unit in cmd.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualViewportCrop {
    pub offset_x: u32,
    pub offset_y: u32,
    pub width: u32,
    pub height: u32,
}

pub fn compute_virtual_viewport_crop(
    mon_w: u32,
    mon_h: u32,
    desired_w: u32,
    desired_h: u32,
) -> Option<VirtualViewportCrop> {
    if mon_w < 2 || mon_h < 2 || desired_w == 0 || desired_h == 0 {
        return None;
    }
    let mon_aspect = f64::from(mon_w) / f64::from(mon_h);
    let desired_aspect = f64::from(desired_w) / f64::from(desired_h);
    let rel_err = (mon_aspect / desired_aspect - 1.0)
        .abs()
        .max((desired_aspect / mon_aspect - 1.0).abs());
    if rel_err <= 0.003 {
        return None;
    }

    let even_mon_w = mon_w & !1;
    let even_mon_h = mon_h & !1;
    let (crop_w, crop_h) = if mon_aspect > desired_aspect {
        let h = even_mon_h.max(2);
        let w = ((f64::from(h) * desired_aspect).round() as u32) & !1;
        (w.clamp(2, even_mon_w), h)
    } else {
        let w = even_mon_w.max(2);
        let h = ((f64::from(w) / desired_aspect).round() as u32) & !1;
        (w, h.clamp(2, even_mon_h))
    };

    if crop_w >= even_mon_w && crop_h >= even_mon_h {
        return None;
    }

    let offset_x = ((mon_w.saturating_sub(crop_w)) / 2) & !1;
    let offset_y = ((mon_h.saturating_sub(crop_h)) / 2) & !1;
    Some(VirtualViewportCrop {
        offset_x,
        offset_y,
        width: crop_w,
        height: crop_h,
    })
}

pub fn crop_rgba_frame(frame: &mut RawRgbaFrame, crop: VirtualViewportCrop) -> Result<(), String> {
    if crop.width == 0 || crop.height == 0 {
        return Err("virtual viewport crop has zero dimensions".to_string());
    }
    let right = crop
        .offset_x
        .checked_add(crop.width)
        .ok_or_else(|| "virtual viewport crop horizontal overflow".to_string())?;
    let bottom = crop
        .offset_y
        .checked_add(crop.height)
        .ok_or_else(|| "virtual viewport crop vertical overflow".to_string())?;
    if right > frame.width || bottom > frame.height {
        return Err(format!(
            "virtual viewport crop ({},{} {}x{}) exceeds frame {}x{}",
            crop.offset_x, crop.offset_y, crop.width, crop.height, frame.width, frame.height
        ));
    }
    let expected_len = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "frame RGBA buffer size overflow".to_string())?;
    if frame.rgba.len() < expected_len {
        return Err("frame RGBA buffer shorter than dimensions".to_string());
    }
    if crop.offset_x == 0
        && crop.offset_y == 0
        && crop.width == frame.width
        && crop.height == frame.height
    {
        return Ok(());
    }

    let src_stride = (frame.width as usize) * 4;
    let dst_stride = (crop.width as usize) * 4;
    let x_byte_off = (crop.offset_x as usize) * 4;
    for row in 0..(crop.height as usize) {
        let src_start = ((crop.offset_y as usize) + row) * src_stride + x_byte_off;
        let dst_start = row * dst_stride;
        if src_start != dst_start {
            frame
                .rgba
                .copy_within(src_start..src_start + dst_stride, dst_start);
        }
    }
    frame.rgba.truncate((crop.height as usize) * dst_stride);
    frame.width = crop.width;
    frame.height = crop.height;
    Ok(())
}

pub fn expand_landscape_modes_with_portrait(
    modes: &[CandidateDisplayMode],
) -> Vec<CandidateDisplayMode> {
    let mut out = Vec::with_capacity(modes.len().saturating_mul(2));
    for &m in modes {
        if m.phys_w > 0 && m.phys_h > 0 && !out.contains(&m) {
            out.push(m);
        }
    }
    for &m in modes {
        if m.orientation == 0 && m.phys_w > m.phys_h && m.phys_h > 0 {
            let has_native_portrait = modes
                .iter()
                .any(|o| o.orientation == 0 && o.phys_w == m.phys_h && o.phys_h == m.phys_w);
            if !has_native_portrait {
                let rotated = CandidateDisplayMode {
                    phys_w: m.phys_h,
                    phys_h: m.phys_w,
                    hz: m.hz,
                    orientation: 1, // DMDO_90
                };
                if !out.contains(&rotated) {
                    out.push(rotated);
                }
            }
        }
    }
    out
}

pub fn select_best_virtual_mode(
    modes: &[CandidateDisplayMode],
    target_w: u32,
    target_h: u32,
    target_scale: f64,
) -> Option<CandidateDisplayMode> {
    let expanded = expand_landscape_modes_with_portrait(modes);
    if expanded.is_empty() {
        return None;
    }
    let (want_w, want_h) = desired_virtual_physical_size(target_w, target_h, target_scale);
    let want_portrait = want_h > want_w;
    let want_square = want_w == want_h;
    let has_matching_orient = expanded
        .iter()
        .any(|m| (m.phys_h > m.phys_w) == want_portrait);

    let want_aspect = f64::from(want_w) / f64::from(want_h);
    let want_area = f64::from(want_w) * f64::from(want_h);

    expanded
        .into_iter()
        .filter(|m| want_square || !has_matching_orient || (m.phys_h > m.phys_w) == want_portrait)
        .min_by(|a, b| {
            let score = |m: &CandidateDisplayMode| -> f64 {
                let mw = f64::from(m.phys_w.max(1));
                let mh = f64::from(m.phys_h.max(1));
                let aspect_err = ((mw / mh) / want_aspect).ln().abs() * 10.0;
                let area_err = ((mw * mh) / want_area).ln().abs() * 2.5;
                let short_side = m.phys_w.min(m.phys_h);
                let long_side = m.phys_w.max(m.phys_h);
                let short_penalty = if short_side < 720 { 3.0 } else { 0.0 };
                let long_penalty = if long_side > 3200 { 2.0 } else { 0.0 };
                let undersize_penalty = if m.phys_w < want_w || m.phys_h < want_h {
                    0.4
                } else {
                    0.0
                };
                let hz_score = if m.hz == 60 {
                    -0.2
                } else if m.hz > 60 && m.hz <= 120 {
                    -0.1
                } else if m.hz >= 30 {
                    0.5
                } else {
                    1.0
                };
                let orient_tiebreak = if m.orientation == 0 { 0.0 } else { 0.05 };
                aspect_err
                    + area_err
                    + short_penalty
                    + long_penalty
                    + undersize_penalty
                    + hz_score
                    + orient_tiebreak
            };
            score(a).total_cmp(&score(b))
        })
}

fn nearest_win32_dpi_step(target_pct: f64) -> u32 {
    WIN32_DPI_STEPS
        .iter()
        .copied()
        .min_by(|a, b| {
            (f64::from(*a) - target_pct)
                .abs()
                .total_cmp(&(f64::from(*b) - target_pct).abs())
        })
        .unwrap_or(100)
}

pub fn recommend_win32_dpi_percent(phys_w: u32, phys_h: u32, requested_scale: f64) -> u32 {
    let scale = if requested_scale.is_finite() && requested_scale > 0.5 {
        requested_scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let is_portrait = phys_h > phys_w;
    let short_side = phys_w.min(phys_h);
    let long_side = phys_w.max(phys_h);

    if is_portrait && scale >= 1.4 {
        if short_side <= 800 {
            150
        } else if short_side <= 960 {
            175
        } else if short_side <= 1280 {
            if scale >= 1.9 {
                200
            } else {
                175
            }
        } else if scale >= 2.2 {
            225
        } else {
            200
        }
    } else if long_side >= 1920 && scale >= 1.5 {
        nearest_win32_dpi_step((scale * 100.0).clamp(150.0, 200.0))
    } else {
        nearest_win32_dpi_step((scale * 100.0).clamp(100.0, 250.0))
    }
}

pub fn compute_ccd_dpi_scale_rel(
    min_rel: i32,
    max_rel: i32,
    cur_rel: i32,
    cur_dpi_percent: Option<u32>,
    desired_dpi_percent: u32,
) -> i32 {
    let ccd_idx = |pct: u32| -> i32 {
        WIN32_CCD_DPI_TABLE
            .iter()
            .enumerate()
            .min_by_key(|(_, step)| (**step).abs_diff(pct))
            .map(|(idx, _)| idx as i32)
            .unwrap_or(0)
    };
    let desired_idx = ccd_idx(desired_dpi_percent);
    let recommended_idx = cur_dpi_percent
        .map(|cur_pct| ccd_idx(cur_pct) - cur_rel)
        .unwrap_or_else(|| (-min_rel).max(0));
    let lo = min_rel.min(max_rel);
    let hi = max_rel.max(min_rel);
    (desired_idx - recommended_idx).clamp(lo, hi)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum VdOwner {
    Manual,
    Session(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VdBackendMode {
    Simulated,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Vdd,
    CompanionFallback,
}

#[derive(Debug, Clone)]
struct ManagedVirtualDisplay {
    owner: VdOwner,
    info: DisplayInfo,
    vdd_slot: Option<u16>,
    crop: Option<VirtualViewportCrop>,
}

impl ManagedVirtualDisplay {
    fn info_with_crop(&self) -> DisplayInfo {
        let mut d = self.info.clone();
        if let Some(crop) = self.crop {
            d.width = crop.width;
            d.height = crop.height;
        }
        d
    }
}

struct VdState {
    entries: Vec<ManagedVirtualDisplay>,
    next_seq: u64,
}

fn matches_companion_name(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    ["snug", "parsec", "vdd", "idd", "mtt", "virtual", "dummy"]
        .iter()
        .any(|m| lower.contains(m))
}

fn pick_best_companion(
    companions: &[DisplayInfo],
    target_w: u32,
    target_h: u32,
) -> Option<DisplayInfo> {
    if companions.is_empty() {
        return None;
    }
    let tw = f64::from(target_w.max(1));
    let th = f64::from(target_h.max(1));
    let target_aspect = tw / th;
    let target_area = tw * th;
    let target_landscape = target_w >= target_h;

    companions
        .iter()
        .min_by(|a, b| {
            let score = |d: &DisplayInfo| -> f64 {
                let dw = f64::from(d.width.max(1));
                let dh = f64::from(d.height.max(1));
                let aspect_err = ((dw / dh) / target_aspect).ln().abs() * 10.0;
                let area_err = ((dw * dh) / target_area).ln().abs();
                let orient_penalty = if (d.width >= d.height) == target_landscape {
                    0.0
                } else {
                    6.0
                };
                aspect_err + area_err + orient_penalty
            };
            score(a).total_cmp(&score(b))
        })
        .cloned()
}

pub fn resolve_vdd_companion_marker_path(snug_state_path: Option<&Path>) -> PathBuf {
    if let Some(parent) = snug_state_path
        .and_then(|p| p.parent())
        .filter(|p| !p.as_os_str().is_empty())
    {
        return parent.join("mtt-vdd-companion-active.json");
    }
    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .filter(|v| !v.is_empty())
        {
            return PathBuf::from(local_app)
                .join("iwRemote")
                .join("mtt-vdd-companion-active.json");
        }
    }
    std::env::temp_dir().join("iwRemote-mtt-vdd-companion-active.json")
}

#[cfg_attr(not(windows), allow(dead_code))]
fn write_companion_marker(path: &Path) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, b"{\"active\":true}\n");
}

fn remove_companion_marker(path: &Path) {
    let _ = std::fs::remove_file(path);
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VdHostDiagnostics {
    pub parsec_vdd_ready: bool,
    pub mtt_vdd_ready: bool,
    pub mtt_vdd_installed: bool,
    pub companion_displays: Vec<DisplayInfo>,
}

struct VdBackendRuntime {
    mode: VdBackendMode,
    #[cfg(windows)]
    vdd_device_path: Option<Vec<u16>>,
    #[cfg(windows)]
    keepalive_started: bool,
}

#[cfg(windows)]
fn spawn_vdd_keepalive_thread(
    shared_handle: Arc<win32_vdd::SharedParsecVddHandle>,
    stop_flag: Arc<AtomicBool>,
    active_count: Arc<AtomicUsize>,
    pending_adds: Arc<AtomicUsize>,
    signal: Arc<(Mutex<()>, Condvar)>,
) {
    let _ = std::thread::Builder::new()
        .name("iwr-vdd-keepalive".to_string())
        .spawn(move || {
            win32_vdd::run_vdd_keepalive_loop(
                &shared_handle,
                &stop_flag,
                &active_count,
                &pending_adds,
                &signal,
            );
        });
}

pub struct VirtualDisplayManager {
    capture: Arc<dyn CaptureBackend>,
    backend: RwLock<VdBackendRuntime>,
    fake_capture: bool,
    state: Mutex<VdState>,
    stop_keepalive: Arc<AtomicBool>,
    active_vdd_count: Arc<AtomicUsize>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pending_vdd_adds: Arc<AtomicUsize>,
    keepalive_signal: Arc<(Mutex<()>, Condvar)>,
    #[cfg(windows)]
    shared_vdd_handle: Arc<win32_vdd::SharedParsecVddHandle>,
    taskbar_guard: WindowsTaskbarGuard,
    companion_marker_path: Option<PathBuf>,
}

impl VirtualDisplayManager {
    pub fn new(capture: Arc<dyn CaptureBackend>, fake_vdd: bool) -> Self {
        Self::new_with_capture_mode(capture, fake_vdd, false)
    }

    pub fn new_with_capture_mode(
        capture: Arc<dyn CaptureBackend>,
        fake_vdd: bool,
        fake_capture: bool,
    ) -> Self {
        Self::new_with_capture_mode_and_snug_path(capture, fake_vdd, fake_capture, None)
    }

    pub fn new_with_capture_mode_and_snug_path(
        capture: Arc<dyn CaptureBackend>,
        fake_vdd: bool,
        fake_capture: bool,
        snug_state_path: Option<&Path>,
    ) -> Self {
        let env_fake = std::env::var("IWR_FAKE_VDD")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);
        let env_fake_capture = std::env::var("IWR_FAKE_CAPTURE")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);
        let is_fake_capture = fake_capture || env_fake_capture;
        let stop_keepalive = Arc::new(AtomicBool::new(false));
        let active_vdd_count = Arc::new(AtomicUsize::new(0));
        let pending_vdd_adds = Arc::new(AtomicUsize::new(0));
        let keepalive_signal = Arc::new((Mutex::new(()), Condvar::new()));
        #[cfg(windows)]
        let shared_vdd_handle = Arc::new(win32_vdd::SharedParsecVddHandle::new(None));
        let taskbar_guard = WindowsTaskbarGuard::new(
            fake_vdd || env_fake || is_fake_capture,
            snug_state_path,
        );

        if fake_vdd || env_fake {
            return Self {
                capture,
                backend: RwLock::new(VdBackendRuntime {
                    mode: VdBackendMode::Simulated,
                    #[cfg(windows)]
                    vdd_device_path: None,
                    #[cfg(windows)]
                    keepalive_started: false,
                }),
                fake_capture: is_fake_capture,
                state: Mutex::new(VdState {
                    entries: Vec::new(),
                    next_seq: 1,
                }),
                stop_keepalive,
                active_vdd_count,
                pending_vdd_adds,
                keepalive_signal,
                #[cfg(windows)]
                shared_vdd_handle,
                taskbar_guard,
                companion_marker_path: None,
            };
        }

        let companion_marker_path = (!is_fake_capture)
            .then(|| resolve_vdd_companion_marker_path(snug_state_path));

        #[cfg(windows)]
        if !is_fake_capture {
            taskbar_guard.recover_on_startup();
            if let Some(ref marker) = companion_marker_path {
                if marker.exists() {
                    let _ = win32_vdd::send_mtt_pipe_command("SETDISPLAYCOUNT 0");
                    remove_companion_marker(marker);
                }
            }
            if let Some(dev_path) = win32_vdd::probe_parsec_vdd_device_path() {
                shared_vdd_handle.set_device_path(Some(dev_path.clone()));
                spawn_vdd_keepalive_thread(
                    shared_vdd_handle.clone(),
                    stop_keepalive.clone(),
                    active_vdd_count.clone(),
                    pending_vdd_adds.clone(),
                    keepalive_signal.clone(),
                );
                let mgr = Self {
                    capture,
                    backend: RwLock::new(VdBackendRuntime {
                        mode: VdBackendMode::Vdd,
                        vdd_device_path: Some(dev_path),
                        keepalive_started: true,
                    }),
                    fake_capture: is_fake_capture,
                    state: Mutex::new(VdState {
                        entries: Vec::new(),
                        next_seq: 1,
                    }),
                    stop_keepalive,
                    active_vdd_count,
                    pending_vdd_adds,
                    keepalive_signal,
                    shared_vdd_handle,
                    taskbar_guard,
                    companion_marker_path,
                };
                mgr.reconcile_idle();
                return mgr;
            }
        }

        Self {
            capture,
            backend: RwLock::new(VdBackendRuntime {
                mode: VdBackendMode::CompanionFallback,
                #[cfg(windows)]
                vdd_device_path: None,
                #[cfg(windows)]
                keepalive_started: false,
            }),
            fake_capture: is_fake_capture,
            state: Mutex::new(VdState {
                entries: Vec::new(),
                next_seq: 1,
            }),
            stop_keepalive,
            active_vdd_count,
            pending_vdd_adds,
            keepalive_signal,
            #[cfg(windows)]
            shared_vdd_handle,
            taskbar_guard,
            companion_marker_path,
        }
    }

    fn current_mode(&self) -> VdBackendMode {
        self.backend.read().unwrap_or_else(|e| e.into_inner()).mode
    }

    pub fn reprobe(&self) -> bool {
        let mode = self.current_mode();
        if mode == VdBackendMode::Simulated
            || self.fake_capture
            || self.stop_keepalive.load(Ordering::Acquire)
        {
            return false;
        }
        #[cfg(windows)]
        {
            let current_is_vdd = mode == VdBackendMode::Vdd;
            let current_healthy = current_is_vdd && self.shared_vdd_handle.check_version().is_ok();
            if current_is_vdd && current_healthy {
                return false;
            }
            let reprobed_path = win32_vdd::probe_parsec_vdd_device_path();
            let has_entries = !self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .is_empty();
            let action = evaluate_vdd_reprobe(
                current_is_vdd,
                current_healthy,
                reprobed_path.is_some(),
                has_entries,
            );
            match action {
                VddReprobeAction::NoChange => false,
                VddReprobeAction::PromoteToVdd => {
                    let Some(dev_path) = reprobed_path else {
                        return false;
                    };
                    {
                        let mut backend = self.backend.write().unwrap_or_else(|e| e.into_inner());
                        if backend.mode != VdBackendMode::CompanionFallback
                            || self.stop_keepalive.load(Ordering::Acquire)
                        {
                            return false;
                        }
                        self.shared_vdd_handle
                            .set_device_path(Some(dev_path.clone()));
                        backend.mode = VdBackendMode::Vdd;
                        backend.vdd_device_path = Some(dev_path);
                        if !backend.keepalive_started {
                            backend.keepalive_started = true;
                            spawn_vdd_keepalive_thread(
                                self.shared_vdd_handle.clone(),
                                self.stop_keepalive.clone(),
                                self.active_vdd_count.clone(),
                                self.pending_vdd_adds.clone(),
                                self.keepalive_signal.clone(),
                            );
                        }
                    }
                    self.reconcile_idle();
                    true
                }
                VddReprobeAction::RefreshVddPath => {
                    let Some(dev_path) = reprobed_path else {
                        return false;
                    };
                    self.shared_vdd_handle
                        .set_device_path(Some(dev_path.clone()));
                    let mut backend = self.backend.write().unwrap_or_else(|e| e.into_inner());
                    backend.vdd_device_path = Some(dev_path);
                    true
                }
                VddReprobeAction::DowngradeToFallback => {
                    self.shared_vdd_handle.set_device_path(None);
                    let mut backend = self.backend.write().unwrap_or_else(|e| e.into_inner());
                    backend.mode = VdBackendMode::CompanionFallback;
                    backend.vdd_device_path = None;
                    true
                }
            }
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn probe_setup_diagnostics(&self) -> VdHostDiagnostics {
        let _ = self.reprobe();
        let parsec_vdd_ready = self.current_mode() == VdBackendMode::Vdd;
        #[cfg(windows)]
        let (mtt_vdd_ready, mtt_vdd_installed) = if self.fake_capture {
            (false, false)
        } else {
            let pipe_ready = win32_vdd::has_mtt_vdd_pipe();
            let installed = pipe_ready || !win32_vdd::locate_mtt_vdd_settings_paths().is_empty();
            (pipe_ready, installed)
        };
        #[cfg(not(windows))]
        let (mtt_vdd_ready, mtt_vdd_installed) = (false, false);

        VdHostDiagnostics {
            parsec_vdd_ready,
            mtt_vdd_ready,
            mtt_vdd_installed,
            companion_displays: self.find_companion_displays(),
        }
    }

    fn sync_active_vdd_count(&self, entries: &[ManagedVirtualDisplay]) {
        let count = entries.iter().filter(|e| e.vdd_slot.is_some()).count();
        self.active_vdd_count.store(count, Ordering::Release);
        let _guard = self
            .keepalive_signal
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.keepalive_signal.1.notify_all();
    }

    fn find_companion_displays(&self) -> Vec<DisplayInfo> {
        select_companion_displays(&self.capture.list_displays())
    }

    fn collect_virtual_device_names(&self) -> Vec<String> {
        let mut names: Vec<String> = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.entries.iter().map(|e| e.info.id.clone()).collect()
        };
        let mut push_unique = |cand: String| {
            if !cand.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(&cand)) {
                names.push(cand);
            }
        };
        for d in self.capture.list_displays() {
            if d.is_virtual == Some(true)
                || matches_companion_name(&d.name)
                || matches_companion_name(&d.id)
            {
                push_unique(d.id);
            }
        }
        #[cfg(windows)]
        if self.current_mode() != VdBackendMode::Simulated && !self.fake_capture {
            for name in win32_vdd::list_all_verified_virtual_device_names() {
                push_unique(name);
            }
        }
        names
    }

    fn sync_taskbars(&self) {
        if self.taskbar_guard.is_engaged() {
            self.reconcile_taskbars(true);
        }
    }

    pub fn reconcile_taskbars(&self, should_engage: bool) {
        if !should_engage {
            self.taskbar_guard.reconcile(false, &[]);
            return;
        }
        let names = self.collect_virtual_device_names();
        self.taskbar_guard.reconcile(true, &names);
    }

    pub fn is_taskbar_guard_engaged(&self) -> bool {
        self.taskbar_guard.is_engaged()
    }

    pub fn restore_virtual_taskbars(&self) {
        self.taskbar_guard.reconcile(false, &[]);
    }

    pub fn crop_for_display(&self, display_id: &str) -> Option<VirtualViewportCrop> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .iter()
            .find(|e| e.info.id == display_id)
            .and_then(|e| e.crop)
    }

    #[cfg(test)]
    pub(crate) fn set_crop_for_test(&self, display_id: &str, crop: Option<VirtualViewportCrop>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.iter_mut().find(|e| e.info.id == display_id) {
            entry.crop = crop;
        }
    }

    pub fn apply_crop_overlay(&self, displays: &mut [DisplayInfo]) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.entries.is_empty() {
            return;
        }
        for d in displays.iter_mut() {
            if let Some(crop) = guard
                .entries
                .iter()
                .find(|e| e.info.id == d.id)
                .and_then(|e| e.crop)
            {
                d.width = crop.width;
                d.height = crop.height;
            }
        }
    }

    pub fn status_snapshot(&self) -> (bool, VirtualDisplayDriver, usize, Vec<DisplayInfo>) {
        match self.current_mode() {
            VdBackendMode::Simulated => {
                let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let displays = guard.entries.iter().map(|e| e.info_with_crop()).collect();
                (
                    true,
                    VirtualDisplayDriver::Simulated,
                    MAX_VIRTUAL_DISPLAYS,
                    displays,
                )
            }
            VdBackendMode::Vdd => {
                let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let displays = guard.entries.iter().map(|e| e.info_with_crop()).collect();
                (
                    true,
                    VirtualDisplayDriver::Vdd,
                    MAX_VIRTUAL_DISPLAYS,
                    displays,
                )
            }
            VdBackendMode::CompanionFallback => {
                #[cfg_attr(not(windows), allow(unused_mut))]
                let mut companions = self.find_companion_displays();
                if companions.is_empty() {
                    #[cfg(windows)]
                    if !self.fake_capture && win32_vdd::has_mtt_vdd_pipe() {
                        return (true, VirtualDisplayDriver::MttVdd, 1, Vec::new());
                    }
                    (false, VirtualDisplayDriver::None, 0, Vec::new())
                } else {
                    self.apply_crop_overlay(&mut companions);
                    let count = companions.len();
                    #[cfg(windows)]
                    if !self.fake_capture && win32_vdd::has_mtt_vdd_pipe() {
                        return (true, VirtualDisplayDriver::MttVdd, count, companions);
                    }
                    (true, VirtualDisplayDriver::Companion, count, companions)
                }
            }
        }
    }

    pub fn driver(&self) -> VirtualDisplayDriver {
        self.status_snapshot().1
    }

    pub fn is_supported(&self) -> bool {
        self.status_snapshot().0
    }

    pub fn max_displays(&self) -> usize {
        self.status_snapshot().2
    }

    pub fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
        self.status_snapshot().3
    }

    fn next_right_edge_x(&self, entries: &[ManagedVirtualDisplay]) -> i32 {
        let mut max_right = 0i32;
        for d in self.capture.list_displays() {
            let right = d.x.saturating_add(i32::try_from(d.width).unwrap_or(1920));
            if right > max_right {
                max_right = right;
            }
        }
        for e in entries {
            let right = e
                .info
                .x
                .saturating_add(i32::try_from(e.info.width).unwrap_or(1920));
            if right > max_right {
                max_right = right;
            }
        }
        max_right
    }

    pub fn ensure_for_session(
        &self,
        session_id: &str,
        preset: Option<VirtualDisplayPreset>,
        width: Option<u32>,
        height: Option<u32>,
        scale_factor: Option<f64>,
    ) -> Option<DisplayInfo> {
        self.ensure_for_session_with_clarity(session_id, preset, None, width, height, scale_factor)
    }

    pub fn ensure_for_session_with_clarity(
        &self,
        session_id: &str,
        preset: Option<VirtualDisplayPreset>,
        clarity: Option<VirtualDisplayClarity>,
        width: Option<u32>,
        height: Option<u32>,
        scale_factor: Option<f64>,
    ) -> Option<DisplayInfo> {
        self.ensure_for_session_with_clarity_result(
            session_id,
            preset,
            clarity,
            width,
            height,
            scale_factor,
        )
        .ok()
    }

    pub fn ensure_for_session_with_clarity_result(
        &self,
        session_id: &str,
        preset: Option<VirtualDisplayPreset>,
        clarity: Option<VirtualDisplayClarity>,
        width: Option<u32>,
        height: Option<u32>,
        scale_factor: Option<f64>,
    ) -> Result<DisplayInfo, VirtualDisplayError> {
        // Re-verify or discover the VDD device path before attempting allocation so a driver
        // installed or re-initialized after host startup is picked up immediately.
        let _ = self.reprobe();

        let chosen_preset = preset.unwrap_or(VirtualDisplayPreset::Auto);
        let (w, h, scale) =
            resolve_preset_dimensions_with_clarity(chosen_preset, clarity, width, height, scale_factor);
        let (desired_w, desired_h) = desired_virtual_physical_size(w, h, scale);

        if self.current_mode() == VdBackendMode::CompanionFallback {
            #[cfg_attr(not(windows), allow(unused_mut))]
            let mut companions = self.find_companion_displays();
            #[cfg(windows)]
            let mut tried_mtt = false;
            #[cfg(windows)]
            if companions.is_empty() && !self.fake_capture && win32_vdd::has_mtt_vdd_pipe() {
                tried_mtt = true;
                win32_vdd::ensure_mtt_display_attached(desired_w, desired_h)?;
                if let Some(ref marker) = self.companion_marker_path {
                    write_companion_marker(marker);
                }
                for attempt in 0..25 {
                    std::thread::sleep(Duration::from_millis(100));
                    if attempt == 6 || attempt == 15 {
                        win32_vdd::ensure_extend_topology();
                    }
                    let _ = self.capture.refresh_displays();
                    companions = self.find_companion_displays();
                    if !companions.is_empty() {
                        break;
                    }
                }
            }
            let picked = match pick_best_companion(&companions, w, h) {
                Some(p) => p,
                None => {
                    #[cfg(windows)]
                    if tried_mtt {
                        return Err(VirtualDisplayError::ActivationTimeout {
                            driver: VirtualDisplayDriver::MttVdd,
                        });
                    }
                    return Err(VirtualDisplayError::DriverNotInstalled);
                }
            };
            #[cfg(windows)]
            let (best, crop) = if !self.fake_capture {
                let mut b = picked;
                let target = VirtualDisplayTarget {
                    width: w,
                    height: h,
                    scale_factor: scale,
                    position_x: None,
                };
                if let Some((aw, ah, asc)) =
                    win32_vdd::resize_verified_virtual_display(&b.id, target)
                {
                    b.width = aw;
                    b.height = ah;
                    b.scale_factor = asc;
                }
                let crop = compute_virtual_viewport_crop(b.width, b.height, desired_w, desired_h);
                (b, crop)
            } else {
                (picked, None)
            };
            #[cfg(not(windows))]
            let (best, crop) = (picked, None);
            let advertised = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let entry = if let Some(existing) = guard
                    .entries
                    .iter_mut()
                    .find(|e| e.owner == VdOwner::Session(session_id.to_string()))
                {
                    existing.info = best;
                    existing.crop = crop;
                    existing.info_with_crop()
                } else {
                    let managed = ManagedVirtualDisplay {
                        owner: VdOwner::Session(session_id.to_string()),
                        info: best,
                        vdd_slot: None,
                        crop,
                    };
                    let out = managed.info_with_crop();
                    guard.entries.push(managed);
                    out
                };
                entry
            };
            self.sync_taskbars();
            return Ok(advertised);
        }

        let existing_resize = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .iter()
                .find(|e| e.owner == VdOwner::Session(session_id.to_string()))
                .map(|existing| {
                    let mut candidate = existing.info.clone();
                    candidate.width = w;
                    candidate.height = h;
                    candidate.scale_factor = scale;
                    candidate.preset = Some(chosen_preset);
                    (candidate, existing.vdd_slot)
                })
        };
        if let Some((mut candidate, slot)) = existing_resize {
            self.apply_resize_to_backend_result(&mut candidate, slot)?;
            let crop = if self.current_mode() == VdBackendMode::Simulated {
                None
            } else {
                compute_virtual_viewport_crop(
                    candidate.width,
                    candidate.height,
                    desired_w,
                    desired_h,
                )
            };
            let advertised = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = guard
                    .entries
                    .iter_mut()
                    .find(|e| e.owner == VdOwner::Session(session_id.to_string()))
                {
                    existing.info = candidate;
                    existing.crop = crop;
                    Some(existing.info_with_crop())
                } else {
                    None
                }
            };
            self.sync_taskbars();
            return advertised.ok_or_else(|| VirtualDisplayError::BackendUnavailable {
                detail: "session virtual display removed during resize".to_string(),
            });
        }

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.entries.len() >= MAX_VIRTUAL_DISPLAYS {
            return Err(VirtualDisplayError::MaxDisplaysReached);
        }

        let seq = guard.next_seq;
        guard.next_seq += 1;
        let x = self.next_right_edge_x(&guard.entries);

        let target = VirtualDisplayTarget {
            width: w,
            height: h,
            scale_factor: scale,
            position_x: Some(x),
        };
        let (id, vdd_slot, actual_w, actual_h, actual_scale) =
            self.allocate_display_surface(seq, target)?;
        let info = DisplayInfo {
            id,
            name: format!("Virtual Display {seq}"),
            x,
            y: 0,
            width: actual_w,
            height: actual_h,
            scale_factor: actual_scale,
            primary: false,
            is_virtual: Some(true),
            preset: Some(chosen_preset),
        };
        let mode = self.current_mode();
        let crop = if mode == VdBackendMode::Simulated {
            None
        } else {
            compute_virtual_viewport_crop(actual_w, actual_h, desired_w, desired_h)
        };
        let managed = ManagedVirtualDisplay {
            owner: VdOwner::Session(session_id.to_string()),
            info: info.clone(),
            vdd_slot,
            crop,
        };
        let advertised = managed.info_with_crop();
        guard.entries.push(managed);
        self.sync_active_vdd_count(&guard.entries);
        drop(guard);
        if mode == VdBackendMode::Simulated {
            self.capture.upsert_virtual_display(info);
        }
        self.sync_taskbars();
        Ok(advertised)
    }

    pub fn resize_for_session(
        &self,
        session_id: &str,
        preset: Option<VirtualDisplayPreset>,
        width: Option<u32>,
        height: Option<u32>,
        scale_factor: Option<f64>,
    ) -> Option<DisplayInfo> {
        self.resize_for_session_with_clarity(session_id, preset, None, width, height, scale_factor)
    }

    pub fn resize_for_session_with_clarity(
        &self,
        session_id: &str,
        preset: Option<VirtualDisplayPreset>,
        clarity: Option<VirtualDisplayClarity>,
        width: Option<u32>,
        height: Option<u32>,
        scale_factor: Option<f64>,
    ) -> Option<DisplayInfo> {
        self.resize_for_session_with_clarity_result(
            session_id,
            preset,
            clarity,
            width,
            height,
            scale_factor,
        )
        .ok()
    }

    pub fn resize_for_session_with_clarity_result(
        &self,
        session_id: &str,
        preset: Option<VirtualDisplayPreset>,
        clarity: Option<VirtualDisplayClarity>,
        width: Option<u32>,
        height: Option<u32>,
        scale_factor: Option<f64>,
    ) -> Result<DisplayInfo, VirtualDisplayError> {
        if self.current_mode() == VdBackendMode::CompanionFallback {
            return self.ensure_for_session_with_clarity_result(
                session_id,
                preset,
                clarity,
                width,
                height,
                scale_factor,
            );
        }

        let existing_resize = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .entries
                .iter()
                .find(|e| e.owner == VdOwner::Session(session_id.to_string()))
                .map(|existing| {
                    let effective_preset = preset
                        .or(existing.info.preset)
                        .unwrap_or(VirtualDisplayPreset::Auto);
                    let (w, h, s) = if width.is_none()
                        && height.is_none()
                        && (preset.is_some() || clarity.is_some())
                        && matches!(
                            effective_preset,
                            VirtualDisplayPreset::Phone
                                | VirtualDisplayPreset::Tablet
                                | VirtualDisplayPreset::Desktop
                        ) {
                        let (pw, ph, ps) = preset_dimensions(effective_preset, clarity);
                        let resolved_s = scale_factor
                            .filter(|v| v.is_finite())
                            .unwrap_or(ps)
                            .clamp(0.5, 4.0);
                        (pw, ph, resolved_s)
                    } else {
                        let w = width.unwrap_or(existing.info.width).clamp(240, 7680);
                        let h = height.unwrap_or(existing.info.height).clamp(240, 7680);
                        let s = scale_factor
                            .filter(|v| v.is_finite())
                            .unwrap_or(existing.info.scale_factor)
                            .clamp(0.5, 4.0);
                        (w, h, s)
                    };
                    let mut candidate = existing.info.clone();
                    candidate.width = w;
                    candidate.height = h;
                    candidate.scale_factor = s;
                    candidate.preset = Some(effective_preset);
                    (candidate, existing.vdd_slot, w, h, s)
                })
        };
        if let Some((mut candidate, slot, req_w, req_h, req_s)) = existing_resize {
            let (desired_w, desired_h) = desired_virtual_physical_size(req_w, req_h, req_s);
            self.apply_resize_to_backend_result(&mut candidate, slot)?;
            let crop = if self.current_mode() == VdBackendMode::Simulated {
                None
            } else {
                compute_virtual_viewport_crop(
                    candidate.width,
                    candidate.height,
                    desired_w,
                    desired_h,
                )
            };
            let advertised = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = guard
                    .entries
                    .iter_mut()
                    .find(|e| e.owner == VdOwner::Session(session_id.to_string()))
                {
                    existing.info = candidate;
                    existing.crop = crop;
                    Some(existing.info_with_crop())
                } else {
                    None
                }
            };
            self.sync_taskbars();
            return advertised.ok_or_else(|| VirtualDisplayError::BackendUnavailable {
                detail: "session virtual display removed during resize".to_string(),
            });
        }
        self.ensure_for_session_with_clarity_result(
            session_id,
            preset,
            clarity,
            width,
            height,
            scale_factor,
        )
    }

    pub fn has_session(&self, session_id: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .iter()
            .any(|e| matches!(&e.owner, VdOwner::Session(s) if s == session_id))
    }

    pub fn session_display_id(&self, session_id: &str) -> Option<String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entries
            .iter()
            .find(|e| matches!(&e.owner, VdOwner::Session(s) if s == session_id))
            .map(|e| e.info.id.clone())
    }

    pub fn transfer_session(&self, old_sid: &str, new_sid: &str) -> bool {
        if old_sid == new_sid {
            return self.has_session(new_sid);
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut transferred = false;
        for entry in &mut guard.entries {
            if entry.owner == VdOwner::Session(old_sid.to_string()) {
                entry.owner = VdOwner::Session(new_sid.to_string());
                transferred = true;
            }
        }
        transferred
    }

    pub fn remove_for_session(&self, session_id: &str) -> bool {
        let removed: Vec<ManagedVirtualDisplay> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            let mut i = 0;
            while i < guard.entries.len() {
                if guard.entries[i].owner == VdOwner::Session(session_id.to_string()) {
                    out.push(guard.entries.remove(i));
                } else {
                    i += 1;
                }
            }
            if !out.is_empty() {
                self.sync_active_vdd_count(&guard.entries);
            }
            out
        };
        let had_any = !removed.is_empty();
        for entry in removed {
            self.teardown_entry(&entry);
        }
        if had_any {
            self.sync_taskbars();
            let remaining_empty = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .is_empty();
            if remaining_empty {
                if let Some(ref marker) = self.companion_marker_path {
                    remove_companion_marker(marker);
                }
            }
        }
        had_any
    }

    pub fn create_manual(
        &self,
        preset: VirtualDisplayPreset,
        width: Option<u32>,
        height: Option<u32>,
        scale: Option<f64>,
    ) -> Option<DisplayInfo> {
        self.create_manual_with_clarity(preset, None, width, height, scale)
    }

    pub fn create_manual_with_clarity(
        &self,
        preset: VirtualDisplayPreset,
        clarity: Option<VirtualDisplayClarity>,
        width: Option<u32>,
        height: Option<u32>,
        scale: Option<f64>,
    ) -> Option<DisplayInfo> {
        if self.current_mode() == VdBackendMode::CompanionFallback {
            let _ = self.reprobe();
        }
        if self.current_mode() == VdBackendMode::CompanionFallback {
            #[cfg(windows)]
            if !self.fake_capture && win32_vdd::has_mtt_vdd_pipe() {
                let (w, h, s) =
                    resolve_preset_dimensions_with_clarity(preset, clarity, width, height, scale);
                let (desired_w, desired_h) = desired_virtual_physical_size(w, h, s);
                if win32_vdd::ensure_mtt_display_attached(desired_w, desired_h).is_ok() {
                    if let Some(ref marker) = self.companion_marker_path {
                        write_companion_marker(marker);
                    }
                    let _ = self.capture.refresh_displays();
                    let mut companions = self.find_companion_displays();
                    if companions.is_empty() {
                        for attempt in 0..25 {
                            std::thread::sleep(Duration::from_millis(100));
                            if attempt == 6 || attempt == 15 {
                                win32_vdd::ensure_extend_topology();
                            }
                            let _ = self.capture.refresh_displays();
                            companions = self.find_companion_displays();
                            if !companions.is_empty() {
                                break;
                            }
                        }
                    }
                    if let Some(mut companion) = companions.into_iter().next() {
                        let target = VirtualDisplayTarget {
                            width: w,
                            height: h,
                            scale_factor: s,
                            position_x: None,
                        };
                        if let Some((aw, ah, asc)) =
                            win32_vdd::resize_verified_virtual_display(&companion.id, target)
                        {
                            companion.width = aw;
                            companion.height = ah;
                            companion.scale_factor = asc;
                        }
                        companion.preset = Some(preset);
                        self.sync_taskbars();
                        return Some(companion);
                    }
                }
            }
            return None;
        }
        let (w, h, s) = resolve_preset_dimensions_with_clarity(preset, clarity, width, height, scale);
        let (desired_w, desired_h) = desired_virtual_physical_size(w, h, s);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.entries.len() >= MAX_VIRTUAL_DISPLAYS {
            return None;
        }
        let seq = guard.next_seq;
        guard.next_seq += 1;
        let x = self.next_right_edge_x(&guard.entries);
        let target = VirtualDisplayTarget {
            width: w,
            height: h,
            scale_factor: s,
            position_x: Some(x),
        };
        let (id, vdd_slot, actual_w, actual_h, actual_scale) =
            self.allocate_display_surface(seq, target).ok()?;
        let info = DisplayInfo {
            id,
            name: format!("Virtual Display {seq}"),
            x,
            y: 0,
            width: actual_w,
            height: actual_h,
            scale_factor: actual_scale,
            primary: false,
            is_virtual: Some(true),
            preset: Some(preset),
        };
        let mode = self.current_mode();
        let crop = if mode == VdBackendMode::Simulated {
            None
        } else {
            compute_virtual_viewport_crop(actual_w, actual_h, desired_w, desired_h)
        };
        let managed = ManagedVirtualDisplay {
            owner: VdOwner::Manual,
            info: info.clone(),
            vdd_slot,
            crop,
        };
        let advertised = managed.info_with_crop();
        guard.entries.push(managed);
        self.sync_active_vdd_count(&guard.entries);
        drop(guard);
        if mode == VdBackendMode::Simulated {
            self.capture.upsert_virtual_display(info);
        }
        self.sync_taskbars();
        Some(advertised)
    }

    pub fn remove_manual(&self, id: &str) -> bool {
        if self.current_mode() == VdBackendMode::CompanionFallback {
            return false;
        }
        let removed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pos = guard
                .entries
                .iter()
                .position(|e| e.owner == VdOwner::Manual && e.info.id == id);
            let entry = pos.map(|idx| guard.entries.remove(idx));
            if entry.is_some() {
                self.sync_active_vdd_count(&guard.entries);
            }
            entry
        };
        if let Some(entry) = removed {
            self.teardown_entry(&entry);
            self.sync_taskbars();
            true
        } else {
            false
        }
    }

    pub fn reconcile_idle(&self) -> bool {
        if self.current_mode() != VdBackendMode::Vdd {
            return false;
        }
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.entries.is_empty() {
                return false;
            }
            self.sync_active_vdd_count(&guard.entries);
        }
        #[cfg(windows)]
        {
            if !win32_vdd::list_active_virtual_device_names().is_empty() {
                let mut removed_any = false;
                for slot in 0..(MAX_VIRTUAL_DISPLAYS as u16) {
                    if self
                        .shared_vdd_handle
                        .ioctl(VDD_IOCTL_REMOVE, Some(&slot.to_be_bytes()))
                        .is_ok()
                    {
                        removed_any = true;
                    }
                }
                self.shared_vdd_handle.close();
                return removed_any;
            }
            false
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn shutdown_all(&self) {
        self.stop_keepalive.store(true, Ordering::Release);
        let all: Vec<ManagedVirtualDisplay> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let drained = core::mem::take(&mut guard.entries);
            self.sync_active_vdd_count(&guard.entries);
            drained
        };
        for entry in all {
            self.teardown_entry(&entry);
        }
        #[cfg(windows)]
        {
            self.shared_vdd_handle.close();
        }
        if let Some(ref marker) = self.companion_marker_path {
            remove_companion_marker(marker);
        }
        self.taskbar_guard.reconcile(false, &[]);
    }

    fn allocate_display_surface(
        &self,
        seq: u64,
        target: VirtualDisplayTarget,
    ) -> Result<(String, Option<u16>, u32, u32, f64), VirtualDisplayError> {
        match self.current_mode() {
            VdBackendMode::Simulated => Ok((
                format!("vdd-{seq}"),
                None,
                target.width,
                target.height,
                target.scale_factor,
            )),
            VdBackendMode::Vdd => {
                #[cfg(windows)]
                {
                    let (dev_name, slot, aw, ah, asc) = win32_vdd::add_vdd_display(
                        &self.shared_vdd_handle,
                        &self.pending_vdd_adds,
                        &self.keepalive_signal,
                        target,
                    )?;
                    Ok((dev_name, Some(slot), aw, ah, asc))
                }
                #[cfg(not(windows))]
                {
                    let _ = (seq, target);
                    Err(VirtualDisplayError::BackendUnavailable {
                        detail: "Parsec VDD is only available on Windows".to_string(),
                    })
                }
            }
            VdBackendMode::CompanionFallback => Err(VirtualDisplayError::DriverNotInstalled),
        }
    }

    fn apply_resize_to_backend_result(
        &self,
        info: &mut DisplayInfo,
        vdd_slot: Option<u16>,
    ) -> Result<(), VirtualDisplayError> {
        match self.current_mode() {
            VdBackendMode::Simulated => {
                self.capture.upsert_virtual_display(info.clone());
                Ok(())
            }
            VdBackendMode::Vdd => {
                #[cfg(windows)]
                {
                    if vdd_slot.is_some() {
                        let target = VirtualDisplayTarget {
                            width: info.width,
                            height: info.height,
                            scale_factor: info.scale_factor,
                            position_x: None,
                        };
                        if let Some((aw, ah, asc)) =
                            win32_vdd::resize_verified_virtual_display(&info.id, target)
                        {
                            info.width = aw;
                            info.height = ah;
                            info.scale_factor = asc;
                            Ok(())
                        } else {
                            Err(VirtualDisplayError::ResizeFailed { win32_error: None })
                        }
                    } else {
                        Err(VirtualDisplayError::DriverHandleStale { win32_error: None })
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = (info, vdd_slot);
                    Err(VirtualDisplayError::BackendUnavailable {
                        detail: "Parsec VDD resize is only available on Windows".to_string(),
                    })
                }
            }
            VdBackendMode::CompanionFallback => {
                #[cfg(windows)]
                {
                    let target = VirtualDisplayTarget {
                        width: info.width,
                        height: info.height,
                        scale_factor: info.scale_factor,
                        position_x: None,
                    };
                    if let Some((aw, ah, asc)) =
                        win32_vdd::resize_verified_virtual_display(&info.id, target)
                    {
                        info.width = aw;
                        info.height = ah;
                        info.scale_factor = asc;
                        Ok(())
                    } else {
                        Err(VirtualDisplayError::ResizeFailed { win32_error: None })
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = info;
                    Err(VirtualDisplayError::ResizeFailed { win32_error: None })
                }
            }
        }
    }

    fn teardown_entry(&self, entry: &ManagedVirtualDisplay) {
        match self.current_mode() {
            VdBackendMode::Simulated => {
                let _ = self.capture.remove_virtual_display(&entry.info.id);
            }
            VdBackendMode::Vdd => {
                #[cfg(windows)]
                if let Some(slot) = entry.vdd_slot {
                    let _ = self
                        .shared_vdd_handle
                        .ioctl(VDD_IOCTL_REMOVE, Some(&slot.to_be_bytes()));
                }
                #[cfg(not(windows))]
                let _ = entry;
            }
            VdBackendMode::CompanionFallback => {}
        }
    }
}

impl Drop for VirtualDisplayManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

#[cfg(windows)]
pub(crate) fn active_virtual_device_names() -> Vec<String> {
    win32_vdd::list_active_virtual_device_names()
}

#[cfg(windows)]
mod win32_vdd {
    use std::collections::HashSet;
    use std::mem::{size_of, zeroed};
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
        SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
        SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    };
    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes,
        QueryDisplayConfig, SetDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        QDC_ONLY_ACTIVE_PATHS, SDC_APPLY, SDC_TOPOLOGY_EXTEND,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, BOOL, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SUCCESS,
        GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, LPARAM, POINT, RECT,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsExW,
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, CDS_NORESET, CDS_UPDATEREGISTRY,
        DEVMODEW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ACTIVE, DISP_CHANGE_SUCCESSFUL, DMDO_180,
        DMDO_270, DMDO_90, DMDO_DEFAULT, DM_DISPLAYFREQUENCY, DM_DISPLAYORIENTATION, DM_PELSHEIGHT,
        DM_PELSWIDTH, DM_POSITION, EDS_ROTATEDMODE, ENUM_CURRENT_SETTINGS, HDC, HMONITOR,
        MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::Shell::{
        SHAppBarMessage, ABM_GETSTATE, ABM_SETSTATE, APPBARDATA,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowW, GetClassNameW, GetWindowRect, IsWindow, IsWindowVisible,
        ShowWindow, MONITORINFOF_PRIMARY, SW_HIDE, SW_SHOWNA,
    };

    use super::{
        build_parsec_vdd_ioctl_buffers, build_snug_mode_table, compute_ccd_dpi_scale_rel,
        desired_virtual_physical_size, encode_mtt_pipe_command, merge_idd_sample_option_txt,
        merge_mtt_vdd_settings_xml, recommend_win32_dpi_percent, select_best_virtual_mode,
        wait_for_mtt_pipe_after_reload_with, CandidateDisplayMode, VirtualDisplayDriver,
        VirtualDisplayError, VirtualDisplayTarget, VDD_IOCTL_ADD, VDD_IOCTL_REMOVE,
        VDD_IOCTL_UPDATE, VDD_IOCTL_VERSION,
    };

    const PARSEC_VDD_INTERFACE_GUID: GUID = GUID::from_u128(0x00b41627_04c4_429e_a26e_0265cf50c8fa);
    const MTT_VDD_PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

    fn is_invalid_handle(h: HANDLE) -> bool {
        h.is_null() || (h as isize) == -1
    }

    fn open_vdd_handle(dev_path_utf16: &[u16]) -> Result<HANDLE, u32> {
        unsafe {
            let handle = CreateFileW(
                dev_path_utf16.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            if is_invalid_handle(handle) {
                Err(GetLastError())
            } else {
                Ok(handle)
            }
        }
    }

    fn vdd_ioctl_on_handle(handle: HANDLE, code: u32, data: Option<&[u8]>) -> Result<[u8; 4], u32> {
        unsafe {
            let (in_buf, mut out_buf) = build_parsec_vdd_ioctl_buffers(data);
            let mut bytes_ret = 0u32;
            let ok = DeviceIoControl(
                handle,
                code,
                in_buf.as_ptr().cast(),
                in_buf.len() as u32,
                out_buf.as_mut_ptr().cast(),
                out_buf.len() as u32,
                &mut bytes_ret,
                null_mut(),
            );
            if ok != 0 {
                Ok(out_buf)
            } else {
                Err(GetLastError())
            }
        }
    }

    pub fn vdd_ioctl(dev_path_utf16: &[u16], code: u32, data: Option<&[u8]>) -> Option<[u8; 4]> {
        // SAFETY: Opens verified Parsec VDD device interface path and issues fixed 32B/4B DeviceIoControl.
        let handle = open_vdd_handle(dev_path_utf16).ok()?;
        let res = vdd_ioctl_on_handle(handle, code, data).ok();
        unsafe {
            let _ = CloseHandle(handle);
        }
        res
    }

    struct SharedVddHandleInner {
        dev_path: Option<Vec<u16>>,
        /// Stored as `isize` so the mutex-guarded handle is `Send + Sync`.
        raw_handle: Option<isize>,
    }

    impl Drop for SharedVddHandleInner {
        fn drop(&mut self) {
            if let Some(raw) = self.raw_handle.take() {
                unsafe {
                    let _ = CloseHandle(raw as HANDLE);
                }
            }
        }
    }

    /// Single persistent Parsec VDD device handle shared across `ADD`, `UPDATE` (keepalive),
    /// `REMOVE`, and `VERSION` IOCTLs.
    ///
    /// Keeping one persistent file handle open prevents Parsec VDD (IddCx) from tearing down a
    /// newly added virtual output when a short-lived `ADD` handle is closed before the keepalive
    /// loop sends its first `VDD_IOCTL_UPDATE`.
    pub(super) struct SharedParsecVddHandle {
        inner: Mutex<SharedVddHandleInner>,
    }

    impl SharedParsecVddHandle {
        pub(super) fn new(dev_path: Option<Vec<u16>>) -> Self {
            Self {
                inner: Mutex::new(SharedVddHandleInner {
                    dev_path,
                    raw_handle: None,
                }),
            }
        }

        pub(super) fn set_device_path(&self, dev_path: Option<Vec<u16>>) {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.dev_path != dev_path {
                if let Some(raw) = guard.raw_handle.take() {
                    unsafe {
                        let _ = CloseHandle(raw as HANDLE);
                    }
                }
                guard.dev_path = dev_path;
            }
        }

        pub(super) fn close(&self) {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(raw) = guard.raw_handle.take() {
                unsafe {
                    let _ = CloseHandle(raw as HANDLE);
                }
            }
        }

        pub(super) fn ioctl(&self, code: u32, data: Option<&[u8]>) -> Result<[u8; 4], u32> {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.raw_handle.is_none() {
                let path = guard.dev_path.as_deref().ok_or(ERROR_FILE_NOT_FOUND)?;
                let h = open_vdd_handle(path)?;
                guard.raw_handle = Some(h as isize);
            }
            let handle = guard.raw_handle.unwrap() as HANDLE;
            match vdd_ioctl_on_handle(handle, code, data) {
                Ok(out) => Ok(out),
                Err(err) => {
                    if let Some(raw) = guard.raw_handle.take() {
                        unsafe {
                            let _ = CloseHandle(raw as HANDLE);
                        }
                    }
                    Err(err)
                }
            }
        }

        pub(super) fn check_version(&self) -> Result<[u8; 4], u32> {
            self.ioctl(VDD_IOCTL_VERSION, None)
        }
    }

    pub fn run_vdd_keepalive_loop(
        shared_handle: &SharedParsecVddHandle,
        stop_flag: &AtomicBool,
        active_vdd_count: &AtomicUsize,
        pending_vdd_adds: &AtomicUsize,
        signal: &(Mutex<()>, Condvar),
    ) {
        let needs_keepalive = || {
            active_vdd_count.load(Ordering::Acquire) + pending_vdd_adds.load(Ordering::Acquire) > 0
        };

        while !stop_flag.load(Ordering::Acquire) {
            if !needs_keepalive() {
                shared_handle.close();
                let guard = signal.0.lock().unwrap_or_else(|e| e.into_inner());
                drop(signal.1.wait_while(guard, |_| {
                    !stop_flag.load(Ordering::Acquire) && !needs_keepalive()
                }));
                continue;
            }

            let _ = shared_handle.ioctl(VDD_IOCTL_UPDATE, None);

            let guard = signal.0.lock().unwrap_or_else(|e| e.into_inner());
            drop(signal.1.wait_timeout(guard, Duration::from_millis(100)));
        }

        shared_handle.close();
    }

    pub fn probe_parsec_vdd_device_path() -> Option<Vec<u16>> {
        // SAFETY: Enumerates present device interfaces matching Parsec VDD GUID via SetupAPI.
        unsafe {
            let hwnd_null: HWND = null_mut();
            let hdev: HDEVINFO = SetupDiGetClassDevsW(
                &PARSEC_VDD_INTERFACE_GUID,
                null(),
                hwnd_null,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if hdev == -1 || hdev == 0 {
                return None;
            }

            let mut found_path: Option<Vec<u16>> = None;
            let mut idx = 0u32;
            loop {
                let mut if_data: SP_DEVICE_INTERFACE_DATA = zeroed();
                if_data.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
                let ok = SetupDiEnumDeviceInterfaces(
                    hdev,
                    null(),
                    &PARSEC_VDD_INTERFACE_GUID,
                    idx,
                    &mut if_data,
                );
                if ok == 0 {
                    break;
                }
                idx += 1;

                let mut req_size = 0u32;
                let _ = SetupDiGetDeviceInterfaceDetailW(
                    hdev,
                    &if_data,
                    null_mut(),
                    0,
                    &mut req_size,
                    null_mut(),
                );
                if req_size < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 {
                    continue;
                }

                let mut raw_buf = vec![0u64; (req_size as usize).div_ceil(8) + 2];
                let detail_ptr = raw_buf
                    .as_mut_ptr()
                    .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
                (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;

                if SetupDiGetDeviceInterfaceDetailW(
                    hdev,
                    &if_data,
                    detail_ptr,
                    req_size,
                    null_mut(),
                    null_mut(),
                ) != 0
                {
                    let path_start = core::ptr::addr_of!((*detail_ptr).DevicePath).cast::<u16>();
                    let max_units = (raw_buf.len() * 4).saturating_sub(2);
                    let slice = core::slice::from_raw_parts(path_start, max_units);
                    let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                    let mut candidate = slice[..nul_pos].to_vec();
                    candidate.push(0);
                    if vdd_ioctl(&candidate, VDD_IOCTL_VERSION, None).is_some() {
                        found_path = Some(candidate);
                        break;
                    }
                }
            }

            let _ = SetupDiDestroyDeviceInfoList(hdev);
            found_path
        }
    }

    fn utf16_nul_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().to_string()
    }

    fn has_virtual_adapter_name(dd: &DISPLAY_DEVICEW) -> bool {
        let adapter_str = utf16_nul_to_string(&dd.DeviceString);
        let adapter_id = utf16_nul_to_string(&dd.DeviceID);
        let monitor_str = unsafe {
            let mut mon: DISPLAY_DEVICEW = zeroed();
            mon.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(dd.DeviceName.as_ptr(), 0, &mut mon, 0) != 0 {
                utf16_nul_to_string(&mon.DeviceString)
            } else {
                String::new()
            }
        };
        let combined = format!("{adapter_str} {adapter_id} {monitor_str}").to_ascii_lowercase();
        ["parsec", "vdd", "snug", "idd", "virtual", "mtt", "dummy"]
            .iter()
            .any(|m| combined.contains(m))
    }

    fn is_verified_virtual_adapter(dd: &DISPLAY_DEVICEW) -> bool {
        // Allow verified primary virtual adapters (e.g. headless host or closed-lid laptop) while
        // still strictly requiring virtual adapter/monitor identification so physical displays are never touched.
        has_virtual_adapter_name(dd)
    }

    pub(super) fn list_all_verified_virtual_device_names() -> Vec<String> {
        let mut names = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut dd: DISPLAY_DEVICEW = unsafe { zeroed() };
            dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            let ok = unsafe { EnumDisplayDevicesW(null(), idx, &mut dd, 0) };
            if ok == 0 {
                break;
            }
            idx += 1;
            if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE) != 0 && has_virtual_adapter_name(&dd) {
                names.push(utf16_nul_to_string(&dd.DeviceName));
            }
        }
        names
    }

    pub(super) fn list_active_virtual_device_names() -> Vec<String> {
        let mut names = Vec::new();
        let mut idx = 0u32;
        loop {
            let mut dd: DISPLAY_DEVICEW = unsafe { zeroed() };
            dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            let ok = unsafe { EnumDisplayDevicesW(null(), idx, &mut dd, 0) };
            if ok == 0 {
                break;
            }
            idx += 1;
            if (dd.StateFlags & DISPLAY_DEVICE_ACTIVE) != 0 && is_verified_virtual_adapter(&dd) {
                names.push(utf16_nul_to_string(&dd.DeviceName));
            }
        }
        names
    }

    const DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE: DISPLAYCONFIG_DEVICE_INFO_TYPE = -3;
    const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: DISPLAYCONFIG_DEVICE_INFO_TYPE = -4;

    #[repr(C)]
    struct DisplayConfigSourceDpiScaleGet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        min_scale_rel: i32,
        cur_scale_rel: i32,
        max_scale_rel: i32,
    }

    #[repr(C)]
    struct DisplayConfigSourceDpiScaleSet {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        scale_rel: i32,
    }

    fn query_monitor_dpi_percent(x: i32, y: i32, w: u32, h: u32) -> Option<u32> {
        let center = POINT {
            x: x.saturating_add((w / 2) as i32),
            y: y.saturating_add((h / 2) as i32),
        };
        // SAFETY: Queries monitor effective DPI at display center.
        unsafe {
            let hmon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
            if hmon.is_null() {
                return None;
            }
            let mut dpi_x = 0u32;
            let mut dpi_y = 0u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0 && dpi_x > 0 {
                return Some((dpi_x * 100 + 48) / 96);
            }
        }
        None
    }

    fn apply_win32_monitor_dpi(device_name: &str, cur_dpi_pct: Option<u32>, desired_pct: u32) {
        // SAFETY: Queries active CCD display paths and issues per-source DPI scale packets.
        unsafe {
            let mut num_paths = 0u32;
            let mut num_modes = 0u32;
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
                != 0
                || num_paths == 0
            {
                return;
            }
            let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = vec![zeroed(); num_paths as usize];
            let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![zeroed(); num_modes as usize];
            if QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut num_paths,
                paths.as_mut_ptr(),
                &mut num_modes,
                modes.as_mut_ptr(),
                null_mut(),
            ) != 0
            {
                return;
            }
            for path in paths.iter().take(num_paths as usize) {
                let mut src_name: DISPLAYCONFIG_SOURCE_DEVICE_NAME = zeroed();
                src_name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
                src_name.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
                src_name.header.adapterId = path.sourceInfo.adapterId;
                src_name.header.id = path.sourceInfo.id;
                if DisplayConfigGetDeviceInfo(&mut src_name.header) != 0 {
                    continue;
                }
                if !utf16_nul_to_string(&src_name.viewGdiDeviceName)
                    .eq_ignore_ascii_case(device_name)
                {
                    continue;
                }
                let mut get_dpi = DisplayConfigSourceDpiScaleGet {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE,
                        size: size_of::<DisplayConfigSourceDpiScaleGet>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: path.sourceInfo.id,
                    },
                    min_scale_rel: 0,
                    cur_scale_rel: 0,
                    max_scale_rel: 0,
                };
                if DisplayConfigGetDeviceInfo(&mut get_dpi.header) != 0 {
                    break;
                }
                let target_rel = compute_ccd_dpi_scale_rel(
                    get_dpi.min_scale_rel,
                    get_dpi.max_scale_rel,
                    get_dpi.cur_scale_rel,
                    cur_dpi_pct,
                    desired_pct,
                );
                let set_dpi = DisplayConfigSourceDpiScaleSet {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE,
                        size: size_of::<DisplayConfigSourceDpiScaleSet>() as u32,
                        adapterId: path.sourceInfo.adapterId,
                        id: path.sourceInfo.id,
                    },
                    scale_rel: target_rel,
                };
                let _ = DisplayConfigSetDeviceInfo(&set_dpi.header);
                break;
            }
        }
    }

    fn enumerate_driver_modes(wide_device: &[u16]) -> Vec<CandidateDisplayMode> {
        let mut modes = Vec::new();
        for flags in [EDS_ROTATEDMODE, 0u32] {
            let mut idx = 0u32;
            loop {
                // SAFETY: `DEVMODEW` is zero-initialized with `dmSize` set before `EnumDisplaySettingsExW`.
                let mut dm: DEVMODEW = unsafe { zeroed() };
                dm.dmSize = size_of::<DEVMODEW>() as u16;
                let ok = unsafe { EnumDisplaySettingsExW(wide_device.as_ptr(), idx, &mut dm, flags) };
                if ok == 0 {
                    break;
                }
                idx += 1;
                if dm.dmPelsWidth == 0 || dm.dmPelsHeight == 0 {
                    continue;
                }
                let orient = unsafe { dm.Anonymous1.Anonymous2.dmDisplayOrientation };
                modes.push(CandidateDisplayMode {
                    phys_w: dm.dmPelsWidth,
                    phys_h: dm.dmPelsHeight,
                    hz: dm.dmDisplayFrequency,
                    orientation: orient,
                });
            }
            if !modes.is_empty() {
                break;
            }
        }
        modes
    }

    fn apply_devmode_for_device(wide_device: &[u16], dm: &DEVMODEW) -> bool {
        // SAFETY: Applies display mode to a verified virtual display device.
        unsafe {
            let staged = ChangeDisplaySettingsExW(
                wide_device.as_ptr(),
                dm,
                null_mut(),
                CDS_UPDATEREGISTRY | CDS_NORESET,
                null(),
            );
            if staged == DISP_CHANGE_SUCCESSFUL
                && ChangeDisplaySettingsExW(null(), null(), null_mut(), 0, null())
                    == DISP_CHANGE_SUCCESSFUL
            {
                return true;
            }
            ChangeDisplaySettingsExW(wide_device.as_ptr(), dm, null_mut(), 0, null())
                == DISP_CHANGE_SUCCESSFUL
        }
    }

    fn to_dmdo(orientation: u32) -> u32 {
        match orientation {
            1 => DMDO_90,
            2 => DMDO_180,
            3 => DMDO_270,
            _ => DMDO_DEFAULT,
        }
    }

    fn wide_str(s: &str) -> Vec<u16> {
        let mut w: Vec<u16> = s.encode_utf16().collect();
        w.push(0);
        w
    }

    pub(super) fn ensure_extend_topology() {
        // SAFETY: `SetDisplayConfig` with NULL arrays and `SDC_TOPOLOGY_EXTEND | SDC_APPLY` is valid.
        unsafe {
            let _ = SetDisplayConfig(0, null(), 0, null(), SDC_TOPOLOGY_EXTEND | SDC_APPLY);
        }
    }

    pub(super) fn has_mtt_vdd_pipe() -> bool {
        let pipe = wide_str(MTT_VDD_PIPE_PATH);
        unsafe { WaitNamedPipeW(pipe.as_ptr(), 50) != 0 || GetLastError() == ERROR_PIPE_BUSY }
    }

    pub(super) fn send_mtt_pipe_command_checked(cmd: &str) -> Result<(), u32> {
        let pipe = wide_str(MTT_VDD_PIPE_PATH);
        let payload = encode_mtt_pipe_command(cmd);
        let mut last_err = 0u32;
        for attempt in 0..3 {
            unsafe {
                let _ = WaitNamedPipeW(pipe.as_ptr(), 1_000);
                let handle = CreateFileW(
                    pipe.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    null_mut(),
                );
                if is_invalid_handle(handle) {
                    last_err = GetLastError();
                    if (last_err == ERROR_PIPE_BUSY || last_err == ERROR_FILE_NOT_FOUND)
                        && attempt < 2
                    {
                        std::thread::sleep(Duration::from_millis(120));
                        continue;
                    }
                    return Err(last_err);
                }
                let mut written = 0u32;
                let ok = WriteFile(
                    handle,
                    payload.as_ptr(),
                    payload.len() as u32,
                    &mut written,
                    null_mut(),
                );
                let write_err = if ok == 0 { GetLastError() } else { 0 };
                let _ = CloseHandle(handle);
                if ok != 0 && (written as usize) == payload.len() {
                    return Ok(());
                }
                last_err = if write_err != 0 { write_err } else { 1 };
                if attempt < 2 {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        Err(last_err)
    }

    pub(super) fn send_mtt_pipe_command(cmd: &str) -> bool {
        send_mtt_pipe_command_checked(cmd).is_ok()
    }

    fn read_hklm_string(subkey: &str, value_name: &str) -> Option<String> {
        let subkey_w = wide_str(subkey);
        let value_w = wide_str(value_name);
        unsafe {
            let mut hkey: HKEY = null_mut();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey)
                != ERROR_SUCCESS
                || hkey.is_null()
            {
                return None;
            }
            let mut reg_type = 0u32;
            let mut buf = vec![0u8; 1024];
            let mut cb = buf.len() as u32;
            let rc = RegQueryValueExW(
                hkey,
                value_w.as_ptr(),
                null(),
                &mut reg_type,
                buf.as_mut_ptr(),
                &mut cb,
            );
            let _ = RegCloseKey(hkey);
            if rc != ERROR_SUCCESS || reg_type != REG_SZ || cb < 2 {
                return None;
            }
            let units_len = (cb as usize) / 2;
            let u16s: Vec<u16> = buf[..units_len * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            let s = utf16_nul_to_string(&u16s);
            (!s.is_empty()).then_some(s)
        }
    }

    pub(super) fn locate_mtt_vdd_settings_paths() -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        for (subkey, val) in [
            (r"SOFTWARE\MikeTheTech\VirtualDisplayDriver", "VDDPATH"),
            (r"SOFTWARE\VirtualDisplayDriver", "VDDPATH"),
        ] {
            if let Some(raw) = read_hklm_string(subkey, val) {
                let p = PathBuf::from(raw.trim_matches('"'));
                if p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("xml"))
                {
                    candidates.push(p);
                } else {
                    candidates.push(p.join("vdd_settings.xml"));
                }
            }
        }
        candidates.push(PathBuf::from(r"C:\VirtualDisplayDriver\vdd_settings.xml"));
        candidates.push(PathBuf::from(
            r"C:\Program Files\VirtualDisplayDriver\vdd_settings.xml",
        ));

        let mut unique = Vec::new();
        for p in candidates {
            if p.exists() && !unique.contains(&p) {
                unique.push(p);
            }
        }
        unique
    }

    fn inject_mtt_and_idd_modes(desired_w: u32, desired_h: u32) -> bool {
        let modes = build_snug_mode_table(desired_w, desired_h);
        let mut updated_mtt = false;
        for xml_path in locate_mtt_vdd_settings_paths() {
            if let Ok(xml) = std::fs::read_to_string(&xml_path) {
                if let Some(merged) = merge_mtt_vdd_settings_xml(&xml, &modes) {
                    if std::fs::write(&xml_path, merged).is_ok() {
                        updated_mtt = true;
                    }
                }
            }
        }
        let idd_opt = Path::new(r"C:\IddSampleDriver\option.txt");
        if idd_opt.exists() {
            if let Ok(txt) = std::fs::read_to_string(idd_opt) {
                if let Some(merged) = merge_idd_sample_option_txt(&txt, &modes) {
                    let _ = std::fs::write(idd_opt, merged);
                }
            }
        }
        if updated_mtt {
            let _ = send_mtt_pipe_command("RELOAD_DRIVER");
        }
        updated_mtt
    }

    pub(super) fn ensure_mtt_display_attached(
        desired_w: u32,
        desired_h: u32,
    ) -> Result<(), VirtualDisplayError> {
        let reloaded = inject_mtt_and_idd_modes(desired_w, desired_h);
        if reloaded {
            let _ = wait_for_mtt_pipe_after_reload_with(has_mtt_vdd_pipe, std::thread::sleep);
        }
        send_mtt_pipe_command_checked("SETDISPLAYCOUNT 1").map_err(|err| {
            VirtualDisplayError::PipePermissionOrBusy {
                win32_error: Some(err),
            }
        })
    }

    fn seed_parsec_vdd_registry_modes(modes: &[(u32, u32, u32)]) {
        let w_name = wide_str("width");
        let h_name = wide_str("height");
        let hz_name = wide_str("hz");
        for (idx, &(w, h, hz)) in modes.iter().take(5).enumerate() {
            let subkey = wide_str(&format!(r"SOFTWARE\Parsec\vdd\{idx}"));
            unsafe {
                let mut hkey: HKEY = null_mut();
                let rc = RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    null(),
                    &mut hkey,
                    null_mut(),
                );
                if rc != ERROR_SUCCESS || hkey.is_null() {
                    continue;
                }
                let _ = RegSetValueExW(
                    hkey,
                    w_name.as_ptr(),
                    0,
                    REG_DWORD,
                    w.to_le_bytes().as_ptr(),
                    4,
                );
                let _ = RegSetValueExW(
                    hkey,
                    h_name.as_ptr(),
                    0,
                    REG_DWORD,
                    h.to_le_bytes().as_ptr(),
                    4,
                );
                let _ = RegSetValueExW(
                    hkey,
                    hz_name.as_ptr(),
                    0,
                    REG_DWORD,
                    hz.to_le_bytes().as_ptr(),
                    4,
                );
                let _ = RegCloseKey(hkey);
            }
        }
    }

    pub(super) fn get_shell_appbar_state() -> u32 {
        let tray_cls = wide_str("Shell_TrayWnd");
        unsafe {
            let mut abd: APPBARDATA = zeroed();
            abd.cbSize = size_of::<APPBARDATA>() as u32;
            abd.hWnd = FindWindowW(tray_cls.as_ptr(), null());
            SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32
        }
    }

    pub(super) fn set_shell_appbar_state(state: u32) {
        let tray_cls = wide_str("Shell_TrayWnd");
        unsafe {
            let mut abd: APPBARDATA = zeroed();
            abd.cbSize = size_of::<APPBARDATA>() as u32;
            abd.hWnd = FindWindowW(tray_cls.as_ptr(), null());
            abd.lParam = (state as usize) as LPARAM;
            let _ = SHAppBarMessage(ABM_SETSTATE, &mut abd);
        }
    }

    pub(super) fn list_taskbar_monitors() -> Vec<super::win_taskbar_guard::MonitorInfo> {
        unsafe extern "system" fn mon_cb(
            hmon: HMONITOR,
            _hdc: HDC,
            _rc: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                let out = &mut *(lparam as *mut Vec<super::win_taskbar_guard::MonitorInfo>);
                let mut mi: MONITORINFOEXW = zeroed();
                mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                if GetMonitorInfoW(hmon, (&mut mi as *mut MONITORINFOEXW).cast::<MONITORINFO>()) != 0
                {
                    let rc = mi.monitorInfo.rcMonitor;
                    out.push(super::win_taskbar_guard::MonitorInfo {
                        hmonitor: hmon as isize,
                        device_name: utf16_nul_to_string(&mi.szDevice),
                        is_primary: (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                        rect: (rc.left, rc.top, rc.right, rc.bottom),
                    });
                }
                1
            }))
            .unwrap_or(1)
        }
        let mut out = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(mon_cb),
                (&mut out as *mut Vec<super::win_taskbar_guard::MonitorInfo>) as LPARAM,
            );
        }
        out
    }

    pub(super) fn list_taskbar_windows() -> Vec<super::win_taskbar_guard::TaskbarWindowInfo> {
        unsafe extern "system" fn win_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                let out = &mut *(lparam as *mut Vec<super::win_taskbar_guard::TaskbarWindowInfo>);
                let mut cls = [0u16; 64];
                let len = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
                if len <= 0 {
                    return 1;
                }
                let class_name = String::from_utf16_lossy(&cls[..len as usize]);
                if class_name != "Shell_SecondaryTrayWnd" && class_name != "Shell_TrayWnd" {
                    return 1;
                }
                let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut rc: RECT = zeroed();
                let center = if GetWindowRect(hwnd, &mut rc) != 0 {
                    (
                        rc.left.saturating_add((rc.right - rc.left) / 2),
                        rc.top.saturating_add((rc.bottom - rc.top) / 2),
                    )
                } else {
                    (0, 0)
                };
                out.push(super::win_taskbar_guard::TaskbarWindowInfo {
                    hwnd: hwnd as isize,
                    class_name,
                    monitor: hmon as isize,
                    visible: IsWindowVisible(hwnd) != 0,
                    center,
                });
                1
            }))
            .unwrap_or(1)
        }
        let mut out = Vec::new();
        unsafe {
            let _ = EnumWindows(
                Some(win_cb),
                (&mut out as *mut Vec<super::win_taskbar_guard::TaskbarWindowInfo>) as LPARAM,
            );
        }
        out
    }

    pub(super) fn show_taskbar_window(raw_hwnd: isize, show: bool) {
        let hwnd = raw_hwnd as HWND;
        unsafe {
            if !hwnd.is_null() && IsWindow(hwnd) != 0 {
                let _ = ShowWindow(hwnd, if show { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }

    pub fn resize_verified_virtual_display(
        device_name: &str,
        target: VirtualDisplayTarget,
    ) -> Option<(u32, u32, f64)> {
        // Strict safety guard: NEVER call ChangeDisplaySettingsExW unless device_name is verified virtual!
        let verified = list_active_virtual_device_names();
        if !verified.iter().any(|n| n.eq_ignore_ascii_case(device_name)) {
            return None;
        }

        let mut wide: Vec<u16> = device_name.encode_utf16().collect();
        wide.push(0);

        let (desired_w, desired_h) =
            desired_virtual_physical_size(target.width, target.height, target.scale_factor);
        let snug_modes = build_snug_mode_table(desired_w, desired_h);

        // Tier 1A: MttVDD / IddSampleDriver mode injection + UTF-16LE pipe reload.
        if inject_mtt_and_idd_modes(desired_w, desired_h) {
            for _ in 0..12 {
                std::thread::sleep(Duration::from_millis(100));
                let modes = enumerate_driver_modes(&wide);
                if modes.iter().any(|m| {
                    (m.phys_w == desired_w && m.phys_h == desired_h)
                        || (m.phys_w == desired_h && m.phys_h == desired_w)
                }) {
                    break;
                }
            }
        }

        // Tier 1B: Best-effort Parsec VDD registry custom mode pre-seed.
        seed_parsec_vdd_registry_modes(&snug_modes);

        // SAFETY: `device_name` was verified against active non-primary virtual display adapters above.
        unsafe {
            let mut base_dm: DEVMODEW = zeroed();
            base_dm.dmSize = size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsExW(wide.as_ptr(), ENUM_CURRENT_SETTINGS, &mut base_dm, 0) == 0 {
                return None;
            }

            // Tier 2A: Try exact 1:1 mode with DMDO_DEFAULT.
            let mut exact_dm = base_dm;
            exact_dm.dmPelsWidth = desired_w;
            exact_dm.dmPelsHeight = desired_h;
            exact_dm.Anonymous1.Anonymous2.dmDisplayOrientation = DMDO_DEFAULT;
            exact_dm.dmFields |= DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYORIENTATION;
            if let Some(pos_x) = target.position_x {
                exact_dm.Anonymous1.Anonymous2.dmPosition.x = pos_x;
                exact_dm.Anonymous1.Anonymous2.dmPosition.y = 0;
                exact_dm.dmFields |= DM_POSITION;
            }
            if !apply_devmode_for_device(&wide, &exact_dm) {
                let modes = enumerate_driver_modes(&wide);
                let mut applied = false;
                // Tier 2B: If swapped (desired_h, desired_w) exists in driver modes, apply with DMDO_90.
                if desired_w != desired_h
                    && modes
                        .iter()
                        .any(|m| m.phys_w == desired_h && m.phys_h == desired_w)
                {
                    let mut rot_dm = base_dm;
                    rot_dm.dmPelsWidth = desired_w;
                    rot_dm.dmPelsHeight = desired_h;
                    rot_dm.Anonymous1.Anonymous2.dmDisplayOrientation = DMDO_90;
                    rot_dm.dmFields |= DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYORIENTATION;
                    if let Some(pos_x) = target.position_x {
                        rot_dm.Anonymous1.Anonymous2.dmPosition.x = pos_x;
                        rot_dm.Anonymous1.Anonymous2.dmPosition.y = 0;
                        rot_dm.dmFields |= DM_POSITION;
                    }
                    applied = apply_devmode_for_device(&wide, &rot_dm);
                }

                // Tier 2C: Best orientation-matched fallback mode (using DMDO_90 on landscape modes if portrait).
                if !applied {
                    if let Some(best) = select_best_virtual_mode(
                        &modes,
                        target.width,
                        target.height,
                        target.scale_factor,
                    ) {
                        let mut cand_dm = base_dm;
                        cand_dm.dmPelsWidth = best.phys_w;
                        cand_dm.dmPelsHeight = best.phys_h;
                        cand_dm.Anonymous1.Anonymous2.dmDisplayOrientation =
                            to_dmdo(best.orientation);
                        cand_dm.dmFields |= DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYORIENTATION;
                        if best.hz > 0 {
                            cand_dm.dmDisplayFrequency = best.hz;
                            cand_dm.dmFields |= DM_DISPLAYFREQUENCY;
                        }
                        if let Some(pos_x) = target.position_x {
                            cand_dm.Anonymous1.Anonymous2.dmPosition.x = pos_x;
                            cand_dm.Anonymous1.Anonymous2.dmPosition.y = 0;
                            cand_dm.dmFields |= DM_POSITION;
                        }
                        let _ = apply_devmode_for_device(&wide, &cand_dm);
                    }
                }
            }

            // Always verify actual post-change dimensions via EnumDisplaySettingsExW.
            let mut cur_dm: DEVMODEW = zeroed();
            cur_dm.dmSize = size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsExW(wide.as_ptr(), ENUM_CURRENT_SETTINGS, &mut cur_dm, 0) == 0 {
                return None;
            }
            let actual_w = cur_dm.dmPelsWidth.max(1);
            let actual_h = cur_dm.dmPelsHeight.max(1);
            let cur_pos = cur_dm.Anonymous1.Anonymous2.dmPosition;
            let cur_dpi_pct = query_monitor_dpi_percent(cur_pos.x, cur_pos.y, actual_w, actual_h);
            let desired_dpi_pct =
                recommend_win32_dpi_percent(actual_w, actual_h, target.scale_factor);
            apply_win32_monitor_dpi(device_name, cur_dpi_pct, desired_dpi_pct);
            let actual_scale = query_monitor_dpi_percent(cur_pos.x, cur_pos.y, actual_w, actual_h)
                .map(|pct| (f64::from(pct) / 100.0).clamp(0.5, 4.0))
                .unwrap_or_else(|| (f64::from(desired_dpi_pct) / 100.0).clamp(0.5, 4.0));
            Some((actual_w, actual_h, actual_scale))
        }
    }

    struct PendingAddGuard<'a> {
        counter: &'a AtomicUsize,
        signal: &'a (Mutex<()>, Condvar),
    }

    impl<'a> PendingAddGuard<'a> {
        fn enter(counter: &'a AtomicUsize, signal: &'a (Mutex<()>, Condvar)) -> Self {
            counter.fetch_add(1, Ordering::AcqRel);
            let _g = signal.0.lock().unwrap_or_else(|e| e.into_inner());
            signal.1.notify_all();
            Self { counter, signal }
        }
    }

    impl Drop for PendingAddGuard<'_> {
        fn drop(&mut self) {
            self.counter.fetch_sub(1, Ordering::AcqRel);
            let _g = self.signal.0.lock().unwrap_or_else(|e| e.into_inner());
            self.signal.1.notify_all();
        }
    }

    pub fn add_vdd_display(
        shared_handle: &SharedParsecVddHandle,
        pending_vdd_adds: &AtomicUsize,
        keepalive_signal: &(Mutex<()>, Condvar),
        target: VirtualDisplayTarget,
    ) -> Result<(String, u16, u32, u32, f64), VirtualDisplayError> {
        let (desired_w, desired_h) =
            desired_virtual_physical_size(target.width, target.height, target.scale_factor);
        seed_parsec_vdd_registry_modes(&build_snug_mode_table(desired_w, desired_h));
        let before: HashSet<String> = list_active_virtual_device_names().into_iter().collect();

        // Keep the keepalive loop engaged across ADD, display enumeration, and initial resize.
        let _pending_guard = PendingAddGuard::enter(pending_vdd_adds, keepalive_signal);

        let out = match shared_handle.ioctl(VDD_IOCTL_ADD, None) {
            Ok(bytes) => bytes,
            Err(first_err) => {
                // Re-probe the device interface path once in case the driver was reloaded or
                // the previous device handle went stale.
                if let Some(fresh_path) = probe_parsec_vdd_device_path() {
                    shared_handle.set_device_path(Some(fresh_path));
                    shared_handle.ioctl(VDD_IOCTL_ADD, None).map_err(|err| {
                        VirtualDisplayError::DriverHandleStale {
                            win32_error: Some(err),
                        }
                    })?
                } else {
                    return Err(VirtualDisplayError::DriverHandleStale {
                        win32_error: Some(first_err),
                    });
                }
            }
        };
        let slot_i32 = i32::from_le_bytes(out);
        let slot = u16::try_from(slot_i32).map_err(|_| VirtualDisplayError::DriverHandleStale {
            win32_error: None,
        })?;

        // Immediately send an initial keepalive update on the SAME persistent handle so the
        // driver keeps the newly added output alive while Windows enumerates it.
        let _ = shared_handle.ioctl(VDD_IOCTL_UPDATE, None);

        for attempt in 0..45 {
            std::thread::sleep(Duration::from_millis(60));
            if attempt == 13 || attempt == 28 {
                // Wake "PC screen only" topology into Extend if Windows hasn't activated the new output yet.
                ensure_extend_topology();
            }
            for name in list_active_virtual_device_names() {
                if !before.contains(&name) {
                    let (aw, ah, asc) = resize_verified_virtual_display(&name, target)
                        .unwrap_or((target.width, target.height, target.scale_factor));
                    return Ok((name, slot, aw, ah, asc));
                }
            }
        }
        let _ = shared_handle.ioctl(VDD_IOCTL_REMOVE, Some(&slot.to_be_bytes()));
        Err(VirtualDisplayError::ActivationTimeout {
            driver: VirtualDisplayDriver::Vdd,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iwr_capture::SyntheticCaptureBackend;

    #[test]
    fn resolve_preset_dimensions_clamps_bounds_and_handles_non_finite_scale() {
        assert_eq!(
            resolve_preset_dimensions(VirtualDisplayPreset::Phone, None, None, None),
            (1080, 1900, 2.0)
        );
        assert_eq!(
            resolve_preset_dimensions_with_clarity(
                VirtualDisplayPreset::Phone,
                Some(VirtualDisplayClarity::Sharpest),
                None,
                None,
                None
            ),
            (1320, 2322, 2.0)
        );
        assert_eq!(
            resolve_preset_dimensions(VirtualDisplayPreset::Tablet, None, None, None),
            (1920, 1440, 2.0)
        );
        assert_eq!(
            resolve_preset_dimensions_with_clarity(
                VirtualDisplayPreset::Tablet,
                Some(VirtualDisplayClarity::Sharpest),
                None,
                None,
                None
            ),
            (2360, 1640, 2.0)
        );
        assert_eq!(
            resolve_preset_dimensions(VirtualDisplayPreset::Desktop, None, None, None),
            (1920, 1080, 1.0)
        );
        assert_eq!(
            resolve_preset_dimensions_with_clarity(
                VirtualDisplayPreset::Desktop,
                Some(VirtualDisplayClarity::Sharpest),
                None,
                None,
                None
            ),
            (2560, 1440, 1.5)
        );
        assert_eq!(
            resolve_preset_dimensions(VirtualDisplayPreset::Auto, None, None, None),
            (1280, 720, 1.0)
        );

        // Lower & upper dimension/scale clamping.
        assert_eq!(
            resolve_preset_dimensions(VirtualDisplayPreset::Custom, Some(10), Some(50), Some(0.1)),
            (240, 240, 0.5)
        );
        assert_eq!(
            resolve_preset_dimensions(
                VirtualDisplayPreset::Custom,
                Some(20_000),
                Some(9_000),
                Some(8.0)
            ),
            (7680, 7680, 4.0)
        );

        // NaN / +/-Infinity scale falls back to preset default scale.
        assert_eq!(
            resolve_preset_dimensions(VirtualDisplayPreset::Phone, None, None, Some(f64::NAN)),
            (1080, 1900, 2.0)
        );
        assert_eq!(
            resolve_preset_dimensions(
                VirtualDisplayPreset::Desktop,
                None,
                None,
                Some(f64::INFINITY)
            ),
            (1920, 1080, 1.0)
        );
        assert_eq!(
            resolve_preset_dimensions(
                VirtualDisplayPreset::Tablet,
                None,
                None,
                Some(f64::NEG_INFINITY)
            ),
            (1920, 1440, 2.0)
        );
    }

    #[test]
    fn pick_best_companion_scores_aspect_ratio_and_area() {
        assert!(pick_best_companion(&[], 1920, 1080).is_none());

        let mk = |id: &str, width: u32, height: u32| DisplayInfo {
            id: id.to_string(),
            name: id.to_string(),
            x: 0,
            y: 0,
            width,
            height,
            scale_factor: 1.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        };

        let companions = vec![
            mk("uhd-landscape", 3840, 2160),
            mk("fhd-landscape", 1920, 1080),
            mk("phone-portrait", 400, 860),
        ];

        let best_phone = pick_best_companion(&companions, 393, 852).expect("phone match");
        assert_eq!(best_phone.id, "phone-portrait");

        let best_fhd = pick_best_companion(&companions, 1920, 1080).expect("fhd match");
        assert_eq!(best_fhd.id, "fhd-landscape");

        let best_uhd = pick_best_companion(&companions, 3840, 2160).expect("uhd match");
        assert_eq!(best_uhd.id, "uhd-landscape");

        let near_square = vec![mk("portrait-near", 1200, 1300), mk("landscape-near", 1300, 1200)];
        let best_orient = pick_best_companion(&near_square, 1100, 1000).expect("orient match");
        assert_eq!(best_orient.id, "landscape-near");
    }

    #[test]
    fn enforces_max_virtual_displays_limit_and_allows_reuse_after_removal() {
        let cap = Arc::new(SyntheticCaptureBackend::new());
        let mgr = VirtualDisplayManager::new(cap, true);
        assert_eq!(mgr.max_displays(), MAX_VIRTUAL_DISPLAYS);
        assert_eq!(mgr.active_vdd_count.load(Ordering::Acquire), 0);

        let mut created_ids = Vec::new();
        for i in 0..MAX_VIRTUAL_DISPLAYS {
            let vd = if i % 2 == 0 {
                mgr.create_manual(VirtualDisplayPreset::Desktop, None, None, None)
            } else {
                mgr.ensure_for_session(
                    &format!("sess-{i}"),
                    Some(VirtualDisplayPreset::Phone),
                    None,
                    None,
                    None,
                )
            }
            .expect("create within MAX_VIRTUAL_DISPLAYS");
            created_ids.push(vd.id);
        }

        // At capacity: new manual or new session display must be rejected.
        assert!(mgr
            .create_manual(VirtualDisplayPreset::Desktop, None, None, None)
            .is_none());
        assert!(mgr
            .ensure_for_session(
                "sess-overflow",
                Some(VirtualDisplayPreset::Desktop),
                None,
                None,
                None
            )
            .is_none());

        // Existing session can still resize in-place at capacity.
        let resized = mgr
            .resize_for_session("sess-1", None, Some(852), Some(393), Some(2.0))
            .expect("existing session resize succeeds at capacity");
        assert_eq!((resized.width, resized.height), (852, 393));

        // Removing a manual display frees one slot.
        assert!(mgr.remove_manual(&created_ids[0]));
        assert!(mgr
            .create_manual(VirtualDisplayPreset::Tablet, None, None, None)
            .is_some());

        mgr.shutdown_all();
        assert!(mgr.list_virtual_displays().is_empty());
    }

    #[test]
    fn reconcile_idle_resets_vdd_count_only_when_entries_are_empty() {
        let cap = Arc::new(SyntheticCaptureBackend::new());
        let sim = VirtualDisplayManager::new(cap.clone(), true);
        assert!(!sim.reconcile_idle());

        let vdd_mgr = VirtualDisplayManager {
            capture: cap,
            backend: RwLock::new(VdBackendRuntime {
                mode: VdBackendMode::Vdd,
                #[cfg(windows)]
                vdd_device_path: None,
                #[cfg(windows)]
                keepalive_started: false,
            }),
            fake_capture: false,
            state: Mutex::new(VdState {
                entries: vec![ManagedVirtualDisplay {
                    owner: VdOwner::Manual,
                    info: DisplayInfo {
                        id: "vdd-1".to_string(),
                        name: "Virtual Display 1".to_string(),
                        x: 1920,
                        y: 0,
                        width: 1280,
                        height: 720,
                        scale_factor: 1.0,
                        primary: false,
                        is_virtual: Some(true),
                        preset: None,
                    },
                    vdd_slot: Some(0),
                    crop: None,
                }],
                next_seq: 2,
            }),
            stop_keepalive: Arc::new(AtomicBool::new(false)),
            active_vdd_count: Arc::new(AtomicUsize::new(1)),
            pending_vdd_adds: Arc::new(AtomicUsize::new(0)),
            keepalive_signal: Arc::new((Mutex::new(()), Condvar::new())),
            #[cfg(windows)]
            shared_vdd_handle: Arc::new(win32_vdd::SharedParsecVddHandle::new(None)),
            taskbar_guard: WindowsTaskbarGuard::new(true, None),
            companion_marker_path: None,
        };
        assert!(!vdd_mgr.reconcile_idle());
        assert_eq!(vdd_mgr.active_vdd_count.load(Ordering::Acquire), 1);

        {
            let mut guard = vdd_mgr.state.lock().unwrap();
            guard.entries.clear();
        }
        let _ = vdd_mgr.reconcile_idle();
        assert_eq!(vdd_mgr.active_vdd_count.load(Ordering::Acquire), 0);
        vdd_mgr.stop_keepalive.store(true, Ordering::Release);
    }

    #[test]
    fn transfer_session_moves_ownership_without_teardown() {
        let cap = Arc::new(SyntheticCaptureBackend::new());
        let mgr = VirtualDisplayManager::new(cap, true);
        let vd = mgr
            .ensure_for_session("old-sid", Some(VirtualDisplayPreset::Phone), None, None, None)
            .expect("create vd");
        assert!(mgr.has_session("old-sid"));
        assert!(mgr.transfer_session("old-sid", "new-sid"));
        assert!(!mgr.has_session("old-sid"));
        assert!(mgr.has_session("new-sid"));
        assert_eq!(mgr.session_display_id("new-sid"), Some(vd.id.clone()));

        // Removing the superseded session must not tear down the transferred virtual display.
        assert!(!mgr.remove_for_session("old-sid"));
        assert_eq!(mgr.list_virtual_displays().len(), 1);
        assert!(mgr.remove_for_session("new-sid"));
        assert!(mgr.list_virtual_displays().is_empty());
    }

    #[test]
    fn mode_solver_expands_portrait_modes_and_selects_optimal_virtual_mode() {
        let parsec_landscape = vec![
            CandidateDisplayMode {
                phys_w: 1280,
                phys_h: 720,
                hz: 60,
                orientation: 0,
            },
            CandidateDisplayMode {
                phys_w: 1600,
                phys_h: 900,
                hz: 60,
                orientation: 0,
            },
            CandidateDisplayMode {
                phys_w: 1920,
                phys_h: 1080,
                hz: 30,
                orientation: 0,
            },
            CandidateDisplayMode {
                phys_w: 1920,
                phys_h: 1080,
                hz: 60,
                orientation: 0,
            },
            CandidateDisplayMode {
                phys_w: 2560,
                phys_h: 1440,
                hz: 60,
                orientation: 0,
            },
        ];

        // Logical 393x852 @ 2.0 expands to ~786x1704 physical portrait target.
        assert_eq!(desired_virtual_physical_size(393, 852, 2.0), (786, 1704));
        // Sharpest 1320x2322 and 2560x1440 are never downscaled under the 3200 cap.
        assert_eq!(desired_virtual_physical_size(1320, 2322, 2.0), (1320, 2322));
        assert_eq!(desired_virtual_physical_size(2560, 1440, 1.5), (2560, 1440));
        assert_eq!(desired_virtual_physical_size(1440, 3120, 2.0), (1440, 3120));
        // Above 3200 scales down proportionally and stays even-aligned.
        assert_eq!(desired_virtual_physical_size(1800, 3600, 2.0), (1600, 3200));

        let expanded = expand_landscape_modes_with_portrait(&parsec_landscape);
        assert!(expanded.contains(&CandidateDisplayMode {
            phys_w: 1080,
            phys_h: 1920,
            hz: 60,
            orientation: 1,
        }));

        let phone_mode = select_best_virtual_mode(&parsec_landscape, 1080, 1920, 2.0)
            .expect("select portrait mode");
        assert_eq!(
            phone_mode,
            CandidateDisplayMode {
                phys_w: 1080,
                phys_h: 1920,
                hz: 60,
                orientation: 1,
            }
        );

        let desktop_mode = select_best_virtual_mode(&parsec_landscape, 1920, 1080, 1.0)
            .expect("select 60Hz landscape mode");
        assert_eq!(
            desktop_mode,
            CandidateDisplayMode {
                phys_w: 1920,
                phys_h: 1080,
                hz: 60,
                orientation: 0,
            }
        );
    }

    #[test]
    fn recommend_win32_dpi_percent_and_ccd_rel_step_map_cleanly() {
        assert_eq!(recommend_win32_dpi_percent(1080, 1920, 2.0), 200);
        assert_eq!(recommend_win32_dpi_percent(1080, 1920, 1.75), 175);
        assert_eq!(recommend_win32_dpi_percent(900, 1600, 2.0), 175);
        assert_eq!(recommend_win32_dpi_percent(720, 1280, 2.0), 150);
        assert_eq!(recommend_win32_dpi_percent(2360, 1640, 2.0), 200);
        assert_eq!(recommend_win32_dpi_percent(1920, 1080, 1.0), 100);

        // Recommended 150% (min_rel = -2 => 100%, 0 => 150%, max_rel = 4 => 300%).
        assert_eq!(compute_ccd_dpi_scale_rel(-2, 4, 0, Some(150), 200), 2);
        assert_eq!(compute_ccd_dpi_scale_rel(-2, 4, 0, Some(150), 100), -2);
        assert_eq!(compute_ccd_dpi_scale_rel(0, 4, 0, None, 200), 4);
    }

    #[test]
    fn mtt_vdd_xml_and_idd_option_merge_and_pipe_utf16le_encoding() {
        let sample_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<vdd_settings>
    <monitors>
        <count>1</count>
    </monitors>
    <gpu>
        <friendlyname>default</friendlyname>
    </gpu>
    <resolutions>
        <resolution>
            <width>1920</width>
            <height>1080</height>
            <refresh_rate>60</refresh_rate>
        </resolution>
    </resolutions>
    <options>
        <CustomEdid>false</CustomEdid>
    </options>
</vdd_settings>
"#;
        // Already present -> returns None.
        assert!(merge_mtt_vdd_settings_xml(sample_xml, &[(1920, 1080, 60)]).is_none());

        // Missing modes -> inserts cleanly while preserving monitors, gpu, options.
        let updated = merge_mtt_vdd_settings_xml(
            sample_xml,
            &[(1920, 1080, 60), (1080, 1900, 60), (1320, 2322, 60)],
        )
        .expect("should merge missing modes");
        assert!(updated.contains("<count>1</count>"));
        assert!(updated.contains("<friendlyname>default</friendlyname>"));
        assert!(updated.contains("<CustomEdid>false</CustomEdid>"));
        assert!(updated.contains("<width>1080</width>"));
        assert!(updated.contains("<height>1900</height>"));
        assert!(updated.contains("<width>1320</width>"));
        assert!(updated.contains("<height>2322</height>"));
        // Idempotent second merge returns None.
        assert!(
            merge_mtt_vdd_settings_xml(&updated, &[(1080, 1900, 60), (1320, 2322, 60)]).is_none()
        );

        // Self-closing attribute-style <resolution ... /> entries must be detected without duplicating.
        let attr_xml = r#"<vdd_settings>
    <resolutions>
        <resolution width="1080" height="1900" refreshRate="60" />
    </resolutions>
</vdd_settings>
"#;
        assert!(merge_mtt_vdd_settings_xml(attr_xml, &[(1080, 1900, 60)]).is_none());
        let attr_merged = merge_mtt_vdd_settings_xml(
            attr_xml,
            &[(1080, 1900, 60), (1320, 2322, 60)],
        )
        .expect("should merge only missing mode into attribute-style XML");
        assert!(attr_merged.contains(r#"<resolution width="1080" height="1900" refreshRate="60" />"#));
        assert!(attr_merged.contains("<width>1320</width>"));
        assert!(!attr_merged.contains("<width>1080</width>"));

        // IddSampleDriver option.txt merge.
        let option_txt = "1\n# default modes\n1920, 1080, 60\n";
        assert!(merge_idd_sample_option_txt(option_txt, &[(1920, 1080, 60)]).is_none());
        let updated_txt = merge_idd_sample_option_txt(option_txt, &[(1080, 1900, 60)]).unwrap();
        assert!(updated_txt.contains("# default modes"));
        assert!(updated_txt.contains("1080, 1900, 60"));
        assert!(merge_idd_sample_option_txt(&updated_txt, &[(1080, 1900, 60)]).is_none());

        // UTF-16LE + null terminator pipe encoding.
        let reload_bytes = encode_mtt_pipe_command("RELOAD_DRIVER");
        let expected_reload: Vec<u8> = "RELOAD_DRIVER\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(reload_bytes, expected_reload);
        assert_eq!(&reload_bytes[reload_bytes.len() - 2..], &[0, 0]);
        assert_eq!(
            encode_mtt_pipe_command("SETDISPLAYCOUNT 1").len(),
            ("SETDISPLAYCOUNT 1".len() + 1) * 2
        );
    }

    #[test]
    fn compute_virtual_viewport_crop_and_crop_rgba_frame_match_exact_geometry() {
        // Aspect within 0.3% (including exact proportional scaling) -> None.
        assert_eq!(compute_virtual_viewport_crop(1920, 1080, 1920, 1080), None);
        assert_eq!(compute_virtual_viewport_crop(2160, 3800, 1080, 1900), None);

        // Rotated 1080x1920 monitor with 1080x1900 safe-area target (~1.05% > 0.3%) -> crops to 1080x1900.
        assert_eq!(
            compute_virtual_viewport_crop(1080, 1920, 1080, 1900),
            Some(VirtualViewportCrop {
                offset_x: 0,
                offset_y: 10,
                width: 1080,
                height: 1900,
            })
        );

        // Rotated 1080x1920 monitor with 1080x1850 safe-area target.
        assert_eq!(
            compute_virtual_viewport_crop(1080, 1920, 1080, 1850),
            Some(VirtualViewportCrop {
                offset_x: 0,
                offset_y: 34,
                width: 1080,
                height: 1850,
            })
        );

        // Unrotated 1920x1080 monitor with 1080x1900 phone target.
        assert_eq!(
            compute_virtual_viewport_crop(1920, 1080, 1080, 1900),
            Some(VirtualViewportCrop {
                offset_x: 652,
                offset_y: 0,
                width: 614,
                height: 1080,
            })
        );

        // Verify crop_rgba_frame pixel-exact extraction.
        let src_w = 8u32;
        let src_h = 6u32;
        let mut rgba = vec![0u8; (src_w * src_h * 4) as usize];
        for y in 0..src_h {
            for x in 0..src_w {
                let off = ((y * src_w + x) * 4) as usize;
                rgba[off] = x as u8;
                rgba[off + 1] = y as u8;
                rgba[off + 2] = 99;
                rgba[off + 3] = 255;
            }
        }
        let mut frame = RawRgbaFrame {
            width: src_w,
            height: src_h,
            rgba,
        };
        let crop = VirtualViewportCrop {
            offset_x: 2,
            offset_y: 2,
            width: 4,
            height: 2,
        };
        crop_rgba_frame(&mut frame, crop).expect("crop succeeds");
        assert_eq!((frame.width, frame.height), (4, 2));
        assert_eq!(frame.rgba.len(), 4 * 2 * 4);
        assert_eq!(&frame.rgba[0..4], &[2, 2, 99, 255]);
        assert_eq!(&frame.rgba[4..8], &[3, 2, 99, 255]);
        assert_eq!(&frame.rgba[16..20], &[2, 3, 99, 255]);
    }

    #[test]
    fn resize_for_session_with_clarity_switches_preset_resolution() {
        let cap = Arc::new(SyntheticCaptureBackend::new());
        let mgr = VirtualDisplayManager::new(cap, true);
        let readable = mgr
            .ensure_for_session_with_clarity(
                "s1",
                Some(VirtualDisplayPreset::Phone),
                Some(VirtualDisplayClarity::Readable),
                None,
                None,
                None,
            )
            .expect("ensure readable");
        assert_eq!((readable.width, readable.height), (1080, 1900));

        let sharpest = mgr
            .resize_for_session_with_clarity(
                "s1",
                Some(VirtualDisplayPreset::Phone),
                Some(VirtualDisplayClarity::Sharpest),
                None,
                None,
                None,
            )
            .expect("resize sharpest");
        assert_eq!((sharpest.width, sharpest.height), (1320, 2322));
        assert_eq!(sharpest.scale_factor, 2.0);
    }

    #[test]
    fn reprobe_and_probe_setup_diagnostics_behave_correctly_in_simulated_and_fallback_modes() {
        let cap = Arc::new(SyntheticCaptureBackend::new());

        // Simulated mode: reprobe returns false and keeps Simulated mode.
        let sim = VirtualDisplayManager::new(cap.clone(), true);
        assert!(!sim.reprobe());
        let sim_diag = sim.probe_setup_diagnostics();
        assert!(!sim_diag.parsec_vdd_ready);
        assert!(!sim_diag.mtt_vdd_ready);
        assert!(!sim_diag.mtt_vdd_installed);
        assert!(sim_diag.companion_displays.is_empty());

        // CompanionFallback with fake_capture=true: reprobe never probes hardware drivers.
        let fallback = VirtualDisplayManager::new_with_capture_mode(cap.clone(), false, true);
        assert_eq!(fallback.current_mode(), VdBackendMode::CompanionFallback);
        assert!(!fallback.reprobe());
        let diag_empty = fallback.probe_setup_diagnostics();
        assert!(!diag_empty.parsec_vdd_ready);
        assert!(!diag_empty.mtt_vdd_ready);
        assert!(!diag_empty.mtt_vdd_installed);
        assert!(diag_empty.companion_displays.is_empty());

        // Companion displays present in capture backend are surfaced in diagnostics.
        cap.upsert_virtual_display(DisplayInfo {
            id: "snug-1".to_string(),
            name: "Snug Virtual Display".to_string(),
            x: 1920,
            y: 0,
            width: 1080,
            height: 1900,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        });
        let diag_with_companion = fallback.probe_setup_diagnostics();
        assert_eq!(diag_with_companion.companion_displays.len(), 1);
        assert_eq!(diag_with_companion.companion_displays[0].id, "snug-1");
    }

    #[test]
    fn wait_for_mtt_pipe_after_reload_waits_for_recovery_and_times_out_cleanly() {
        use std::cell::Cell;

        let sleeps = Cell::new(0u64);
        let probes = Cell::new(0u32);
        let recovered = wait_for_mtt_pipe_after_reload_with(
            || {
                let n = probes.get();
                probes.set(n + 1);
                n >= 5
            },
            |d| sleeps.set(sleeps.get() + d.as_millis() as u64),
        );
        assert!(recovered);
        // 250ms initial settle + 5 * 100ms polls = 750ms
        assert_eq!(sleeps.get(), 750);

        let sleeps_timeout = Cell::new(0u64);
        let timed_out = wait_for_mtt_pipe_after_reload_with(
            || false,
            |d| sleeps_timeout.set(sleeps_timeout.get() + d.as_millis() as u64),
        );
        assert!(!timed_out);
        assert!(sleeps_timeout.get() >= 3_000);
    }

    #[test]
    fn evaluate_vdd_reprobe_covers_discovery_stale_recovery_and_downgrade() {
        assert_eq!(
            evaluate_vdd_reprobe(false, false, true, false),
            VddReprobeAction::PromoteToVdd
        );
        assert_eq!(
            evaluate_vdd_reprobe(false, false, false, false),
            VddReprobeAction::NoChange
        );
        assert_eq!(
            evaluate_vdd_reprobe(true, true, true, false),
            VddReprobeAction::NoChange
        );
        assert_eq!(
            evaluate_vdd_reprobe(true, false, true, true),
            VddReprobeAction::RefreshVddPath
        );
        assert_eq!(
            evaluate_vdd_reprobe(true, false, false, false),
            VddReprobeAction::DowngradeToFallback
        );
        assert_eq!(
            evaluate_vdd_reprobe(true, false, false, true),
            VddReprobeAction::NoChange
        );
    }

    #[test]
    fn select_companion_displays_falls_back_to_primary_virtual_display_without_matching_physical() {
        let physical_primary = DisplayInfo {
            id: r"\\.\DISPLAY1".to_string(),
            name: "Generic PnP Monitor".to_string(),
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.5,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        };
        let virtual_primary = DisplayInfo {
            id: r"\\.\DISPLAY2".to_string(),
            name: "Parsec Virtual Display Adapter".to_string(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            primary: true,
            is_virtual: Some(true),
            preset: None,
        };
        let virtual_secondary = DisplayInfo {
            id: r"\\.\DISPLAY3".to_string(),
            name: "Virtual Display Driver".to_string(),
            x: 1920,
            y: 0,
            width: 1080,
            height: 1920,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        };

        // Physical primary is never matched.
        assert!(select_companion_displays(std::slice::from_ref(&physical_primary)).is_empty());

        // Headless host where virtual display became primary is still matched.
        let primary_only = select_companion_displays(std::slice::from_ref(&virtual_primary));
        assert_eq!(primary_only.len(), 1);
        assert_eq!(primary_only[0].id, r"\\.\DISPLAY2");

        // When both primary and non-primary virtual displays exist, prefer non-primary.
        let both = select_companion_displays(&[virtual_primary, virtual_secondary]);
        assert_eq!(both.len(), 1);
        assert_eq!(both[0].id, r"\\.\DISPLAY3");
    }

    #[test]
    fn ensure_result_reports_driver_not_installed_and_max_displays_reached() {
        let cap = Arc::new(SyntheticCaptureBackend::new());
        let fallback = VirtualDisplayManager::new_with_capture_mode(cap.clone(), false, true);
        assert_eq!(
            fallback.ensure_for_session_with_clarity_result(
                "s-no-driver",
                Some(VirtualDisplayPreset::Phone),
                None,
                None,
                None,
                None,
            ),
            Err(VirtualDisplayError::DriverNotInstalled)
        );

        let sim = VirtualDisplayManager::new(cap, true);
        for i in 0..MAX_VIRTUAL_DISPLAYS {
            assert!(sim
                .ensure_for_session_with_clarity_result(
                    &format!("s-{i}"),
                    Some(VirtualDisplayPreset::Desktop),
                    None,
                    None,
                    None,
                    None,
                )
                .is_ok());
        }
        assert_eq!(
            sim.ensure_for_session_with_clarity_result(
                "s-over",
                Some(VirtualDisplayPreset::Desktop),
                None,
                None,
                None,
                None,
            ),
            Err(VirtualDisplayError::MaxDisplaysReached)
        );
    }
}
