use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use iwr_protocol::{InputEvent, PenPhase, SpecialAction};

use crate::keymap::{is_supported_code, truncate_text_chars, MAX_TYPE_TEXT_CHARS};
use crate::{DisplayBounds, InputBackend, PenSample};

const MAX_WHEEL_DELTA: f64 = 12_000.0;

fn map_normalized_to_display(nx: f64, ny: f64, display: DisplayBounds) -> (i32, i32) {
    let w = display.width.max(1);
    let h = display.height.max(1);
    let px = display.x + (nx * f64::from(w - 1)).round() as i32;
    let py = display.y + (ny * f64::from(h - 1)).round() as i32;
    (px, py)
}

fn build_pen_release_sample(nx: f64, ny: f64, barrel: bool, display: DisplayBounds) -> PenSample {
    let (px, py) = map_normalized_to_display(nx, ny, display);
    PenSample {
        phase: PenPhase::Up,
        x: px,
        y: py,
        pressure: 0.0,
        tilt_x: 0,
        tilt_y: 0,
        twist: 0,
        eraser: false,
        barrel,
    }
}

#[derive(Default)]
struct SessionHeldState {
    keys: Vec<String>,
    buttons: Vec<u8>,
    active_pen: Option<(f64, f64, bool)>,
    pen_bounds: Option<(DisplayBounds, DisplayBounds)>,
}

pub struct TrackedInputDispatcher {
    backend: Arc<dyn InputBackend>,
    sessions: Mutex<BTreeMap<String, SessionHeldState>>,
    shutting_down: AtomicBool,
}

impl TrackedInputDispatcher {
    pub fn new(backend: Arc<dyn InputBackend>) -> Self {
        Self {
            backend,
            sessions: Mutex::new(BTreeMap::new()),
            shutting_down: AtomicBool::new(false),
        }
    }

