use iwr_host::{DisplayBounds, RecordedInputOp};
use iwr_protocol::SpecialAction;
use serde::Deserialize;

pub const WORKER_FAST_PIPE_TIMEOUT_MS: u32 = 1_200;
pub const WORKER_UNLOCK_PIPE_TIMEOUT_MS: u32 = 10_000;
pub const DEFAULT_CONTROL_TOKEN_TTL_MS: u64 = 90_000;
pub const MAX_CONTROL_TOKEN_TTL_MS: u64 = 300_000;
pub const MIN_CONTROL_TOKEN_LEN: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub enum WorkerPipeRequest {
    Ping,
    Wake,
    WakeAndDismissCurtain,
    Unlock {
        password: String,
    },
    Capture,
    SetControlToken {
        token: String,
        owner_pid: u32,
        ttl_ms: u64,
    },
    ClearControlToken {
        owner_pid: Option<u32>,
    },
    Input {
        op: RecordedInputOp,
        uipi_fallback: bool,
        control_token: Option<String>,
    },
}

pub fn zeroize_string(s: &mut String) {
    // SAFETY: Overwriting UTF-8 bytes with ASCII NUL preserves valid UTF-8 before clearing.
    unsafe {
        s.as_bytes_mut().fill(0);
    }
    s.clear();
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    core::hint::black_box(diff) == 0
}

pub fn normalize_windows_exe_path(path: &str) -> String {
    let trimmed = path.trim();
    let stripped = if let Some(rest) = trimmed.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        trimmed.to_string()
    };
    stripped.replace('/', "\\").to_ascii_lowercase()
}

pub fn verify_exe_path_matches(client_exe_path: &str, expected_exe_path: &str) -> bool {
    let a = normalize_windows_exe_path(client_exe_path);
    let b = normalize_windows_exe_path(expected_exe_path);
    !a.is_empty() && !b.is_empty() && a == b
}

