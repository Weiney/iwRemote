use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, msg_send_id};
use objc2_foundation::{NSError, NSInteger, NSString};

use super::LocalAuthResponse;

#[link(name = "LocalAuthentication", kind = "framework")]
extern "C" {}

const LA_POLICY_DEVICE_OWNER_AUTHENTICATION: isize = 2;
const AUTH_TIMEOUT: Duration = Duration::from_secs(120);

fn map_can_evaluate_error(code: NSInteger, message: Option<String>) -> LocalAuthResponse {
    let err_code = match code {
        -5 => "not_configured",
        -2 | -4 | -9 => "canceled",
        _ => "unavailable",
    };
    LocalAuthResponse::err(err_code, message)
}

fn map_evaluate_error(code: NSInteger, message: Option<String>) -> LocalAuthResponse {
    let err_code = match code {
        -2 | -4 | -9 => "canceled",
        -5 => "not_configured",
        _ => "failed",
    };
    LocalAuthResponse::err(err_code, message)
}

pub fn authenticate(reason: &str) -> LocalAuthResponse {
    let Some(la_cls) = AnyClass::get("LAContext") else {
        return LocalAuthResponse::err(
            "unavailable",
            Some("LocalAuthentication LAContext class unavailable".to_string()),
        );
    };

    let clean_reason = if reason.trim().is_empty() {
        "请验证您的身份以继续"
    } else {
        reason.trim()
    };

    let (tx, rx) = mpsc::sync_channel::<LocalAuthResponse>(1);

    let ctx: Option<Retained<AnyObject>> = autoreleasepool(|_| {
        let ctx: Retained<AnyObject> = unsafe { msg_send_id![la_cls, new] };
        let mut ns_err: Option<Retained<NSError>> = None;
        let can_eval: Bool = unsafe {
            msg_send![
                &*ctx,
                canEvaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTHENTICATION,
                error: &mut ns_err
            ]
        };
        if !can_eval.as_bool() {
            let resp = match ns_err {
                Some(err) => {
                    map_can_evaluate_error(err.code(), Some(err.localizedDescription().to_string()))
                }
                None => LocalAuthResponse::err("unavailable", None),
            };
            let _ = tx.send(resp);
            return None;
        }

        let ns_reason = NSString::from_str(clean_reason);
        let reply_tx = tx.clone();
        let block = RcBlock::new(move |success: Bool, err_ptr: *mut NSError| {
            let resp = if success.as_bool() {
                LocalAuthResponse::ok()
            } else if let Some(err_nn) = NonNull::new(err_ptr) {
                // SAFETY: `LAContext` passes a valid `NSError*` for the duration of the reply block.
                let err = unsafe { err_nn.as_ref() };
                map_evaluate_error(err.code(), Some(err.localizedDescription().to_string()))
            } else {
                LocalAuthResponse::err("failed", None)
            };
            let _ = reply_tx.send(resp);
        });

        unsafe {
            let _: () = msg_send![
                &*ctx,
                evaluatePolicy: LA_POLICY_DEVICE_OWNER_AUTHENTICATION,
                localizedReason: &*ns_reason,
                reply: &*block
            ];
        }
        Some(ctx)
    });

    let Some(ctx) = ctx else {
        return rx
            .recv()
            .unwrap_or_else(|_| LocalAuthResponse::err("unavailable", None));
    };

    match rx.recv_timeout(AUTH_TIMEOUT) {
        Ok(resp) => resp,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            unsafe {
                let _: () = msg_send![&*ctx, invalidate];
            }
            LocalAuthResponse::err("canceled", Some("authentication timed out".to_string()))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            LocalAuthResponse::err("failed", Some("authentication callback dropped".to_string()))
        }
    }
}
