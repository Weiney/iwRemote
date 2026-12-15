use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use subtle::ConstantTimeEq;

pub const MAX_UNLOCK_ATTEMPTS: u8 = 3;
pub const UNLOCK_COOLDOWN: Duration = Duration::from_secs(30);

pub(super) struct PasswordZeroizeGuard(pub(super) String);

impl Drop for PasswordZeroizeGuard {
    fn drop(&mut self) {
        // SAFETY: Overwriting UTF-8 bytes with ASCII NUL (0x00) preserves valid UTF-8 before clearing.
        unsafe {
            self.0.as_bytes_mut().fill(0);
        }
        self.0.clear();
    }
}

#[derive(Default)]
pub(super) struct SimulatedLockState {
    pub(super) locked: bool,
    pub(super) password: Option<String>,
}

impl SimulatedLockState {
    pub(super) fn try_unlock(&mut self, candidate: &str) -> bool {
        let matched = self.password.as_deref().is_some_and(|expected| {
            expected.len() == candidate.len()
                && bool::from(expected.as_bytes().ct_eq(candidate.as_bytes()))
        });
        if matched {
            self.locked = false;
        }
        matched
    }
}

#[derive(Clone, Copy)]
struct AttemptBucket {
    failures: u8,
    cooldown_until: Option<Instant>,
    last_failure_at: Instant,
}

#[derive(Default)]
pub(super) struct UnlockRateLimiter {
    attempts: Mutex<HashMap<String, AttemptBucket>>,
}

impl UnlockRateLimiter {
    pub(super) fn clear_scope(&self, scope_key: &str) {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(scope_key);
    }

    pub(super) fn remaining_attempts(&self, scope_key: &str) -> u8 {
        self.remaining_attempts_at(scope_key, Instant::now())
    }

    pub(super) fn remaining_attempts_at(&self, scope_key: &str, now: Instant) -> u8 {
        let mut guard = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(bucket) = guard.get_mut(scope_key) else {
            return MAX_UNLOCK_ATTEMPTS;
        };
        if let Some(until) = bucket.cooldown_until {
            if now < until {
                return 0;
            }
            guard.remove(scope_key);
            return MAX_UNLOCK_ATTEMPTS;
        }
        MAX_UNLOCK_ATTEMPTS.saturating_sub(bucket.failures)
    }

    pub(super) fn record_failure(&self, scope_key: &str) -> u8 {
        self.record_failure_at(scope_key, Instant::now())
    }

    pub(super) fn record_failure_at(&self, scope_key: &str, now: Instant) -> u8 {
        let prune_age = UNLOCK_COOLDOWN * 2;
        let mut map = self.attempts.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, bucket| {
            if let Some(until) = bucket.cooldown_until {
                now.saturating_duration_since(until) < prune_age
            } else {
                now.saturating_duration_since(bucket.last_failure_at) < prune_age
            }
        });
        let entry = map.entry(scope_key.to_string()).or_insert(AttemptBucket {
            failures: 0,
            cooldown_until: None,
            last_failure_at: now,
        });
        if entry.cooldown_until.is_some_and(|until| now >= until) {
            entry.failures = 0;
            entry.cooldown_until = None;
        }
        entry.last_failure_at = now;
        entry.failures = entry.failures.saturating_add(1).min(MAX_UNLOCK_ATTEMPTS);
        let rem = MAX_UNLOCK_ATTEMPTS.saturating_sub(entry.failures);
        if rem == 0 {
            entry.cooldown_until = Some(now + UNLOCK_COOLDOWN);
        }
        rem
    }

    #[cfg(test)]
    pub(super) fn bucket_count(&self) -> usize {
        self.attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}
