pub mod fake;
pub mod keymap;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(target_os = "linux", test))]
pub mod linux_uinput;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub mod macos_pen;
pub mod tracker;
#[cfg(windows)]
pub mod win32;
#[cfg(any(windows, test))]
pub mod win32_pen;
pub mod win32_routing;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iwr_protocol::{DisplayInfo, Platform, SpecialAction};
use serde::{Deserialize, Serialize};

pub use fake::{FakeInputBackend, RecordedInputOp};
pub use iwr_protocol::PenPhase;
pub use keymap::{
    build_win32_text_strokes_with, chunk_utf16_preserving_surrogates, dom_code_to_evdev,
    dom_code_to_macos, dom_code_to_win32, dom_code_to_x11, encode_ascii_vk_chord,
    is_supported_code, segment_text, special_action_chord, truncate_text_chars, AsciiVkChord,
    TextSegment, Win32CharEncoding, Win32KeyStroke, WinKeyMapping, MAX_TYPE_TEXT_CHARS,
    WIN32_CAPS_LOCK_SCAN, WIN32_SHIFT_LEFT_SCAN, WIN32_VK_CAPITAL, WIN32_VK_SHIFT,
};
#[cfg(any(target_os = "linux", test))]
pub use linux_uinput::{
    encode_input_event_le, frame_abs_motion, frame_dom_key, frame_evdev_key, frame_mouse_button,
    frame_rel_motion, frame_wheel_notches, make_input_event, mouse_button_to_evdev,
    normalize_uinput_axis, syn_report_event, LinuxInputEvent, UINPUT_ABS_MAX,
};
pub use tracker::TrackedInputDispatcher;
pub use win32_routing::Win32InputDiagEvent;

/// Magic `kCGEventSourceUserData` tag stamped on synthetic macOS events posted by `iwr-input`
/// so local physical-keyboard detectors (e.g., Privacy Curtain emergency exit) ignore them.
pub const IWR_INJECTED_EVENT_MAGIC: i64 = 0x4957_524D_5F49_4E4A;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WheelAccumulator {
    rem_x: i64,
    rem_y: i64,
}

impl WheelAccumulator {
    pub const fn new() -> Self {
        Self { rem_x: 0, rem_y: 0 }
    }

    pub const fn rem_x(&self) -> i64 {
        self.rem_x
    }

    pub const fn rem_y(&self) -> i64 {
        self.rem_y
    }

    pub fn accumulate_scaled(
        &mut self,
        dx: i32,
        dy: i32,
        scale_num: i32,
        divisor: i32,
    ) -> (i32, i32) {
        let div = i64::from(divisor.max(1));
        let num = i64::from(scale_num);
        let total_x = self.rem_x.saturating_add(i64::from(dx).saturating_mul(num));
        let total_y = self.rem_y.saturating_add(i64::from(dy).saturating_mul(num));
        let step_x = (total_x / div).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let step_y = (total_y / div).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        self.rem_x = total_x % div;
        self.rem_y = total_y % div;
        (step_x, step_y)
    }

