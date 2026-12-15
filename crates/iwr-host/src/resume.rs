use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use iwr_protocol::{encode_hex, Permissions, SessionMode};
use rand::rngs::OsRng;
use rand::RngCore;
use subtle::ConstantTimeEq;
use tokio::sync::watch;

use crate::privacy_curtain::SessionAuthKind;

pub const DEFAULT_RESUME_WINDOW: Duration = Duration::from_secs(60);
pub const DEFAULT_DROP_AUTO_LOCK_GRACE: Duration = Duration::from_secs(5);
pub const RESUME_TOKEN_BYTES: usize = 32;
pub const RESUME_TOKEN_HEX_LEN: usize = RESUME_TOKEN_BYTES * 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResumedPrivacyState {
    pub auto_decision: Option<bool>,
    pub override_val: Option<bool>,
    pub unattended_curtain_activated: bool,
    pub local_emergency_exit_triggered: bool,
}

#[derive(Debug, Clone)]
pub struct ResumedSession {
    pub new_token: String,
    pub previous_session_id: String,
    pub permissions: Permissions,
    pub used_temp_password: bool,
    pub auth_kind: SessionAuthKind,
    pub privacy_state: Option<ResumedPrivacyState>,
    pub user_wants_audio: bool,
}

#[derive(Debug)]
pub enum SessionEndAction {
    RotateImmediately,
    ScheduleDeferredRotation {
        delay: Duration,
        cancel_rx: watch::Receiver<bool>,
        rotate_temp: bool,
    },
}

struct ResumeEntry {
    token: String,
    lineage_id: u64,
    owner_session_id: String,
    client_id: String,
    mode: SessionMode,
    permissions: Permissions,
    used_temp_password: bool,
    auth_kind: SessionAuthKind,
    privacy_state: Option<ResumedPrivacyState>,
    user_wants_audio: bool,
    expires_at: Option<Instant>,
}

struct ResumeStoreInner {
    next_lineage_id: u64,
    entries: Vec<ResumeEntry>,
    pending_rotations: HashMap<u64, watch::Sender<bool>>,
}

pub struct ResumeStore {
    resume_window: Duration,
    inner: Mutex<ResumeStoreInner>,
}

impl Default for ResumeStore {
    fn default() -> Self {
        Self::new(DEFAULT_RESUME_WINDOW)
    }
}

impl ResumeStore {
    pub fn new(resume_window: Duration) -> Self {
        Self {
            resume_window,
            inner: Mutex::new(ResumeStoreInner {
                next_lineage_id: 1,
                entries: Vec::new(),
                pending_rotations: HashMap::new(),
            }),
        }
    }

    pub fn issue_fresh(
        &self,
        session_id: &str,
        client_id: &str,
        mode: SessionMode,
        permissions: Permissions,
        used_temp_password: bool,
    ) -> String {
        let auth_kind = if used_temp_password {
            SessionAuthKind::TempPassword
        } else {
            SessionAuthKind::UnattendedCredential
        };
        self.issue_fresh_with_auth_kind(
            session_id,
            client_id,
            mode,
            permissions,
            used_temp_password,
            auth_kind,
        )
    }

    pub fn issue_fresh_with_auth_kind(
        &self,
        session_id: &str,
        client_id: &str,
        mode: SessionMode,
        permissions: Permissions,
        used_temp_password: bool,
        auth_kind: SessionAuthKind,
    ) -> String {
        let now = Instant::now();
        let token = generate_resume_token();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        purge_expired_locked(&mut guard, now);
        let lineage_id = guard.next_lineage_id;
        guard.next_lineage_id = lineage_id.saturating_add(1);
        guard.entries.push(ResumeEntry {
            token: token.clone(),
            lineage_id,
            owner_session_id: session_id.to_string(),
            client_id: client_id.to_string(),
            mode,
            permissions,
            used_temp_password,
            auth_kind,
            privacy_state: None,
            user_wants_audio: true,
            expires_at: None,
        });
        token
    }

    pub fn save_privacy_state(&self, session_id: &str, state: ResumedPrivacyState) {
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        purge_expired_locked(&mut guard, now);
        if let Some(entry) = guard
            .entries
            .iter_mut()
            .find(|e| e.owner_session_id == session_id)
        {
            entry.privacy_state = Some(state);
        }
    }

