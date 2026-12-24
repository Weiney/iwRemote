use super::*;
use iwr_input::FakeInputBackend;

#[test]
fn should_auto_lock_matrix_matches_policy() {
    assert!(should_auto_lock(AutoLockPolicy::Always, false));
    assert!(should_auto_lock(AutoLockPolicy::Always, true));
    assert!(!should_auto_lock(AutoLockPolicy::IfWasLocked, false));
    assert!(should_auto_lock(AutoLockPolicy::IfWasLocked, true));
    assert!(!should_auto_lock(AutoLockPolicy::Never, false));
    assert!(!should_auto_lock(AutoLockPolicy::Never, true));
}

#[test]
fn should_auto_lock_with_context_covers_all_auto_and_explicit_branches() {
    let base = AutoLockContext {
        was_locked_on_connect: false,
        auth_kind: SessionAuthKind::UnattendedCredential,
        unattended_curtain_activated: true,
        session_curtain_active_at_end: true,
        local_emergency_exit_triggered: false,
        recent_genuine_local_input: false,
        lock_screen_reachable: true,
    };

    // Never / Always / IfWasLocked
    assert!(!should_auto_lock_with_context(AutoLockPolicy::Never, &base));
    assert!(should_auto_lock_with_context(AutoLockPolicy::Always, &base));
    assert!(!should_auto_lock_with_context(
        AutoLockPolicy::IfWasLocked,
        &base
    ));
    assert!(should_auto_lock_with_context(
        AutoLockPolicy::IfWasLocked,
        &AutoLockContext {
            was_locked_on_connect: true,
            ..base
        }
    ));

    // Auto branch 1: was_locked_on_connect -> always true even for InteractiveApproval / local input.
    assert!(should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            was_locked_on_connect: true,
            auth_kind: SessionAuthKind::InteractiveApproval,
            unattended_curtain_activated: false,
            session_curtain_active_at_end: false,
            local_emergency_exit_triggered: true,
            recent_genuine_local_input: true,
            lock_screen_reachable: false,
        }
    ));

    // Auto branch 2: InteractiveApproval -> false.
    assert!(!should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            auth_kind: SessionAuthKind::InteractiveApproval,
            ..base
        }
    ));

    // Auto branch 3: local_emergency_exit_triggered or recent_genuine_local_input -> false.
    assert!(!should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            local_emergency_exit_triggered: true,
            ..base
        }
    ));
    assert!(!should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            recent_genuine_local_input: true,
            ..base
        }
    ));

    // Auto branch 4: TempPassword without active curtain at end -> false.
    assert!(!should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            auth_kind: SessionAuthKind::TempPassword,
            unattended_curtain_activated: false,
            session_curtain_active_at_end: false,
            ..base
        }
    ));
    // TempPassword WITH curtain active at end -> lock_screen_reachable.
    assert!(should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            auth_kind: SessionAuthKind::TempPassword,
            unattended_curtain_activated: false,
            session_curtain_active_at_end: true,
            lock_screen_reachable: true,
            ..base
        }
    ));

    // Auto branch 5: session_curtain_active_at_end || unattended_curtain_activated -> lock_screen_reachable.
    assert!(should_auto_lock_with_context(AutoLockPolicy::Auto, &base));
    assert!(should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            session_curtain_active_at_end: false,
            unattended_curtain_activated: true,
            ..base
        }
    ));
    assert!(!should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            lock_screen_reachable: false,
            ..base
        }
    ));

    // Auto branch 6: UnattendedCredential with local human active on connect (no curtain) -> false.
    assert!(!should_auto_lock_with_context(
        AutoLockPolicy::Auto,
        &AutoLockContext {
            unattended_curtain_activated: false,
            session_curtain_active_at_end: false,
            ..base
        }
    ));
}

