use iwr_capture::CaptureBackend;
use iwr_protocol::{DirectControlMsg, DisplayInfo};

use super::snapshot::{capture_dialog_jpeg_base64, CaptureDialogOpts};
use super::DetectedAuthDialog;

pub struct AuthDialogEvalInput<'a> {
    pub detected: Option<DetectedAuthDialog>,
    pub screen_locked: bool,
    pub can_interact: bool,
    pub screen_recording_permitted: bool,
    pub skip_retry_sleep: bool,
    pub displays: &'a [DisplayInfo],
    pub capturer: &'a dyn CaptureBackend,
}

#[derive(Debug, Default)]
pub struct SessionAuthDialogTracker {
    last_active: bool,
    last_dialog_id: Option<u32>,
    last_owner: Option<String>,
    last_dims: Option<(u32, u32)>,
    last_can_interact: bool,
    last_screen_recording_permitted: Option<bool>,
    last_jpeg_hash: Option<u64>,
}

impl SessionAuthDialogTracker {
    pub const fn is_active(&self) -> bool {
        self.last_active
    }

    pub fn evaluate(&mut self, input: AuthDialogEvalInput<'_>) -> Option<DirectControlMsg> {
        let active_dialog = if input.screen_locked {
            None
        } else {
            input.detected
        };

        let Some(dialog) = active_dialog else {
            if !self.last_active {
                return None;
            }
            self.last_active = false;
            self.last_dialog_id = None;
            self.last_owner = None;
            self.last_dims = None;
            self.last_can_interact = input.can_interact;
            self.last_screen_recording_permitted = Some(input.screen_recording_permitted);
            self.last_jpeg_hash = None;
            return Some(DirectControlMsg::HostAuthDialogState {
                active: false,
                dialog_id: None,
                owner: None,
                width: None,
                height: None,
                image_jpeg_base64: None,
                can_interact: input.can_interact,
                screen_recording_permitted: Some(input.screen_recording_permitted),
            });
        };

        let dims = (dialog.width, dialog.height);
        let meta_changed = !self.last_active
            || self.last_dialog_id != Some(dialog.dialog_id)
            || self.last_owner.as_deref() != Some(dialog.owner.as_str())
            || self.last_dims != Some(dims)
            || self.last_can_interact != input.can_interact
            || self.last_screen_recording_permitted != Some(input.screen_recording_permitted);

        let (image_b64, new_hash) = capture_dialog_jpeg_base64(
            &dialog,
            input.displays,
            &CaptureDialogOpts {
                capturer: input.capturer,
                screen_recording_permitted: input.screen_recording_permitted,
                skip_retry_sleep: input.skip_retry_sleep,
            },
        )
        .unwrap_or((None, None));
        let hash_changed = new_hash.is_some() && new_hash != self.last_jpeg_hash;

        if !meta_changed && !hash_changed {
            return None;
        }

        self.last_active = true;
        self.last_dialog_id = Some(dialog.dialog_id);
        self.last_owner = Some(dialog.owner.clone());
        self.last_dims = Some(dims);
        self.last_can_interact = input.can_interact;
        self.last_screen_recording_permitted = Some(input.screen_recording_permitted);
        if new_hash.is_some() {
            self.last_jpeg_hash = new_hash;
        }

        Some(DirectControlMsg::HostAuthDialogState {
            active: true,
            dialog_id: Some(dialog.dialog_id),
            owner: Some(dialog.owner),
            width: Some(dialog.width),
            height: Some(dialog.height),
            image_jpeg_base64: image_b64,
            can_interact: input.can_interact,
            screen_recording_permitted: Some(input.screen_recording_permitted),
        })
    }
}