    pub fn save_user_wants_audio(&self, session_id: &str, wants_audio: bool) {
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        purge_expired_locked(&mut guard, now);
        if let Some(entry) = guard
            .entries
            .iter_mut()
            .find(|e| e.owner_session_id == session_id)
        {
            entry.user_wants_audio = wants_audio;
        }
    }

    pub fn redeem_and_rotate(
        &self,
        candidate_token: &str,
        new_session_id: &str,
        client_id: &str,
        mode: SessionMode,
        current_default_permissions: Permissions,
    ) -> Option<ResumedSession> {
        let now = Instant::now();
        let candidate_bytes = candidate_token.as_bytes();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        purge_expired_locked(&mut guard, now);

        if candidate_bytes.len() != RESUME_TOKEN_HEX_LEN {
            return None;
        }

        // Scan all non-expired entries without early break for constant-time comparison.
        let mut matched_idx: Option<usize> = None;
        for (idx, entry) in guard.entries.iter().enumerate() {
            if bool::from(entry.token.as_bytes().ct_eq(candidate_bytes)) {
                matched_idx = Some(idx);
            }
        }
        let idx = matched_idx?;

        if guard.entries[idx].client_id != client_id || guard.entries[idx].mode != mode {
            return None;
        }

        let old = guard.entries.swap_remove(idx);
        if let Some(cancel_tx) = guard.pending_rotations.remove(&old.lineage_id) {
            let _ = cancel_tx.send(true);
        }

        let narrowed_permissions =
            intersect_permissions(old.permissions, current_default_permissions);
        let new_token = generate_resume_token();
        guard.entries.push(ResumeEntry {
            token: new_token.clone(),
            lineage_id: old.lineage_id,
            owner_session_id: new_session_id.to_string(),
            client_id: old.client_id,
            mode: old.mode,
            permissions: narrowed_permissions,
            used_temp_password: old.used_temp_password,
            auth_kind: old.auth_kind,
            privacy_state: old.privacy_state,
            user_wants_audio: old.user_wants_audio,
            expires_at: None,
        });

        Some(ResumedSession {
            new_token,
            previous_session_id: old.owner_session_id,
            permissions: narrowed_permissions,
            used_temp_password: old.used_temp_password,
            auth_kind: old.auth_kind,
            privacy_state: old.privacy_state,
            user_wants_audio: old.user_wants_audio,
        })
    }

    pub fn on_session_ended(&self, session_id: &str, revoke: bool) -> Option<SessionEndAction> {
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        purge_expired_locked(&mut guard, now);

        let idx = guard
            .entries
            .iter()
            .position(|entry| entry.owner_session_id == session_id)?;

        if revoke {
            let entry = guard.entries.swap_remove(idx);
            if let Some(cancel_tx) = guard.pending_rotations.remove(&entry.lineage_id) {
                let _ = cancel_tx.send(true);
            }
            return entry
                .used_temp_password
                .then_some(SessionEndAction::RotateImmediately);
        }

        let entry = &mut guard.entries[idx];
        entry.expires_at = Some(now + self.resume_window);
        let lineage_id = entry.lineage_id;
        let used_temp = entry.used_temp_password;

        let (cancel_tx, cancel_rx) = watch::channel(false);
        if let Some(prev_tx) = guard.pending_rotations.insert(lineage_id, cancel_tx) {
            let _ = prev_tx.send(true);
        }
        Some(SessionEndAction::ScheduleDeferredRotation {
            delay: self.resume_window,
            cancel_rx,
            rotate_temp: used_temp,
        })
    }

    pub fn cancel_all_rotations(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.clear();
        for (_, tx) in guard.pending_rotations.drain() {
            let _ = tx.send(true);
        }
    }

    pub fn revoke_temp_password_tokens(&self) {
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        purge_expired_locked(&mut guard, now);
        guard.entries.retain(|entry| !entry.used_temp_password);
    }
}

fn purge_expired_locked(guard: &mut ResumeStoreInner, now: Instant) {
    guard
        .entries
        .retain(|entry| entry.expires_at.is_none_or(|exp| now < exp));
    guard.pending_rotations.retain(|_, tx| !tx.is_closed());
}

fn generate_resume_token() -> String {
    let mut bytes = [0u8; RESUME_TOKEN_BYTES];
    OsRng.fill_bytes(&mut bytes);
    encode_hex(&bytes)
}

