use std::sync::atomic::{AtomicUsize, Ordering};

use iwr_capture::{CaptureBackend, RawRgbaFrame, SyntheticCaptureBackend};
use iwr_protocol::{DirectControlMsg, DisplayInfo};

use super::{AuthDialogEvalInput, DetectedAuthDialog, SessionAuthDialogTracker};

struct GatedCapture {
    inner: SyntheticCaptureBackend,
    calls: AtomicUsize,
    succeed_from: usize,
    succeed_until_excl: usize,
}

impl CaptureBackend for GatedCapture {
    fn list_displays(&self) -> Vec<DisplayInfo> {
        self.inner.list_displays()
    }

    fn capture_rgba(&self, display_id: &str) -> Result<RawRgbaFrame, String> {
        let idx = self.calls.fetch_add(1, Ordering::AcqRel);
        if (self.succeed_from..self.succeed_until_excl).contains(&idx) {
            self.inner.capture_rgba(display_id)
        } else {
            Err("sck_no_frame_yet".to_string())
        }
    }
}

fn eval_dialog(
    tracker: &mut SessionAuthDialogTracker,
    capturer: &dyn CaptureBackend,
    displays: &[DisplayInfo],
    screen_recording_permitted: bool,
) -> Option<DirectControlMsg> {
    tracker.evaluate(AuthDialogEvalInput {
        detected: Some(DetectedAuthDialog {
            dialog_id: 88,
            owner: "coreautha".to_string(),
            x: 100,
            y: 120,
            width: 420,
            height: 240,
        }),
        screen_locked: false,
        can_interact: true,
        screen_recording_permitted,
        skip_retry_sleep: true,
        displays,
        capturer,
    })
}

#[test]
fn tracker_ignores_transient_capture_failures_after_initial_snapshot() {
    let capturer = GatedCapture {
        inner: SyntheticCaptureBackend::with_primary(1280, 720),
        calls: AtomicUsize::new(0),
        succeed_from: 0,
        succeed_until_excl: 1,
    };
    let displays = capturer.list_displays();
    let mut tracker = SessionAuthDialogTracker::default();
    assert!(matches!(
        eval_dialog(&mut tracker, &capturer, &displays, true),
        Some(DirectControlMsg::HostAuthDialogState {
            active: true,
            image_jpeg_base64: Some(_),
            ..
        })
    ));
    for _ in 0..2 {
        assert!(eval_dialog(&mut tracker, &capturer, &displays, true).is_none());
    }
}

#[test]
fn cold_sck_retry_succeeds_on_attempt_two_and_permission_false_skips_capture() {
    let capturer = GatedCapture {
        inner: SyntheticCaptureBackend::with_primary(1280, 720),
        calls: AtomicUsize::new(0),
        succeed_from: 1,
        succeed_until_excl: usize::MAX,
    };
    let displays = capturer.list_displays();
    let mut tracker = SessionAuthDialogTracker::default();

    let denied = eval_dialog(&mut tracker, &capturer, &displays, false).expect("emits denied");
    assert!(matches!(
        denied,
        DirectControlMsg::HostAuthDialogState {
            active: true,
            image_jpeg_base64: None,
            screen_recording_permitted: Some(false),
            ..
        }
    ));
    assert_eq!(capturer.calls.load(Ordering::Acquire), 0);

    let retried = eval_dialog(&mut tracker, &capturer, &displays, true).expect("retry produces JPEG");
    assert!(matches!(
        retried,
        DirectControlMsg::HostAuthDialogState {
            active: true,
            image_jpeg_base64: Some(_),
            screen_recording_permitted: Some(true),
            ..
        }
    ));
    assert_eq!(capturer.calls.load(Ordering::Acquire), 2);
}
