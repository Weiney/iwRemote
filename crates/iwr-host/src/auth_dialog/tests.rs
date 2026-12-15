use iwr_capture::{CaptureBackend, RawRgbaFrame, SyntheticCaptureBackend};
use iwr_input::DisplayBounds;
use iwr_protocol::{DirectControlMsg, DisplayInfo};

use super::snapshot::{downsample_2x_subrect, map_logical_to_pixels};
use super::{
    encode_base64_standard, fnv1a_hash64, is_system_auth_window, AuthDialogEvalInput,
    DetectedAuthDialog, SessionAuthDialogTracker,
};

#[test]
fn classifier_rejects_idle_coreautha_and_main_password_app_windows() {
    assert!(!is_system_auth_window("coreautha", 25, (64, 64)));
    assert!(!is_system_auth_window("coreautha", 25, (1440, 900)));
    assert!(!is_system_auth_window("coreautha", -1, (420, 260)));
    assert!(!is_system_auth_window("SecurityAgent", -1, (480, 300)));
    assert!(!is_system_auth_window("pinentry-mac", -5, (400, 180)));
    assert!(!is_system_auth_window("1Password", 0, (420, 320)));
    assert!(!is_system_auth_window("Bitwarden", 0, (420, 320)));
    assert!(!is_system_auth_window("Finder", 25, (420, 320)));

    assert!(is_system_auth_window("coreautha", 25, (420, 260)));
    assert!(is_system_auth_window("SecurityAgent", 25, (480, 300)));
    assert!(is_system_auth_window("pinentry-mac", 8, (400, 180)));
    assert!(is_system_auth_window("pinentry", 8, (400, 180)));
    assert!(is_system_auth_window("SSHAskPass", 8, (360, 160)));
    assert!(is_system_auth_window("1Password", 10, (440, 340)));
    assert!(is_system_auth_window("Secretive", 10, (420, 260)));
}

#[test]
fn base64_encoder_matches_rfc4648_standard_vectors() {
    assert_eq!(encode_base64_standard(b""), "");
    assert_eq!(encode_base64_standard(b"f"), "Zg==");
    assert_eq!(encode_base64_standard(b"fo"), "Zm8=");
    assert_eq!(encode_base64_standard(b"foo"), "Zm9v");
    assert_eq!(encode_base64_standard(b"foobar"), "Zm9vYmFy");
    assert_eq!(encode_base64_standard(&[0xff, 0xd8, 0xff, 0xe0]), "/9j/4A==");
}

#[test]
fn subrect_cropper_maps_logical_coords_and_downsamples_large_retina_rects() {
    let mapped = map_logical_to_pixels(
        (100, 50, 400, 250),
        DisplayBounds::new(0, 0, 1512, 982),
        (3024, 1964),
    )
    .expect("mapped pixel rect");
    assert_eq!(mapped, (200, 100, 800, 500));

    let frame = RawRgbaFrame {
        width: 1200,
        height: 900,
        rgba: vec![200u8; 1200 * 900 * 4],
    };
    let down = downsample_2x_subrect(&frame, (0, 0, 1200, 900));
    assert_eq!(down.width, 600);
    assert_eq!(down.height, 450);
    assert_eq!(down.rgba[0], 200);
}

struct TestEvalCtx<'a> {
    capturer: &'a dyn CaptureBackend,
    displays: &'a [DisplayInfo],
    screen_locked: bool,
}

fn eval_with(
    tracker: &mut SessionAuthDialogTracker,
    detected: Option<DetectedAuthDialog>,
    ctx: &TestEvalCtx<'_>,
) -> Option<DirectControlMsg> {
    tracker.evaluate(AuthDialogEvalInput {
        detected,
        screen_locked: ctx.screen_locked,
        can_interact: true,
        screen_recording_permitted: true,
        skip_retry_sleep: true,
        displays: ctx.displays,
        capturer: ctx.capturer,
    })
}

#[test]
fn tracker_suppresses_identical_frames_and_emits_on_pixel_or_state_changes() {
    let capturer = SyntheticCaptureBackend::with_primary(1280, 720);
    capturer.set_animated(false);
    let displays = capturer.list_displays();
    let dialog = DetectedAuthDialog {
        dialog_id: 77,
        owner: "coreautha".to_string(),
        x: 0,
        y: 480,
        width: 420,
        height: 240,
    };
    let ctx = TestEvalCtx {
        capturer: &capturer,
        displays: &displays,
        screen_locked: false,
    };

    let mut tracker = SessionAuthDialogTracker::default();
    assert!(eval_with(&mut tracker, None, &ctx).is_none());

    let first = eval_with(&mut tracker, Some(dialog.clone()), &ctx).expect("tick 1 emits state");
    assert!(matches!(
        first,
        DirectControlMsg::HostAuthDialogState {
            active: true,
            dialog_id: Some(77),
            image_jpeg_base64: Some(_),
            can_interact: true,
            screen_recording_permitted: Some(true),
            ..
        }
    ));
    assert!(eval_with(&mut tracker, Some(dialog.clone()), &ctx).is_none());

    capturer.set_animated(true);
    let _ = eval_with(&mut tracker, Some(dialog.clone()), &ctx);
    let updated = eval_with(&mut tracker, Some(dialog.clone()), &ctx).expect("pixel change emits");
    assert!(matches!(
        updated,
        DirectControlMsg::HostAuthDialogState {
            active: true,
            image_jpeg_base64: Some(_),
            ..
        }
    ));

    let locked_ctx = TestEvalCtx {
        screen_locked: true,
        ..ctx
    };
    let locked = eval_with(&mut tracker, Some(dialog), &locked_ctx).expect("lock hides dialog");
    assert_eq!(
        locked,
        DirectControlMsg::HostAuthDialogState {
            active: false,
            dialog_id: None,
            owner: None,
            width: None,
            height: None,
            image_jpeg_base64: None,
            can_interact: true,
            screen_recording_permitted: Some(true),
        }
    );
    assert_ne!(fnv1a_hash64(b"a"), fnv1a_hash64(b"b"));
}