    pub fn backend(&self) -> &Arc<dyn InputBackend> {
        &self.backend
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub fn shutdown(&self) {
        self.release_all();
    }

    pub fn inject(
        &self,
        session_id: &str,
        display: DisplayBounds,
        virtual_desktop: DisplayBounds,
        evt: &InputEvent,
    ) {
        self.inject_with_clamp(session_id, display, virtual_desktop, None, evt);
    }

    pub fn inject_with_clamp(
        &self,
        session_id: &str,
        display: DisplayBounds,
        virtual_desktop: DisplayBounds,
        clamp_bounds: Option<DisplayBounds>,
        evt: &InputEvent,
    ) {
        match evt {
            InputEvent::MouseMove { x, y } => {
                if self.is_shutting_down() || !x.is_finite() || !y.is_finite() {
                    return;
                }
                let (px, py) =
                    map_normalized_to_display(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), display);
                let vb = if virtual_desktop.width > 0 && virtual_desktop.height > 0 {
                    virtual_desktop
                } else {
                    display
                };
                self.backend.move_abs(px, py, vb);
            }
            InputEvent::MouseRel { dx, dy } => {
                if self.is_shutting_down() || !dx.is_finite() || !dy.is_finite() {
                    return;
                }
                let vb = if virtual_desktop.width > 0 && virtual_desktop.height > 0 {
                    virtual_desktop
                } else {
                    display
                };
                self.backend.move_rel_clamped(
                    dx.round() as i32,
                    dy.round() as i32,
                    clamp_bounds,
                    vb,
                );
            }
            InputEvent::MouseDown { b } => {
                if *b > 4 || self.is_shutting_down() {
                    return;
                }
                {
                    let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if self.is_shutting_down() {
                        return;
                    }
                    let entry = guard.entry(session_id.to_string()).or_default();
                    if !entry.buttons.contains(b) {
                        entry.buttons.push(*b);
                    }
                }
                if !self.is_shutting_down() {
                    self.backend.mouse_button(*b, true);
                }
            }
            InputEvent::MouseUp { b } => {
                if *b > 4 {
                    return;
                }
                {
                    let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get_mut(session_id) {
                        entry.buttons.retain(|held| held != b);
                    }
                }
                self.backend.mouse_button(*b, false);
            }
            InputEvent::Wheel { dx, dy } => {
                if self.is_shutting_down() || !dx.is_finite() || !dy.is_finite() {
                    return;
                }
                let wx = dx.clamp(-MAX_WHEEL_DELTA, MAX_WHEEL_DELTA).round() as i32;
                let wy = dy.clamp(-MAX_WHEEL_DELTA, MAX_WHEEL_DELTA).round() as i32;
                if wx != 0 || wy != 0 {
                    self.backend.wheel(wx, wy);
                }
            }
            InputEvent::KeyDown { code } => {
                if !is_supported_code(code) || self.is_shutting_down() {
                    return;
                }
                {
                    let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if self.is_shutting_down() {
                        return;
                    }
                    let entry = guard.entry(session_id.to_string()).or_default();
                    if !entry.keys.iter().any(|k| k == code) {
                        entry.keys.push(code.clone());
                    }
                }
                if !self.is_shutting_down() {
                    self.backend.key(code, true);
                }
            }
            InputEvent::KeyUp { code } => {
                if !is_supported_code(code) {
                    return;
                }
                {
                    let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get_mut(session_id) {
                        entry.keys.retain(|k| k != code);
                    }
                }
                self.backend.key(code, false);
            }
            InputEvent::TypeText { text } => {
                if !self.is_shutting_down() && !text.is_empty() {
                    let capped = truncate_text_chars(text, MAX_TYPE_TEXT_CHARS);
                    self.backend.type_text(capped);
                }
            }
            InputEvent::Pen {
                phase,
                x,
                y,
                pressure,
                tilt_x,
                tilt_y,
                twist,
                eraser,
                barrel,
            } => {
                if !x.is_finite() || !y.is_finite() || !pressure.is_finite() {
                    return;
                }
                let nx = x.clamp(0.0, 1.0);
                let ny = y.clamp(0.0, 1.0);
                let (px, py) = map_normalized_to_display(nx, ny, display);
                let vb = if virtual_desktop.width > 0 && virtual_desktop.height > 0 {
                    virtual_desktop
                } else {
                    display
                };
                let sample = PenSample {
                    phase: *phase,
                    x: px,
                    y: py,
                    pressure: pressure.clamp(0.0, 1.0),
                    tilt_x: (*tilt_x).clamp(-90, 90),
                    tilt_y: (*tilt_y).clamp(-90, 90),
                    twist: (*twist).clamp(0, 359),
                    eraser: *eraser,
                    barrel: *barrel,
                };
                match phase {
                    PenPhase::Hover => {
                        if !self.is_shutting_down() {
                            self.backend.pen_event(sample, display, vb);
                        }
                    }
                    PenPhase::Down => {
                        if self.is_shutting_down() {
                            return;
                        }
                        {
                            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                            if self.is_shutting_down() {
                                return;
                            }
                            let entry = guard.entry(session_id.to_string()).or_default();
                            entry.active_pen = Some((nx, ny, *barrel));
                            entry.pen_bounds = Some((display, vb));
                        }
                        if !self.is_shutting_down() {
                            self.backend.pen_event(sample, display, vb);
                        }
                    }
                    PenPhase::Move => {
                        if self.is_shutting_down() {
                            return;
                        }
                        {
                            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                            if self.is_shutting_down() {
                                return;
                            }
                            let entry = guard.entry(session_id.to_string()).or_default();
                            let latched_barrel = entry.active_pen.map_or(*barrel, |(_, _, b)| b);
                            entry.active_pen = Some((nx, ny, latched_barrel));
                            entry.pen_bounds = Some((display, vb));
                        }
                        if !self.is_shutting_down() {
                            self.backend.pen_event(sample, display, vb);
                        }
                    }
                    PenPhase::Up | PenPhase::Cancel => {
                        {
                            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(entry) = guard.get_mut(session_id) {
                                entry.active_pen = None;
                                entry.pen_bounds = None;
                            }
                        }
                        self.backend.pen_event(sample, display, vb);
                    }
                }
            }
            InputEvent::Reset => {
                self.release_session(session_id);
            }
        }
    }

    pub fn special(&self, action: SpecialAction) {
        if self.is_shutting_down() {
            return;
        }
        self.backend.special(action);
    }

    pub fn release_session(&self, session_id: &str) {
        let (keys_to_release, buttons_to_release, pen_to_release, all_idle) = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let removed = guard.remove(session_id);
            let all_idle = guard
                .values()
                .all(|s| s.keys.is_empty() && s.buttons.is_empty() && s.active_pen.is_none());
            let Some(removed) = removed else {
                drop(guard);
                if all_idle {
                    self.backend.reset_state();
                } else {
                    self.backend.reset_caps_lock();
                }
                return;
            };

            let mut keys = Vec::new();
            for key in removed.keys.into_iter().rev() {
                let still_held = guard.values().any(|s| s.keys.iter().any(|k| k == &key));
                if !still_held {
                    keys.push(key);
                }
            }

            let mut buttons = Vec::new();
            for btn in removed.buttons.into_iter().rev() {
                let still_held = guard.values().any(|s| s.buttons.contains(&btn));
                if !still_held {
                    buttons.push(btn);
                }
            }

            let pen = removed.active_pen.and_then(|(nx, ny, barrel)| {
                let still_held = guard.values().any(|s| s.active_pen.is_some());
                if still_held {
                    None
                } else {
                    let (disp, vb) = removed.pen_bounds.unwrap_or_default();
                    Some((build_pen_release_sample(nx, ny, barrel, disp), disp, vb))
                }
            });
            (keys, buttons, pen, all_idle)
        };

