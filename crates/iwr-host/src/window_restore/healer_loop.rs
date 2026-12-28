use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::healer_gate::{
    detect_calayerhost_windows_needing_heal, CalayerWindowObservation, CompositorHealerGate,
};
use super::WindowRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HealerTiming {
    pub poll_interval: Duration,
    pub full_heal_debounce: Duration,
    pub full_heal_second_pass: Duration,
    pub targeted_settle: Duration,
    pub targeted_second_pass: Duration,
}

impl HealerTiming {
    pub(crate) const PRODUCTION: Self = Self {
        poll_interval: Duration::from_millis(750),
        full_heal_debounce: Duration::from_millis(300),
        full_heal_second_pass: Duration::from_millis(900),
        targeted_settle: Duration::from_millis(220),
        targeted_second_pass: Duration::from_millis(700),
    };
}

pub(crate) trait HealerOps {
    fn active_displays_with_bounds(&mut self) -> Vec<(u32, WindowRect)>;
    fn snapshot_calayerhost_windows(
        &mut self,
        displays: &[(u32, WindowRect)],
    ) -> BTreeMap<u32, CalayerWindowObservation>;
    fn is_left_mouse_button_down(&mut self) -> bool;
    fn heal_calayerhost_windows(&mut self);
    fn heal_specific_calayerhost_windows(&mut self, targets: &[(i32, u32)]);
}

enum HealerWakeAction {
    Exit,
    SeedBaseline,
    FullHeal(u64),
    TargetedHeal(Vec<(i32, u32)>),
}

pub(crate) fn run_healer_loop_with_ops(
    gate: Arc<CompositorHealerGate>,
    timing: HealerTiming,
    mut ops: impl HealerOps,
) {
    let mut last_seen_gen: u64 = 0;
    let mut last_active_displays: Option<Vec<(u32, WindowRect)>> = None;
    let mut last_calayer_windows: Option<BTreeMap<u32, CalayerWindowObservation>> = None;

    loop {
        let action = next_wake_action(
            &gate,
            timing,
            &mut ops,
            &mut last_seen_gen,
            &mut last_active_displays,
            &mut last_calayer_windows,
        );

        match action {
            HealerWakeAction::Exit => break,
            HealerWakeAction::SeedBaseline => {
                if !gate.is_active_at(Instant::now()) {
                    continue;
                }
                let displays = ops.active_displays_with_bounds();
                let wins = ops.snapshot_calayerhost_windows(&displays);
                last_active_displays = Some(displays);
                last_calayer_windows = Some(wins);
            }
            HealerWakeAction::FullHeal(settled_gen) => {
                if !gate.is_active_at(Instant::now()) {
                    continue;
                }
                ops.heal_calayerhost_windows();
                refresh_baseline(&mut ops, &mut last_active_displays, &mut last_calayer_windows);

                if gate.wait_until_deadline_or_change(settled_gen, timing.full_heal_second_pass) {
                    ops.heal_calayerhost_windows();
                    refresh_baseline(
                        &mut ops,
                        &mut last_active_displays,
                        &mut last_calayer_windows,
                    );
                }
            }
            HealerWakeAction::TargetedHeal(_initial_targets) => {
                if !gate.wait_until_deadline_or_change(last_seen_gen, timing.targeted_settle)
                    || ops.is_left_mouse_button_down()
                {
                    continue;
                }
                let settled_displays = ops.active_displays_with_bounds();
                let settled_wins = ops.snapshot_calayerhost_windows(&settled_displays);
                let settled_targets = last_calayer_windows
                    .as_ref()
                    .map(|prev| detect_calayerhost_windows_needing_heal(prev, &settled_wins))
                    .unwrap_or_default();
                if settled_targets.is_empty() {
                    last_active_displays = Some(settled_displays);
                    last_calayer_windows = Some(settled_wins);
                    continue;
                }
                ops.heal_specific_calayerhost_windows(&settled_targets);
                refresh_baseline(&mut ops, &mut last_active_displays, &mut last_calayer_windows);

                if gate.wait_until_deadline_or_change(last_seen_gen, timing.targeted_second_pass)
                    && !ops.is_left_mouse_button_down()
                {
                    ops.heal_specific_calayerhost_windows(&settled_targets);
                    refresh_baseline(
                        &mut ops,
                        &mut last_active_displays,
                        &mut last_calayer_windows,
                    );
                }
            }
        }
    }
}

