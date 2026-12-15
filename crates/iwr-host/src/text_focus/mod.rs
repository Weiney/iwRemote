use std::time::Duration;

use iwr_capture::CaptureBackend;
use iwr_protocol::{DirectControlMsg, DisplayInfo, NormalizedRect};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod win32;

pub const TAP_MAX_DURATION_MS: u64 = 550;
pub const TAP_MAX_DISTANCE_NORM: f64 = 0.04;
pub const SAMPLE_1_DELAY: Duration = Duration::from_millis(55);
pub const SAMPLE_2_DELAY: Duration = Duration::from_millis(130);

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextFocusProbeResult {
    pub editable: bool,
    pub element_id: Option<String>,
    pub caret_rect: Option<NormalizedRect>,
}

impl TextFocusProbeResult {
    pub fn into_control_msg(self) -> DirectControlMsg {
        DirectControlMsg::TextInputFocus {
            editable: self.editable,
            element_id: self.element_id,
            caret_rect: self.caret_rect,
        }
    }
}

pub fn is_tap_like_click(
    down_at_ms: Option<u64>,
    down_norm: Option<(f64, f64)>,
    up_at_ms: u64,
    up_norm: (f64, f64),
) -> bool {
    let Some(t0) = down_at_ms else {
        return false;
    };
    let Some((x0, y0)) = down_norm else {
        return false;
    };
    if !x0.is_finite() || !y0.is_finite() || !up_norm.0.is_finite() || !up_norm.1.is_finite() {
        return false;
    }
    let elapsed_ms = up_at_ms.saturating_sub(t0);
    if elapsed_ms > TAP_MAX_DURATION_MS {
        return false;
    }
    let dist = (up_norm.0 - x0).hypot(up_norm.1 - y0);
    dist <= TAP_MAX_DISTANCE_NORM + 1e-9
}

#[allow(clippy::too_many_arguments)]
pub fn normalize_screen_rect(
    rect_x: f64,
    rect_y: f64,
    rect_w: f64,
    rect_h: f64,
    disp_x: f64,
    disp_y: f64,
    disp_w: f64,
    disp_h: f64,
) -> Option<NormalizedRect> {
    if !rect_x.is_finite()
        || !rect_y.is_finite()
        || !rect_w.is_finite()
        || !rect_h.is_finite()
        || !disp_x.is_finite()
        || !disp_y.is_finite()
        || !disp_w.is_finite()
        || !disp_h.is_finite()
        || disp_w <= 0.0
        || disp_h <= 0.0
        || rect_w < 0.0
        || rect_h < 0.0
    {
        return None;
    }
    if rect_x + rect_w < disp_x
        || rect_x > disp_x + disp_w
        || rect_y + rect_h < disp_y
        || rect_y > disp_y + disp_h
    {
        return None;
    }
    let left = ((rect_x - disp_x) / disp_w).clamp(0.0, 1.0);
    let top = ((rect_y - disp_y) / disp_h).clamp(0.0, 1.0);
    let right = ((rect_x + rect_w - disp_x) / disp_w).clamp(0.0, 1.0);
    let bottom = ((rect_y + rect_h - disp_y) / disp_h).clamp(0.0, 1.0);
    Some(NormalizedRect {
        x: left,
        y: top,
        width: (right - left).clamp(0.0, 1.0),
        height: (bottom - top).clamp(0.0, 1.0),
    })
}

pub fn fallback_rect_around_click(
    elem_x: f64,
    elem_y: f64,
    elem_w: f64,
    elem_h: f64,
    click_y: f64,
    max_full_height: f64,
    band_height: f64,
) -> Option<(f64, f64, f64, f64)> {
    if !elem_x.is_finite()
        || !elem_y.is_finite()
        || !elem_w.is_finite()
        || !elem_h.is_finite()
        || elem_w <= 0.0
        || elem_h <= 0.0
    {
        return None;
    }
    if elem_h <= max_full_height {
        return Some((elem_x, elem_y, elem_w, elem_h));
    }
    let bh = band_height.min(elem_h).max(1.0);
    let max_y = (elem_y + elem_h - bh).max(elem_y);
    let cy = if click_y.is_finite() {
        click_y
    } else {
        elem_y + elem_h * 0.5
    };
    let y = (cy - bh * 0.5).clamp(elem_y, max_y);
    Some((elem_x, y, elem_w, bh))
}