#[test]
fn simulated_unlock_enforces_rate_limit_and_cooldown_and_validation() {
    let ctrl = ScreenLockController::new(true);
    let input = FakeInputBackend::with_log_path(None);
    ctrl.set_simulated_locked(true);
    ctrl.set_simulated_password("secret-pass");

    // Disabled remote unlock does not consume an attempt
    let disabled = ctrl.attempt_unlock("10.0.0.1", "secret-pass".to_string(), false, &input);
    assert!(matches!(
        disabled,
        DirectControlMsg::UnlockOsResult {
            ok: false,
            locked: true,
            remaining_attempts: 3,
            ..
        }
    ));

    // Empty or oversized password does not consume an attempt
    let empty = ctrl.attempt_unlock("10.0.0.1", String::new(), true, &input);
    assert!(matches!(
        empty,
        DirectControlMsg::UnlockOsResult {
            ok: false,
            locked: true,
            remaining_attempts: 3,
            ..
        }
    ));
    let too_long = ctrl.attempt_unlock("10.0.0.1", "a".repeat(257), true, &input);
    assert!(matches!(
        too_long,
        DirectControlMsg::UnlockOsResult {
            ok: false,
            locked: true,
            remaining_attempts: 3,
            ..
        }
    ));

    // 3 wrong attempts decrement 3 -> 2 -> 1 -> 0 for IP 10.0.0.1
    for expected_rem in [2u8, 1, 0] {
        let res = ctrl.attempt_unlock("10.0.0.1", "wrong".to_string(), true, &input);
        assert!(matches!(
            res,
            DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: true,
                remaining_attempts,
                ..
            } if remaining_attempts == expected_rem
        ));
    }

    // Even the right password is blocked during 30s cooldown for 10.0.0.1
    let blocked = ctrl.attempt_unlock("10.0.0.1", "secret-pass".to_string(), true, &input);
    assert!(matches!(
        blocked,
        DirectControlMsg::UnlockOsResult {
            ok: false,
            locked: true,
            remaining_attempts: 0,
            ..
        }
    ));
    assert!(ctrl.is_simulated_locked());

    // Another client IP 10.0.0.2 still has its own 3 attempts and can unlock
    let ok_res = ctrl.attempt_unlock("10.0.0.2", "secret-pass".to_string(), true, &input);
    assert!(matches!(
        ok_res,
        DirectControlMsg::UnlockOsResult {
            ok: true,
            locked: false,
            remaining_attempts: 3,
            error: None,
        }
    ));
    assert!(!ctrl.is_simulated_locked());

    // lock_now in fake mode sets simulated_locked = true without touching real OS
    ctrl.lock_now(&input);
    assert!(ctrl.is_simulated_locked());
    assert!(input.ops().is_empty());
}

#[test]
fn unlock_rate_limiter_prunes_expired_cooldowns_and_serializes_concurrent_attempts() {
    use std::sync::Arc;
    use std::time::Instant;

    let limiter = rate_limit::UnlockRateLimiter::default();
    let t0 = Instant::now();
    assert_eq!(limiter.record_failure_at("192.0.2.1", t0), 2);
    assert_eq!(limiter.record_failure_at("192.0.2.1", t0), 1);
    assert_eq!(limiter.record_failure_at("192.0.2.1", t0), 0);
    assert_eq!(limiter.remaining_attempts_at("192.0.2.1", t0), 0);
    assert_eq!(limiter.bucket_count(), 1);

    // After cooldown expires + 2 * UNLOCK_COOLDOWN, inserting a new key prunes the old record.
    let t_stale = t0 + UNLOCK_COOLDOWN + UNLOCK_COOLDOWN * 2 + std::time::Duration::from_secs(1);
    assert_eq!(limiter.record_failure_at("192.0.2.2", t_stale), 2);
    assert_eq!(limiter.bucket_count(), 1);
    assert_eq!(
        limiter.remaining_attempts_at("192.0.2.1", t_stale),
        MAX_UNLOCK_ATTEMPTS
    );

    // Concurrent attempt_unlock calls from the same IP are serialized by attempt_mutex.
    let ctrl = Arc::new(ScreenLockController::new(true));
    ctrl.set_simulated_locked(true);
    ctrl.set_simulated_password("correct-pw");
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let c = Arc::clone(&ctrl);
            std::thread::spawn(move || {
                let input = FakeInputBackend::with_log_path(None);
                c.attempt_unlock("198.51.100.7", "wrong-pw".to_string(), true, &input)
            })
        })
        .collect();
    let mut rem_seq = Vec::new();
    for h in handles {
        let res = h.join().unwrap();
        if let DirectControlMsg::UnlockOsResult {
            ok: false,
            remaining_attempts,
            ..
        } = res
        {
            rem_seq.push(remaining_attempts);
        } else {
            panic!("expected failed UnlockOsResult, got {res:?}");
        }
    }
    rem_seq.sort_unstable();
    // Exactly one attempt got 2, one got 1, and six got 0 (3rd failure + 5 blocked).
    assert_eq!(rem_seq, vec![0, 0, 0, 0, 0, 0, 1, 2]);
}

