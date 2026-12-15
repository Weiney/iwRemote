use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iwr_protocol::{
    decode_base64, derive_password_key, verify_password_proof, TEMP_PASSWORD_ALPHABET,
    TEMP_PASSWORD_LENGTH,
};
use rand::rngs::OsRng;
use rand::RngCore;
use tokio::sync::oneshot;

use crate::PasswordSnapshot;

pub const MAX_FAILED_ATTEMPTS: u32 = 5;
pub const LOCKOUT_DURATION: Duration = Duration::from_secs(300);
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordOutcome {
    Success { used_temp: bool },
    BadPassword { remaining: u32 },
    Locked,
}

struct SecretState {
    temp_password: String,
    permanent_password: Option<String>,
}

impl Drop for SecretState {
    fn drop(&mut self) {
        zeroize_string(&mut self.temp_password);
        if let Some(ref mut perm) = self.permanent_password {
            zeroize_string(perm);
        }
    }
}

fn zeroize_string(s: &mut String) {
    // SAFETY: Overwriting valid UTF-8 bytes with ASCII NUL (0x00) preserves valid UTF-8 before clearing.
    unsafe {
        s.as_bytes_mut().fill(0);
    }
    s.clear();
}

pub fn generate_temp_password() -> String {
    const ALPHABET_LEN: usize = TEMP_PASSWORD_ALPHABET.len();
    const LIMIT: usize = 256 - (256 % ALPHABET_LEN);

    let mut out = String::with_capacity(TEMP_PASSWORD_LENGTH);
    let mut buf = [0u8; 16];
    while out.len() < TEMP_PASSWORD_LENGTH {
        OsRng.fill_bytes(&mut buf);
        for &b in &buf {
            let v = usize::from(b);
            if v < LIMIT {
                out.push(char::from(TEMP_PASSWORD_ALPHABET[v % ALPHABET_LEN]));
                if out.len() == TEMP_PASSWORD_LENGTH {
                    break;
                }
            }
        }
    }
    out
}

pub fn random_bytes_16() -> [u8; 16] {
    let mut out = [0u8; 16];
    OsRng.fill_bytes(&mut out);
    out
}

const MAX_LOCKOUT_ENTRIES_BEFORE_PRUNE: usize = 256;
const MAX_IP_VERIFY_LOCKS: usize = 256;

struct LockoutRecord {
    failures: u32,
    window_started: Instant,
    locked_until: Option<Instant>,
}

fn is_lockout_record_expired(rec: &LockoutRecord, now: Instant) -> bool {
    if let Some(until) = rec.locked_until {
        now >= until
    } else {
        now.saturating_duration_since(rec.window_started) >= LOCKOUT_DURATION
    }
}

pub struct AuthManager {
    secrets: Mutex<SecretState>,
    temp_password_epoch: AtomicU64,
    lockouts: Mutex<HashMap<IpAddr, LockoutRecord>>,
    ip_verify_locks: Mutex<HashMap<IpAddr, Arc<Mutex<()>>>>,
    overflow_verify_lock: Arc<Mutex<()>>,
    approvals: Mutex<HashMap<String, oneshot::Sender<bool>>>,
}

impl Default for AuthManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthManager {
    pub fn new() -> Self {
        Self {
            secrets: Mutex::new(SecretState {
                temp_password: generate_temp_password(),
                permanent_password: None,
            }),
            temp_password_epoch: AtomicU64::new(0),
            lockouts: Mutex::new(HashMap::new()),
            ip_verify_locks: Mutex::new(HashMap::new()),
            overflow_verify_lock: Arc::new(Mutex::new(())),
            approvals: Mutex::new(HashMap::new()),
        }
    }