pub fn caret_rect_around_click_norm(click_norm_x: f64, click_norm_y: f64) -> NormalizedRect {
    let cx = if click_norm_x.is_finite() {
        click_norm_x.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let cy = if click_norm_y.is_finite() {
        click_norm_y.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let height = 0.035;
    let width = 0.04;
    let x = (cx - width * 0.5).clamp(0.0, 1.0 - width);
    let y = (cy - height * 0.5).clamp(0.0, 1.0 - height);
    NormalizedRect {
        x,
        y,
        width,
        height,
    }
}

pub fn classify_ax_editable(
    role: Option<&str>,
    subrole: Option<&str>,
    ax_editable: Option<bool>,
    ax_enabled: Option<bool>,
) -> bool {
    if ax_enabled == Some(false) {
        return false;
    }
    if let Some(explicit) = ax_editable {
        return explicit;
    }
    if matches!(subrole, Some("AXSecureTextField" | "AXSearchField")) {
        return true;
    }
    matches!(
        role,
        Some("AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox")
    )
}

pub fn build_ax_element_id(
    pid: i32,
    role: Option<&str>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> String {
    let role_str = role.unwrap_or("AXUnknown");
    format!(
        "ax:{pid}:{role_str}:{}:{}:{}x{}",
        x.round() as i64,
        y.round() as i64,
        w.round() as i64,
        h.round() as i64
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win32ClassKind {
    StandardEditable,
    CustomRendered,
    Other,
}

pub fn classify_win32_class(class_name: &str) -> Win32ClassKind {
    let trimmed = class_name.trim();
    if trimmed.is_empty() {
        return Win32ClassKind::Other;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "edit"
            | "richedit20a"
            | "richedit20w"
            | "richedit50w"
            | "richeditd2dpt"
            | "scintilla"
            | "consolewindowclass"
    ) || lower.starts_with("windows.ui.core")
        || lower.starts_with("cascadia_hosting_window_class")
    {
        return Win32ClassKind::StandardEditable;
    }
    if matches!(
        lower.as_str(),
        "chrome_renderwidgethosthwnd" | "mozillawindowclass" | "intermediate d3d window" | "sdl_app"
    ) || lower.starts_with("chrome_widgetwin_")
        || lower.starts_with("hwndwrapper")
        || lower.starts_with("qt")
    {
        return Win32ClassKind::CustomRendered;
    }
    Win32ClassKind::Other
}

pub fn classify_win32_caret_present(
    flags: u32,
    gui_caretblinking_flag: u32,
    has_hwnd_caret: bool,
    rc_left: i32,
    rc_top: i32,
    rc_right: i32,
    rc_bottom: i32,
) -> bool {
    (flags & gui_caretblinking_flag) != 0
        || (has_hwnd_caret && (rc_bottom > rc_top || rc_right > rc_left))
}

pub fn is_win32_style_writable(style: u32, es_readonly_flag: u32) -> bool {
    (style & es_readonly_flag) == 0
}

pub fn probe_text_input_focus(
    capture: &dyn CaptureBackend,
    active_display: Option<&DisplayInfo>,
    click_norm_x: f64,
    click_norm_y: f64,
    fake_capture: bool,
    simulated: Option<&TextFocusProbeResult>,
) -> TextFocusProbeResult {
    if fake_capture {
        return simulated.cloned().unwrap_or_default();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (capture, simulated);
        macos::probe(active_display, click_norm_x, click_norm_y).unwrap_or_default()
    }
    #[cfg(windows)]
    {
        let _ = simulated;
        win32::probe(capture, active_display, click_norm_x, click_norm_y).unwrap_or_default()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (capture, active_display, click_norm_x, click_norm_y, simulated);
        TextFocusProbeResult::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_screen_rect_handles_primary_multi_monitor_clamping_and_invalid_inputs() {
        let nr = normalize_screen_rect(100.0, 200.0, 400.0, 40.0, 0.0, 0.0, 1000.0, 800.0)
            .expect("valid rect");
        assert!((nr.x - 0.1).abs() < 1e-9);
        assert!((nr.y - 0.25).abs() < 1e-9);
        assert!((nr.width - 0.4).abs() < 1e-9);
        assert!((nr.height - 0.05).abs() < 1e-9);

        // Negative-origin secondary display on left (-1920, 0, 1920x1080)
        let nr_neg =
            normalize_screen_rect(-960.0, 540.0, 480.0, 54.0, -1920.0, 0.0, 1920.0, 1080.0)
                .expect("negative-origin display");
        assert!((nr_neg.x - 0.5).abs() < 1e-9);
        assert!((nr_neg.y - 0.5).abs() < 1e-9);
        assert!((nr_neg.width - 0.25).abs() < 1e-9);
        assert!((nr_neg.height - 0.05).abs() < 1e-9);

        // Partially overhanging edge clamps cleanly into [0, 1]
        let nr_clamp =
            normalize_screen_rect(-50.0, 780.0, 200.0, 50.0, 0.0, 0.0, 1000.0, 800.0).unwrap();
        assert_eq!(nr_clamp.x, 0.0);
        assert!((nr_clamp.width - 0.15).abs() < 1e-9);
        assert!((nr_clamp.y - 0.975).abs() < 1e-9);
        assert!((nr_clamp.height - 0.025).abs() < 1e-9);

        // Completely outside active display returns None
        assert_eq!(
            normalize_screen_rect(2000.0, 100.0, 100.0, 30.0, 0.0, 0.0, 1000.0, 800.0),
            None
        );
        // Zero display size or NaN returns None
        assert_eq!(
            normalize_screen_rect(10.0, 10.0, 10.0, 10.0, 0.0, 0.0, 0.0, 800.0),
            None
        );
        assert_eq!(
            normalize_screen_rect(f64::NAN, 10.0, 10.0, 10.0, 0.0, 0.0, 1000.0, 800.0),
            None
        );
    }

    #[test]
    fn fallback_rect_around_click_preserves_short_elements_and_clamps_tall_editors() {
        assert_eq!(
            fallback_rect_around_click(50.0, 100.0, 300.0, 32.0, 116.0, 120.0, 28.0),
            Some((50.0, 100.0, 300.0, 32.0))
        );

        let tall = fallback_rect_around_click(50.0, 100.0, 600.0, 500.0, 350.0, 120.0, 28.0)
            .expect("tall fallback");
        assert_eq!(tall, (50.0, 336.0, 600.0, 28.0));

        // Click near top edge clamps inside element bounds
        let top_edge = fallback_rect_around_click(50.0, 100.0, 600.0, 500.0, 102.0, 120.0, 28.0)
            .expect("top clamp");
        assert_eq!(top_edge, (50.0, 100.0, 600.0, 28.0));
    }

    #[test]
    fn ax_role_subrole_and_editable_classification_matches_native_and_web_cases() {
        assert!(classify_ax_editable(Some("AXTextField"), None, None, Some(true)));
        assert!(classify_ax_editable(Some("AXTextArea"), None, None, None));
        assert!(classify_ax_editable(Some("AXSearchField"), None, None, None));
        assert!(classify_ax_editable(Some("AXComboBox"), None, None, None));
        assert!(classify_ax_editable(
            Some("AXTextField"),
            Some("AXSecureTextField"),
            None,
            Some(true)
        ));
        // Web <div contenteditable> exposes AXGroup/AXWebArea with AXEditable=true
        assert!(classify_ax_editable(Some("AXGroup"), None, Some(true), Some(true)));
        assert!(classify_ax_editable(Some("AXWebArea"), None, Some(true), None));

        // Disabled or explicitly non-editable elements are NOT editable
        assert!(!classify_ax_editable(
            Some("AXTextField"),
            None,
            None,
            Some(false)
        ));
        assert!(!classify_ax_editable(
            Some("AXTextField"),
            None,
            Some(false),
            Some(true)
        ));
        assert!(!classify_ax_editable(
            Some("AXStaticText"),
            None,
            None,
            Some(true)
        ));
        assert!(!classify_ax_editable(Some("AXGroup"), None, None, Some(true)));
        assert!(!classify_ax_editable(
            Some("AXWebArea"),
            None,
            Some(false),
            Some(true)
        ));

        assert_eq!(
            build_ax_element_id(4242, Some("AXTextField"), 120.4, 240.6, 300.2, 31.8),
            "ax:4242:AXTextField:120:241:300x32"
        );
    }

    #[test]
    fn win32_class_caret_and_readonly_classification() {
        for cls in [
            "Edit",
            "edit",
            "RichEdit20A",
            "RichEdit20W",
            "RICHEDIT50W",
            "RichEditD2DPT",
            "Scintilla",
            "ConsoleWindowClass",
            "Windows.UI.Core.CoreWindow",
            "CASCADIA_HOSTING_WINDOW_CLASS",
        ] {
            assert_eq!(
                classify_win32_class(cls),
                Win32ClassKind::StandardEditable,
                "expected StandardEditable for {cls}"
            );
        }

        for cls in [
            "Chrome_RenderWidgetHostHWND",
            "Chrome_WidgetWin_1",
            "MozillaWindowClass",
            "HwndWrapper[DefaultDomain;;abc]",
            "Intermediate D3D Window",
            "Qt6QWindowIcon",
            "SDL_app",
        ] {
            assert_eq!(
                classify_win32_class(cls),
                Win32ClassKind::CustomRendered,
                "expected CustomRendered for {cls}"
            );
        }

        for cls in ["Button", "Static", "Shell_TrayWnd", ""] {
            assert_eq!(classify_win32_class(cls), Win32ClassKind::Other);
        }

        const GUI_CARETBLINKING: u32 = 1;
        const ES_READONLY: u32 = 0x0800;

        assert!(classify_win32_caret_present(
            GUI_CARETBLINKING,
            GUI_CARETBLINKING,
            false,
            0,
            0,
            0,
            0
        ));
        assert!(classify_win32_caret_present(
            0,
            GUI_CARETBLINKING,
            true,
            10,
            20,
            11,
            38
        ));
        assert!(!classify_win32_caret_present(
            0,
            GUI_CARETBLINKING,
            false,
            10,
            20,
            11,
            38
        ));
        assert!(!classify_win32_caret_present(
            0,
            GUI_CARETBLINKING,
            true,
            0,
            0,
            0,
            0
        ));

        assert!(is_win32_style_writable(0x5001_0000, ES_READONLY));
        assert!(!is_win32_style_writable(0x5001_0800, ES_READONLY));

        let fallback = caret_rect_around_click_norm(0.5, 0.5);
        assert!((fallback.height - 0.035).abs() < 1e-9);
        assert!(fallback.x >= 0.0 && fallback.x + fallback.width <= 1.0);
        assert!(fallback.y >= 0.0 && fallback.y + fallback.height <= 1.0);
    }

    #[test]
    fn tap_vs_drag_gating_rejects_long_presses_drags_and_orphan_mouse_ups() {
        // Quick tap within 0.04 norm distance
        assert!(is_tap_like_click(Some(1000), Some((0.5, 0.5)), 1120, (0.51, 0.51)));
        // Exact boundary 550ms and 0.04
        assert!(is_tap_like_click(Some(1000), Some((0.5, 0.5)), 1550, (0.54, 0.50)));
        // Duration > 550ms rejected
        assert!(!is_tap_like_click(Some(1000), Some((0.5, 0.5)), 1551, (0.5, 0.5)));
        // Drag distance > 0.04 rejected
        assert!(!is_tap_like_click(Some(1000), Some((0.5, 0.5)), 1050, (0.541, 0.5)));
        // Orphan MouseUp without prior MouseDown rejected
        assert!(!is_tap_like_click(None, Some((0.5, 0.5)), 1050, (0.5, 0.5)));
        assert!(!is_tap_like_click(Some(1000), None, 1050, (0.5, 0.5)));
        // Non-finite rejected
        assert!(!is_tap_like_click(Some(1000), Some((f64::NAN, 0.5)), 1050, (0.5, 0.5)));
    }
}