#[test]
fn win32_unlock_sequence_omits_escape_clears_field_types_per_char_and_submits() {
    use iwr_input::RecordedInputOp;
    use std::cell::Cell;

    // Case 1: Starts on LockApp curtain (Default or Winlogon desktop), transitions to LogonUI after second Space (>750ms).
    let input = FakeInputBackend::with_log_path(None);
    let polls = Cell::new(0u32);
    let caps_cleared = Cell::new(0u32);
    let res = win32_pipe::drive_win32_unlock_sequence_with(
        "Ab!9",
        &input,
        || {
            let n = polls.get();
            polls.set(n + 1);
            // Initial check (0) = true (curtain visible), first 11 poll ticks (1..=11) = true, 12th poll = false (LogonUI focused)
            n < 12
        },
        || true,
        || caps_cleared.set(caps_cleared.get() + 1),
        |_| {},
    );
    assert_eq!(res, Ok(()));
    let ops = input.ops();
    assert_eq!(caps_cleared.get(), 1);
    assert!(
        !ops.iter()
            .any(|op| matches!(op, RecordedInputOp::Key { code, .. } if code == "Escape")),
        "Windows unlock sequence must never emit Escape (dismisses PasswordBox on LogonUI)"
    );
    assert_eq!(
        ops,
        vec![
            RecordedInputOp::Key {
                code: "Space".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "Space".to_string(),
                down: false,
            },
            // Second Space sent at >= 750ms while curtain is still visible
            RecordedInputOp::Key {
                code: "Space".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "Space".to_string(),
                down: false,
            },
            RecordedInputOp::Key {
                code: "ControlLeft".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "KeyA".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "KeyA".to_string(),
                down: false,
            },
            RecordedInputOp::Key {
                code: "ControlLeft".to_string(),
                down: false,
            },
            RecordedInputOp::Key {
                code: "Backspace".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "Backspace".to_string(),
                down: false,
            },
            RecordedInputOp::TypeText {
                text: "A".to_string(),
            },
            RecordedInputOp::TypeText {
                text: "b".to_string(),
            },
            RecordedInputOp::TypeText {
                text: "!".to_string(),
            },
            RecordedInputOp::TypeText {
                text: "9".to_string(),
            },
            RecordedInputOp::Key {
                code: "Enter".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "Enter".to_string(),
                down: false,
            },
        ]
    );

    // Case 2: Already on LogonUI (curtain not visible) -> must NOT send Space into the focused PasswordBox.
    let input2 = FakeInputBackend::with_log_path(None);
    let caps_cleared2 = Cell::new(0u32);
    let res2 = win32_pipe::drive_win32_unlock_sequence_with(
        "Xy",
        &input2,
        || false,
        || true,
        || caps_cleared2.set(caps_cleared2.get() + 1),
        |_| {},
    );
    assert_eq!(res2, Ok(()));
    let ops2 = input2.ops();
    assert_eq!(caps_cleared2.get(), 1);
    assert!(
        !ops2
            .iter()
            .any(|op| matches!(op, RecordedInputOp::Key { code, .. } if code == "Space")),
        "Must NOT send Space when LogonUI is already focused"
    );
    assert_eq!(
        ops2,
        vec![
            RecordedInputOp::Key {
                code: "ControlLeft".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "KeyA".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "KeyA".to_string(),
                down: false,
            },
            RecordedInputOp::Key {
                code: "ControlLeft".to_string(),
                down: false,
            },
            RecordedInputOp::Key {
                code: "Backspace".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "Backspace".to_string(),
                down: false,
            },
            RecordedInputOp::TypeText {
                text: "X".to_string(),
            },
            RecordedInputOp::TypeText {
                text: "y".to_string(),
            },
            RecordedInputOp::Key {
                code: "Enter".to_string(),
                down: true,
            },
            RecordedInputOp::Key {
                code: "Enter".to_string(),
                down: false,
            },
        ]
    );

    // Case 3: sync_desktop_fn() returns false -> MUST abort cleanly with Err and never type the password.
    let input3 = FakeInputBackend::with_log_path(None);
    let res3 = win32_pipe::drive_win32_unlock_sequence_with(
        "Secret123!",
        &input3,
        || false,
        || false,
        || {},
        |_| {},
    );
    assert!(res3.is_err(), "sync_desktop failure must abort unlock sequence");
    assert!(
        input3.ops().is_empty(),
        "must not emit any password keystrokes when desktop attach fails"
    );
}

