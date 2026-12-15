mod encoding;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_cf;
mod session;
mod snapshot;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_retry;
mod tracker;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::screen_lock::ScreenLockController;

pub use encoding::{encode_base64_standard, fnv1a_hash64};
pub use session::{
    execute_auth_dialog_action, poll_auth_dialog_step, AuthDialogActionContext,
    AuthDialogActionRequest, AuthDialogPollContext,
};
pub use snapshot::{capture_dialog_jpeg_base64, display_intersects_dialog, CaptureDialogOpts};
pub use tracker::{AuthDialogEvalInput, SessionAuthDialogTracker};

const DISPLAY_WAKE_COOLDOWN: Duration = Duration::from_secs(4);
const DISPLAY_WAKE_SETTLE: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedAuthDialog {
    pub dialog_id: u32,
    pub owner: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub fn is_system_auth_window(owner: &str, layer: i32, size: (u32, u32)) -> bool {
    let (width, height) = size;
    let trimmed = owner.trim();
    if [
        "coreautha",
        "SecurityAgent",
        "pinentry-mac",
        "pinentry",
        "SSHAskPass",
        "ssh-askpass",
    ]
    .iter()
    .any(|name| trimmed.eq_ignore_ascii_case(name))
    {
        return layer >= 0 && (180..=920).contains(&width) && (105..=820).contains(&height);
    }
    if ["1Password", "Bitwarden", "Secretive"]
        .iter()
        .any(|name| trimmed.eq_ignore_ascii_case(name))
    {
        return layer > 0 && (200..=720).contains(&width) && (120..=680).contains(&height);
    }
    false
}

pub struct AuthDialogManager {
    fake_mode: bool,
    simulated: Mutex<Option<Option<DetectedAuthDialog>>>,
    last_wake_at: Mutex<Option<Instant>>,
}

impl AuthDialogManager {
    pub fn new(fake_capture: bool) -> Self {
        let env_fake = std::env::var("IWR_FAKE_CAPTURE")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);
        Self {
            fake_mode: fake_capture || env_fake,
            simulated: Mutex::new(None),
            last_wake_at: Mutex::new(None),
        }
    }

    pub fn set_simulated_auth_dialog(&self, dialog: Option<DetectedAuthDialog>) {
        *self.simulated.lock().unwrap_or_else(|e| e.into_inner()) = Some(dialog);
    }

    pub fn is_simulated_override(&self) -> bool {
        self.simulated
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub fn is_fake_or_simulated(&self) -> bool {
        self.fake_mode || self.is_simulated_override()
    }

    pub fn is_screen_recording_permitted(&self) -> bool {
        if self.is_fake_or_simulated() {
            true
        } else {
            iwr_capture::macos_screen_capture_permitted()
        }
    }

    pub fn maybe_wake_asleep_display(&self, screen_lock: &ScreenLockController) -> bool {
        if self.is_fake_or_simulated() || !screen_lock.is_display_asleep() {
            return false;
        }
        {
            let mut guard = self.last_wake_at.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_some_and(|t| t.elapsed() < DISPLAY_WAKE_COOLDOWN) {
                return false;
            }
            *guard = Some(Instant::now());
        }
        screen_lock.wake_display();
        std::thread::sleep(DISPLAY_WAKE_SETTLE);
        true
    }

    pub fn detect_active(&self) -> Option<DetectedAuthDialog> {
        if let Some(ref ov) = *self.simulated.lock().unwrap_or_else(|e| e.into_inner()) {
            return ov.clone();
        }
        if self.fake_mode {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            macos::detect_active()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }
}