        if let Some((sample, disp, vb)) = pen_to_release {
            self.backend.pen_event(sample, disp, vb);
        }
        for key in keys_to_release {
            self.backend.key(&key, false);
        }
        for btn in buttons_to_release {
            self.backend.mouse_button(btn, false);
        }
        if all_idle {
            self.backend.reset_state();
        } else {
            self.backend.reset_caps_lock();
        }
    }

    pub fn release_all(&self) {
        self.shutting_down.store(true, Ordering::Release);
        let (keys_to_release, buttons_to_release, pen_to_release) = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let mut keys: Vec<String> = Vec::new();
            let mut buttons: Vec<u8> = Vec::new();
            let mut pen: Option<(PenSample, DisplayBounds, DisplayBounds)> = None;
            for (_, state) in core::mem::take(&mut *guard) {
                for key in state.keys.into_iter().rev() {
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                for btn in state.buttons.into_iter().rev() {
                    if !buttons.contains(&btn) {
                        buttons.push(btn);
                    }
                }
                if let Some((nx, ny, barrel)) = state.active_pen {
                    let (disp, vb) = state.pen_bounds.unwrap_or_default();
                    pen = Some((build_pen_release_sample(nx, ny, barrel, disp), disp, vb));
                }
            }
            (keys, buttons, pen)
        };

        if let Some((sample, disp, vb)) = pen_to_release {
            self.backend.pen_event(sample, disp, vb);
        }
        for key in keys_to_release {
            self.backend.key(&key, false);
        }
        for btn in buttons_to_release {
            self.backend.mouse_button(btn, false);
        }
        self.backend.reset_state();
    }
}

impl Drop for TrackedInputDispatcher {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeInputBackend;

    #[test]
    fn display_bounds_union_handles_negative_origins_and_empty_slice() {
        assert_eq!(DisplayBounds::union_of(&[]), DisplayBounds::default());

        let left = DisplayBounds::new(-1920, -200, 1920, 1080);
        let primary = DisplayBounds::new(0, 0, 2560, 1440);
        let right = DisplayBounds::new(2560, 100, 1080, 1920);
        let merged = DisplayBounds::union_of(&[left, primary, right]);
        assert_eq!(merged, DisplayBounds::new(-1920, -200, 5560, 2220));
    }

    #[test]
    fn tracked_dispatcher_rejects_nan_and_infinity_inputs() {
        let fake = Arc::new(FakeInputBackend::with_log_path(None));
        let dispatcher = TrackedInputDispatcher::new(fake.clone());
        let disp = DisplayBounds::new(0, 0, 1920, 1080);

        let non_finite = [
            InputEvent::MouseMove {
                x: f64::NAN,
                y: 0.5,
            },
            InputEvent::MouseMove {
                x: 0.5,
                y: f64::INFINITY,
            },
            InputEvent::MouseMove {
                x: f64::NEG_INFINITY,
                y: 0.5,
            },
            InputEvent::MouseRel {
                dx: f64::NAN,
                dy: 1.0,
            },
            InputEvent::MouseRel {
                dx: 1.0,
                dy: f64::INFINITY,
            },
            InputEvent::Wheel {
                dx: f64::NAN,
                dy: 120.0,
            },
            InputEvent::Wheel {
                dx: 0.0,
                dy: f64::NEG_INFINITY,
            },
            InputEvent::MouseDown { b: 5 },
            InputEvent::MouseUp { b: 9 },
            InputEvent::KeyDown {
                code: "InvalidCode".to_string(),
            },
            InputEvent::KeyUp {
                code: "InvalidCode".to_string(),
            },
        ];

        for evt in &non_finite {
            dispatcher.inject("sess-1", disp, disp, evt);
        }
        assert!(
            fake.ops().is_empty(),
            "non-finite coordinates, out-of-range buttons, and unknown keys must be ignored"
        );
    }

    struct SpyResetBackend {
        inner: FakeInputBackend,
        caps_lock_resets: std::sync::atomic::AtomicUsize,
        state_resets: std::sync::atomic::AtomicUsize,
        caps_toggled: AtomicBool,
    }

    impl SpyResetBackend {
        fn new() -> Self {
            Self {
                inner: FakeInputBackend::with_log_path(None),
                caps_lock_resets: std::sync::atomic::AtomicUsize::new(0),
                state_resets: std::sync::atomic::AtomicUsize::new(0),
                caps_toggled: AtomicBool::new(false),
            }
        }
    }

