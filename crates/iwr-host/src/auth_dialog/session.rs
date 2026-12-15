use std::sync::Mutex;
use std::time::Duration;

use iwr_capture::CaptureBackend;
use iwr_input::{DisplayBounds, InputBackend};
use iwr_protocol::{DirectControlMsg, DisplayInfo, HostAuthDialogKey, HostAuthDialogOp};

use crate::privacy_curtain::RemoteInputTracker;

use super::{
    AuthDialogEvalInput, AuthDialogManager, DetectedAuthDialog, SessionAuthDialogTracker,
};

pub struct AuthDialogPollContext<'a> {
    pub auth_dialog: &'a AuthDialogManager,
    pub detected: Option<DetectedAuthDialog>,
    pub capturer: &'a dyn CaptureBackend,
    pub displays: &'a [DisplayInfo],
    pub screen_locked: bool,
    pub can_interact: bool,
}

pub fn poll_auth_dialog_step(
    tracker: &Mutex<SessionAuthDialogTracker>,
    ctx: AuthDialogPollContext<'_>,
) -> Option<DirectControlMsg> {
    let mut guard = tracker.lock().unwrap_or_else(|e| e.into_inner());
    guard.evaluate(AuthDialogEvalInput {
        detected: ctx.detected,
        screen_locked: ctx.screen_locked,
        can_interact: ctx.can_interact,
        screen_recording_permitted: ctx.auth_dialog.is_screen_recording_permitted(),
        skip_retry_sleep: ctx.auth_dialog.is_fake_or_simulated(),
        displays: ctx.displays,
        capturer: ctx.capturer,
    })
}

pub struct AuthDialogActionRequest {
    pub req_id: String,
    pub dialog_id: Option<u32>,
    pub op: HostAuthDialogOp,
}

pub struct AuthDialogActionContext<'a> {
    pub auth_dialog: &'a AuthDialogManager,
    pub input: &'a dyn InputBackend,
    pub remote_input: &'a RemoteInputTracker,
    pub use_fake_input: bool,
    pub screen_locked: bool,
}

fn action_err(req_id: String, active: bool, error: &str) -> DirectControlMsg {
    DirectControlMsg::HostAuthDialogActionResult {
        req_id,
        ok: false,
        active,
        error: Some(error.to_string()),
    }
}

fn map_dialog_key(key: HostAuthDialogKey) -> (&'static str, u16) {
    match key {
        HostAuthDialogKey::Enter => ("Enter", 0x24),
        HostAuthDialogKey::Escape => ("Escape", 0x35),
        HostAuthDialogKey::Tab => ("Tab", 0x30),
        HostAuthDialogKey::Backspace => ("Backspace", 0x33),
        HostAuthDialogKey::Space => ("Space", 0x31),
    }
}

fn inject_click(live: &DetectedAuthDialog, nx: f64, ny: f64, input: &dyn InputBackend) {
    let w_i32 = i32::try_from(live.width).unwrap_or(i32::MAX).max(1);
    let h_i32 = i32::try_from(live.height).unwrap_or(i32::MAX).max(1);
    let max_x = live.x.saturating_add(w_i32 - 1);
    let max_y = live.y.saturating_add(h_i32 - 1);
    let raw_x = f64::from(live.x) + nx * f64::from(w_i32 - 1);
    let raw_y = f64::from(live.y) + ny * f64::from(h_i32 - 1);
    let tx = (raw_x.round() as i32).clamp(live.x, max_x);
    let ty = (raw_y.round() as i32).clamp(live.y, max_y);
    let dialog_bounds = DisplayBounds::new(live.x, live.y, w_i32, h_i32);

    input.move_abs(tx, ty, dialog_bounds);
    input.mouse_button(0, true);
    std::thread::sleep(Duration::from_millis(16));
    input.mouse_button(0, false);
}