#[test]
fn win32_lock_curtain_detection_distinguishes_lockapp_from_logonui_on_winlogon() {
    use win32_logic::{
        classify_foreground_exe_path, is_lock_curtain_visible, ForegroundWindowState,
    };

    assert_eq!(
        classify_foreground_exe_path(
            r"C:\Windows\SystemApps\Microsoft.LockApp_cw5n1h2txyewy\LockApp.exe"
        ),
        ForegroundWindowState::LockAppCurtain
    );
    assert_eq!(
        classify_foreground_exe_path(r"C:\Windows\System32\LogonUI.exe"),
        ForegroundWindowState::LogonUi
    );
    assert_eq!(
        classify_foreground_exe_path(r"C:\Windows\explorer.exe"),
        ForegroundWindowState::UnlockedUserWindow
    );

    // Win10/11 LockApp.exe curtain running on Winlogon desktop STILL needs Space to dismiss!
    assert!(is_lock_curtain_visible(
        true,
        ForegroundWindowState::LockAppCurtain
    ));
    // LogonUI.exe on Winlogon desktop already shows PasswordBox -> do NOT press Space.
    assert!(!is_lock_curtain_visible(true, ForegroundWindowState::LogonUi));
    // Default desktop always means curtain has not transitioned to LogonUI yet.
    assert!(is_lock_curtain_visible(
        false,
        ForegroundWindowState::LockAppCurtain
    ));
    assert!(is_lock_curtain_visible(
        false,
        ForegroundWindowState::NoForeground
    ));
}

#[test]
fn win32_unlock_pipe_timeout_exceeds_unlock_sequence_duration() {
    const {
        assert!(SERVICE_UNLOCK_PIPE_TIMEOUT_MS >= 8_000);
        assert!(SERVICE_PIPE_IO_TIMEOUT_MS == 1_200);
    }
    assert!(std::hint::black_box(SERVICE_UNLOCK_PIPE_TIMEOUT_MS) >= 8_000);
    assert_eq!(std::hint::black_box(SERVICE_PIPE_IO_TIMEOUT_MS), 1_200);
}