const fn intersect_permissions(a: Permissions, b: Permissions) -> Permissions {
    Permissions {
        control: a.control && b.control,
        clipboard: a.clipboard && b.clipboard,
        files: a.files && b.files,
        audio: a.audio && b.audio,
        terminal: a.terminal && b.terminal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_64_lowercase_hex_chars_and_single_use() {
        let store = ResumeStore::new(Duration::from_secs(60));
        let t1 = store.issue_fresh(
            "s1",
            "c1",
            SessionMode::Control,
            Permissions::default(),
            true,
        );
        assert_eq!(t1.len(), 64);
        assert!(t1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

        // Wrong client_id or mode must fail without consuming t1.
        assert!(store
            .redeem_and_rotate(
                &t1,
                "s2",
                "wrong-client",
                SessionMode::Control,
                Permissions::default(),
            )
            .is_none());
        assert!(store
            .redeem_and_rotate(&t1, "s2", "c1", SessionMode::View, Permissions::default(),)
            .is_none());

        let resumed = store
            .redeem_and_rotate(
                &t1,
                "s2",
                "c1",
                SessionMode::Control,
                Permissions::default(),
            )
            .expect("valid resume");
        assert_eq!(resumed.previous_session_id, "s1");
        assert!(resumed.used_temp_password);
        assert_ne!(resumed.new_token, t1);

        // Old token t1 cannot be reused.
        assert!(store
            .redeem_and_rotate(
                &t1,
                "s3",
                "c1",
                SessionMode::Control,
                Permissions::default(),
            )
            .is_none());

        // Ending superseded session s1 does not affect s2 or trigger rotation.
        assert!(store.on_session_ended("s1", false).is_none());
        assert!(store
            .redeem_and_rotate(
                &resumed.new_token,
                "s3",
                "c1",
                SessionMode::Control,
                Permissions::default(),
            )
            .is_some());
    }

    #[test]
    fn expiry_purges_token_and_drop_schedules_rotation_cancelled_on_resume() {
        let store = ResumeStore::new(Duration::from_millis(20));
        let t1 = store.issue_fresh("s1", "c1", SessionMode::View, Permissions::default(), true);
        let action = store.on_session_ended("s1", false);
        let Some(SessionEndAction::ScheduleDeferredRotation { cancel_rx, .. }) = action else {
            panic!("expected deferred rotation");
        };
        assert!(!*cancel_rx.borrow());

        // Resume before expiry cancels deferred rotation.
        let resumed = store
            .redeem_and_rotate(&t1, "s2", "c1", SessionMode::View, Permissions::default())
            .expect("resume within window");
        assert!(*cancel_rx.borrow());

        // Drop s2 and wait past expiry.
        assert!(store.on_session_ended("s2", false).is_some());
        std::thread::sleep(Duration::from_millis(30));
        assert!(store
            .redeem_and_rotate(
                &resumed.new_token,
                "s3",
                "c1",
                SessionMode::View,
                Permissions::default(),
            )
            .is_none());
    }

    #[test]
    fn revoke_temp_password_tokens_removes_only_temp_entries() {
        let store = ResumeStore::new(Duration::from_secs(60));
        let temp_tok = store.issue_fresh("s-temp", "c1", SessionMode::Control, Permissions::default(), true);
        let perm_tok = store.issue_fresh("s-perm", "c2", SessionMode::Control, Permissions::default(), false);

        store.revoke_temp_password_tokens();

        assert!(store
            .redeem_and_rotate(&temp_tok, "s-temp-2", "c1", SessionMode::Control, Permissions::default())
            .is_none());
        assert!(store
            .redeem_and_rotate(&perm_tok, "s-perm-2", "c2", SessionMode::Control, Permissions::default())
            .is_some());
    }

    #[test]
    fn user_wants_audio_is_preserved_across_resume_and_defaults_to_true() {
        let store = ResumeStore::new(Duration::from_secs(60));
        let t1 = store.issue_fresh("s1", "c1", SessionMode::Control, Permissions::default(), false);
        store.save_user_wants_audio("s1", false);

        let r1 = store
            .redeem_and_rotate(&t1, "s2", "c1", SessionMode::Control, Permissions::default())
            .expect("resume s1 -> s2");
        assert!(!r1.user_wants_audio);

        let r2 = store
            .redeem_and_rotate(
                &r1.new_token,
                "s3",
                "c1",
                SessionMode::Control,
                Permissions::default(),
            )
            .expect("resume s2 -> s3");
        assert!(!r2.user_wants_audio);
    }
}