fn inject_submit_text(
    live: &DetectedAuthDialog,
    text: &str,
    press_enter: bool,
    ctx: &AuthDialogActionContext<'_>,
) {
    #[cfg(not(target_os = "macos"))]
    let _ = live;
    #[cfg(target_os = "macos")]
    let handled_native = if !ctx.use_fake_input {
        if !ctx.auth_dialog.is_simulated_override()
            && super::macos::focus_dialog_window(live.dialog_id)
        {
            std::thread::sleep(Duration::from_millis(30));
        }
        iwr_input::macos::type_password_for_unlock(text);
        if press_enter {
            std::thread::sleep(Duration::from_millis(40));
            iwr_input::macos::post_private_key_tap(0x24, 0, false);
        }
        true
    } else {
        false
    };
    #[cfg(not(target_os = "macos"))]
    let handled_native = false;

    if !handled_native {
        ctx.input.type_text(text);
        if press_enter {
            ctx.input.key("Enter", true);
            ctx.input.key("Enter", false);
        }
    }
}

fn inject_key(live: &DetectedAuthDialog, key: HostAuthDialogKey, ctx: &AuthDialogActionContext<'_>) {
    #[cfg(not(target_os = "macos"))]
    let _ = live;
    let (dom_code, mac_vk) = map_dialog_key(key);
    #[cfg(target_os = "macos")]
    let handled_native = if !ctx.use_fake_input {
        if !ctx.auth_dialog.is_simulated_override()
            && super::macos::focus_dialog_window(live.dialog_id)
        {
            std::thread::sleep(Duration::from_millis(30));
        }
        iwr_input::macos::post_private_key_tap(mac_vk, 0, false);
        true
    } else {
        false
    };
    #[cfg(not(target_os = "macos"))]
    let handled_native = {
        let _ = mac_vk;
        false
    };

    if !handled_native {
        ctx.input.key(dom_code, true);
        ctx.input.key(dom_code, false);
    }
}

pub fn execute_auth_dialog_action(
    req: AuthDialogActionRequest,
    ctx: AuthDialogActionContext<'_>,
) -> DirectControlMsg {
    if ctx.screen_locked {
        return action_err(req.req_id, false, "host_locked");
    }
    if cfg!(target_os = "macos")
        && !ctx.use_fake_input
        && !ctx.auth_dialog.is_simulated_override()
        && !iwr_input::macos_accessibility_permitted()
    {
        return action_err(req.req_id, true, "accessibility_denied");
    }

    let Some(live) = ctx.auth_dialog.detect_active() else {
        return action_err(req.req_id, false, "dialog_closed");
    };
    if req.dialog_id.is_some_and(|expected| expected != live.dialog_id) {
        return action_err(req.req_id, true, "dialog_changed");
    }

    match &req.op {
        HostAuthDialogOp::Click { nx, ny } => {
            if !nx.is_finite() || !(0.0..=1.0).contains(nx) || !ny.is_finite() || !(0.0..=1.0).contains(ny) {
                return action_err(req.req_id, true, "invalid_coordinates");
            }
        }
        HostAuthDialogOp::SubmitText { text, .. } => {
            if text.is_empty() || text.chars().count() > 256 {
                return action_err(req.req_id, true, "invalid_text");
            }
        }
        HostAuthDialogOp::Key { .. } => {}
    }

    ctx.remote_input.note_remote_input();
    match req.op {
        HostAuthDialogOp::Click { nx, ny } => inject_click(&live, nx, ny, ctx.input),
        HostAuthDialogOp::SubmitText { text, press_enter } => {
            inject_submit_text(&live, &text, press_enter, &ctx);
        }
        HostAuthDialogOp::Key { key } => inject_key(&live, key, &ctx),
    }
    ctx.remote_input.note_remote_input();

    std::thread::sleep(Duration::from_millis(120));
    let still_active = ctx.auth_dialog.detect_active().is_some();
    DirectControlMsg::HostAuthDialogActionResult {
        req_id: req.req_id,
        ok: true,
        active: still_active,
        error: None,
    }
}