    impl InputBackend for SpyResetBackend {
        fn move_abs(&self, x: i32, y: i32, virtual_bounds: DisplayBounds) {
            self.inner.move_abs(x, y, virtual_bounds);
        }
        fn move_rel(&self, dx: i32, dy: i32) {
            self.inner.move_rel(dx, dy);
        }
        fn mouse_button(&self, button: u8, down: bool) {
            self.inner.mouse_button(button, down);
        }
        fn wheel(&self, dx: i32, dy: i32) {
            self.inner.wheel(dx, dy);
        }
        fn key(&self, code: &str, down: bool) {
            if code == "CapsLock" && down {
                let _ = self.caps_toggled.fetch_nand(true, Ordering::AcqRel);
            }
            self.inner.key(code, down);
        }
        fn type_text(&self, text: &str) {
            self.inner.type_text(text);
        }
        fn pen_event(
            &self,
            sample: PenSample,
            display: DisplayBounds,
            virtual_bounds: DisplayBounds,
        ) {
            self.inner.pen_event(sample, display, virtual_bounds);
        }
        fn reset_caps_lock(&self) {
            self.caps_lock_resets.fetch_add(1, Ordering::AcqRel);
            if self.caps_toggled.swap(false, Ordering::AcqRel) {
                self.inner.key("CapsLock", true);
                self.inner.key("CapsLock", false);
            }
        }
        fn reset_state(&self) {
            self.state_resets.fetch_add(1, Ordering::AcqRel);
            if self.caps_toggled.swap(false, Ordering::AcqRel) {
                self.inner.key("CapsLock", true);
                self.inner.key("CapsLock", false);
            }
        }
    }

    #[test]
    fn shutdown_gate_blocks_new_presses_and_session_release_restores_caps_lock() {
        use crate::RecordedInputOp;

        let spy = Arc::new(SpyResetBackend::new());
        let dispatcher = TrackedInputDispatcher::new(spy.clone());
        let disp = DisplayBounds::new(0, 0, 1920, 1080);

        dispatcher.inject(
            "sess-1",
            disp,
            disp,
            &InputEvent::KeyDown {
                code: "CapsLock".to_string(),
            },
        );
        dispatcher.inject(
            "sess-1",
            disp,
            disp,
            &InputEvent::KeyUp {
                code: "CapsLock".to_string(),
            },
        );
        dispatcher.inject(
            "sess-1",
            disp,
            disp,
            &InputEvent::KeyDown {
                code: "ShiftLeft".to_string(),
            },
        );
        dispatcher.inject("sess-1", disp, disp, &InputEvent::MouseDown { b: 0 });
        assert!(spy.caps_toggled.load(Ordering::Acquire));

        // Releasing the only session restores held keys, buttons, and dispatches reset_state (clearing CapsLock).
        dispatcher.release_session("sess-1");
        assert_eq!(
            spy.state_resets.load(Ordering::Acquire),
            1,
            "releasing last session must dispatch reset_state"
        );
        assert!(
            !spy.caps_toggled.load(Ordering::Acquire),
            "CapsLock toggle flag must be cleared on release"
        );

        let ops_after_release = spy.inner.ops();
        assert!(ops_after_release.contains(&RecordedInputOp::Key {
            code: "ShiftLeft".to_string(),
            down: false,
        }));
        assert!(ops_after_release.contains(&RecordedInputOp::MouseButton {
            button: 0,
            down: false,
        }));
        // Expect at least 2 CapsLock KeyDown+KeyUp pairs: original toggle + corrective restoration tap.
        let caps_downs = ops_after_release
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    RecordedInputOp::Key { code, down: true } if code == "CapsLock"
                )
            })
            .count();
        assert_eq!(caps_downs, 2, "must emit corrective CapsLock tap on reset");

        // Now test shutdown gate: hold a key in sess-2, call shutdown(), then try new KeyDown/MouseDown.
        dispatcher.inject(
            "sess-2",
            disp,
            disp,
            &InputEvent::KeyDown {
                code: "ControlLeft".to_string(),
            },
        );
        spy.inner.clear();
        dispatcher.shutdown();
        assert!(dispatcher.is_shutting_down());
        assert_eq!(spy.state_resets.load(Ordering::Acquire), 2);
        assert!(spy.inner.ops().contains(&RecordedInputOp::Key {
            code: "ControlLeft".to_string(),
            down: false,
        }));

        spy.inner.clear();
        dispatcher.inject(
            "sess-3",
            disp,
            disp,
            &InputEvent::KeyDown {
                code: "KeyA".to_string(),
            },
        );
        dispatcher.inject("sess-3", disp, disp, &InputEvent::MouseDown { b: 0 });
        dispatcher.inject(
            "sess-3",
            disp,
            disp,
            &InputEvent::TypeText {
                text: "blocked".to_string(),
            },
        );
        assert!(
            spy.inner.ops().is_empty(),
            "shutting_down gate must reject all new KeyDown/MouseDown/TypeText after shutdown"
        );
    }
}