    fn verify_lock_for_ip(&self, ip: IpAddr) -> Arc<Mutex<()>> {
        let mut guard = self.ip_verify_locks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(&ip) {
            return Arc::clone(existing);
        }
        if guard.len() >= MAX_IP_VERIFY_LOCKS {
            guard.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        if guard.len() >= MAX_IP_VERIFY_LOCKS * 4 {
            return Arc::clone(&self.overflow_verify_lock);
        }
        let lock = Arc::new(Mutex::new(()));
        guard.insert(ip, Arc::clone(&lock));
        lock
    }

    pub fn snapshot(&self) -> PasswordSnapshot {
        let guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        PasswordSnapshot {
            temp: guard.temp_password.clone(),
            has_permanent: guard.permanent_password.is_some(),
        }
    }

    pub fn temp_password_epoch(&self) -> u64 {
        self.temp_password_epoch.load(Ordering::Acquire)
    }

    pub fn refresh_temp_password(&self) -> PasswordSnapshot {
        let fresh = generate_temp_password();
        let mut guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        zeroize_string(&mut guard.temp_password);
        guard.temp_password = fresh;
        self.temp_password_epoch.fetch_add(1, Ordering::AcqRel);
        PasswordSnapshot {
            temp: guard.temp_password.clone(),
            has_permanent: guard.permanent_password.is_some(),
        }
    }

    pub fn refresh_temp_password_if_epoch(&self, expected_epoch: u64) -> Option<PasswordSnapshot> {
        let fresh = generate_temp_password();
        let mut guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        if self.temp_password_epoch.load(Ordering::Acquire) != expected_epoch {
            return None;
        }
        zeroize_string(&mut guard.temp_password);
        guard.temp_password = fresh;
        self.temp_password_epoch.fetch_add(1, Ordering::AcqRel);
        Some(PasswordSnapshot {
            temp: guard.temp_password.clone(),
            has_permanent: guard.permanent_password.is_some(),
        })
    }

    pub fn set_permanent_password(&self, pw: Option<&str>) -> Result<PasswordSnapshot, String> {
        let normalized = match pw {
            None => None,
            Some(raw) => {
                let char_len = raw.chars().count();
                if char_len < 6 {
                    return Err("permanent password must be at least 6 characters".to_string());
                }
                if char_len > 128 {
                    return Err("permanent password must not exceed 128 characters".to_string());
                }
                Some(raw.to_string())
            }
        };

        let mut guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut old) = guard.permanent_password {
            zeroize_string(old);
        }
        guard.permanent_password = normalized;
        Ok(PasswordSnapshot {
            temp: guard.temp_password.clone(),
            has_permanent: guard.permanent_password.is_some(),
        })
    }

    pub fn is_ip_locked(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut guard = self.lockouts.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() > MAX_LOCKOUT_ENTRIES_BEFORE_PRUNE {
            guard.retain(|_, rec| !is_lockout_record_expired(rec, now));
        }
        if let Some(rec) = guard.get(&ip) {
            if is_lockout_record_expired(rec, now) {
                guard.remove(&ip);
                return false;
            }
            if rec.locked_until.is_some_and(|until| now < until) {
                return true;
            }
        }
        false
    }

    pub fn verify_password_blocking(
        &self,
        ip: IpAddr,
        salt: &[u8],
        iterations: u32,
        auth_token: &[u8; 32],
        candidate_proof_b64: &str,
    ) -> PasswordOutcome {
        let ip_lock = self.verify_lock_for_ip(ip);
        let _ip_guard = ip_lock.lock().unwrap_or_else(|e| e.into_inner());

        if self.is_ip_locked(ip) {
            return PasswordOutcome::Locked;
        }

        let (mut temp_pw, mut perm_pw) = {
            let guard = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.temp_password.clone(),
                guard.permanent_password.clone(),
            )
        };

        let matched = match decode_base64(candidate_proof_b64) {
            Ok(candidate_bytes) if candidate_bytes.len() == 32 => {
                let mut temp_key = derive_password_key(&temp_pw, salt, iterations);
                let ok_temp = verify_password_proof(&temp_key, auth_token, &candidate_bytes);
                temp_key.fill(0);

                let ok_perm = if let Some(ref perm) = perm_pw {
                    let mut perm_key = derive_password_key(perm, salt, iterations);
                    let ok = verify_password_proof(&perm_key, auth_token, &candidate_bytes);
                    perm_key.fill(0);
                    ok
                } else {
                    false
                };

                if ok_perm {
                    Some(false)
                } else if ok_temp {
                    Some(true)
                } else {
                    None
                }
            }
            _ => None,
        };

        zeroize_string(&mut temp_pw);
        if let Some(ref mut p) = perm_pw {
            zeroize_string(p);
        }