#[test]
fn unlock_attempt_outcome_distinguishes_service_worker_and_credential_failures_without_burning_attempts(
) {
    let ctrl = ScreenLockController::new(true);
    let scope = "192.0.2.50";
    assert_eq!(ctrl.remaining_attempts(scope), MAX_UNLOCK_ATTEMPTS);

    // ServiceNotRunning must NOT decrement remaining_attempts
    let svc_res =
        ctrl.finalize_unlock_outcome(scope, UnlockAttemptOutcome::ServiceNotRunning, true, true);
    assert_eq!(ctrl.remaining_attempts(scope), MAX_UNLOCK_ATTEMPTS);
    match svc_res {
        DirectControlMsg::UnlockOsResult {
            ok,
            locked,
            remaining_attempts,
            error,
        } => {
            assert!(!ok);
            assert!(locked);
            assert_eq!(remaining_attempts, MAX_UNLOCK_ATTEMPTS);
            let msg = error.expect("error message");
            assert!(msg.contains("iwRemoteService"));
        }
        other => panic!("unexpected msg: {other:?}"),
    }

    // WorkerUnavailable must NOT decrement remaining_attempts
    let worker_res = ctrl.finalize_unlock_outcome(
        scope,
        UnlockAttemptOutcome::WorkerUnavailable("pipe timeout".to_string()),
        true,
        true,
    );
    assert_eq!(ctrl.remaining_attempts(scope), MAX_UNLOCK_ATTEMPTS);
    match worker_res {
        DirectControlMsg::UnlockOsResult {
            ok,
            locked,
            remaining_attempts,
            error,
        } => {
            assert!(!ok);
            assert!(locked);
            assert_eq!(remaining_attempts, MAX_UNLOCK_ATTEMPTS);
            let msg = error.expect("error message");
            assert!(msg.contains("锁屏桌面助手"));
        }
        other => panic!("unexpected msg: {other:?}"),
    }

    // CredentialOrLocked DOES decrement remaining_attempts and mentions PIN vs password on Windows
    let cred_res =
        ctrl.finalize_unlock_outcome(scope, UnlockAttemptOutcome::CredentialOrLocked, true, true);
    assert_eq!(ctrl.remaining_attempts(scope), MAX_UNLOCK_ATTEMPTS - 1);
    match cred_res {
        DirectControlMsg::UnlockOsResult {
            ok,
            locked,
            remaining_attempts,
            error,
        } => {
            assert!(!ok);
            assert!(locked);
            assert_eq!(remaining_attempts, MAX_UNLOCK_ATTEMPTS - 1);
            let msg = error.expect("error message");
            assert!(msg.contains("PIN"));
        }
        other => panic!("unexpected msg: {other:?}"),
    }

    // Unlocked resets attempts
    let ok_res = ctrl.finalize_unlock_outcome(scope, UnlockAttemptOutcome::Unlocked, false, true);
    assert_eq!(ctrl.remaining_attempts(scope), MAX_UNLOCK_ATTEMPTS);
    assert!(matches!(
        ok_res,
        DirectControlMsg::UnlockOsResult {
            ok: true,
            locked: false,
            remaining_attempts: MAX_UNLOCK_ATTEMPTS,
            error: None,
        }
    ));
}