fn refresh_baseline(
    ops: &mut impl HealerOps,
    last_active_displays: &mut Option<Vec<(u32, WindowRect)>>,
    last_calayer_windows: &mut Option<BTreeMap<u32, CalayerWindowObservation>>,
) {
    let displays = ops.active_displays_with_bounds();
    let wins = ops.snapshot_calayerhost_windows(&displays);
    *last_active_displays = Some(displays);
    *last_calayer_windows = Some(wins);
}

fn next_wake_action(
    gate: &CompositorHealerGate,
    timing: HealerTiming,
    ops: &mut impl HealerOps,
    last_seen_gen: &mut u64,
    last_active_displays: &mut Option<Vec<(u32, WindowRect)>>,
    last_calayer_windows: &mut Option<BTreeMap<u32, CalayerWindowObservation>>,
) -> HealerWakeAction {
    let mut inner = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if inner.stopped {
            return HealerWakeAction::Exit;
        }
        let now = Instant::now();
        if !inner.is_active_at(now) {
            inner.cooldown_until = None;
            inner.needs_baseline_seed = true;
            #[cfg(test)]
            {
                inner.idle_waits = inner.idle_waits.saturating_add(1);
            }
            *last_active_displays = None;
            *last_calayer_windows = None;
            inner = gate.cv.wait(inner).unwrap_or_else(|e| e.into_inner());
            continue;
        }

        if inner.gen != *last_seen_gen {
            let mut observed_gen = inner.gen;
            let mut deadline = Instant::now() + timing.full_heal_debounce;
            loop {
                if inner.stopped {
                    return HealerWakeAction::Exit;
                }
                let now = Instant::now();
                if !inner.is_active_at(now) || now >= deadline {
                    break;
                }
                let step = match inner.remaining_cooldown(now) {
                    Some(rem) => deadline.saturating_duration_since(now).min(rem),
                    None => deadline.saturating_duration_since(now),
                };
                let (next_inner, _) = gate
                    .cv
                    .wait_timeout(inner, step)
                    .unwrap_or_else(|e| e.into_inner());
                inner = next_inner;
                if inner.gen != observed_gen {
                    observed_gen = inner.gen;
                    deadline = Instant::now() + timing.full_heal_debounce;
                }
            }
            *last_seen_gen = observed_gen;
            if !inner.is_active_at(Instant::now()) {
                continue;
            }
            inner.needs_baseline_seed = false;
            return HealerWakeAction::FullHeal(observed_gen);
        }

        if inner.needs_baseline_seed || last_calayer_windows.is_none() {
            inner.needs_baseline_seed = false;
            return HealerWakeAction::SeedBaseline;
        }

        let wait_dur = match inner.remaining_cooldown(now) {
            Some(rem) => timing.poll_interval.min(rem),
            None => timing.poll_interval,
        };
        let (next_inner, timeout_res) = gate
            .cv
            .wait_timeout(inner, wait_dur)
            .unwrap_or_else(|e| e.into_inner());
        inner = next_inner;

        if inner.stopped {
            return HealerWakeAction::Exit;
        }
        if inner.gen != *last_seen_gen
            || inner.needs_baseline_seed
            || !inner.is_active_at(Instant::now())
        {
            continue;
        }
        if timeout_res.timed_out() {
            drop(inner);
            let current_displays = ops.active_displays_with_bounds();
            let displays_changed = last_active_displays
                .as_ref()
                .is_some_and(|prev| prev != &current_displays);
            if displays_changed {
                let has_displays = !current_displays.is_empty();
                *last_active_displays = Some(current_displays);
                inner = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
                if has_displays && inner.is_active_at(Instant::now()) {
                    inner.gen = inner.gen.wrapping_add(1);
                }
                continue;
            }
            if last_active_displays.is_none() {
                *last_active_displays = Some(current_displays.clone());
            }
            if !ops.is_left_mouse_button_down() {
                let curr_wins = ops.snapshot_calayerhost_windows(&current_displays);
                let targets = last_calayer_windows
                    .as_ref()
                    .map(|prev| detect_calayerhost_windows_needing_heal(prev, &curr_wins))
                    .unwrap_or_default();
                if targets.is_empty() {
                    *last_calayer_windows = Some(curr_wins);
                } else {
                    return HealerWakeAction::TargetedHeal(targets);
                }
            }
            inner = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
        }
    }
}