        let now = Instant::now();
        let mut guard = self.lockouts.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() > MAX_LOCKOUT_ENTRIES_BEFORE_PRUNE {
            guard.retain(|_, rec| !is_lockout_record_expired(rec, now));
        }
        if let Some(existing) = guard.get(&ip) {
            if let Some(until) = existing.locked_until {
                if now < until {
                    return PasswordOutcome::Locked;
                }
            }
        }

        match matched {
            Some(used_temp) => {
                guard.remove(&ip);
                PasswordOutcome::Success { used_temp }
            }
            None => {
                let rec = guard.entry(ip).or_insert(LockoutRecord {
                    failures: 0,
                    window_started: now,
                    locked_until: None,
                });
                if rec.locked_until.is_some_and(|until| now >= until)
                    || now.saturating_duration_since(rec.window_started) >= LOCKOUT_DURATION
                {
                    rec.failures = 0;
                    rec.window_started = now;
                    rec.locked_until = None;
                }
                rec.failures = rec.failures.saturating_add(1);
                if rec.failures >= MAX_FAILED_ATTEMPTS {
                    rec.locked_until = Some(now + LOCKOUT_DURATION);
                    PasswordOutcome::Locked
                } else {
                    PasswordOutcome::BadPassword {
                        remaining: MAX_FAILED_ATTEMPTS - rec.failures,
                    }
                }
            }
        }
    }

    pub fn register_approval(&self, session_id: &str) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        let mut guard = self.approvals.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(session_id.to_string(), tx);
        rx
    }

    pub fn respond_approval(&self, session_id: &str, accept: bool) -> bool {
        let sender = {
            let mut guard = self.approvals.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(session_id)
        };
        match sender {
            Some(tx) => tx.send(accept).is_ok(),
            None => false,
        }
    }

    pub fn cancel_approval(&self, session_id: &str) {
        let mut guard = self.approvals.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn generate_temp_password_uses_unbiased_alphabet_only() {
        for _ in 0..256 {
            let pw = generate_temp_password();
            assert_eq!(pw.len(), TEMP_PASSWORD_LENGTH);
            assert!(pw.bytes().all(|b| TEMP_PASSWORD_ALPHABET.contains(&b)));
        }
    }

    #[test]
    fn concurrent_verify_password_from_same_ip_is_serialized_and_enforces_lockout() {
        let auth = Arc::new(AuthManager::new());
        let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42));
        let salt = [7u8; 16];
        let token = [9u8; 32];
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let mgr = Arc::clone(&auth);
                std::thread::spawn(move || {
                    mgr.verify_password_blocking(ip, &salt, 1_000, &token, "invalid-proof")
                })
            })
            .collect();

        let mut remaining_counts = Vec::new();
        let mut locked_count = 0usize;
        for h in handles {
            match h.join().unwrap() {
                PasswordOutcome::BadPassword { remaining } => remaining_counts.push(remaining),
                PasswordOutcome::Locked => locked_count += 1,
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
        remaining_counts.sort_unstable();
        assert_eq!(remaining_counts, vec![1, 2, 3, 4]);
        assert_eq!(locked_count, 4);
        assert!(auth.is_ip_locked(ip));
    }

    #[test]
    fn lockouts_map_prunes_expired_entries_above_threshold() {
        let auth = AuthManager::new();
        let expired_time = Instant::now() - LOCKOUT_DURATION - Duration::from_secs(5);
        {
            let mut guard = auth.lockouts.lock().unwrap();
            for i in 0..=MAX_LOCKOUT_ENTRIES_BEFORE_PRUNE {
                let ip = IpAddr::V4(Ipv4Addr::new(10, 0, (i >> 8) as u8, (i & 0xff) as u8));
                guard.insert(
                    ip,
                    LockoutRecord {
                        failures: MAX_FAILED_ATTEMPTS,
                        window_started: expired_time,
                        locked_until: Some(expired_time + LOCKOUT_DURATION),
                    },
                );
            }
            assert_eq!(guard.len(), MAX_LOCKOUT_ENTRIES_BEFORE_PRUNE + 1);
        }

        let probe_ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 99));
        assert!(!auth.is_ip_locked(probe_ip));
        assert_eq!(auth.lockouts.lock().unwrap().len(), 0);
    }
}
