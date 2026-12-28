use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::WindowRect;

pub(crate) const COMPOSITOR_HEALER_COOLDOWN: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CalayerWindowObservation {
    pub pid: i32,
    pub host_display_id: Option<u32>,
    pub rect: WindowRect,
}

/// Returns sorted, deduplicated `(pid, wid)` pairs for CALayerHost windows that appeared,
/// crossed displays, or resized/moved beyond threshold since `prev`.
pub(crate) fn detect_calayerhost_windows_needing_heal(
    prev: &BTreeMap<u32, CalayerWindowObservation>,
    curr: &BTreeMap<u32, CalayerWindowObservation>,
) -> Vec<(i32, u32)> {
    let mut targets = Vec::new();
    for (&wid, obs) in curr {
        let needs_heal = match prev.get(&wid) {
            None => true,
            Some(prev_obs) => {
                prev_obs.host_display_id != obs.host_display_id
                    || prev_obs.rect.width.abs_diff(obs.rect.width) > 12
                    || prev_obs.rect.height.abs_diff(obs.rect.height) > 12
                    || prev_obs.rect.x.abs_diff(obs.rect.x) > 24
                    || prev_obs.rect.y.abs_diff(obs.rect.y) > 24
            }
        };
        if needs_heal {
            targets.push((obs.pid, wid));
        }
    }
    targets.sort_unstable();
    targets.dedup();
    targets
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HealerGateSnapshot {
    pub active_visual_sessions: usize,
    pub in_cooldown: bool,
    pub is_active: bool,
    pub gen: u64,
    pub needs_baseline_seed: bool,
    pub idle_waits: u64,
}

pub(super) struct GateInner {
    pub(super) active_visual_sessions: usize,
    pub(super) cooldown_until: Option<Instant>,
    pub(super) gen: u64,
    pub(super) needs_baseline_seed: bool,
    pub(super) stopped: bool,
    #[cfg(test)]
    pub(super) idle_waits: u64,
}

impl GateInner {
    pub(super) fn is_active_at(&self, now: Instant) -> bool {
        self.active_visual_sessions > 0
            || self.cooldown_until.is_some_and(|until| now < until)
    }

    pub(super) fn remaining_cooldown(&self, now: Instant) -> Option<Duration> {
        if self.active_visual_sessions > 0 {
            return None;
        }
        self.cooldown_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|d| !d.is_zero())
    }
}

pub(crate) struct CompositorHealerGate {
    pub(super) inner: Mutex<GateInner>,
    pub(super) cv: Condvar,
    cooldown: Duration,
}

impl CompositorHealerGate {
    pub(crate) fn new(cooldown: Duration) -> Self {
        Self {
            inner: Mutex::new(GateInner {
                active_visual_sessions: 0,
                cooldown_until: None,
                gen: 0,
                needs_baseline_seed: true,
                stopped: false,
                #[cfg(test)]
                idle_waits: 0,
            }),
            cv: Condvar::new(),
            cooldown,
        }
    }

    pub(crate) fn acquire_visual_session(self: &Arc<Self>) -> VisualSessionGuardInner {
        self.acquire_visual_session_at(Instant::now())
    }

    pub(crate) fn acquire_visual_session_at(
        self: &Arc<Self>,
        now: Instant,
    ) -> VisualSessionGuardInner {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let was_active = inner.is_active_at(now);
        inner.active_visual_sessions = inner.active_visual_sessions.saturating_add(1);
        if !was_active {
            inner.cooldown_until = None;
            inner.needs_baseline_seed = true;
        }
        self.cv.notify_all();
        VisualSessionGuardInner {
            gate: Some(Arc::clone(self)),
        }
    }

    pub(crate) fn release_visual_session_at(&self, now: Instant) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.active_visual_sessions == 0 {
            return;
        }
        inner.active_visual_sessions -= 1;
        if inner.active_visual_sessions == 0 {
            let deadline = now + self.cooldown;
            inner.cooldown_until = Some(match inner.cooldown_until {
                Some(existing) if existing > deadline => existing,
                _ => deadline,
            });
            self.cv.notify_all();
        }
    }

    /// Schedules a `FullHeal` only when at least one visual session is active or
    /// the bounded cooldown window has not yet expired. No-op while idle.
    pub(crate) fn schedule_heal_if_active(&self) -> bool {
        self.schedule_heal_if_active_at(Instant::now())
    }

    pub(crate) fn schedule_heal_if_active_at(&self, now: Instant) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !inner.is_active_at(now) {
            inner.cooldown_until = None;
            return false;
        }
        inner.gen = inner.gen.wrapping_add(1);
        self.cv.notify_all();
        true
    }

    /// Opens or extends the bounded cooldown window and schedules a `FullHeal`.
    /// Used after `restore_and_evacuate_windows()` or a real crash-baseline recovery.
    pub(crate) fn enter_cooldown_and_schedule_heal(&self) {
        self.enter_cooldown_and_schedule_heal_at(Instant::now());
    }

    pub(crate) fn enter_cooldown_and_schedule_heal_at(&self, now: Instant) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = now + self.cooldown;
        inner.cooldown_until = Some(match inner.cooldown_until {
            Some(existing) if existing > deadline => existing,
            _ => deadline,
        });
        inner.gen = inner.gen.wrapping_add(1);
        self.cv.notify_all();
    }

    pub(crate) fn is_active_at(&self, now: Instant) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.is_active_at(now)
    }

    #[cfg(test)]
    pub(crate) fn stop(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.stopped = true;
        self.cv.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn snapshot_at(&self, now: Instant) -> HealerGateSnapshot {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let in_cooldown =
            inner.active_visual_sessions == 0 && inner.cooldown_until.is_some_and(|u| now < u);
        HealerGateSnapshot {
            active_visual_sessions: inner.active_visual_sessions,
            in_cooldown,
            is_active: inner.is_active_at(now),
            gen: inner.gen,
            needs_baseline_seed: inner.needs_baseline_seed,
            idle_waits: inner.idle_waits,
        }
    }

    pub(super) fn wait_until_deadline_or_change(
        &self,
        expected_gen: u64,
        wait_dur: Duration,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + wait_dur;
        loop {
            let now = Instant::now();
            if inner.stopped || inner.gen != expected_gen || !inner.is_active_at(now) {
                return false;
            }
            if now >= deadline {
                return true;
            }
            let step = match inner.remaining_cooldown(now) {
                Some(rem) => deadline.saturating_duration_since(now).min(rem),
                None => deadline.saturating_duration_since(now),
            };
            let (next_inner, _) = self
                .cv
                .wait_timeout(inner, step)
                .unwrap_or_else(|e| e.into_inner());
            inner = next_inner;
        }
    }
}

pub(crate) struct VisualSessionGuardInner {
    gate: Option<Arc<CompositorHealerGate>>,
}

impl VisualSessionGuardInner {
    pub(crate) fn noop() -> Self {
        Self { gate: None }
    }

    #[cfg(test)]
    pub(crate) fn release_at(mut self, now: Instant) {
        if let Some(gate) = self.gate.take() {
            gate.release_visual_session_at(now);
        }
    }
}

impl Drop for VisualSessionGuardInner {
    fn drop(&mut self) {
        if let Some(gate) = self.gate.take() {
            gate.release_visual_session_at(Instant::now());
        }
    }
}
