use std::collections::VecDeque;

pub const DEFAULT_WIN32_INPUT_QUEUE_CAP: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerForwardOutcome {
    Delivered,
    NotLockedOrSecureDesktop,
    Unauthorized,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendInputOutcome {
    Delivered,
    UipiDenied { win32_error: u32 },
    Failed { win32_error: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputDeliveryResult {
    DeliveredLocally,
    DeliveredViaLockedWorker,
    DeliveredViaUipiFallback,
    UipiBlocked {
        win32_error: u32,
        fallback_attempted: bool,
    },
    Failed {
        win32_error: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win32InputDiagEvent {
    UipiDenied {
        win32_error: u32,
        fallback_attempted: bool,
        fallback_ok: bool,
    },
    WorkerFallbackUsed {
        uipi: bool,
        ok: bool,
    },
    SendInputError {
        win32_error: u32,
    },
}

pub fn classify_worker_error_response(error: Option<&str>) -> WorkerForwardOutcome {
    let Some(msg) = error else {
        return WorkerForwardOutcome::Unavailable;
    };
    if msg.contains("restricted to locked or secure desktop") {
        WorkerForwardOutcome::NotLockedOrSecureDesktop
    } else if msg.contains("unauthorized") {
        WorkerForwardOutcome::Unauthorized
    } else {
        WorkerForwardOutcome::Unavailable
    }
}

pub fn classify_send_input_result(
    sent: u32,
    expected: u32,
    last_error: u32,
    foreground_elevated_uipi_risk: bool,
) -> SendInputOutcome {
    if sent >= expected && expected > 0 {
        return SendInputOutcome::Delivered;
    }
    if last_error == 5 || (last_error == 0 && foreground_elevated_uipi_risk) {
        SendInputOutcome::UipiDenied {
            win32_error: if last_error == 0 { 5 } else { last_error },
        }
    } else {
        SendInputOutcome::Failed {
            win32_error: last_error,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn route_win32_input_with<FSync, FClearHint, FLockedWorker, FUipiWorker, FLocal>(
    worker_fallback_enabled: bool,
    session_locked_hint: bool,
    has_uipi_fallback_token: bool,
    foreground_elevated_uipi_risk: bool,
    mut sync_desktop: FSync,
    mut clear_locked_hint: FClearHint,
    mut try_locked_worker: FLockedWorker,
    mut try_uipi_worker: FUipiWorker,
    mut send_local: FLocal,
) -> InputDeliveryResult
where
    FSync: FnMut() -> bool,
    FClearHint: FnMut(),
    FLockedWorker: FnMut() -> WorkerForwardOutcome,
    FUipiWorker: FnMut() -> WorkerForwardOutcome,
    FLocal: FnMut() -> SendInputOutcome,
{
    let synced = sync_desktop();
    if worker_fallback_enabled && (session_locked_hint || !synced) {
        match try_locked_worker() {
            WorkerForwardOutcome::Delivered => {
                return InputDeliveryResult::DeliveredViaLockedWorker;
            }
            WorkerForwardOutcome::NotLockedOrSecureDesktop => {
                // Worker confirmed session is unlocked: clear stale hint and recalibrate desktop,
                // then ALWAYS fall through to local delivery (never silently drop).
                clear_locked_hint();
                let _ = sync_desktop();
            }
            WorkerForwardOutcome::Unauthorized | WorkerForwardOutcome::Unavailable => {
                // Fall through to best-effort local delivery rather than silently dropping input.
                let _ = sync_desktop();
            }
        }
    }

    // When this process is unelevated and the foreground window is elevated/protected, Windows 10/11
    // `SendInput` frequently returns `expected` while win32k silently discards delivery due to UIPI.
    // Route directly through the verified SYSTEM worker when a valid control-session token is active.
    if worker_fallback_enabled && foreground_elevated_uipi_risk && has_uipi_fallback_token {
        if matches!(try_uipi_worker(), WorkerForwardOutcome::Delivered) {
            return InputDeliveryResult::DeliveredViaUipiFallback;
        }
        return match send_local() {
            SendInputOutcome::Delivered => InputDeliveryResult::UipiBlocked {
                win32_error: 5,
                fallback_attempted: true,
            },
            SendInputOutcome::UipiDenied { win32_error } => InputDeliveryResult::UipiBlocked {
                win32_error,
                fallback_attempted: true,
            },
            SendInputOutcome::Failed { win32_error } => InputDeliveryResult::Failed { win32_error },
        };
    }

    match send_local() {
        SendInputOutcome::Delivered => {
            if foreground_elevated_uipi_risk {
                InputDeliveryResult::UipiBlocked {
                    win32_error: 5,
                    fallback_attempted: false,
                }
            } else {
                InputDeliveryResult::DeliveredLocally
            }
        }
        SendInputOutcome::UipiDenied { win32_error } => {
            if worker_fallback_enabled && has_uipi_fallback_token {
                if matches!(try_uipi_worker(), WorkerForwardOutcome::Delivered) {
                    return InputDeliveryResult::DeliveredViaUipiFallback;
                }
                return InputDeliveryResult::UipiBlocked {
                    win32_error,
                    fallback_attempted: true,
                };
            }
            InputDeliveryResult::UipiBlocked {
                win32_error,
                fallback_attempted: false,
            }
        }
        SendInputOutcome::Failed { win32_error } => InputDeliveryResult::Failed { win32_error },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoalesceTag {
    None,
    MoveAbs,
    MoveRel,
    PenMotion,
}

#[derive(Debug)]
pub struct BoundedInputQueue<T> {
    cap: usize,
    items: VecDeque<(CoalesceTag, T)>,
}

impl<T> BoundedInputQueue<T> {
    pub fn new(cap: usize) -> Self {
        let cap = cap.max(1);
        Self {
            cap,
            items: VecDeque::with_capacity(cap.min(256)),
        }
    }

    pub fn push(&mut self, tag: CoalesceTag, item: T) {
        if tag != CoalesceTag::None {
            if let Some((last_tag, last_item)) = self.items.back_mut() {
                if *last_tag == tag {
                    *last_item = item;
                    return;
                }
            }
        }
        if self.items.len() >= self.cap {
            // Prefer evicting an older coalescable motion item before evicting key/click events.
            if let Some(idx) = self
                .items
                .iter()
                .position(|(t, _)| *t != CoalesceTag::None)
            {
                let _ = self.items.remove(idx);
            } else {
                let _ = self.items.pop_front();
            }
        }
        self.items.push_back((tag, item));
    }

    pub fn pop_front(&mut self) -> Option<T> {
        self.items.pop_front().map(|(_, item)| item)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn worker_not_locked_rejection_resets_hint_and_falls_back_to_local_without_silent_drop() {
        let hint_cleared = Cell::new(false);
        let local_called = Cell::new(false);

        // Even when sync_desktop returns false (e.g. ERROR_BUSY), worker rejection must reset hint
        // and still attempt local SendInput rather than silently dropping!
        let res = route_win32_input_with(
            true,
            true,
            false,
            false,
            || false,
            || hint_cleared.set(true),
            || WorkerForwardOutcome::NotLockedOrSecureDesktop,
            || panic!("uipi worker should not be called when foreground is not elevated"),
            || {
                local_called.set(true);
                SendInputOutcome::Delivered
            },
        );
        assert_eq!(res, InputDeliveryResult::DeliveredLocally);
        assert!(hint_cleared.get(), "stale locked hint must be cleared");
        assert!(local_called.get(), "local SendInput must be attempted");
    }

    #[test]
    fn uipi_denial_escalates_to_verified_worker_when_token_active_and_reports_blocked_otherwise() {
        let uipi_calls = Cell::new(0u32);
        // Case 1: SendInput returns ERROR_ACCESS_DENIED (5) with valid control token -> worker delivers.
        let ok = route_win32_input_with(
            true,
            false,
            true,
            false,
            || true,
            || {},
            || panic!("locked worker should not be called when unlocked"),
            || {
                uipi_calls.set(uipi_calls.get() + 1);
                WorkerForwardOutcome::Delivered
            },
            || SendInputOutcome::UipiDenied { win32_error: 5 },
        );
        assert_eq!(ok, InputDeliveryResult::DeliveredViaUipiFallback);
        assert_eq!(uipi_calls.get(), 1);

        // Case 2: Elevated foreground window with valid token -> routes via UIPI worker directly.
        let proactive = route_win32_input_with(
            true,
            false,
            true,
            true,
            || true,
            || {},
            || panic!("locked worker should not be called"),
            || {
                uipi_calls.set(uipi_calls.get() + 1);
                WorkerForwardOutcome::Delivered
            },
            || panic!("local SendInput skipped when UIPI worker succeeds"),
        );
        assert_eq!(proactive, InputDeliveryResult::DeliveredViaUipiFallback);
        assert_eq!(uipi_calls.get(), 2);

        // Case 3: UIPI denial without token -> reports UipiBlocked (fallback_attempted=false).
        let blocked_no_tok = route_win32_input_with(
            true,
            false,
            false,
            false,
            || true,
            || {},
            || WorkerForwardOutcome::Unavailable,
            || panic!("must not call UIPI worker without token"),
            || SendInputOutcome::UipiDenied { win32_error: 5 },
        );
        assert_eq!(
            blocked_no_tok,
            InputDeliveryResult::UipiBlocked {
                win32_error: 5,
                fallback_attempted: false,
            }
        );

        // Case 4: UIPI denial with token, but service/worker unavailable -> reports UipiBlocked (fallback_attempted=true).
        let blocked_worker_down = route_win32_input_with(
            true,
            false,
            true,
            false,
            || true,
            || {},
            || WorkerForwardOutcome::Unavailable,
            || WorkerForwardOutcome::Unavailable,
            || SendInputOutcome::UipiDenied { win32_error: 5 },
        );
        assert_eq!(
            blocked_worker_down,
            InputDeliveryResult::UipiBlocked {
                win32_error: 5,
                fallback_attempted: true,
            }
        );
    }

    #[test]
    fn worker_error_classification_recognizes_not_locked_and_unauthorized() {
        assert_eq!(
            classify_worker_error_response(Some(
                "worker input restricted to locked or secure desktop"
            )),
            WorkerForwardOutcome::NotLockedOrSecureDesktop
        );
        assert_eq!(
            classify_worker_error_response(Some("unauthorized_uipi_fallback:owner_pid_mismatch")),
            WorkerForwardOutcome::Unauthorized
        );
        assert_eq!(
            classify_worker_error_response(Some("failed attaching to input desktop")),
            WorkerForwardOutcome::Unavailable
        );
        assert_eq!(
            classify_worker_error_response(None),
            WorkerForwardOutcome::Unavailable
        );
    }

    #[test]
    fn bounded_input_queue_coalesces_motion_and_preserves_clicks_under_backpressure() {
        let mut q = BoundedInputQueue::new(3);
        q.push(CoalesceTag::MoveAbs, "m1");
        q.push(CoalesceTag::MoveAbs, "m2");
        assert_eq!(q.len(), 1);
        q.push(CoalesceTag::None, "click1");
        q.push(CoalesceTag::MoveAbs, "m3");
        q.push(CoalesceTag::None, "click2"); // full: should evict oldest coalescable (m2), keeping click1 & click2
        assert_eq!(q.len(), 3);
        assert_eq!(q.pop_front(), Some("click1"));
        assert_eq!(q.pop_front(), Some("m3"));
        assert_eq!(q.pop_front(), Some("click2"));
        assert!(q.is_empty());
    }
}