#[test]
fn service_pipe_request_parser_handles_wake_legacy_unlock_and_errors() {
    assert_eq!(
        parse_service_pipe_request(br#"{"op":"wake"}"#),
        Ok(ServicePipeAction::Wake { session_id: None })
    );
    assert_eq!(
        parse_service_pipe_request(br#"{"op":"wake","sessionId":2}"#),
        Ok(ServicePipeAction::Wake {
            session_id: Some(2),
        })
    );
    assert_eq!(
        parse_service_pipe_request(br#"{"op":"wake_and_dismiss_curtain","sessionId":2}"#),
        Ok(ServicePipeAction::WakeAndDismissCurtain {
            session_id: Some(2),
        })
    );
    assert_eq!(
        parse_service_pipe_request(br#"{"op":"ensure-worker","sessionId":3}"#),
        Ok(ServicePipeAction::EnsureWorker {
            session_id: Some(3),
        })
    );
    assert_eq!(
        parse_service_pipe_request(br#"{"op":"ensure-worker"}"#),
        Ok(ServicePipeAction::EnsureWorker { session_id: None })
    );
    assert_eq!(
        parse_service_pipe_request(br#"{"password":"s3cr3t!"}"#),
        Ok(ServicePipeAction::Unlock {
            password: "s3cr3t!".to_string(),
            session_id: None,
        })
    );
    assert_eq!(
        parse_service_pipe_request(br#"{"op":"unlock","password":"pw","sessionId":1}"#),
        Ok(ServicePipeAction::Unlock {
            password: "pw".to_string(),
            session_id: Some(1),
        })
    );
    assert_eq!(
        parse_service_pipe_request(
            br#"{"op":"register-control-token","token":"0123456789abcdef0123456789abcdef","ttlMs":60000,"sessionId":1}"#
        ),
        Ok(ServicePipeAction::RegisterControlToken {
            token: "0123456789abcdef0123456789abcdef".to_string(),
            ttl_ms: Some(60_000),
            session_id: Some(1),
        })
    );
    assert_eq!(
        parse_service_pipe_request(br#"{"op":"clear-control-token","sessionId":1}"#),
        Ok(ServicePipeAction::ClearControlToken {
            session_id: Some(1),
        })
    );

    for invalid in [
        br#"{"op":"unlock"}"#.as_slice(),
        br#"{"op":"register-control-token"}"#.as_slice(),
        br#"{"op":"register-control-token","token":"short"}"#.as_slice(),
        br#"{}"#.as_slice(),
        br#"{"op":"reboot"}"#.as_slice(),
        b"not-json".as_slice(),
    ] {
        assert!(
            parse_service_pipe_request(invalid).is_err(),
            "expected error for invalid pipe payload {:?}",
            String::from_utf8_lossy(invalid)
        );
    }
}

#[test]
fn fake_mode_wake_and_keep_awake_and_secure_desktop_check_are_noops() {
    let ctrl = ScreenLockController::new(true);
    ctrl.wake_display();
    ctrl.set_session_keep_awake(true);
    ctrl.set_session_keep_awake(false);
    assert!(!ctrl.is_secure_desktop_unreadable());
}

#[test]
fn win32_select_target_wts_session_id_prefers_own_interactive_session() {
    const SENTINEL: u32 = u32::MAX;

    // Active RDP session (e.g. SID 2) overrides physical console SID 1
    assert_eq!(win32_logic::select_target_wts_session_id(Some(2), 1, SENTINEL), 2);
    // Local console session (SID 1) uses SID 1
    assert_eq!(win32_logic::select_target_wts_session_id(Some(1), 1, SENTINEL), 1);
    // Session 0 service falls back to active console SID when attached
    assert_eq!(win32_logic::select_target_wts_session_id(Some(0), 1, SENTINEL), 1);
    // Session 0 service with detached console falls back to WTS_CURRENT_SESSION sentinel
    assert_eq!(
        win32_logic::select_target_wts_session_id(Some(0), u32::MAX, SENTINEL),
        SENTINEL
    );
    // Unknown process SID falls back to active console SID or sentinel
    assert_eq!(win32_logic::select_target_wts_session_id(None, 3, SENTINEL), 3);
    assert_eq!(
        win32_logic::select_target_wts_session_id(None, u32::MAX, SENTINEL),
        SENTINEL
    );
}

#[test]
fn win32_interpret_wts_session_flags_handles_win10_and_win7_reversal() {
    // Windows 8 / Server 2012 / Win10 / Win11
    assert_eq!(win32_logic::interpret_wts_session_flags(0, false), Some(true));
    assert_eq!(win32_logic::interpret_wts_session_flags(1, false), Some(false));
    assert_eq!(win32_logic::interpret_wts_session_flags(-1, false), None);
    assert_eq!(win32_logic::interpret_wts_session_flags(2, false), None);

    // Windows 7 / Server 2008 R2 (NT 6.1 reversed flag defect)
    assert_eq!(win32_logic::interpret_wts_session_flags(0, true), Some(false));
    assert_eq!(win32_logic::interpret_wts_session_flags(1, true), Some(true));
    assert_eq!(win32_logic::interpret_wts_session_flags(-1, true), None);
    assert_eq!(win32_logic::interpret_wts_session_flags(2, true), None);
}

#[test]
fn win32_is_lock_ui_exe_path_matches_lock_apps_case_insensitively() {
    assert!(win32_logic::is_lock_ui_exe_path(
        r"C:\Windows\SystemApps\Microsoft.LockApp_cw5n1h2txyewy\LockApp.exe"
    ));
    assert!(win32_logic::is_lock_ui_exe_path(
        r"C:\Windows\System32\LogonUI.exe"
    ));
    assert!(win32_logic::is_lock_ui_exe_path("lockapp.exe"));
    assert!(win32_logic::is_lock_ui_exe_path("LOGONUI.EXE"));
    assert!(win32_logic::is_lock_ui_exe_path(
        "c:/windows/system32/logonui.exe"
    ));

    assert!(!win32_logic::is_lock_ui_exe_path(
        r"C:\Windows\explorer.exe"
    ));
    assert!(!win32_logic::is_lock_ui_exe_path(
        r"C:\Program Files\iwRemote\iwRemote.exe"
    ));
    assert!(!win32_logic::is_lock_ui_exe_path("cmd.exe"));
    assert!(!win32_logic::is_lock_ui_exe_path(""));
}

#[test]
fn win32_evaluate_lock_status_covers_rdp_lockapp_winlogon_and_uac_cases() {
    use win32_logic::{evaluate_win32_lock_status, ForegroundWindowState};

    // 1. Active RDP / Console unlocked ("Default" desktop, user window foreground)
    assert_eq!(
        evaluate_win32_lock_status(
            true,
            Some(false),
            true,
            false,
            false,
            ForegroundWindowState::UnlockedUserWindow,
            false,
        ),
        ScreenLockStatus {
            locked: false,
            can_unlock: true,
            requires_service: Some(false),
        }
    );

    // 2. Transitional RDP / stale WTS flag: "Default" desktop + UnlockedUserWindow NEVER false-positives
    assert_eq!(
        evaluate_win32_lock_status(
            true,
            Some(true),
            true,
            false,
            false,
            ForegroundWindowState::UnlockedUserWindow,
            false,
        ),
        ScreenLockStatus {
            locked: false,
            can_unlock: true,
            requires_service: Some(false),
        }
    );

    // 3. Windows 10/11 LockApp.exe Spotlight curtain or NoForeground transition on "Default"
    // Without iwRemoteService running, unlock requires service so requires_service=true, can_unlock=false.
    for fg in [
        ForegroundWindowState::LockAppCurtain,
        ForegroundWindowState::LockUi,
        ForegroundWindowState::NoForeground,
    ] {
        assert_eq!(
            evaluate_win32_lock_status(true, Some(true), true, false, false, fg, false),
            ScreenLockStatus {
                locked: true,
                can_unlock: false,
                requires_service: Some(true),
            }
        );
        assert_eq!(
            evaluate_win32_lock_status(true, Some(true), true, false, false, fg, true),
            ScreenLockStatus {
                locked: true,
                can_unlock: true,
                requires_service: Some(false),
            }
        );
        // When WTS explicitly says unlocked (or unknown), Default desktop is not locked
        assert!(!evaluate_win32_lock_status(true, Some(false), true, false, false, fg, false).locked);
        assert!(!evaluate_win32_lock_status(true, None, true, false, false, fg, false).locked);
    }

    // 3b. Unlocked Default desktop with elevated foreground window (OpenProcess denied -> ProtectedOrUnknown)
    // must NOT pin locked=true even if WTS hint is transiently stale.
    assert_eq!(
        evaluate_win32_lock_status(
            true,
            Some(true),
            true,
            false,
            false,
            ForegroundWindowState::ProtectedOrUnknown,
            false,
        ),
        ScreenLockStatus {
            locked: false,
            can_unlock: true,
            requires_service: Some(false),
        }
    );

    // 4. Winlogon secure desktop as standard user (access denied, !can_access_input_desktop)
    for wts in [Some(true), None] {
        assert_eq!(
            evaluate_win32_lock_status(
                true,
                wts,
                false,
                false,
                true,
                ForegroundWindowState::LockUi,
                false,
            ),
            ScreenLockStatus {
                locked: true,
                can_unlock: false,
                requires_service: Some(true),
            }
        );
        assert_eq!(
            evaluate_win32_lock_status(
                true,
                wts,
                false,
                false,
                true,
                ForegroundWindowState::LockUi,
                true,
            ),
            ScreenLockStatus {
                locked: true,
                can_unlock: true,
                requires_service: Some(false),
            }
        );
    }

    // 5. Winlogon secure desktop as SYSTEM (is_winlogon = true, even if wts_locked == Some(false))
    assert_eq!(
        evaluate_win32_lock_status(
            true,
            Some(false),
            true,
            true,
            false,
            ForegroundWindowState::LockUi,
            true,
        ),
        ScreenLockStatus {
            locked: true,
            can_unlock: true,
            requires_service: Some(false),
        }
    );

    // 6. UAC elevation prompt on secure desktop (wts_locked == Some(false), access_denied == true)
    assert_eq!(
        evaluate_win32_lock_status(
            true,
            Some(false),
            false,
            false,
            true,
            ForegroundWindowState::LockUi,
            false,
        ),
        ScreenLockStatus {
            locked: false,
            can_unlock: false,
            requires_service: Some(true),
        }
    );

    // 7. Remote unlock disabled still reports locked accurately with can_unlock = false
    assert_eq!(
        evaluate_win32_lock_status(
            false,
            Some(true),
            true,
            false,
            false,
            ForegroundWindowState::LockUi,
            true,
        ),
        ScreenLockStatus {
            locked: true,
            can_unlock: false,
            requires_service: Some(false),
        }
    );
}

#[cfg(target_os = "macos")]
#[test]
fn should_wake_physical_displays_handles_hpd_drop_virtual_fallback_and_asleep_physical() {
    // External monitor dropped HPD during standby while fallback virtual/Snug display is active -> wake!
    assert!(macos::should_wake_physical_displays(&[(1065, true, false)]));
    assert!(macos::should_wake_physical_displays(&[
        (1065, true, false),
        (1067, true, false),
    ]));
    // Empty active list -> wake!
    assert!(macos::should_wake_physical_displays(&[]));
    // Physical display asleep even if virtual display is awake -> wake!
    assert!(macos::should_wake_physical_displays(&[
        (4, false, true),
        (1067, true, false),
    ]));
    // One physical awake and another physical asleep -> wake!
    assert!(macos::should_wake_physical_displays(&[
        (1, false, false),
        (4, false, true),
    ]));
    // Physical display awake (even alongside virtual display) -> no wake needed.
    assert!(!macos::should_wake_physical_displays(&[
        (4, false, false),
        (1067, true, false),
    ]));
}

#[test]
fn linux_loginctl_locked_hint_parser_and_session_target_handle_all_variants() {
    use super::linux::{parse_loginctl_locked_hint, resolve_loginctl_session_target};

    assert_eq!(parse_loginctl_locked_hint("yes\n"), Some(true));
    assert_eq!(parse_loginctl_locked_hint("  YES  "), Some(true));
    assert_eq!(parse_loginctl_locked_hint("true\n"), Some(true));
    assert_eq!(parse_loginctl_locked_hint("TRUE"), Some(true));
    assert_eq!(parse_loginctl_locked_hint("1\n"), Some(true));
    assert_eq!(parse_loginctl_locked_hint("LockedHint=yes\n"), Some(true));
    assert_eq!(parse_loginctl_locked_hint("lockedhint=true"), Some(true));

    assert_eq!(parse_loginctl_locked_hint("no\n"), Some(false));
    assert_eq!(parse_loginctl_locked_hint("false\n"), Some(false));
    assert_eq!(parse_loginctl_locked_hint("0"), Some(false));
    assert_eq!(parse_loginctl_locked_hint("LockedHint=no\n"), Some(false));

    assert_eq!(parse_loginctl_locked_hint(""), None);
    assert_eq!(parse_loginctl_locked_hint("   \n  "), None);
    assert_eq!(parse_loginctl_locked_hint("unknown"), None);

    assert_eq!(resolve_loginctl_session_target(Some("c2")), "c2");
    assert_eq!(resolve_loginctl_session_target(Some(" 42 ")), "42");
    assert_eq!(resolve_loginctl_session_target(Some("seat0-1.2_a")), "seat0-1.2_a");
    assert_eq!(resolve_loginctl_session_target(None), "self");
    assert_eq!(resolve_loginctl_session_target(Some("")), "self");
    assert_eq!(resolve_loginctl_session_target(Some("   ")), "self");
    assert_eq!(resolve_loginctl_session_target(Some("bad;id")), "self");
}
