use iwr_host::{DisplayBounds, RecordedInputOp};
use iwr_protocol::SpecialAction;
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub enum WorkerPipeRequest {
    Ping,
    Wake,
    WakeAndDismissCurtain,
    Unlock { password: String },
    Capture,
    Input(RecordedInputOp),
}

pub fn resolve_target_session_id_with(
    session_id: Option<u32>,
    active_console_sid: u32,
) -> Result<u32, String> {
    let sid = session_id
        .filter(|&s| s != 0)
        .unwrap_or(active_console_sid);
    if sid == 0 || sid == u32::MAX {
        Err("no active interactive WTS session".to_string())
    } else {
        Ok(sid)
    }
}

pub fn worker_pipe_name(sid: u32) -> String {
    format!(r"\\.\pipe\iwr-winlogon-worker-{sid}")
}

pub fn validate_worker_client_session(client_sid: u32, worker_sid: u32) -> Result<(), String> {
    if client_sid != 0 && client_sid != worker_sid {
        Err(format!(
            "cross-session worker pipe client rejected (client session {client_sid}, worker session {worker_sid})"
        ))
    } else {
        Ok(())
    }
}

pub fn validate_service_session_access(
    client_sid: u32,
    requested_sid: Option<u32>,
) -> Result<(), String> {
    if client_sid != 0 {
        if let Some(req_sid) = requested_sid {
            if req_sid != 0 && req_sid != client_sid {
                return Err(format!(
                    "cross-session service pipe request rejected (client session {client_sid}, requested {req_sid})"
                ));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
enum SimpleWorkerInputOp {
    #[serde(rename = "move_abs")]
    MoveAbs {
        x: i32,
        y: i32,
        #[serde(alias = "screenX")]
        screen_x: i32,
        #[serde(alias = "screenY")]
        screen_y: i32,
        width: i32,
        height: i32,
    },
    #[serde(rename = "move_rel")]
    MoveRel { dx: i32, dy: i32 },
    #[serde(rename = "mouse_btn")]
    MouseBtn { button: u8, down: bool },
    #[serde(rename = "wheel")]
    Wheel { dx: i32, dy: i32 },
    #[serde(rename = "key")]
    Key { code: String, down: bool },
    #[serde(rename = "type_text")]
    TypeText { text: String },
    #[serde(rename = "special")]
    Special { action: SpecialAction },
}

impl From<SimpleWorkerInputOp> for RecordedInputOp {
    fn from(op: SimpleWorkerInputOp) -> Self {
        match op {
            SimpleWorkerInputOp::MoveAbs {
                x,
                y,
                screen_x,
                screen_y,
                width,
                height,
            } => RecordedInputOp::MoveAbs {
                x,
                y,
                virtual_bounds: DisplayBounds::new(screen_x, screen_y, width, height),
            },
            SimpleWorkerInputOp::MoveRel { dx, dy } => RecordedInputOp::MoveRel { dx, dy },
            SimpleWorkerInputOp::MouseBtn { button, down } => {
                RecordedInputOp::MouseButton { button, down }
            }
            SimpleWorkerInputOp::Wheel { dx, dy } => RecordedInputOp::Wheel { dx, dy },
            SimpleWorkerInputOp::Key { code, down } => RecordedInputOp::Key { code, down },
            SimpleWorkerInputOp::TypeText { text } => RecordedInputOp::TypeText { text },
            SimpleWorkerInputOp::Special { action } => RecordedInputOp::Special { action },
        }
    }
}

pub fn parse_worker_pipe_request(raw: &[u8]) -> Result<WorkerPipeRequest, String> {
    let val: serde_json::Value =
        serde_json::from_slice(raw).map_err(|e| format!("invalid worker request JSON: {e}"))?;
    let op = val
        .get("op")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing op field in worker request".to_string())?;

    match op {
        "ping" => Ok(WorkerPipeRequest::Ping),
        "wake" => Ok(WorkerPipeRequest::Wake),
        "wake_and_dismiss_curtain" => Ok(WorkerPipeRequest::WakeAndDismissCurtain),
        "capture" => Ok(WorkerPipeRequest::Capture),
        "unlock" => {
            let pw = val
                .get("password")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing password for worker unlock".to_string())?;
            Ok(WorkerPipeRequest::Unlock {
                password: pw.to_string(),
            })
        }
        "input" => {
            if let Some(event_val) = val.get("event") {
                let rec: RecordedInputOp = serde_json::from_value(event_val.clone())
                    .map_err(|e| format!("invalid recorded input op: {e}"))?;
                return Ok(WorkerPipeRequest::Input(rec));
            }
            let simple: SimpleWorkerInputOp = serde_json::from_value(val)
                .map_err(|e| format!("invalid worker input op: {e}"))?;
            Ok(WorkerPipeRequest::Input(simple.into()))
        }
        other => Err(format!("unsupported worker pipe op: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_target_session_id_prefers_nonzero_explicit_sid_and_rejects_session0() {
        assert_eq!(resolve_target_session_id_with(Some(2), 1), Ok(2));
        assert_eq!(resolve_target_session_id_with(Some(0), 1), Ok(1));
        assert_eq!(resolve_target_session_id_with(None, 3), Ok(3));
        assert!(resolve_target_session_id_with(None, 0).is_err());
        assert!(resolve_target_session_id_with(Some(0), u32::MAX).is_err());
        assert_eq!(worker_pipe_name(2), r"\\.\pipe\iwr-winlogon-worker-2");
    }

    #[test]
    fn parse_worker_pipe_request_covers_control_capture_and_input_ops() {
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"ping"}"#),
            Ok(WorkerPipeRequest::Ping)
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"wake"}"#),
            Ok(WorkerPipeRequest::Wake)
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"wake_and_dismiss_curtain"}"#),
            Ok(WorkerPipeRequest::WakeAndDismissCurtain)
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"capture"}"#),
            Ok(WorkerPipeRequest::Capture)
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"unlock","password":"pw!"}"#),
            Ok(WorkerPipeRequest::Unlock {
                password: "pw!".to_string()
            })
        );

        assert_eq!(
            parse_worker_pipe_request(
                br#"{"op":"input","kind":"move_abs","x":100,"y":200,"screen_x":-1920,"screen_y":0,"width":3840,"height":1080}"#
            ),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::MoveAbs {
                x: 100,
                y: 200,
                virtual_bounds: DisplayBounds::new(-1920, 0, 3840, 1080),
            }))
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"move_rel","dx":-4,"dy":7}"#),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::MoveRel {
                dx: -4,
                dy: 7,
            }))
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"mouse_btn","button":0,"down":true}"#),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::MouseButton {
                button: 0,
                down: true,
            }))
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"wheel","dx":0,"dy":120}"#),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::Wheel {
                dx: 0,
                dy: 120,
            }))
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"key","code":"KeyA","down":true}"#),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::Key {
                code: "KeyA".to_string(),
                down: true,
            }))
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"type_text","text":"abc"}"#),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::TypeText {
                text: "abc".to_string(),
            }))
        );
        assert_eq!(
            parse_worker_pipe_request(
                br#"{"op":"input","kind":"special","action":"ctrl-alt-del"}"#
            ),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::Special {
                action: SpecialAction::CtrlAltDel,
            }))
        );

        let recorded = serde_json::json!({
            "op": "input",
            "event": RecordedInputOp::Key {
                code: "Enter".to_string(),
                down: false,
            }
        });
        assert_eq!(
            parse_worker_pipe_request(&serde_json::to_vec(&recorded).unwrap()),
            Ok(WorkerPipeRequest::Input(RecordedInputOp::Key {
                code: "Enter".to_string(),
                down: false,
            }))
        );

        assert!(parse_worker_pipe_request(br#"{"op":"unlock"}"#).is_err());
        assert!(parse_worker_pipe_request(br#"{"op":"unknown"}"#).is_err());
    }

    #[test]
    fn pipe_session_access_validation_rejects_cross_session_and_allows_system_or_same_session() {
        assert!(validate_worker_client_session(0, 2).is_ok());
        assert!(validate_worker_client_session(2, 2).is_ok());
        assert!(validate_worker_client_session(1, 2).is_err());

        assert!(validate_service_session_access(0, Some(2)).is_ok());
        assert!(validate_service_session_access(2, None).is_ok());
        assert!(validate_service_session_access(2, Some(0)).is_ok());
        assert!(validate_service_session_access(2, Some(2)).is_ok());
        assert!(validate_service_session_access(2, Some(1)).is_err());
    }
}
