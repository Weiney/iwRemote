mod detector;
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(crate) mod guardian;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_tap;
#[cfg(any(target_os = "macos", test))]
mod macos_tap_ffi;
#[cfg(target_os = "macos")]
mod macos_window;
mod presence;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod win32_keys;
#[cfg(windows)]
mod win32_overlay;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
#[cfg(windows)]
use std::sync::mpsc;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use iwr_protocol::PrivacyCurtainPolicy;

use crate::diag_log::DiagnosticLogger;

pub use detector::{
    QuadClickDetector, TripleEscDetector, QUAD_CLICK_REQUIRED, QUAD_CLICK_WINDOW_MS,
    TRIPLE_ESC_REQUIRED_EDGES, TRIPLE_ESC_WINDOW_MS,
};
pub use presence::{
    collect_session_privacy_context, ensure_display_power_watcher, evaluate_auto_privacy,
    genuine_local_hid_idle_secs, is_display_asleep_os, is_recent_genuine_local_input,
    raw_os_hid_idle_secs, RemoteInputTracker, SessionAuthKind, SessionPrivacyContext,
    RECENT_LOCAL_INPUT_THRESHOLD_SECS, UNATTENDED_IDLE_THRESHOLD_SECS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManualCurtainOutcome {
    pub auto_enabled: bool,
    pub active: bool,
    pub active_changed: bool,
    pub policy_changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyCurtainOutcome {
    pub policy: PrivacyCurtainPolicy,
    pub active: bool,
    pub active_changed: bool,
    pub policy_changed: bool,
}

const MAX_SESSION_TOMBSTONES: usize = 256;

pub(super) struct DesiredCurtainTarget {
    next_epoch: AtomicU64,
    packed: AtomicU64,
}

#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
impl DesiredCurtainTarget {
    pub(super) fn new() -> Self {
        Self {
            next_epoch: AtomicU64::new(0),
            packed: AtomicU64::new(0),
        }
    }

    pub(super) fn begin_sync(&self, desired: bool) -> u64 {
        let epoch = self
            .next_epoch
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.packed
            .store((epoch << 1) | u64::from(desired), Ordering::Release);
        epoch
    }

    pub(super) fn is_desired(&self) -> bool {
        (self.packed.load(Ordering::Acquire) & 1) == 1
    }

    pub(super) fn should_apply_enable(&self, epoch: u64) -> bool {
        let cur = self.packed.load(Ordering::Acquire);
        (cur & 1) == 1 && (cur >> 1) == epoch
    }

    pub(super) fn should_apply_disable(&self, epoch: u64) -> bool {
        let cur = self.packed.load(Ordering::Acquire);
        (cur & 1) == 0 || (cur >> 1) == epoch
    }
}

struct CurtainState {
    /// Host policy: `Off`, `Auto`, or `Always`.
    policy: PrivacyCurtainPolicy,
    /// Currently connected authenticated control sessions (`SessionMode::Control && permissions.control`).
    control_sessions: BTreeSet<String>,
    /// Per-session auto-privacy evaluation computed on connect (`session_id -> bool`).
    session_auto_decisions: BTreeMap<String, bool>,
    /// Per-session explicit override (`Some(true)` = controller requested ON, `Some(false)` = controller OFF or Triple-Esc exit).
    session_overrides: BTreeMap<String, bool>,
    /// Bounded set/ring of released/closed session IDs to reject late async `set_session` calls.
    tombstoned_sessions: BTreeSet<String>,
    tombstone_order: VecDeque<String>,
}

impl Default for CurtainState {
    fn default() -> Self {
        Self {
            policy: PrivacyCurtainPolicy::Off,
            control_sessions: BTreeSet::new(),
            session_auto_decisions: BTreeMap::new(),
            session_overrides: BTreeMap::new(),
            tombstoned_sessions: BTreeSet::new(),
            tombstone_order: VecDeque::new(),
        }
    }
}

impl CurtainState {
    fn tombstone_session(&mut self, sid: &str) {
        if self.tombstoned_sessions.contains(sid) {
            return;
        }
        while self.tombstone_order.len() >= MAX_SESSION_TOMBSTONES {
            if let Some(oldest) = self.tombstone_order.pop_front() {
                self.tombstoned_sessions.remove(&oldest);
            }
        }
        self.tombstoned_sessions.insert(sid.to_string());
        self.tombstone_order.push_back(sid.to_string());
    }

    fn is_tombstoned(&self, sid: &str) -> bool {
        self.tombstoned_sessions.contains(sid)
    }

    fn clear_tombstones(&mut self) {
        self.tombstoned_sessions.clear();
        self.tombstone_order.clear();
    }

    fn effective_for_session(&self, sid: &str) -> bool {
        if let Some(&ov) = self.session_overrides.get(sid) {
            ov
        } else {
            match self.policy {
                PrivacyCurtainPolicy::Off => false,
                PrivacyCurtainPolicy::Always => true,
                PrivacyCurtainPolicy::Auto => self
                    .session_auto_decisions
                    .get(sid)
                    .copied()
                    .unwrap_or(false),
            }
        }
    }

    fn is_os_active(&self) -> bool {
        self.control_sessions
            .iter()
            .any(|sid| self.effective_for_session(sid))
    }
}

pub struct PrivacyCurtainManager {
    simulated: bool,
    #[cfg(test)]
    simulated_apply_fail: AtomicBool,
    state: Mutex<CurtainState>,
    os_sync_lock: Mutex<()>,
    desired_target: Arc<DesiredCurtainTarget>,
    #[cfg(windows)]
    gui_tx: Mutex<Option<mpsc::Sender<win32::CurtainThreadCmd>>>,
    #[cfg(target_os = "macos")]
    macos_driver: Option<macos::MacosCurtainDriver>,
}

impl PrivacyCurtainManager {
    pub fn new(simulated: bool, on_local_exit: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self::new_with_privacy_policy(simulated, PrivacyCurtainPolicy::Off, on_local_exit)
    }

    pub fn new_with_policy(
        simulated: bool,
        initial_auto_on_control: bool,
        on_local_exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let policy = if initial_auto_on_control {
            PrivacyCurtainPolicy::Always
        } else {
            PrivacyCurtainPolicy::Off
        };
        Self::new_with_privacy_policy(simulated, policy, on_local_exit)
    }

    pub fn new_with_privacy_policy(
        simulated: bool,
        initial_policy: PrivacyCurtainPolicy,
        on_local_exit: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let env_sim = std::env::var("IWR_FAKE_CURTAIN")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);
        let use_sim = simulated || env_sim;

        if !use_sim {
            ensure_display_power_watcher();
        }

        let desired_target = Arc::new(DesiredCurtainTarget::new());

        #[cfg(windows)]
        let gui_tx = if !use_sim {
            let (tx, rx) = mpsc::channel();
            let target_for_thread = Arc::clone(&desired_target);
            let _ = std::thread::Builder::new()
                .name("iwr-privacy-curtain".to_string())
                .spawn(move || win32::run_curtain_gui_thread(rx, target_for_thread, on_local_exit));
            Mutex::new(Some(tx))
        } else {
            let _ = on_local_exit;
            Mutex::new(None)
        };

        #[cfg(target_os = "macos")]
        let macos_driver = if !use_sim {
            Some(macos::MacosCurtainDriver::new(
                on_local_exit,
                Arc::clone(&desired_target),
            ))
        } else {
            let _ = on_local_exit;
            None
        };

        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = on_local_exit;

        let mgr = Self {
            simulated: use_sim,
            #[cfg(test)]
            simulated_apply_fail: AtomicBool::new(false),
            state: Mutex::new(CurtainState::default()),
            os_sync_lock: Mutex::new(()),
            desired_target,
            #[cfg(windows)]
            gui_tx,
            #[cfg(target_os = "macos")]
            macos_driver,
        };
        if initial_policy != PrivacyCurtainPolicy::Off && mgr.is_supported() {
            let mut guard = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.policy = initial_policy;
        }
        mgr
    }

    pub fn set_remote_input_tracker(&self, tracker: Arc<RemoteInputTracker>) {
        #[cfg(target_os = "macos")]
        if let Some(ref driver) = self.macos_driver {
            driver.set_remote_input_tracker(tracker);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = tracker;
    }

    pub fn set_diag_log(&self, diag_log: Arc<DiagnosticLogger>) {
        #[cfg(target_os = "macos")]
        if let Some(ref driver) = self.macos_driver {
            driver.set_diag_log(diag_log);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = diag_log;
    }

    #[cfg(test)]
    pub fn set_simulated_apply_fail(&self, fail: bool) {
        self.simulated_apply_fail.store(fail, Ordering::Release);
    }

    pub fn is_supported(&self) -> bool {
        #[cfg(windows)]
        {
            true
        }
        #[cfg(target_os = "macos")]
        {
            self.simulated || macos::has_appkit_gui()
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            self.simulated
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_os_active()
    }

    pub fn is_active(&self) -> bool {
        self.is_enabled()
    }

    pub fn policy(&self) -> PrivacyCurtainPolicy {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .policy
    }

    pub fn is_auto_enabled(&self) -> bool {
        self.policy() != PrivacyCurtainPolicy::Off
    }

    pub fn is_session_effective(&self, session_id: &str) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.control_sessions.contains(session_id) && guard.effective_for_session(session_id)
    }

    pub fn session_privacy_snapshot(&self, session_id: &str) -> (Option<bool>, Option<bool>) {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.session_auto_decisions.get(session_id).copied(),
            guard.session_overrides.get(session_id).copied(),
        )
    }

    pub fn set_policy(&self, policy: PrivacyCurtainPolicy) -> PolicyCurtainOutcome {
        if policy != PrivacyCurtainPolicy::Off && !self.is_supported() {
            return PolicyCurtainOutcome {
                policy: PrivacyCurtainPolicy::Off,
                active: false,
                active_changed: false,
                policy_changed: false,
            };
        }
        let (prev_policy, prev_active, next_active) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev_policy = guard.policy;
            let prev_active = guard.is_os_active();
            guard.policy = policy;
            guard.session_overrides.clear();
            let next_active = guard.is_os_active();
            (prev_policy, prev_active, next_active)
        };
        if next_active != prev_active {
            let (desired, os_active) = self.sync_os_curtain();
            if desired && !os_active {
                let outcome = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.session_overrides.clear();
                    if policy == PrivacyCurtainPolicy::Always {
                        guard.policy = PrivacyCurtainPolicy::Off;
                        PolicyCurtainOutcome {
                            policy: PrivacyCurtainPolicy::Off,
                            active: false,
                            active_changed: prev_active,
                            policy_changed: prev_policy != PrivacyCurtainPolicy::Off,
                        }
                    } else {
                        let sids: Vec<String> = guard.control_sessions.iter().cloned().collect();
                        for sid in sids {
                            guard.session_overrides.insert(sid, false);
                        }
                        PolicyCurtainOutcome {
                            policy,
                            active: false,
                            active_changed: prev_active,
                            policy_changed: policy != prev_policy,
                        }
                    }
                };
                self.enqueue_compensating_disable_if_inactive();
                return outcome;
            }
            return PolicyCurtainOutcome {
                policy,
                active: os_active,
                active_changed: os_active != prev_active,
                policy_changed: policy != prev_policy,
            };
        }
        PolicyCurtainOutcome {
            policy,
            active: next_active,
            active_changed: false,
            policy_changed: policy != prev_policy,
        }
    }

    pub fn set_manual(&self, enabled: bool) -> ManualCurtainOutcome {
        let target = if enabled {
            PrivacyCurtainPolicy::Always
        } else {
            PrivacyCurtainPolicy::Off
        };
        let outcome = self.set_policy(target);
        ManualCurtainOutcome {
            auto_enabled: outcome.policy != PrivacyCurtainPolicy::Off,
            active: outcome.active,
            active_changed: outcome.active_changed,
            policy_changed: outcome.policy_changed,
        }
    }

    pub fn attach_control_session(&self, session_id: &str) -> (bool, bool) {
        let default_ctx = SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: None,
        };
        self.attach_control_session_with_context(session_id, &default_ctx)
    }

    pub fn attach_control_session_with_context(
        &self,
        session_id: &str,
        ctx: &SessionPrivacyContext,
    ) -> (bool, bool) {
        let auto_decision = evaluate_auto_privacy(ctx);
        let (prev, next) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_tombstoned(session_id) {
                return (guard.is_os_active(), false);
            }
            let prev = guard.is_os_active();
            guard.control_sessions.insert(session_id.to_string());
            guard
                .session_auto_decisions
                .entry(session_id.to_string())
                .or_insert(auto_decision);
            let next = guard.is_os_active();
            (prev, next)
        };
        if next != prev {
            let (desired, os_active) = self.sync_os_curtain();
            if desired && !os_active {
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .session_overrides
                        .insert(session_id.to_string(), false);
                }
                self.enqueue_compensating_disable_if_inactive();
                return (false, prev);
            }
            return (os_active, os_active != prev);
        }
        (next, false)
    }

    pub fn inherit_active_protection(
        &self,
        session_id: &str,
        promote_auto: bool,
        promote_manual_on: bool,
    ) -> Option<bool> {
        if !promote_auto && !promote_manual_on {
            return None;
        }
        let (prev, next) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_tombstoned(session_id) || !guard.control_sessions.contains(session_id) {
                return None;
            }
            let prev = guard.is_os_active();
            if promote_auto {
                guard
                    .session_auto_decisions
                    .insert(session_id.to_string(), true);
            }
            if promote_manual_on && self.is_supported() {
                guard
                    .session_overrides
                    .entry(session_id.to_string())
                    .or_insert(true);
            }
            let next = guard.is_os_active();
            (prev, next)
        };
        if next != prev {
            let (desired, os_active) = self.sync_os_curtain();
            if desired && !os_active {
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .session_overrides
                        .insert(session_id.to_string(), false);
                }
                self.enqueue_compensating_disable_if_inactive();
                return Some(false);
            }
            return Some(os_active);
        }
        None
    }

    pub fn restore_resumed_session(
        &self,
        session_id: &str,
        auto_decision: Option<bool>,
        override_val: Option<bool>,
    ) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dec) = auto_decision {
            guard
                .session_auto_decisions
                .insert(session_id.to_string(), dec);
        }
        if let Some(ov) = override_val {
            guard.session_overrides.insert(session_id.to_string(), ov);
        }
    }

    pub fn set_session(&self, session_id: &str, enabled: bool) -> (bool, bool) {
        if enabled && !self.is_supported() {
            return (self.is_active(), false);
        }
        let (prev, next) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_tombstoned(session_id) {
                return (guard.is_os_active(), false);
            }
            let prev = guard.is_os_active();
            guard.control_sessions.insert(session_id.to_string());
            guard
                .session_overrides
                .insert(session_id.to_string(), enabled);
            let next = guard.is_os_active();
            (prev, next)
        };
        if next != prev {
            let (desired, os_active) = self.sync_os_curtain();
            if desired && !os_active {
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .session_overrides
                        .insert(session_id.to_string(), false);
                }
                self.enqueue_compensating_disable_if_inactive();
                return (false, prev);
            }
            return (os_active, os_active != prev);
        }
        (next, false)
    }

    pub fn transfer_session(&self, old_sid: &str, new_sid: &str) -> bool {
        if old_sid == new_sid {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            return guard.control_sessions.contains(new_sid);
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let had_session = guard.control_sessions.remove(old_sid);
        if had_session {
            guard.control_sessions.insert(new_sid.to_string());
        }
        let auto_dec = guard.session_auto_decisions.remove(old_sid);
        if let Some(val) = auto_dec {
            guard
                .session_auto_decisions
                .insert(new_sid.to_string(), val);
        }
        let ov = guard.session_overrides.remove(old_sid);
        if let Some(val) = ov {
            guard.session_overrides.insert(new_sid.to_string(), val);
        }
        had_session || auto_dec.is_some() || ov.is_some()
    }

    pub fn release_session(&self, session_id: &str) -> (bool, bool) {
        let (prev, next) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.is_os_active();
            guard.control_sessions.remove(session_id);
            guard.session_auto_decisions.remove(session_id);
            guard.session_overrides.remove(session_id);
            guard.tombstone_session(session_id);
            let next = guard.is_os_active();
            (prev, next)
        };
        if next != prev {
            let (_, os_active) = self.sync_os_curtain();
            return (os_active, os_active != prev);
        }
        (next, false)
    }

    pub fn local_emergency_exit(&self) -> bool {
        let prev = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.is_os_active();
            let sids: Vec<String> = guard.control_sessions.iter().cloned().collect();
            for sid in sids {
                guard.session_overrides.insert(sid, false);
            }
            prev
        };
        let _ = self.sync_os_curtain();
        prev
    }

    pub fn force_disable_all(&self) -> bool {
        let changed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let prev = guard.is_os_active();
            guard.policy = PrivacyCurtainPolicy::Off;
            guard.control_sessions.clear();
            guard.session_auto_decisions.clear();
            guard.session_overrides.clear();
            prev
        };
        let _ = self.sync_os_curtain();
        changed
    }

    pub fn shutdown(&self) {
        let _ = self.force_disable_all();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_tombstones();
        #[cfg(windows)]
        {
            let tx = self.gui_tx.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(sender) = tx {
                let _ = sender.send(win32::CurtainThreadCmd::Shutdown);
            }
        }
    }

    fn enqueue_compensating_disable_if_inactive(&self) {
        let _sync_guard = self.os_sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_enabled() {
            return;
        }
        let epoch = self.desired_target.begin_sync(false);
        if self.simulated {
            return;
        }
        #[cfg(windows)]
        {
            let sender = self
                .gui_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(tx) = sender {
                let _ = tx.send(win32::CurtainThreadCmd::SetEnabled {
                    enabled: false,
                    epoch,
                    ack: None,
                });
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(ref driver) = self.macos_driver {
                driver.dispatch_compensating_disable_with_epoch(epoch);
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = epoch;
    }

    fn sync_os_curtain(&self) -> (bool, bool) {
        let _sync_guard = self.os_sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        let desired = self.is_enabled();
        let os_active = self.sync_os_curtain_driver(desired);
        (desired, os_active)
    }

    fn sync_os_curtain_driver(&self, enabled: bool) -> bool {
        if self.simulated {
            let _ = self.desired_target.begin_sync(enabled);
            #[cfg(test)]
            if enabled && self.simulated_apply_fail.load(Ordering::Acquire) {
                return false;
            }
            return enabled;
        }
        #[cfg(windows)]
        {
            let epoch = self.desired_target.begin_sync(enabled);
            let sender = self
                .gui_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(tx) = sender {
                if enabled {
                    let (ack_tx, ack_rx) = mpsc::channel();
                    if tx
                        .send(win32::CurtainThreadCmd::SetEnabled {
                            enabled: true,
                            epoch,
                            ack: Some(ack_tx),
                        })
                        .is_err()
                    {
                        let _ = self.desired_target.begin_sync(false);
                        return false;
                    }
                    match ack_rx.recv_timeout(std::time::Duration::from_secs(2)) {
                        Ok(applied) => return applied,
                        Err(_) => {
                            let comp_epoch = self.desired_target.begin_sync(false);
                            let _ = tx.send(win32::CurtainThreadCmd::SetEnabled {
                                enabled: false,
                                epoch: comp_epoch,
                                ack: None,
                            });
                            return false;
                        }
                    }
                }
                let _ = tx.send(win32::CurtainThreadCmd::SetEnabled {
                    enabled: false,
                    epoch,
                    ack: None,
                });
                return false;
            }
            false
        }
        #[cfg(target_os = "macos")]
        {
            self.macos_driver
                .as_ref()
                .is_some_and(|driver| driver.sync(enabled))
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = enabled;
            false
        }
    }
}

impl Drop for PrivacyCurtainManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_curtain_manual_policy_arms_without_idle_blackout_and_activates_on_control_session() {
        let mgr = PrivacyCurtainManager::new(true, Arc::new(|| {}));
        assert!(mgr.is_supported());
        assert!(!mgr.is_auto_enabled());
        assert!(!mgr.is_active());

        // 1. Enabling host policy while idle MUST NOT activate the OS curtain.
        let outcome = mgr.set_manual(true);
        assert_eq!(
            outcome,
            ManualCurtainOutcome {
                auto_enabled: true,
                active: false,
                active_changed: false,
                policy_changed: true,
            }
        );
        assert!(mgr.is_auto_enabled());
        assert!(!mgr.is_active());

        // 2. Attaching an authenticated control session automatically activates the curtain.
        assert_eq!(mgr.attach_control_session("sess-1"), (true, true));
        assert!(mgr.is_active());
        // Attaching a second session keeps it active with no change.
        assert_eq!(mgr.attach_control_session("sess-2"), (true, false));
        assert!(mgr.is_active());

        // 3. Releasing one session keeps it active; releasing the last restores screen while keeping policy armed.
        assert_eq!(mgr.release_session("sess-1"), (true, false));
        assert_eq!(mgr.release_session("sess-2"), (false, true));
        assert!(!mgr.is_active());
        assert!(mgr.is_auto_enabled());

        // 4. Disabling policy while idle keeps active false.
        assert_eq!(
            mgr.set_manual(false),
            ManualCurtainOutcome {
                auto_enabled: false,
                active: false,
                active_changed: false,
                policy_changed: true,
            }
        );
        assert!(!mgr.is_auto_enabled());
        assert!(!mgr.is_active());
    }

    #[test]
    fn privacy_curtain_local_emergency_exit_and_session_overrides() {
        let mgr = PrivacyCurtainManager::new_with_policy(true, true, Arc::new(|| {}));
        assert!(mgr.is_auto_enabled());
        assert!(!mgr.is_active());

        assert_eq!(mgr.attach_control_session("sess-1"), (true, true));
        assert!(mgr.is_active());

        // Local Triple-Esc disables active curtain for current sessions without clearing auto_on_control.
        assert!(mgr.local_emergency_exit());
        assert!(!mgr.is_active());
        assert!(mgr.is_auto_enabled());
        assert!(!mgr.local_emergency_exit());

        // Releasing sess-1 and connecting sess-2 activates again because auto_on_control stayed true.
        assert_eq!(mgr.release_session("sess-1"), (false, false));
        assert_eq!(mgr.attach_control_session("sess-2"), (true, true));
        assert!(mgr.is_active());

        // Controller can explicitly toggle curtain OFF for sess-2 even with auto_on_control == true.
        assert_eq!(mgr.set_session("sess-2", false), (false, true));
        assert!(!mgr.is_active());
        assert!(mgr.is_auto_enabled());

        // Host policy toggle off clears overrides; then controller can still request curtain ON explicitly.
        assert_eq!(
            mgr.set_manual(false),
            ManualCurtainOutcome {
                auto_enabled: false,
                active: false,
                active_changed: false,
                policy_changed: true,
            }
        );
        assert_eq!(mgr.set_session("sess-2", true), (true, true));
        assert!(mgr.is_active());
        assert!(!mgr.is_auto_enabled());

        // Toggling host policy ON while a session is active clears overrides and keeps it ON;
        // toggling host policy OFF while a session is active immediately turns it OFF.
        assert_eq!(
            mgr.set_manual(true),
            ManualCurtainOutcome {
                auto_enabled: true,
                active: true,
                active_changed: false,
                policy_changed: true,
            }
        );
        assert_eq!(
            mgr.set_manual(false),
            ManualCurtainOutcome {
                auto_enabled: false,
                active: false,
                active_changed: true,
                policy_changed: true,
            }
        );

        // force_disable_all resets policy and sessions completely.
        assert_eq!(mgr.set_session("sess-2", true), (true, true));
        assert!(mgr.force_disable_all());
        assert!(!mgr.is_active());
        assert!(!mgr.is_auto_enabled());
        assert!(!mgr.force_disable_all());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn non_simulated_curtain_reports_unsupported_and_rejects_enable_without_appkit_gui() {
        if macos::has_appkit_gui() {
            return;
        }
        let mgr = PrivacyCurtainManager::new_with_policy(false, true, Arc::new(|| {}));
        assert!(!mgr.is_supported());
        assert!(!mgr.is_auto_enabled());
        assert_eq!(
            mgr.set_manual(true),
            ManualCurtainOutcome {
                auto_enabled: false,
                active: false,
                active_changed: false,
                policy_changed: false,
            }
        );
        assert!(!mgr.is_enabled());
        assert_eq!(mgr.set_session("sess-1", true), (false, false));
    }

    #[test]
    fn privacy_curtain_transfer_session_preserves_override_across_resume() {
        let mgr = PrivacyCurtainManager::new(true, Arc::new(|| {}));
        assert_eq!(mgr.set_session("old-sid", true), (true, true));
        assert!(mgr.transfer_session("old-sid", "new-sid"));
        assert_eq!(mgr.attach_control_session("new-sid"), (true, false));
        assert!(mgr.is_active());
        assert_eq!(mgr.release_session("old-sid"), (true, false));
        assert!(mgr.is_active());
        assert_eq!(mgr.release_session("new-sid"), (false, true));
        assert!(!mgr.is_active());
    }

    #[test]
    fn evaluate_auto_privacy_covers_all_auth_kinds_and_presence_signals() {
        // 1. InteractiveApproval NEVER triggers auto-privacy, even if locked/asleep/idle.
        for host_locked in [false, true] {
            for display_asleep in [false, true] {
                for local_hid_idle_secs in [None, Some(0), Some(120)] {
                    assert!(
                        !evaluate_auto_privacy(&SessionPrivacyContext {
                            auth_kind: SessionAuthKind::InteractiveApproval,
                            host_locked,
                            display_asleep,
                            local_hid_idle_secs,
                        }),
                        "InteractiveApproval must stay false"
                    );
                }
            }
        }

        // 2. TempPassword: false when unlocked & awake, true when locked or display asleep.
        assert!(!evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::TempPassword,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: None,
        }));
        assert!(!evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::TempPassword,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: Some(300),
        }));
        assert!(evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::TempPassword,
            host_locked: true,
            display_asleep: false,
            local_hid_idle_secs: Some(2),
        }));
        assert!(evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::TempPassword,
            host_locked: false,
            display_asleep: true,
            local_hid_idle_secs: Some(2),
        }));

        // 3. UnattendedCredential: true if locked, asleep, idle >= 60, or None; false if idle < 60.
        assert!(evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: true,
            display_asleep: false,
            local_hid_idle_secs: Some(5),
        }));
        assert!(evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: true,
            local_hid_idle_secs: Some(5),
        }));
        assert!(!evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: Some(0),
        }));
        assert!(!evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: Some(59),
        }));
        assert!(evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: Some(60),
        }));
        assert!(evaluate_auto_privacy(&SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: None,
        }));
    }

    #[test]
    fn synthetic_remote_input_filter_distinguishes_remote_from_genuine_local_input() {
        // OS idle unavailable -> None.
        assert_eq!(genuine_local_hid_idle_secs(None, Some(5)), None);
        // No remote input recorded -> raw OS idle preserved.
        assert_eq!(genuine_local_hid_idle_secs(Some(10), None), Some(10));
        // Synthetic input reset OS idle (raw 10s, remote input 10s ago / 13s ago) -> None.
        assert_eq!(genuine_local_hid_idle_secs(Some(10), Some(10)), None);
        assert_eq!(genuine_local_hid_idle_secs(Some(10), Some(13)), None);
        // Genuine local input AFTER remote input (raw 2s, remote input 20s ago) -> Some(2).
        assert_eq!(genuine_local_hid_idle_secs(Some(2), Some(20)), Some(2));
        // Raw idle >= 60s stays Some(60) regardless of remote input.
        assert_eq!(genuine_local_hid_idle_secs(Some(60), Some(60)), Some(60));
    }

    #[test]
    fn privacy_curtain_policy_transitions_auto_decisions_and_resume_preservation() {
        let mgr = PrivacyCurtainManager::new_with_privacy_policy(
            true,
            PrivacyCurtainPolicy::Auto,
            Arc::new(|| {}),
        );
        assert_eq!(mgr.policy(), PrivacyCurtainPolicy::Auto);
        assert!(mgr.is_auto_enabled());
        assert!(!mgr.is_active());

        // InteractiveApproval session stays off under Auto, while storing auto decision = false.
        let interactive_ctx = SessionPrivacyContext {
            auth_kind: SessionAuthKind::InteractiveApproval,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: None,
        };
        assert_eq!(
            mgr.attach_control_session_with_context("sess-int", &interactive_ctx),
            (false, false)
        );
        assert!(!mgr.is_active());

        // Switching Auto -> Always activates immediately; Always -> Auto reverts to stored decision (false).
        assert_eq!(
            mgr.set_policy(PrivacyCurtainPolicy::Always),
            PolicyCurtainOutcome {
                policy: PrivacyCurtainPolicy::Always,
                active: true,
                active_changed: true,
                policy_changed: true,
            }
        );
        assert_eq!(
            mgr.set_policy(PrivacyCurtainPolicy::Auto),
            PolicyCurtainOutcome {
                policy: PrivacyCurtainPolicy::Auto,
                active: false,
                active_changed: true,
                policy_changed: true,
            }
        );
        assert_eq!(mgr.release_session("sess-int"), (false, false));

        // Unattended session activates curtain under Auto.
        let unattended_ctx = SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: Some(120),
        };
        assert_eq!(
            mgr.attach_control_session_with_context("sess-unatt", &unattended_ctx),
            (true, true)
        );
        assert!(mgr.is_active());

        // AuthResume transfer preserves auto decision even if current context looks locally active!
        assert!(mgr.transfer_session("sess-unatt", "sess-resumed"));
        let active_local_ctx = SessionPrivacyContext {
            auth_kind: SessionAuthKind::UnattendedCredential,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: Some(1),
        };
        assert_eq!(
            mgr.attach_control_session_with_context("sess-resumed", &active_local_ctx),
            (true, false)
        );
        assert!(mgr.is_active());

        // Local Triple-Esc disables active curtain without altering Auto policy.
        assert!(mgr.local_emergency_exit());
        assert!(!mgr.is_active());
        assert_eq!(mgr.policy(), PrivacyCurtainPolicy::Auto);

        // Switching to Off clears overrides and stays off; switching back to Auto clears Triple-Esc override.
        assert_eq!(
            mgr.set_policy(PrivacyCurtainPolicy::Off),
            PolicyCurtainOutcome {
                policy: PrivacyCurtainPolicy::Off,
                active: false,
                active_changed: false,
                policy_changed: true,
            }
        );
        assert!(!mgr.is_auto_enabled());
        assert_eq!(
            mgr.set_policy(PrivacyCurtainPolicy::Auto),
            PolicyCurtainOutcome {
                policy: PrivacyCurtainPolicy::Auto,
                active: true,
                active_changed: true,
                policy_changed: true,
            }
        );

        // Session dropped & resumed later via restore_resumed_session preserves both decision & override.
        let (dec, ov) = mgr.session_privacy_snapshot("sess-resumed");
        assert_eq!(dec, Some(true));
        assert_eq!(ov, None);
        assert_eq!(mgr.release_session("sess-resumed"), (false, true));
        mgr.restore_resumed_session("sess-resumed-2", dec, Some(false));
        assert_eq!(
            mgr.attach_control_session_with_context("sess-resumed-2", &unattended_ctx),
            (false, false)
        );
    }

    #[test]
    fn privacy_curtain_inherit_active_protection_preserves_auto_and_manual_on_without_drop() {
        let mgr = PrivacyCurtainManager::new_with_privacy_policy(
            true,
            PrivacyCurtainPolicy::Auto,
            Arc::new(|| {}),
        );
        let locked_ctx = SessionPrivacyContext {
            auth_kind: SessionAuthKind::TempPassword,
            host_locked: true,
            display_asleep: false,
            local_hid_idle_secs: Some(0),
        };
        assert_eq!(
            mgr.attach_control_session_with_context("sess-a", &locked_ctx),
            (true, true)
        );
        assert!(mgr.is_active());

        // B connects after host is unlocked -> evaluate_auto_privacy is false,
        // but inheriting A's active auto decision keeps curtain continuously active across A's release.
        let unlocked_ctx = SessionPrivacyContext {
            auth_kind: SessionAuthKind::TempPassword,
            host_locked: false,
            display_asleep: false,
            local_hid_idle_secs: Some(0),
        };
        assert_eq!(
            mgr.attach_control_session_with_context("sess-b", &unlocked_ctx),
            (true, false)
        );
        assert_eq!(
            mgr.inherit_active_protection("sess-b", true, false),
            None
        );
        assert_eq!(mgr.release_session("sess-a"), (true, false));
        assert!(mgr.is_active());
        assert_eq!(mgr.release_session("sess-b"), (false, true));
        assert!(!mgr.is_active());

        // Manual override ON under Policy::Off is also inherited without flicker.
        assert_eq!(mgr.set_policy(PrivacyCurtainPolicy::Off).policy, PrivacyCurtainPolicy::Off);
        assert_eq!(mgr.set_session("sess-c", true), (true, true));
        assert_eq!(
            mgr.attach_control_session_with_context("sess-d", &unlocked_ctx),
            (true, false)
        );
        assert_eq!(
            mgr.inherit_active_protection("sess-d", false, true),
            None
        );
        assert_eq!(mgr.release_session("sess-c"), (true, false));
        assert!(mgr.is_active());
        assert_eq!(mgr.release_session("sess-d"), (false, true));
        assert!(!mgr.is_active());
    }

    #[test]
    fn privacy_curtain_session_tombstone_blocks_late_set_session_and_clears_on_shutdown() {
        let mgr = PrivacyCurtainManager::new(true, Arc::new(|| {}));
        assert_eq!(mgr.set_session("sess-dead", true), (true, true));
        assert!(mgr.is_active());

        // Releasing sess-dead disables the curtain and records a tombstone.
        assert_eq!(mgr.release_session("sess-dead"), (false, true));
        assert!(!mgr.is_active());

        // Late async spawn_blocking set_session(sess-dead, true) must be rejected as a no-op.
        assert_eq!(mgr.set_session("sess-dead", true), (false, false));
        assert!(!mgr.is_active());
        assert!(!mgr.is_session_effective("sess-dead"));

        // Live session still works normally.
        assert_eq!(mgr.set_session("sess-live", true), (true, true));
        assert!(mgr.is_active());
        // Late set_session(sess-dead, false) must NOT disable sess-live's curtain or insert sess-dead.
        assert_eq!(mgr.set_session("sess-dead", false), (true, false));
        assert!(mgr.is_active());

        // Ring eviction bound check: releasing > MAX_SESSION_TOMBSTONES keeps set bounded.
        for i in 0..(MAX_SESSION_TOMBSTONES + 16) {
            let sid = format!("ring-sid-{i}");
            let _ = mgr.release_session(&sid);
        }
        {
            let guard = mgr.state.lock().unwrap();
            assert!(guard.tombstoned_sessions.len() <= MAX_SESSION_TOMBSTONES);
            assert!(guard.tombstone_order.len() <= MAX_SESSION_TOMBSTONES);
        }

        // Shutdown clears all tombstones.
        mgr.shutdown();
        {
            let guard = mgr.state.lock().unwrap();
            assert!(guard.tombstoned_sessions.is_empty());
            assert!(guard.tombstone_order.is_empty());
        }
    }

    #[test]
    fn desired_curtain_target_rejects_stale_enable_after_timeout_rollback() {
        let target = DesiredCurtainTarget::new();
        let e1 = target.begin_sync(true);
        assert!(target.should_apply_enable(e1));
        assert!(target.is_desired());

        // Simulated 2s ACK timeout rollback updates desired target to false with a newer epoch.
        let e2 = target.begin_sync(false);
        assert!(!target.is_desired());
        assert!(
            !target.should_apply_enable(e1),
            "late GUI/main-thread wake for timed-out enable epoch must NOT activate overlays"
        );
        assert!(target.should_apply_disable(e2));

        // If a newer enable e3 happens later, stale disable e2 must NOT tear down e3.
        let e3 = target.begin_sync(true);
        assert!(target.should_apply_enable(e3));
        assert!(
            !target.should_apply_disable(e2),
            "stale disable epoch must NOT clobber newer active enable"
        );
    }

    #[test]
    fn privacy_curtain_driver_apply_failure_rolls_back_session_and_policy_state() {
        let mgr = PrivacyCurtainManager::new(true, Arc::new(|| {}));
        mgr.set_simulated_apply_fail(true);

        assert_eq!(mgr.set_session("sess-fail", true), (false, false));
        assert!(!mgr.is_active());
        assert!(!mgr.is_session_effective("sess-fail"));
        assert_eq!(mgr.session_privacy_snapshot("sess-fail").1, Some(false));

        // Always policy with an active control session rolls back to Off if driver cannot apply.
        let outcome = mgr.set_policy(PrivacyCurtainPolicy::Always);
        assert_eq!(outcome.policy, PrivacyCurtainPolicy::Off);
        assert!(!outcome.active);
        assert!(!mgr.is_active());

        // Once driver recovers, enabling succeeds normally.
        mgr.set_simulated_apply_fail(false);
        assert_eq!(mgr.set_session("sess-fail", true), (true, true));
        assert!(mgr.is_active());
    }
}