pub fn validate_console_session_binding(
    client_sid: u32,
    worker_sid: u32,
    active_console_sid: u32,
) -> Result<(), &'static str> {
    if worker_sid == 0 || worker_sid == u32::MAX {
        return Err("invalid_worker_session");
    }
    if active_console_sid == 0 || active_console_sid == u32::MAX {
        return Err("no_active_console_session");
    }
    if client_sid == 0 || client_sid != worker_sid || client_sid != active_console_sid {
        return Err("session_mismatch");
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct ControlFallbackTokenStore {
    active: Option<ActiveControlToken>,
}

#[derive(Debug)]
struct ActiveControlToken {
    owner_pid: u32,
    session_id: u32,
    token: String,
    expires_at_ms: u64,
}

impl Drop for ActiveControlToken {
    fn drop(&mut self) {
        zeroize_string(&mut self.token);
    }
}

impl ControlFallbackTokenStore {
    pub fn set_token(
        &mut self,
        owner_pid: u32,
        session_id: u32,
        mut token: String,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<(), &'static str> {
        if owner_pid == 0 || session_id == 0 || session_id == u32::MAX {
            zeroize_string(&mut token);
            return Err("invalid_owner_or_session");
        }
        if token.len() < MIN_CONTROL_TOKEN_LEN || token.len() > 256 {
            zeroize_string(&mut token);
            return Err("invalid_token_length");
        }
        let clamped_ttl = ttl_ms.clamp(5_000, MAX_CONTROL_TOKEN_TTL_MS);
        self.active = Some(ActiveControlToken {
            owner_pid,
            session_id,
            token,
            expires_at_ms: now_ms.saturating_add(clamped_ttl),
        });
        Ok(())
    }

    pub fn clear(&mut self, owner_pid_filter: Option<u32>) {
        let should_clear = match (owner_pid_filter, self.active.as_ref()) {
            (None, _) => true,
            (Some(pid), Some(cur)) => cur.owner_pid == pid,
            (Some(_), None) => false,
        };
        if should_clear {
            self.active = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn authorize_uipi_fallback(
        &mut self,
        client_pid: u32,
        client_sid: u32,
        worker_sid: u32,
        active_console_sid: u32,
        client_exe_path: &str,
        expected_exe_path: &str,
        presented_token: Option<&str>,
        now_ms: u64,
    ) -> Result<(), &'static str> {
        if !verify_exe_path_matches(client_exe_path, expected_exe_path) {
            return Err("exe_path_mismatch");
        }
        validate_console_session_binding(client_sid, worker_sid, active_console_sid)?;
        let Some(ref cur) = self.active else {
            return Err("no_active_control_token");
        };
        if now_ms > cur.expires_at_ms {
            self.active = None;
            return Err("control_token_expired");
        }
        if client_pid == 0 || client_pid != cur.owner_pid {
            return Err("owner_pid_mismatch");
        }
        if client_sid != cur.session_id {
            return Err("token_session_mismatch");
        }
        let Some(tok) = presented_token else {
            return Err("missing_control_token");
        };
        if !constant_time_eq(tok.as_bytes(), cur.token.as_bytes()) {
            return Err("invalid_control_token");
        }
        Ok(())
    }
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
        "set-control-token" => {
            let token = val
                .get("token")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "missing token for set-control-token".to_string())?;
            let owner_pid = val
                .get("ownerPid")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&p| p != 0)
                .ok_or_else(|| "missing ownerPid for set-control-token".to_string())?;
            let ttl_ms = val
                .get("ttlMs")
                .and_then(|v| v.as_u64())
                .unwrap_or(DEFAULT_CONTROL_TOKEN_TTL_MS);
            Ok(WorkerPipeRequest::SetControlToken {
                token: token.to_string(),
                owner_pid,
                ttl_ms,
            })
        }
        "clear-control-token" => {
            let owner_pid = val
                .get("ownerPid")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&p| p != 0);
            Ok(WorkerPipeRequest::ClearControlToken { owner_pid })
        }
        "input" => {
            let uipi_fallback = val
                .get("uipiFallback")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let control_token = val
                .get("controlToken")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            if let Some(event_val) = val.get("event") {
                let rec: RecordedInputOp = serde_json::from_value(event_val.clone())
                    .map_err(|e| format!("invalid recorded input op: {e}"))?;
                return Ok(WorkerPipeRequest::Input {
                    op: rec,
                    uipi_fallback,
                    control_token,
                });
            }
            let simple: SimpleWorkerInputOp = serde_json::from_value(val)
                .map_err(|e| format!("invalid worker input op: {e}"))?;
            Ok(WorkerPipeRequest::Input {
                op: simple.into(),
                uipi_fallback,
                control_token,
            })
        }
        other => Err(format!("unsupported worker pipe op: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlock_pipe_timeout_exceeds_eight_seconds_while_fast_ops_stay_bounded() {
        assert_eq!(WORKER_FAST_PIPE_TIMEOUT_MS, 1_200);
        const { assert!(WORKER_UNLOCK_PIPE_TIMEOUT_MS >= 8_000) };
    }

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
    fn parse_worker_pipe_request_covers_control_capture_token_and_input_ops() {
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
                br#"{"op":"set-control-token","token":"0123456789abcdef0123456789abcdef","ownerPid":4242,"ttlMs":45000}"#
            ),
            Ok(WorkerPipeRequest::SetControlToken {
                token: "0123456789abcdef0123456789abcdef".to_string(),
                owner_pid: 4242,
                ttl_ms: 45_000,
            })
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"clear-control-token","ownerPid":4242}"#),
            Ok(WorkerPipeRequest::ClearControlToken {
                owner_pid: Some(4242),
            })
        );

        assert_eq!(
            parse_worker_pipe_request(
                br#"{"op":"input","kind":"move_abs","x":100,"y":200,"screen_x":-1920,"screen_y":0,"width":3840,"height":1080}"#
            ),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::MoveAbs {
                    x: 100,
                    y: 200,
                    virtual_bounds: DisplayBounds::new(-1920, 0, 3840, 1080),
                },
                uipi_fallback: false,
                control_token: None,
            })
        );
        assert_eq!(
            parse_worker_pipe_request(
                br#"{"op":"input","kind":"mouse_btn","button":0,"down":true,"uipiFallback":true,"controlToken":"tok123"}"#
            ),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::MouseButton {
                    button: 0,
                    down: true,
                },
                uipi_fallback: true,
                control_token: Some("tok123".to_string()),
            })
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"move_rel","dx":-4,"dy":7}"#),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::MoveRel { dx: -4, dy: 7 },
                uipi_fallback: false,
                control_token: None,
            })
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"wheel","dx":0,"dy":120}"#),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::Wheel { dx: 0, dy: 120 },
                uipi_fallback: false,
                control_token: None,
            })
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"key","code":"KeyA","down":true}"#),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::Key {
                    code: "KeyA".to_string(),
                    down: true,
                },
                uipi_fallback: false,
                control_token: None,
            })
        );
        assert_eq!(
            parse_worker_pipe_request(br#"{"op":"input","kind":"type_text","text":"abc"}"#),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::TypeText {
                    text: "abc".to_string(),
                },
                uipi_fallback: false,
                control_token: None,
            })
        );
        assert_eq!(
            parse_worker_pipe_request(
                br#"{"op":"input","kind":"special","action":"ctrl-alt-del"}"#
            ),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::Special {
                    action: SpecialAction::CtrlAltDel,
                },
                uipi_fallback: false,
                control_token: None,
            })
        );

        let recorded = serde_json::json!({
            "op": "input",
            "uipiFallback": true,
            "controlToken": "abc",
            "event": RecordedInputOp::Key {
                code: "Enter".to_string(),
                down: false,
            }
        });
        assert_eq!(
            parse_worker_pipe_request(&serde_json::to_vec(&recorded).unwrap()),
            Ok(WorkerPipeRequest::Input {
                op: RecordedInputOp::Key {
                    code: "Enter".to_string(),
                    down: false,
                },
                uipi_fallback: true,
                control_token: Some("abc".to_string()),
            })
        );

        assert!(parse_worker_pipe_request(br#"{"op":"unlock"}"#).is_err());
        assert!(parse_worker_pipe_request(br#"{"op":"set-control-token","ownerPid":1}"#).is_err());
        assert!(parse_worker_pipe_request(br#"{"op":"unknown"}"#).is_err());
    }

    #[test]
    fn caller_verification_rejects_unauthorized_pid_exe_path_session_and_token() {
        let installed = r"C:\Program Files\iwRemote\iwRemote.exe";
        let verbatim_same = r"\\?\c:/program files/iwremote/iwRemote.exe";
        let impostor = r"C:\Temp\evil.exe";
        let valid_tok = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        assert!(verify_exe_path_matches(verbatim_same, installed));
        assert!(!verify_exe_path_matches(impostor, installed));
        assert!(!verify_exe_path_matches("", installed));

        let mut store = ControlFallbackTokenStore::default();
        // No token registered yet -> denied.
        assert_eq!(
            store.authorize_uipi_fallback(100, 1, 1, 1, installed, installed, Some(valid_tok), 1_000),
            Err("no_active_control_token")
        );

        // Short token rejected on registration.
        assert_eq!(
            store.set_token(100, 1, "short".to_string(), 1_000, 60_000),
            Err("invalid_token_length")
        );

        store
            .set_token(100, 1, valid_tok.to_string(), 1_000, 60_000)
            .expect("valid token accepted");

        // Exact match -> authorized.
        assert_eq!(
            store.authorize_uipi_fallback(
                100,
                1,
                1,
                1,
                verbatim_same,
                installed,
                Some(valid_tok),
                5_000,
            ),
            Ok(())
        );

        // Wrong executable path -> denied.
        assert_eq!(
            store.authorize_uipi_fallback(100, 1, 1, 1, impostor, installed, Some(valid_tok), 5_000),
            Err("exe_path_mismatch")
        );

        // Wrong PID (another local instance or impostor process) -> denied.
        assert_eq!(
            store.authorize_uipi_fallback(101, 1, 1, 1, installed, installed, Some(valid_tok), 5_000),
            Err("owner_pid_mismatch")
        );

        // Wrong console session (client not on active console session) -> denied.
        assert_eq!(
            store.authorize_uipi_fallback(100, 1, 1, 2, installed, installed, Some(valid_tok), 5_000),
            Err("session_mismatch")
        );
        assert_eq!(
            store.authorize_uipi_fallback(100, 2, 1, 1, installed, installed, Some(valid_tok), 5_000),
            Err("session_mismatch")
        );

        // Missing or wrong token -> denied.
        assert_eq!(
            store.authorize_uipi_fallback(100, 1, 1, 1, installed, installed, None, 5_000),
            Err("missing_control_token")
        );
        assert_eq!(
            store.authorize_uipi_fallback(
                100,
                1,
                1,
                1,
                installed,
                installed,
                Some("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"),
                5_000,
            ),
            Err("invalid_control_token")
        );

        // Expired token -> denied and purged.
        assert_eq!(
            store.authorize_uipi_fallback(
                100,
                1,
                1,
                1,
                installed,
                installed,
                Some(valid_tok),
                62_000,
            ),
            Err("control_token_expired")
        );
        assert_eq!(
            store.authorize_uipi_fallback(
                100,
                1,
                1,
                1,
                installed,
                installed,
                Some(valid_tok),
                62_001,
            ),
            Err("no_active_control_token")
        );

        // Explicit clear by owner PID revokes immediately.
        store
            .set_token(200, 1, valid_tok.to_string(), 70_000, 60_000)
            .unwrap();
        store.clear(Some(999)); // non-matching PID does not clear
        assert_eq!(
            store.authorize_uipi_fallback(200, 1, 1, 1, installed, installed, Some(valid_tok), 71_000),
            Ok(())
        );
        store.clear(Some(200));
        assert_eq!(
            store.authorize_uipi_fallback(200, 1, 1, 1, installed, installed, Some(valid_tok), 71_001),
            Err("no_active_control_token")
        );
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