    pub fn accumulate_notches(&mut self, dx: i32, dy: i32) -> (i32, i32) {
        self.accumulate_scaled(dx, dy, 1, 120)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DisplayBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl DisplayBounds {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_display_info(info: &DisplayInfo) -> Self {
        Self {
            x: info.x,
            y: info.y,
            width: i32::try_from(info.width).unwrap_or(i32::MAX),
            height: i32::try_from(info.height).unwrap_or(i32::MAX),
        }
    }

    pub fn from_display_info_for_platform(info: &DisplayInfo, platform: Platform) -> Self {
        match platform {
            Platform::Macos => {
                let scale = if info.scale_factor.is_finite() {
                    info.scale_factor.clamp(1.0, 4.0)
                } else {
                    1.0
                };
                Self {
                    x: info.x,
                    y: info.y,
                    width: (f64::from(info.width) / scale)
                        .round()
                        .clamp(1.0, f64::from(i32::MAX)) as i32,
                    height: (f64::from(info.height) / scale)
                        .round()
                        .clamp(1.0, f64::from(i32::MAX)) as i32,
                }
            }
            _ => Self::from_display_info(info),
        }
    }

    pub fn union_of(displays: &[DisplayBounds]) -> Self {
        let Some(first) = displays.first().copied() else {
            return Self::default();
        };
        let mut min_x = i64::from(first.x);
        let mut min_y = i64::from(first.y);
        let mut max_x = i64::from(first.x) + i64::from(first.width.max(0));
        let mut max_y = i64::from(first.y) + i64::from(first.height.max(0));
        for d in &displays[1..] {
            min_x = min_x.min(i64::from(d.x));
            min_y = min_y.min(i64::from(d.y));
            max_x = max_x.max(i64::from(d.x) + i64::from(d.width.max(0)));
            max_y = max_y.max(i64::from(d.y) + i64::from(d.height.max(0)));
        }
        Self {
            x: min_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            y: min_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            width: (max_x - min_x).clamp(0, i64::from(i32::MAX)) as i32,
            height: (max_y - min_y).clamp(0, i64::from(i32::MAX)) as i32,
        }
    }
}

pub const CG_EVENT_FLAG_MASK_ALPHA_SHIFT: u64 = 0x0001_0000;
pub const CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
pub const CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
pub const CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
pub const CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;
pub const CG_EVENT_FLAG_MASK_NUMERIC_PAD: u64 = 0x0020_0000;
pub const CG_EVENT_FLAG_MASK_SECONDARY_FN: u64 = 0x0080_0000;
pub const CG_EVENT_FLAG_MASK_NON_COALESCED: u64 = 0x0000_0100;

/// Device-dependent left/right modifier bits (`IOKit/hidsystem/IOLLEvent.h`).
pub const NX_DEVICE_LCTL_KEY_MASK: u64 = 0x0000_0001;
pub const NX_DEVICE_LSHIFT_KEY_MASK: u64 = 0x0000_0002;
pub const NX_DEVICE_RSHIFT_KEY_MASK: u64 = 0x0000_0004;
pub const NX_DEVICE_LCMD_KEY_MASK: u64 = 0x0000_0008;
pub const NX_DEVICE_RCMD_KEY_MASK: u64 = 0x0000_0010;
pub const NX_DEVICE_LALT_KEY_MASK: u64 = 0x0000_0020;
pub const NX_DEVICE_RALT_KEY_MASK: u64 = 0x0000_0040;
pub const NX_DEVICE_RCTL_KEY_MASK: u64 = 0x0000_2000;

/// Hardware key-class flags macOS WindowServer / symbolic hotkeys expect on navigation,
/// arrow, function, and numpad events (e.g. `Ctrl+Arrow` for Spaces / Mission Control).
pub fn macos_extra_key_flags(code: &str) -> u64 {
    match code {
        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" => {
            CG_EVENT_FLAG_MASK_NUMERIC_PAD | CG_EVENT_FLAG_MASK_SECONDARY_FN
        }
        "Home"
        | "End"
        | "PageUp"
        | "PageDown"
        | "Delete"
        | "Insert"
        | "F1"
        | "F2"
        | "F3"
        | "F4"
        | "F5"
        | "F6"
        | "F7"
        | "F8"
        | "F9"
        | "F10"
        | "F11"
        | "F12"
        | "F13"
        | "F14"
        | "F15"
        | "F16"
        | "F17"
        | "F18"
        | "F19"
        | "F20" => CG_EVENT_FLAG_MASK_SECONDARY_FN,
        "Numpad0"
        | "Numpad1"
        | "Numpad2"
        | "Numpad3"
        | "Numpad4"
        | "Numpad5"
        | "Numpad6"
        | "Numpad7"
        | "Numpad8"
        | "Numpad9"
        | "NumpadDecimal"
        | "NumpadEnter"
        | "NumpadAdd"
        | "NumpadSubtract"
        | "NumpadMultiply"
        | "NumpadDivide"
        | "NumpadEqual"
        | "NumpadComma" => CG_EVENT_FLAG_MASK_NUMERIC_PAD,
        _ => 0,
    }
}

/// Realistic key-down/up dwell duration for synthesized OS shortcut chords (`special()`),
/// preventing Dock (macOS `Cmd+Tab`) and DWM (Windows `Alt+Tab`) from dropping 0 ms bursts.
pub const SPECIAL_CHORD_DWELL: Duration = Duration::from_millis(25);
pub const SPECIAL_MODIFIER_SETTLE: Duration = Duration::from_millis(12);

pub fn macos_accessibility_permitted() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::accessibility_permitted()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn macos_request_accessibility() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::request_accessibility()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn is_macos_modifier_code(code: &str) -> bool {
    matches!(
        code,
        "ShiftLeft"
            | "ShiftRight"
            | "ControlLeft"
            | "ControlRight"
            | "AltLeft"
            | "AltRight"
            | "MetaLeft"
            | "MetaRight"
            | "CapsLock"
    )
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MacModifierFlags {
    held_mask: u8,
    caps_lock: bool,
}

impl MacModifierFlags {
    const SHIFT_LEFT: u8 = 1 << 0;
    const SHIFT_RIGHT: u8 = 1 << 1;
    const CONTROL_LEFT: u8 = 1 << 2;
    const CONTROL_RIGHT: u8 = 1 << 3;
    const ALT_LEFT: u8 = 1 << 4;
    const ALT_RIGHT: u8 = 1 << 5;
    const META_LEFT: u8 = 1 << 6;
    const META_RIGHT: u8 = 1 << 7;

    pub const fn new() -> Self {
        Self {
            held_mask: 0,
            caps_lock: false,
        }
    }

    pub fn update(&mut self, code: &str, down: bool) -> u64 {
        if code == "CapsLock" {
            if down {
                self.caps_lock = !self.caps_lock;
            }
            return self.flags();
        }
        let bit = match code {
            "ShiftLeft" => Self::SHIFT_LEFT,
            "ShiftRight" => Self::SHIFT_RIGHT,
            "ControlLeft" => Self::CONTROL_LEFT,
            "ControlRight" => Self::CONTROL_RIGHT,
            "AltLeft" => Self::ALT_LEFT,
            "AltRight" => Self::ALT_RIGHT,
            "MetaLeft" => Self::META_LEFT,
            "MetaRight" => Self::META_RIGHT,
            _ => return self.flags(),
        };
        if down {
            self.held_mask |= bit;
        } else {
            self.held_mask &= !bit;
        }
        self.flags()
    }

    pub const fn flags(&self) -> u64 {
        let mut out = CG_EVENT_FLAG_MASK_NON_COALESCED;
        if self.caps_lock {
            out |= CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
        }
        if (self.held_mask & Self::SHIFT_LEFT) != 0 {
            out |= CG_EVENT_FLAG_MASK_SHIFT | NX_DEVICE_LSHIFT_KEY_MASK;
        }
        if (self.held_mask & Self::SHIFT_RIGHT) != 0 {
            out |= CG_EVENT_FLAG_MASK_SHIFT | NX_DEVICE_RSHIFT_KEY_MASK;
        }
        if (self.held_mask & Self::CONTROL_LEFT) != 0 {
            out |= CG_EVENT_FLAG_MASK_CONTROL | NX_DEVICE_LCTL_KEY_MASK;
        }
        if (self.held_mask & Self::CONTROL_RIGHT) != 0 {
            out |= CG_EVENT_FLAG_MASK_CONTROL | NX_DEVICE_RCTL_KEY_MASK;
        }
        if (self.held_mask & Self::ALT_LEFT) != 0 {
            out |= CG_EVENT_FLAG_MASK_ALTERNATE | NX_DEVICE_LALT_KEY_MASK;
        }
        if (self.held_mask & Self::ALT_RIGHT) != 0 {
            out |= CG_EVENT_FLAG_MASK_ALTERNATE | NX_DEVICE_RALT_KEY_MASK;
        }
        if (self.held_mask & Self::META_LEFT) != 0 {
            out |= CG_EVENT_FLAG_MASK_COMMAND | NX_DEVICE_LCMD_KEY_MASK;
        }
        if (self.held_mask & Self::META_RIGHT) != 0 {
            out |= CG_EVENT_FLAG_MASK_COMMAND | NX_DEVICE_RCMD_KEY_MASK;
        }
        out
    }

    pub fn flags_for_key(&self, code: &str) -> u64 {
        self.flags() | macos_extra_key_flags(code)
    }

    pub fn reset(&mut self) {
        self.held_mask = 0;
        self.caps_lock = false;
    }

    pub fn reset_caps_lock(&mut self) {
        self.caps_lock = false;
    }

    pub fn take_caps_lock(&mut self) -> bool {
        core::mem::replace(&mut self.caps_lock, false)
    }
}

#[derive(Debug, Clone)]
pub struct MacClickTracker {
    last_down: Option<(u8, f64, f64, Instant)>,
    click_state: i64,
}

impl Default for MacClickTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl MacClickTracker {
    pub const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(450);
    pub const MULTI_CLICK_MAX_DISTANCE: f64 = 6.0;

    pub const fn new() -> Self {
        Self {
            last_down: None,
            click_state: 1,
        }
    }

    pub fn on_mouse_down(&mut self, button: u8, x: f64, y: f64, now: Instant) -> i64 {
        let next = match self.last_down {
            Some((prev_btn, prev_x, prev_y, prev_at))
                if prev_btn == button
                    && now.saturating_duration_since(prev_at) <= Self::MULTI_CLICK_INTERVAL
                    && (x - prev_x).hypot(y - prev_y) <= Self::MULTI_CLICK_MAX_DISTANCE =>
            {
                (self.click_state + 1).min(3)
            }
            _ => 1,
        };
        self.last_down = Some((button, x, y, now));
        self.click_state = next;
        next
    }

    pub fn current_click_state(&self) -> i64 {
        self.click_state.max(1)
    }

    pub fn click_state_for_button(&self, button: u8) -> i64 {
        match self.last_down {
            Some((prev_btn, _, _, _)) if prev_btn == button => self.click_state.max(1),
            _ => 1,
        }
    }

    pub fn reset(&mut self) {
        self.last_down = None;
        self.click_state = 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PenSample {
    pub phase: PenPhase,
    pub x: i32,
    pub y: i32,
    pub pressure: f32,
    pub tilt_x: i8,
    pub tilt_y: i8,
    pub twist: u16,
    pub eraser: bool,
    pub barrel: bool,
}

pub trait InputBackend: Send + Sync {
    fn move_abs(&self, x: i32, y: i32, virtual_bounds: DisplayBounds);
    fn move_rel(&self, dx: i32, dy: i32);
    fn move_rel_clamped(
        &self,
        dx: i32,
        dy: i32,
        clamp_bounds: Option<DisplayBounds>,
        virtual_bounds: DisplayBounds,
    ) {
        let _ = (clamp_bounds, virtual_bounds);
        self.move_rel(dx, dy);
    }
    fn mouse_button(&self, button: u8, down: bool);
    fn wheel(&self, dx: i32, dy: i32);
    fn key(&self, code: &str, down: bool);
    fn type_text(&self, text: &str);

    fn pen_event(&self, sample: PenSample, display: DisplayBounds, virtual_bounds: DisplayBounds) {
        let _ = display;
        let button = if sample.barrel { 2 } else { 0 };
        match sample.phase {
            PenPhase::Hover | PenPhase::Move => {
                self.move_abs(sample.x, sample.y, virtual_bounds);
            }
            PenPhase::Down => {
                self.move_abs(sample.x, sample.y, virtual_bounds);
                self.mouse_button(button, true);
            }
            PenPhase::Up | PenPhase::Cancel => {
                self.mouse_button(button, false);
            }
        }
    }

    fn special(&self, action: SpecialAction) {
        let chord = special_action_chord(Platform::current(), action);
        emit_paced_special_chord(
            chord,
            |code, down| self.key(code, down),
            std::thread::sleep,
        );
    }

    /// Resets transient lock-key / modifier state on session reset or full release.
    fn reset_caps_lock(&self) {}

    /// Ensures host CapsLock is toggled OFF before entering case-sensitive credentials.
    fn ensure_caps_lock_off(&self) {}

    /// Resets all cached backend modifier/button/click state when no active sessions remain.
    fn reset_state(&self) {}
}

/// Emits a `SpecialAction` key chord with realistic modifier settle and key-down dwell pacing
/// so OS switchers (macOS Dock `Cmd+Tab`, Windows DWM `Alt+Tab`, Spotlight) reliably commit.
pub fn emit_paced_special_chord<FKey, FSleep>(
    chord: &[&str],
    mut emit_key: FKey,
    mut sleep: FSleep,
) where
    FKey: FnMut(&str, bool),
    FSleep: FnMut(Duration),
{
    if chord.is_empty() {
        return;
    }
    if chord.len() == 1 {
        emit_key(chord[0], true);
        sleep(SPECIAL_CHORD_DWELL);
        emit_key(chord[0], false);
        return;
    }
    let (modifiers, primary) = chord.split_at(chord.len() - 1);
    let primary_code = primary[0];
    for &code in modifiers {
        emit_key(code, true);
    }
    sleep(SPECIAL_MODIFIER_SETTLE);
    emit_key(primary_code, true);
    sleep(SPECIAL_CHORD_DWELL);
    emit_key(primary_code, false);
    sleep(SPECIAL_MODIFIER_SETTLE);
    for &code in modifiers.iter().rev() {
        emit_key(code, false);
    }
}

pub fn clamp_point_to_bounds(x: i32, y: i32, bounds: DisplayBounds) -> (i32, i32) {
    if bounds.width <= 0 || bounds.height <= 0 {
        return (x, y);
    }
    let max_x = bounds.x.saturating_add(bounds.width - 1);
    let max_y = bounds.y.saturating_add(bounds.height - 1);
    (x.clamp(bounds.x, max_x), y.clamp(bounds.y, max_y))
}

pub fn clamp_relative_step(
    cur_x: i32,
    cur_y: i32,
    dx: i32,
    dy: i32,
    bounds: DisplayBounds,
) -> (i32, i32) {
    let (sx, sy) = clamp_point_to_bounds(cur_x, cur_y, bounds);
    let nx = sx.saturating_add(dx);
    let ny = sy.saturating_add(dy);
    clamp_point_to_bounds(nx, ny, bounds)
}

pub fn point_inside_bounds(x: i32, y: i32, bounds: DisplayBounds) -> bool {
    if bounds.width <= 0 || bounds.height <= 0 {
        return false;
    }
    let max_x = bounds.x.saturating_add(bounds.width);
    let max_y = bounds.y.saturating_add(bounds.height);
    x >= bounds.x && x < max_x && y >= bounds.y && y < max_y
}

pub fn normalize_win32_axis(pixel: i32, origin: i32, span: i32) -> i32 {
    if span <= 1 {
        return 0;
    }
    let span64 = i64::from(span);
    let offset = (i64::from(pixel) - i64::from(origin)).clamp(0, span64 - 1);
    if offset == 0 {
        return 0;
    }
    if offset == span64 - 1 {
        return 65535;
    }
    (((offset * 65536) + (span64 - 1)) / span64).clamp(0, 65535) as i32
}

pub fn create_input_backend(fake: bool, fake_log_path: Option<PathBuf>) -> Arc<dyn InputBackend> {
    let env_log = std::env::var_os("IWR_FAKE_INPUT_LOG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let env_fake = std::env::var("IWR_FAKE_INPUT")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
        .unwrap_or(false);
    let resolved_log = fake_log_path.or(env_log);
    if fake || env_fake || resolved_log.is_some() {
        return Arc::new(FakeInputBackend::with_log_path(resolved_log));
    }
    #[cfg(windows)]
    {
        Arc::new(win32::Win32InputBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosInputBackend::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux::LinuxInputBackend::new())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Arc::new(FakeInputBackend::with_log_path(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iwr_protocol::InputEvent;

    #[test]
    fn keymap_maps_dom_codes_to_win32_macos_and_linux_x11() {
        assert_eq!(
            dom_code_to_win32("KeyA"),
            Some(WinKeyMapping {
                scan: 0x1e,
                extended: false
            })
        );
        assert_eq!(dom_code_to_macos("KeyA"), Some(0x00));
        assert_eq!(dom_code_to_x11("KeyA"), Some(38));

        assert_eq!(
            dom_code_to_win32("Enter"),
            Some(WinKeyMapping {
                scan: 0x1c,
                extended: false
            })
        );
        assert_eq!(dom_code_to_macos("Enter"), Some(0x24));
        assert_eq!(dom_code_to_x11("Enter"), Some(36));

        assert_eq!(
            dom_code_to_win32("ArrowUp"),
            Some(WinKeyMapping {
                scan: 0x48,
                extended: true
            })
        );
        assert_eq!(dom_code_to_macos("ArrowUp"), Some(0x7e));
        assert_eq!(dom_code_to_x11("ArrowUp"), Some(111));

        assert_eq!(
            dom_code_to_win32("ControlLeft"),
            Some(WinKeyMapping {
                scan: 0x1d,
                extended: false
            })
        );
        assert_eq!(
            dom_code_to_win32("ControlRight"),
            Some(WinKeyMapping {
                scan: 0x1d,
                extended: true
            })
        );
        assert_eq!(
            dom_code_to_win32("MetaLeft"),
            Some(WinKeyMapping {
                scan: 0x5b,
                extended: true
            })
        );
        assert_eq!(dom_code_to_macos("MetaLeft"), Some(0x37));
        assert_eq!(dom_code_to_x11("MetaLeft"), Some(133));

        for f in 1..=12 {
            let code = format!("F{f}");
            assert!(
                dom_code_to_win32(&code).is_some(),
                "{code} missing Win32 mapping"
            );
            assert!(
                dom_code_to_macos(&code).is_some(),
                "{code} missing macOS mapping"
            );
            assert!(
                dom_code_to_x11(&code).is_some(),
                "{code} missing Linux X11 mapping"
            );
        }
    }

    #[test]
    fn normalize_win32_axis_round_trips_single_and_negative_origin_multi_monitor_spans() {
        for &span in &[1920i32, 2560, 3840] {
            assert_eq!(normalize_win32_axis(0, 0, span), 0);
            assert_eq!(normalize_win32_axis(span - 1, 0, span), 65535);
            for px in 0..span {
                let norm = normalize_win32_axis(px, 0, span);
                assert!(
                    (0..=65535).contains(&norm),
                    "norm {norm} out of [0, 65535] for px={px}"
                );
                let reconstructed = ((i64::from(norm) * i64::from(span)) >> 16) as i32;
                assert_eq!(
                    reconstructed, px,
                    "off-by-one at px={px} for span={span} (norm={norm})"
                );
            }
        }

        let origin = -1920;
        let span = 4480;
        assert_eq!(normalize_win32_axis(-1920, origin, span), 0);
        assert_eq!(normalize_win32_axis(2559, origin, span), 65535);
        for px in origin..(origin + span) {
            let norm = normalize_win32_axis(px, origin, span);
            let reconstructed = origin + (((i64::from(norm) * i64::from(span)) >> 16) as i32);
            assert_eq!(
                reconstructed, px,
                "negative-origin off-by-one at px={px} (norm={norm})"
            );
        }
    }

    #[test]
    fn wheel_accumulator_preserves_sub_notch_and_sub_pixel_remainders() {
        let mut acc = WheelAccumulator::new();
        let mut total_notches_y = 0;
        for _ in 0..6 {
            let (nx, ny) = acc.accumulate_notches(0, 25);
            assert_eq!(nx, 0);
            total_notches_y += ny;
        }
        assert_eq!(
            total_notches_y, 1,
            "six dy=25 events (150 units) must emit exactly one 120-unit notch"
        );
        assert_eq!(acc.rem_y(), 30, "remaining 30 units must stay buffered");

        // Negative direction and macOS pixel scaling (40 px per 120 units).
        let mut mac_acc = WheelAccumulator::new();
        let mut total_px = 0;
        for _ in 0..3 {
            let (_, py) = mac_acc.accumulate_scaled(0, 2, 40, 120);
            total_px += py;
        }
        assert_eq!(total_px, 2);
        assert_eq!(mac_acc.rem_y(), 0);
    }

    #[test]
    fn utf16_chunker_never_splits_surrogate_pairs_and_type_text_caps_length() {
        // 19 BMP chars + 1 astral emoji (2 UTF-16 code units at indices 19..21).
        let s = format!("{}🚀", "a".repeat(19));
        let utf16: Vec<u16> = s.encode_utf16().collect();
        assert_eq!(utf16.len(), 21);
        let chunks = chunk_utf16_preserving_surrogates(&utf16, 20);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 19, "must back off before high surrogate");
        assert_eq!(chunks[1], &[0xd83d, 0xde80], "surrogate pair stays intact");

        let huge = "x".repeat(MAX_TYPE_TEXT_CHARS + 500);
        assert_eq!(
            truncate_text_chars(&huge, MAX_TYPE_TEXT_CHARS)
                .chars()
                .count(),
            MAX_TYPE_TEXT_CHARS
        );
    }

    #[test]
    fn tracked_dispatcher_isolates_session_key_and_button_releases_and_logs_jsonl() {
        let tmp_log = std::env::temp_dir().join(format!(
            "iwr-fake-input-test-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let fake = Arc::new(FakeInputBackend::with_log_path(Some(tmp_log.clone())));
        let dispatcher = TrackedInputDispatcher::new(fake.clone());

        let disp = DisplayBounds::new(1920, 0, 1280, 720);
        let virt = DisplayBounds::new(0, 0, 3200, 1080);

        dispatcher.inject(
            "sess-a",
            disp,
            virt,
            &InputEvent::MouseMove { x: 0.5, y: 0.5 },
        );
        dispatcher.inject(
            "sess-a",
            disp,
            virt,
            &InputEvent::KeyDown {
                code: "ShiftLeft".into(),
            },
        );
        dispatcher.inject("sess-a", disp, virt, &InputEvent::MouseDown { b: 0 });

        dispatcher.inject(
            "sess-b",
            disp,
            virt,
            &InputEvent::KeyDown {
                code: "ControlLeft".into(),
            },
        );
        dispatcher.inject("sess-b", disp, virt, &InputEvent::MouseDown { b: 2 });

        fake.clear();

        dispatcher.release_session("sess-a");
        let released_a = fake.ops();
        assert!(released_a.contains(&RecordedInputOp::Key {
            code: "ShiftLeft".into(),
            down: false
        }));
        assert!(released_a.contains(&RecordedInputOp::MouseButton {
            button: 0,
            down: false
        }));
        assert!(
            !released_a.iter().any(|op| matches!(
                op,
                RecordedInputOp::Key { code, down: false } if code == "ControlLeft"
            )),
            "sess-b's ControlLeft must remain held when sess-a disconnects"
        );
        assert!(
            !released_a.contains(&RecordedInputOp::MouseButton {
                button: 2,
                down: false
            }),
            "sess-b's right button must remain held when sess-a disconnects"
        );

        fake.clear();

        dispatcher.inject("sess-b", disp, virt, &InputEvent::Reset);
        let released_b = fake.ops();
        assert!(released_b.contains(&RecordedInputOp::Key {
            code: "ControlLeft".into(),
            down: false
        }));
        assert!(released_b.contains(&RecordedInputOp::MouseButton {
            button: 2,
            down: false
        }));

        // Oversized TypeText payloads are truncated cleanly to MAX_TYPE_TEXT_CHARS.
        fake.clear();
        dispatcher.inject(
            "sess-b",
            disp,
            virt,
            &InputEvent::TypeText {
                text: "z".repeat(MAX_TYPE_TEXT_CHARS + 128),
            },
        );
        let typed = fake.ops();
        assert_eq!(
            typed,
            vec![RecordedInputOp::TypeText {
                text: "z".repeat(MAX_TYPE_TEXT_CHARS)
            }]
        );

        let jsonl = std::fs::read_to_string(&tmp_log).expect("read fake input JSONL log");
        let _ = std::fs::remove_file(&tmp_log);
        let lines: Vec<RecordedInputOp> = jsonl
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid RecordedInputOp JSONL"))
            .collect();
        assert!(
            lines.len() >= 8,
            "JSONL log must record all injected and released ops"
        );
    }

    #[test]
    fn display_bounds_from_display_info_for_platform_scales_retina_on_macos_only() {
        let retina_2x = DisplayInfo {
            id: "cg-1".to_string(),
            name: "Built-in Display".to_string(),
            x: 0,
            y: 0,
            width: 3024,
            height: 1964,
            scale_factor: 2.0,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        };
        assert_eq!(
            DisplayBounds::from_display_info_for_platform(&retina_2x, Platform::Macos),
            DisplayBounds::new(0, 0, 1512, 982)
        );
        assert_eq!(
            DisplayBounds::from_display_info_for_platform(&retina_2x, Platform::Windows),
            DisplayBounds::new(0, 0, 3024, 1964)
        );
        assert_eq!(
            DisplayBounds::from_display_info_for_platform(&retina_2x, Platform::Linux),
            DisplayBounds::new(0, 0, 3024, 1964)
        );

        let retina_3x_snug = DisplayInfo {
            id: "cg-42".to_string(),
            name: "Snug".to_string(),
            x: 1512,
            y: 0,
            width: 1179,
            height: 2556,
            scale_factor: 3.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        };
        assert_eq!(
            DisplayBounds::from_display_info_for_platform(&retina_3x_snug, Platform::Macos),
            DisplayBounds::new(1512, 0, 393, 852)
        );

        let win_dpi_150 = DisplayInfo {
            id: r"\\.\DISPLAY1".to_string(),
            name: "Monitor 1".to_string(),
            x: -2560,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.5,
            primary: false,
            is_virtual: Some(false),
            preset: None,
        };
        assert_eq!(
            DisplayBounds::from_display_info_for_platform(&win_dpi_150, Platform::Windows),
            DisplayBounds::new(-2560, 0, 2560, 1440)
        );

        // Non-finite or sub-1.0 scale_factor clamps safely to 1.0 on macOS
        let bad_scale = DisplayInfo {
            scale_factor: f64::NAN,
            ..retina_2x.clone()
        };
        assert_eq!(
            DisplayBounds::from_display_info_for_platform(&bad_scale, Platform::Macos),
            DisplayBounds::new(0, 0, 3024, 1964)
        );
        let low_scale = DisplayInfo {
            scale_factor: 0.25,
            ..retina_2x
        };
        assert_eq!(
            DisplayBounds::from_display_info_for_platform(&low_scale, Platform::Macos),
            DisplayBounds::new(0, 0, 3024, 1964)
        );
    }

    #[test]
    fn mac_modifier_flags_tracks_left_right_symmetry_and_shortcuts() {
        let mut mods = MacModifierFlags::new();
        assert_eq!(mods.flags(), CG_EVENT_FLAG_MASK_NON_COALESCED);

        // Holding both ShiftLeft and ShiftRight preserves Shift + per-side device masks
        assert_eq!(
            mods.update("ShiftLeft", true),
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_SHIFT | NX_DEVICE_LSHIFT_KEY_MASK
        );
        assert_eq!(
            mods.update("ShiftRight", true),
            CG_EVENT_FLAG_MASK_NON_COALESCED
                | CG_EVENT_FLAG_MASK_SHIFT
                | NX_DEVICE_LSHIFT_KEY_MASK
                | NX_DEVICE_RSHIFT_KEY_MASK
        );
        assert_eq!(
            mods.update("ShiftLeft", false),
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_SHIFT | NX_DEVICE_RSHIFT_KEY_MASK
        );
        assert_eq!(mods.update("ShiftRight", false), CG_EVENT_FLAG_MASK_NON_COALESCED);

        // Cmd+C sequence: MetaLeft down -> KeyC down/up keeps Command + left device flag -> MetaLeft up clears it
        let cmd_left =
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_COMMAND | NX_DEVICE_LCMD_KEY_MASK;
        assert_eq!(mods.update("MetaLeft", true), cmd_left);
        assert_eq!(mods.update("KeyC", true), cmd_left);
        assert_eq!(mods.update("KeyC", false), cmd_left);
        assert_eq!(mods.update("MetaLeft", false), CG_EVENT_FLAG_MASK_NON_COALESCED);

        // Shift+Alt+Control+Command combined and reset()
        mods.update("ShiftLeft", true);
        mods.update("ControlRight", true);
        mods.update("AltLeft", true);
        mods.update("MetaRight", true);
        assert_eq!(
            mods.flags(),
            CG_EVENT_FLAG_MASK_NON_COALESCED
                | CG_EVENT_FLAG_MASK_SHIFT
                | NX_DEVICE_LSHIFT_KEY_MASK
                | CG_EVENT_FLAG_MASK_CONTROL
                | NX_DEVICE_RCTL_KEY_MASK
                | CG_EVENT_FLAG_MASK_ALTERNATE
                | NX_DEVICE_LALT_KEY_MASK
                | CG_EVENT_FLAG_MASK_COMMAND
                | NX_DEVICE_RCMD_KEY_MASK
        );
        mods.reset();
        assert_eq!(mods.flags(), CG_EVENT_FLAG_MASK_NON_COALESCED);

        // Arrow keys include NumericPad + SecondaryFn (critical for macOS Ctrl+Arrow Mission Control / Spaces)
        mods.update("ControlLeft", true);
        for arrow in ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"] {
            assert_eq!(
                mods.flags_for_key(arrow),
                CG_EVENT_FLAG_MASK_NON_COALESCED
                    | CG_EVENT_FLAG_MASK_CONTROL
                    | NX_DEVICE_LCTL_KEY_MASK
                    | CG_EVENT_FLAG_MASK_NUMERIC_PAD
                    | CG_EVENT_FLAG_MASK_SECONDARY_FN,
                "{arrow} must carry NumericPad | SecondaryFn flags"
            );
        }
        // Function & nav keys include SecondaryFn; Numpad keys include NumericPad; regular keys add neither
        mods.reset();
        for fk in ["F1", "F11", "F12", "F20", "Home", "End", "PageUp", "PageDown", "Delete"] {
            assert_eq!(
                mods.flags_for_key(fk),
                CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_SECONDARY_FN
            );
        }
        assert_eq!(
            mods.flags_for_key("Numpad5"),
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_NUMERIC_PAD
        );
        assert_eq!(mods.flags_for_key("Tab"), CG_EVENT_FLAG_MASK_NON_COALESCED);

        // CapsLock toggles alpha-shift flag on key-down and clears on second key-down or reset
        assert_eq!(
            mods.update("CapsLock", true),
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_ALPHA_SHIFT
        );
        assert_eq!(
            mods.update("CapsLock", false),
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_ALPHA_SHIFT
        );
        assert_eq!(mods.update("CapsLock", true), CG_EVENT_FLAG_MASK_NON_COALESCED);
        assert_eq!(mods.update("CapsLock", false), CG_EVENT_FLAG_MASK_NON_COALESCED);
        assert!(is_macos_modifier_code("CapsLock"));
        assert!(is_macos_modifier_code("MetaLeft"));
        assert!(!is_macos_modifier_code("KeyA"));
    }

    #[test]
    fn emit_paced_special_chord_applies_nonzero_dwell_and_preserves_order() {
        let mut events: Vec<(String, bool)> = Vec::new();
        let mut sleeps: Vec<Duration> = Vec::new();
        emit_paced_special_chord(
            &["MetaLeft", "Tab"],
            |code, down| events.push((code.to_string(), down)),
            |d| sleeps.push(d),
        );
        assert_eq!(
            events,
            vec![
                ("MetaLeft".to_string(), true),
                ("Tab".to_string(), true),
                ("Tab".to_string(), false),
                ("MetaLeft".to_string(), false),
            ]
        );
        assert_eq!(
            sleeps,
            vec![
                SPECIAL_MODIFIER_SETTLE,
                SPECIAL_CHORD_DWELL,
                SPECIAL_MODIFIER_SETTLE,
            ]
        );
        assert!(SPECIAL_CHORD_DWELL >= Duration::from_millis(20));

        // Single-key chord (e.g. Win or F11) also holds for SPECIAL_CHORD_DWELL
        events.clear();
        sleeps.clear();
        emit_paced_special_chord(
            &["MetaLeft"],
            |code, down| events.push((code.to_string(), down)),
            |d| sleeps.push(d),
        );
        assert_eq!(
            events,
            vec![("MetaLeft".to_string(), true), ("MetaLeft".to_string(), false)]
        );
        assert_eq!(sleeps, vec![SPECIAL_CHORD_DWELL]);
    }

    #[test]
    fn mac_click_tracker_handles_single_double_triple_distance_button_and_timeout() {
        let mut tracker = MacClickTracker::new();
        let t0 = Instant::now();

        // Single -> double -> triple click within 450ms and <= 6pt
        assert_eq!(tracker.on_mouse_down(0, 100.0, 200.0, t0), 1);
        assert_eq!(tracker.click_state_for_button(0), 1);
        assert_eq!(tracker.click_state_for_button(2), 1);

        let t1 = t0 + Duration::from_millis(150);
        assert_eq!(tracker.on_mouse_down(0, 103.0, 204.0, t1), 2); // distance = 5.0 <= 6.0
        assert_eq!(tracker.current_click_state(), 2);
        assert_eq!(tracker.click_state_for_button(0), 2);

        let t2 = t1 + Duration::from_millis(200);
        assert_eq!(tracker.on_mouse_down(0, 103.0, 204.0, t2), 3);
        assert_eq!(tracker.current_click_state(), 3);

        // Distance > 6.0 logical points resets to 1
        let t3 = t2 + Duration::from_millis(100);
        assert_eq!(tracker.on_mouse_down(0, 110.0, 204.0, t3), 1);

        // Timeout > 450ms resets to 1
        let t4 = t3 + Duration::from_millis(451);
        assert_eq!(tracker.on_mouse_down(0, 110.0, 204.0, t4), 1);

        // Double click at exact boundary (450ms, distance 6.0) still increments
        let t5 = t4 + Duration::from_millis(450);
        assert_eq!(tracker.on_mouse_down(0, 116.0, 204.0, t5), 2);

        // Different button resets to 1
        let t6 = t5 + Duration::from_millis(50);
        assert_eq!(tracker.on_mouse_down(2, 116.0, 204.0, t6), 1);
        assert_eq!(tracker.click_state_for_button(2), 1);

        tracker.reset();
        assert_eq!(tracker.current_click_state(), 1);
    }

    #[test]
    fn clamp_point_to_bounds_and_point_inside_bounds_confine_cursor_to_virtual_display() {
        let virt = DisplayBounds::new(1920, 0, 1080, 1920);
        assert!(point_inside_bounds(1920, 0, virt));
        assert!(point_inside_bounds(2999, 1919, virt));
        assert!(!point_inside_bounds(1919, 500, virt));
        assert!(!point_inside_bounds(3000, 500, virt));
        assert!(!point_inside_bounds(2400, 1920, virt));

        assert_eq!(clamp_point_to_bounds(1850, -20, virt), (1920, 0));
        assert_eq!(clamp_point_to_bounds(3050, 2100, virt), (2999, 1919));
        assert_eq!(clamp_point_to_bounds(2460, 960, virt), (2460, 960));
    }

    #[test]
    fn clamp_relative_step_confines_motion_to_secondary_and_negative_bounds() {
        // Secondary monitor to the right: [1920, 3839] x [0, 1079]
        let secondary = DisplayBounds::new(1920, 0, 1920, 1080);
        // Inside move stays inside
        assert_eq!(
            clamp_relative_step(2000, 500, 100, -50, secondary),
            (2100, 450)
        );
        // Overshooting left/top/right/bottom clamps cleanly
        assert_eq!(
            clamp_relative_step(1930, 10, -50, -50, secondary),
            (1920, 0)
        );
        assert_eq!(
            clamp_relative_step(3800, 1070, 100, 100, secondary),
            (3839, 1079)
        );
        // Starting outside secondary monitor clamps start point first, then applies delta
        assert_eq!(
            clamp_relative_step(500, 500, 25, 10, secondary),
            (1945, 510)
        );
        assert_eq!(
            clamp_relative_step(500, 500, -25, 10, secondary),
            (1920, 510)
        );

        // Negative-origin monitor to the left/above: [-2560, -1] x [-1440, -1]
        let negative = DisplayBounds::new(-2560, -1440, 2560, 1440);
        assert_eq!(
            clamp_relative_step(-100, -100, 500, 500, negative),
            (-1, -1)
        );
        assert_eq!(
            clamp_relative_step(-2550, -1430, -500, -500, negative),
            (-2560, -1440)
        );
        assert_eq!(
            clamp_relative_step(100, 200, -40, -20, negative),
            (-41, -21)
        );
        // Saturating arithmetic never overflows on extreme deltas
        assert_eq!(
            clamp_relative_step(i32::MIN, i32::MAX, i32::MIN, i32::MAX, negative),
            (-2560, -1)
        );
    }

    struct FallbackRecorder(std::sync::Mutex<Vec<RecordedInputOp>>);

    impl InputBackend for FallbackRecorder {
        fn move_abs(&self, x: i32, y: i32, virtual_bounds: DisplayBounds) {
            self.0.lock().unwrap().push(RecordedInputOp::MoveAbs {
                x,
                y,
                virtual_bounds,
            });
        }
        fn move_rel(&self, dx: i32, dy: i32) {
            self.0
                .lock()
                .unwrap()
                .push(RecordedInputOp::MoveRel { dx, dy });
        }
        fn mouse_button(&self, button: u8, down: bool) {
            self.0
                .lock()
                .unwrap()
                .push(RecordedInputOp::MouseButton { button, down });
        }
        fn wheel(&self, dx: i32, dy: i32) {
            self.0
                .lock()
                .unwrap()
                .push(RecordedInputOp::Wheel { dx, dy });
        }
        fn key(&self, code: &str, down: bool) {
            self.0.lock().unwrap().push(RecordedInputOp::Key {
                code: code.to_string(),
                down,
            });
        }
        fn type_text(&self, text: &str) {
            self.0.lock().unwrap().push(RecordedInputOp::TypeText {
                text: text.to_string(),
            });
        }
    }

    #[test]
    fn default_pen_event_fallback_maps_phases_and_barrel_to_mouse_ops() {
        let rec = FallbackRecorder(std::sync::Mutex::new(Vec::new()));
        let disp = DisplayBounds::new(0, 0, 1920, 1080);
        let virt = DisplayBounds::new(0, 0, 1920, 1080);
        let mk = |phase, x, y, barrel| PenSample {
            phase,
            x,
            y,
            pressure: 0.7,
            tilt_x: 10,
            tilt_y: -10,
            twist: 45,
            eraser: false,
            barrel,
        };

        rec.pen_event(mk(PenPhase::Hover, 100, 200, false), disp, virt);
        rec.pen_event(mk(PenPhase::Down, 120, 220, false), disp, virt);
        rec.pen_event(mk(PenPhase::Move, 140, 240, false), disp, virt);
        rec.pen_event(mk(PenPhase::Up, 140, 240, false), disp, virt);
        rec.pen_event(mk(PenPhase::Down, 300, 400, true), disp, virt);
        rec.pen_event(mk(PenPhase::Cancel, 300, 400, true), disp, virt);

        let ops = rec.0.lock().unwrap().clone();
        assert_eq!(
            ops,
            vec![
                RecordedInputOp::MoveAbs {
                    x: 100,
                    y: 200,
                    virtual_bounds: virt
                },
                RecordedInputOp::MoveAbs {
                    x: 120,
                    y: 220,
                    virtual_bounds: virt
                },
                RecordedInputOp::MouseButton {
                    button: 0,
                    down: true
                },
                RecordedInputOp::MoveAbs {
                    x: 140,
                    y: 240,
                    virtual_bounds: virt
                },
                RecordedInputOp::MouseButton {
                    button: 0,
                    down: false
                },
                RecordedInputOp::MoveAbs {
                    x: 300,
                    y: 400,
                    virtual_bounds: virt
                },
                RecordedInputOp::MouseButton {
                    button: 2,
                    down: true
                },
                RecordedInputOp::MouseButton {
                    button: 2,
                    down: false
                },
            ]
        );
    }

    #[test]
    fn tracked_dispatcher_validates_clamps_and_auto_releases_active_pen_on_disconnect_and_reset() {
        let fake = Arc::new(FakeInputBackend::with_log_path(None));
        let dispatcher = TrackedInputDispatcher::new(fake.clone());
        let disp = DisplayBounds::new(1000, 200, 1001, 501);
        let virt = DisplayBounds::new(0, 0, 3000, 1200);

        // Non-finite coordinates or pressure must be dropped completely.
        for bad in [
            InputEvent::Pen {
                phase: PenPhase::Down,
                x: f64::NAN,
                y: 0.5,
                pressure: 0.5,
                tilt_x: 0,
                tilt_y: 0,
                twist: 0,
                eraser: false,
                barrel: false,
            },
            InputEvent::Pen {
                phase: PenPhase::Move,
                x: 0.5,
                y: f64::INFINITY,
                pressure: 0.5,
                tilt_x: 0,
                tilt_y: 0,
                twist: 0,
                eraser: false,
                barrel: false,
            },
            InputEvent::Pen {
                phase: PenPhase::Move,
                x: 0.5,
                y: 0.5,
                pressure: f32::NAN,
                tilt_x: 0,
                tilt_y: 0,
                twist: 0,
                eraser: false,
                barrel: false,
            },
        ] {
            dispatcher.inject("sess-pen", disp, virt, &bad);
        }
        assert!(fake.ops().is_empty());

        // Hover alone must NOT trigger an automatic PenPhase::Up on release_session.
        dispatcher.inject(
            "sess-hover",
            disp,
            virt,
            &InputEvent::Pen {
                phase: PenPhase::Hover,
                x: 0.5,
                y: 0.5,
                pressure: 0.0,
                tilt_x: 15,
                tilt_y: -25,
                twist: 90,
                eraser: false,
                barrel: false,
            },
        );
        fake.clear();
        dispatcher.release_session("sess-hover");
        assert!(fake.ops().is_empty());

        // Out-of-range fields clamp cleanly; disconnecting mid-stroke emits PenPhase::Up (pressure 0.0)
        // at the latest clamped coordinates with the stroke's latched barrel flag!
        dispatcher.inject(
            "sess-stroke",
            disp,
            virt,
            &InputEvent::Pen {
                phase: PenPhase::Down,
                x: -0.5,
                y: 1.5,
                pressure: 1.8,
                tilt_x: -120,
                tilt_y: 120,
                twist: 500,
                eraser: true,
                barrel: true,
            },
        );
        dispatcher.inject(
            "sess-stroke",
            disp,
            virt,
            &InputEvent::Pen {
                phase: PenPhase::Move,
                x: 0.25,
                y: 0.4,
                pressure: 0.6,
                tilt_x: -30,
                tilt_y: 45,
                twist: 180,
                eraser: true,
                barrel: false,
            },
        );
        assert_eq!(
            fake.ops()[0],
            RecordedInputOp::Pen {
                sample: PenSample {
                    phase: PenPhase::Down,
                    x: 1000,
                    y: 700,
                    pressure: 1.0,
                    tilt_x: -90,
                    tilt_y: 90,
                    twist: 359,
                    eraser: true,
                    barrel: true,
                },
                display: disp,
                virtual_bounds: virt,
            }
        );

        fake.clear();
        dispatcher.release_session("sess-stroke");
        assert_eq!(
            fake.ops(),
            vec![RecordedInputOp::Pen {
                sample: PenSample {
                    phase: PenPhase::Up,
                    x: 1250,
                    y: 400,
                    pressure: 0.0,
                    tilt_x: 0,
                    tilt_y: 0,
                    twist: 0,
                    eraser: false,
                    barrel: true,
                },
                display: disp,
                virtual_bounds: virt,
            }]
        );

        // InputEvent::Reset and release_all also emit PenPhase::Up when active_pen is held.
        fake.clear();
        dispatcher.inject(
            "sess-reset",
            disp,
            virt,
            &InputEvent::Pen {
                phase: PenPhase::Down,
                x: 0.1,
                y: 0.2,
                pressure: 0.5,
                tilt_x: 0,
                tilt_y: 0,
                twist: 0,
                eraser: false,
                barrel: false,
            },
        );
        dispatcher.inject("sess-reset", disp, virt, &InputEvent::Reset);
        assert!(matches!(
            fake.ops().as_slice(),
            [
                RecordedInputOp::Pen { sample: PenSample { phase: PenPhase::Down, .. }, .. },
                RecordedInputOp::Pen { sample: PenSample { phase: PenPhase::Up, x: 1100, y: 300, pressure, barrel: false, .. }, .. },
            ] if *pressure == 0.0
        ));

        fake.clear();
        dispatcher.inject(
            "sess-all",
            disp,
            virt,
            &InputEvent::Pen {
                phase: PenPhase::Down,
                x: 0.8,
                y: 0.6,
                pressure: 0.9,
                tilt_x: 5,
                tilt_y: 5,
                twist: 10,
                eraser: false,
                barrel: false,
            },
        );
        dispatcher.release_all();
        assert!(fake.ops().iter().any(|op| matches!(
            op,
            RecordedInputOp::Pen {
                sample: PenSample { phase: PenPhase::Up, x: 1800, y: 500, pressure, .. },
                ..
            } if *pressure == 0.0
        )));
    }

    #[test]
    fn win32_pen_struct_layout_and_flag_builders_map_pressure_tilt_rotation_and_flags() {
        use crate::win32_pen::{
            build_win32_pen_type_info, compute_win32_pointer_flags, PEN_FLAG_BARREL,
            PEN_FLAG_ERASER, PEN_MASK_ALL, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
            POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
            PT_PEN,
        };

        let down = build_win32_pen_type_info(PenSample {
            phase: PenPhase::Down,
            x: -320,
            y: 640,
            pressure: 0.5,
            tilt_x: -45,
            tilt_y: 60,
            twist: 275,
            eraser: true,
            barrel: true,
        });
        assert_eq!(down.r#type, PT_PEN);
        let pen = down.as_pen_info().expect("PT_PEN union payload");
        assert_eq!(pen.pointer_info.pointer_type, PT_PEN);
        assert_eq!(
            pen.pointer_info.pointer_flags,
            POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN
        );
        assert_eq!(pen.pointer_info.pt_pixel_location.x, -320);
        assert_eq!(pen.pointer_info.pt_pixel_location.y, 640);
        assert_eq!(pen.pen_flags, PEN_FLAG_BARREL | PEN_FLAG_ERASER);
        assert_eq!(pen.pen_mask, PEN_MASK_ALL);
        assert_eq!(pen.pressure, 512);
        assert_eq!(pen.rotation, 275);
        assert_eq!(pen.tilt_x, -45);
        assert_eq!(pen.tilt_y, 60);

        let full = build_win32_pen_type_info(PenSample {
            phase: PenPhase::Move,
            x: 10,
            y: 20,
            pressure: 1.0,
            tilt_x: 90,
            tilt_y: -90,
            twist: 359,
            eraser: false,
            barrel: false,
        })
        .as_pen_info()
        .unwrap();
        assert_eq!(full.pressure, 1024);
        assert_eq!(full.pen_flags, 0);
        assert_eq!(
            full.pointer_info.pointer_flags,
            POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE
        );

        let hover = build_win32_pen_type_info(PenSample {
            phase: PenPhase::Hover,
            x: 10,
            y: 20,
            pressure: 0.8,
            tilt_x: 0,
            tilt_y: 0,
            twist: 0,
            eraser: false,
            barrel: false,
        })
        .as_pen_info()
        .unwrap();
        assert_eq!(hover.pressure, 0);
        assert_eq!(
            hover.pointer_info.pointer_flags,
            POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE
        );
        assert_eq!(
            compute_win32_pointer_flags(PenPhase::Up),
            POINTER_FLAG_INRANGE | POINTER_FLAG_UP
        );
        assert_eq!(
            compute_win32_pointer_flags(PenPhase::Cancel),
            POINTER_FLAG_UP | POINTER_FLAG_CANCELED
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_pen_field_builders_round_trip_through_core_graphics_cg_event() {
        use crate::macos_pen::{
            build_proximity_event, build_tablet_mouse_event, compute_macos_pen_fields,
            K_CG_EVENT_MOUSE_SUBTYPE_TABLET_POINT, K_CG_EVENT_SOURCE_USER_DATA,
            K_CG_MOUSE_EVENT_PRESSURE, K_CG_MOUSE_EVENT_SUBTYPE, K_CG_TABLET_EVENT_POINT_PRESSURE,
            K_CG_TABLET_EVENT_ROTATION, K_CG_TABLET_EVENT_TILT_X, K_CG_TABLET_EVENT_TILT_Y,
            K_CG_TABLET_PROXIMITY_EVENT_ENTER_PROXIMITY, K_CG_TABLET_PROXIMITY_EVENT_POINTER_TYPE,
            NX_TABLET_POINTER_ERASER, NX_TABLET_POINTER_PEN,
        };
        use std::ffi::c_void;

        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
            fn CGEventGetDoubleValueField(event: *const c_void, field: u32) -> f64;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFRelease(cf: *const c_void);
        }

        let sample = PenSample {
            phase: PenPhase::Down,
            x: 400,
            y: 300,
            pressure: 0.75,
            tilt_x: -45,
            tilt_y: 30,
            twist: 135,
            eraser: true,
            barrel: true,
        };
        let fields = compute_macos_pen_fields(sample);
        assert_eq!(fields.subtype, K_CG_EVENT_MOUSE_SUBTYPE_TABLET_POINT);
        assert_eq!(fields.pointer_type, NX_TABLET_POINTER_ERASER);
        assert!((fields.pressure - 0.75).abs() < 1e-6);
        assert!((fields.tilt_x - (-0.5)).abs() < 1e-6);
        assert!((fields.tilt_y - (1.0 / 3.0)).abs() < 1e-6);
        assert!((fields.rotation - 135.0).abs() < 1e-6);
        assert!(fields.enter_proximity);

        let hover_fields = compute_macos_pen_fields(PenSample {
            phase: PenPhase::Hover,
            eraser: false,
            barrel: false,
            ..sample
        });
        assert_eq!(hover_fields.pointer_type, NX_TABLET_POINTER_PEN);
        assert_eq!(hover_fields.pressure, 0.0);

        let cancel_fields = compute_macos_pen_fields(PenSample {
            phase: PenPhase::Cancel,
            ..sample
        });
        assert!(!cancel_fields.enter_proximity);
        assert_eq!(cancel_fields.pressure, 0.0);

        let src = crate::macos::EventSourceGuard::hid();
        let ev = build_tablet_mouse_event(src.as_ptr(), sample, fields, CG_EVENT_FLAG_MASK_SHIFT);
        assert!(
            !ev.is_null(),
            "CGEventCreateMouseEvent must allocate in-memory event"
        );
        unsafe {
            assert_eq!(
                CGEventGetIntegerValueField(ev, K_CG_MOUSE_EVENT_SUBTYPE),
                K_CG_EVENT_MOUSE_SUBTYPE_TABLET_POINT
            );
            assert_eq!(
                CGEventGetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA),
                IWR_INJECTED_EVENT_MAGIC
            );
            // kCGMouseEventPressure is quantized to 8-bit UInt8 (0..=255) in NXEventData.mouse.pressure;
            // kCGTabletEventPointPressure & Tilt are 16-bit, and Rotation is 10.6 fixed-point.
            assert!(
                (CGEventGetDoubleValueField(ev, K_CG_MOUSE_EVENT_PRESSURE) - 0.75).abs() < 0.005
            );
            assert!(
                (CGEventGetDoubleValueField(ev, K_CG_TABLET_EVENT_POINT_PRESSURE) - 0.75).abs()
                    < 1e-4
            );
            assert!(
                (CGEventGetDoubleValueField(ev, K_CG_TABLET_EVENT_TILT_X) - (-0.5)).abs() < 1e-4
            );
            assert!(
                (CGEventGetDoubleValueField(ev, K_CG_TABLET_EVENT_TILT_Y) - (1.0 / 3.0)).abs()
                    < 1e-4
            );
            assert!(
                (CGEventGetDoubleValueField(ev, K_CG_TABLET_EVENT_ROTATION) - 135.0).abs() < 0.02
            );
            CFRelease(ev);
        }

        let prox = build_proximity_event(src.as_ptr(), NX_TABLET_POINTER_ERASER, true);
        assert!(!prox.is_null());
        unsafe {
            assert_eq!(
                CGEventGetIntegerValueField(prox, K_CG_TABLET_PROXIMITY_EVENT_POINTER_TYPE),
                NX_TABLET_POINTER_ERASER
            );
            assert_eq!(
                CGEventGetIntegerValueField(prox, K_CG_TABLET_PROXIMITY_EVENT_ENTER_PROXIMITY),
                1
            );
            assert_eq!(
                CGEventGetIntegerValueField(prox, K_CG_EVENT_SOURCE_USER_DATA),
                IWR_INJECTED_EVENT_MAGIC
            );
            CFRelease(prox);
        }
    }

    #[test]
    fn linux_uinput_axis_normalization_and_input_event_framing_match_evdev_abi() {
        use crate::linux_uinput::{
            build_uinput_abs_setup, build_uinput_setup, ABS_X, ABS_Y, BTN_LEFT, BTN_MIDDLE,
            BTN_RIGHT, EV_ABS, EV_KEY, EV_REL, EV_SYN, REL_HWHEEL, REL_WHEEL, REL_X, REL_Y,
            SYN_REPORT, UI_ABS_SETUP, UI_DEV_CREATE, UI_DEV_SETUP, UI_SET_ABSBIT, UI_SET_EVBIT,
            UI_SET_KEYBIT, UI_SET_RELBIT,
        };

        // 0..=65535 normalization across single and negative-origin multi-monitor spans
        assert_eq!(normalize_uinput_axis(0, 0, 1920), 0);
        assert_eq!(normalize_uinput_axis(1919, 0, 1920), 65535);
        assert_eq!(normalize_uinput_axis(-50, 0, 1920), 0);
        assert_eq!(normalize_uinput_axis(5000, 0, 1920), 65535);
        assert_eq!(normalize_uinput_axis(500, 500, 1), 0);
        assert_eq!(normalize_uinput_axis(-1920, -1920, 4480), 0);
        assert_eq!(normalize_uinput_axis(2559, -1920, 4480), 65535);
        let mid = normalize_uinput_axis(960, 0, 1921);
        assert_eq!(mid, 32768);

        // Absolute, relative, key (via dom_code_to_evdev), button, and wheel event frames
        let bounds = DisplayBounds::new(-1920, 0, 3840, 1080);
        let abs_ev = frame_abs_motion(-1920, 1079, bounds);
        assert_eq!(abs_ev[0], make_input_event(EV_ABS, ABS_X, 0));
        assert_eq!(abs_ev[1], make_input_event(EV_ABS, ABS_Y, 65535));
        assert_eq!(abs_ev[2], make_input_event(EV_SYN, SYN_REPORT, 0));

        let rel_ev = frame_rel_motion(-12, 34);
        assert_eq!(rel_ev[0], make_input_event(EV_REL, REL_X, -12));
        assert_eq!(rel_ev[1], make_input_event(EV_REL, REL_Y, 34));
        assert_eq!(rel_ev[2], syn_report_event());

        // KeyA -> evdev 30, Enter -> evdev 28
        let key_down = frame_dom_key("KeyA", true).expect("KeyA evdev frame");
        assert_eq!(key_down[0], make_input_event(EV_KEY, 30, 1));
        assert_eq!(key_down[1], syn_report_event());
        let key_up = frame_dom_key("Enter", false).expect("Enter evdev frame");
        assert_eq!(key_up[0], make_input_event(EV_KEY, 28, 0));
        assert!(frame_dom_key("UnknownDomKey", true).is_none());

        assert_eq!(
            frame_mouse_button(0, true),
            Some([make_input_event(EV_KEY, BTN_LEFT, 1), syn_report_event()])
        );
        assert_eq!(mouse_button_to_evdev(1), Some(BTN_MIDDLE));
        assert_eq!(mouse_button_to_evdev(2), Some(BTN_RIGHT));
        assert_eq!(mouse_button_to_evdev(9), None);

        assert!(frame_wheel_notches(0, 0).is_empty());
        let wheel = frame_wheel_notches(-2, 3);
        assert_eq!(
            wheel,
            vec![
                make_input_event(EV_REL, REL_WHEEL, 3),
                make_input_event(EV_REL, REL_HWHEEL, -2),
                syn_report_event(),
            ]
        );

        // Verify binary input_event framing & ioctl layout constants
        let raw = encode_input_event_le(make_input_event(EV_KEY, 30, 1));
        let ts_bytes = 2 * core::mem::size_of::<isize>();
        assert_eq!(raw.len(), ts_bytes + 8);
        assert_eq!(&raw[ts_bytes..ts_bytes + 2], &EV_KEY.to_le_bytes());
        assert_eq!(&raw[ts_bytes + 2..ts_bytes + 4], &30u16.to_le_bytes());
        assert_eq!(&raw[ts_bytes + 4..ts_bytes + 8], &1i32.to_le_bytes());

        let setup = build_uinput_setup("iwRemote Virtual Input");
        assert_eq!(&setup.name[..22], b"iwRemote Virtual Input");
        assert_eq!(setup.name[79], 0);
        let abs_setup = build_uinput_abs_setup(ABS_X);
        assert_eq!(abs_setup.absinfo.maximum, UINPUT_ABS_MAX);
        assert_eq!(UI_SET_EVBIT, 0x4004_5564);
        assert_eq!(UI_SET_KEYBIT, 0x4004_5565);
        assert_eq!(UI_SET_RELBIT, 0x4004_5566);
        assert_eq!(UI_SET_ABSBIT, 0x4004_5567);
        assert_eq!(UI_DEV_SETUP, 0x405C_5503);
        assert_eq!(UI_ABS_SETUP, 0x401C_5504);
        assert_eq!(UI_DEV_CREATE, 0x5501);
    }
}
