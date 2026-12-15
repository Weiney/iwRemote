use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{addr_of, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyObject;
use objc2_foundation::MainThreadMarker;

use super::detector::CURTAIN_HUD_DURATION_MS;
use super::guardian::GUARDIAN_DRIFT_STEP_SECS;
use super::macos_tap::MacosTapController;
use super::macos_window::{
    enumerate_physical_screens, install_local_esc_monitor, remove_local_esc_monitor,
    IwrPrivacyCurtainView, IwrPrivacyCurtainWindow, LocalEscMonitors,
};
use super::presence::{raw_os_hid_idle_secs_f64, RemoteInputTracker};
use super::DesiredCurtainTarget;

const K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG: u32 = 1 << 0;

type CGDisplayReconfigurationCallBack =
    unsafe extern "C" fn(display: u32, flags: u32, user_info: *mut c_void);

#[repr(C)]
struct DispatchQueueS {
    _private: [u8; 0],
}

extern "C" {
    static _dispatch_main_q: DispatchQueueS;
    fn dispatch_async_f(
        queue: *const DispatchQueueS,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSApp: *const AnyObject;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGDisplayRegisterReconfigurationCallback(
        callback: CGDisplayReconfigurationCallBack,
        user_info: *mut c_void,
    ) -> i32;
    fn CGDisplayRemoveReconfigurationCallback(
        callback: CGDisplayReconfigurationCallBack,
        user_info: *mut c_void,
    ) -> i32;
}

pub(super) fn has_appkit_gui() -> bool {
    // SAFETY: [Category 8 — FFI] Reading the AppKit `NSApp` global; null until `NSApplication` initializes.
    unsafe { !NSApp.is_null() }
}

type CurtainWindowPair = (
    Retained<IwrPrivacyCurtainWindow>,
    Retained<IwrPrivacyCurtainView>,
);

#[derive(Default)]
struct MainCurtainState {
    active: bool,
    windows: Vec<CurtainWindowPair>,
    local_monitor: Option<LocalEscMonitors>,
    reconfig_registered: bool,
    tap: Option<Arc<MacosTapController>>,
    on_local_exit: Option<Arc<dyn Fn() + Send + Sync>>,
    hud_visible: bool,
    hud_deadline: Option<Instant>,
    hud_timer_scheduled: bool,
    drift_step: u64,
    poll_stop: Option<Arc<AtomicBool>>,
}

static DRIFT_STEP_TARGET: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static MAIN_STATE: RefCell<MainCurtainState> = RefCell::new(MainCurtainState::default());
}

fn notify_local_activity() {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    static LAST_NOTIFY_MS: AtomicU64 = AtomicU64::new(0);
    let now_ms = ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1;
    let prev = LAST_NOTIFY_MS.load(Ordering::Acquire);
    if now_ms.saturating_sub(prev) < 150 {
        return;
    }
    if LAST_NOTIFY_MS
        .compare_exchange(prev, now_ms, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        // SAFETY: [Category 8 — FFI] Dispatching parameterless HUD show notification onto `_dispatch_main_q`.
        unsafe {
            dispatch_async_f(
                addr_of!(_dispatch_main_q),
                null_mut(),
                show_hud_main_trampoline,
            );
        }
    }
}

extern "C" fn show_hud_main_trampoline(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if MainThreadMarker::new().is_some() {
            show_hud_on_main();
        }
    });
}

extern "C" fn hide_hud_check_trampoline(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if MainThreadMarker::new().is_some() {
            hide_hud_check_on_main();
        }
    });
}

extern "C" fn drift_step_main_trampoline(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if MainThreadMarker::new().is_some() {
            apply_drift_step_on_main();
        }
    });
}

extern "C" fn watchdog_teardown_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: [Category 3/12 — Ownership] `ctx` was allocated via `Box::into_raw(Box::new(Arc::clone(...)))`
    // in `iwr-curtain-hud-poll` and is reclaimed exactly once here on the main queue.
    let target = unsafe { Box::from_raw(ctx.cast::<Arc<DesiredCurtainTarget>>()) };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if MainThreadMarker::new().is_some() && !target.is_desired() {
            teardown_on_main();
        }
    }));
}

fn apply_drift_step_on_main() {
    let step = DRIFT_STEP_TARGET.load(Ordering::Acquire);
    MAIN_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if !st.active || st.drift_step == step {
            return;
        }
        st.drift_step = step;
        for (_, view) in &st.windows {
            view.set_drift_step(step);
        }
    });
}

fn spawn_hud_hide_timer(delay: Duration) {
    let _ = std::thread::Builder::new()
        .name("iwr-curtain-hud-timer".to_string())
        .spawn(move || {
            std::thread::sleep(delay);
            // SAFETY: [Category 8 — FFI] Scheduling main-queue HUD hide check with null context.
            unsafe {
                dispatch_async_f(
                    addr_of!(_dispatch_main_q),
                    null_mut(),
                    hide_hud_check_trampoline,
                );
            }
        });
}

fn show_hud_on_main() {
    let schedule_delay = MAIN_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if !st.active {
            return None;
        }
        let duration = Duration::from_millis(CURTAIN_HUD_DURATION_MS);
        st.hud_deadline = Some(Instant::now() + duration);
        if !st.hud_visible {
            st.hud_visible = true;
            for (_, view) in &st.windows {
                view.set_hud_visible(true);
            }
        }
        if !st.hud_timer_scheduled {
            st.hud_timer_scheduled = true;
            Some(duration)
        } else {
            None
        }
    });
    if let Some(delay) = schedule_delay {
        spawn_hud_hide_timer(delay);
    }
}

fn hide_hud_check_on_main() {
    let reschedule = MAIN_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        st.hud_timer_scheduled = false;
        if !st.active || !st.hud_visible {
            return None;
        }
        if let Some(deadline) = st.hud_deadline {
            let now = Instant::now();
            if now < deadline {
                st.hud_timer_scheduled = true;
                return Some(
                    deadline
                        .saturating_duration_since(now)
                        .max(Duration::from_millis(20)),
                );
            }
        }
        st.hud_visible = false;
        st.hud_deadline = None;
        for (_, view) in &st.windows {
            view.set_hud_visible(false);
        }
        None
    });
    if let Some(delay) = reschedule {
        spawn_hud_hide_timer(delay);
    }
}

unsafe extern "C" fn display_reconfig_cb(_display: u32, flags: u32, _user_info: *mut c_void) {
    if (flags & K_CG_DISPLAY_BEGIN_CONFIGURATION_FLAG) != 0 {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: [Category 8 — FFI] Scheduling main-queue reconciliation with null context.
        unsafe {
            dispatch_async_f(
                addr_of!(_dispatch_main_q),
                null_mut(),
                reconcile_main_trampoline,
            );
        }
    });
}

extern "C" fn reconcile_main_trampoline(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if let Some(mtm) = MainThreadMarker::new() {
            reconcile_on_main(mtm);
        }
    });
}

fn close_windows_on_main(windows: &mut Vec<CurtainWindowPair>) {
    for (win, _) in windows.drain(..) {
        win.close();
    }
}

fn teardown_on_main() {
    iwr_capture::macos_set_privacy_curtain_windows(Vec::new());
    let (tap, reconfig_was_reg, poll_stop) = MAIN_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        st.active = false;
        st.hud_visible = false;
        st.hud_deadline = None;
        st.drift_step = 0;
        close_windows_on_main(&mut st.windows);
        if let Some(mon) = st.local_monitor.take() {
            remove_local_esc_monitor(mon);
        }
        st.on_local_exit = None;
        let reg = std::mem::replace(&mut st.reconfig_registered, false);
        (st.tap.take(), reg, st.poll_stop.take())
    });
    if let Some(stop) = poll_stop {
        stop.store(true, Ordering::Release);
    }
    if reconfig_was_reg {
        // SAFETY: [Category 8 — FFI] Matches prior `CGDisplayRegisterReconfigurationCallback` with null user_info.
        unsafe {
            let _ = CGDisplayRemoveReconfigurationCallback(display_reconfig_cb, null_mut());
        }
    }
    if let Some(tap) = tap {
        tap.stop();
    }
}

fn build_windows_on_main(mtm: MainThreadMarker) -> (Vec<CurtainWindowPair>, Vec<(u32, u32)>) {
    autoreleasepool(|_| {
        let mut windows = Vec::new();
        let mut pairs = Vec::new();
        for (cg_id, screen) in enumerate_physical_screens(mtm) {
            let (win, view) = IwrPrivacyCurtainWindow::new_for_screen(&screen, mtm);
            if let Some(wid) = win.window_id() {
                pairs.push((cg_id, wid));
            }
            windows.push((win, view));
        }
        (windows, pairs)
    })
}

fn reconcile_on_main(mtm: MainThreadMarker) {
    let still_active = MAIN_STATE.with(|cell| cell.borrow().active);
    if !still_active {
        return;
    }
    let (next_windows, pairs) = build_windows_on_main(mtm);
    if next_windows.is_empty() {
        let exit_cb = MAIN_STATE.with(|cell| cell.borrow().on_local_exit.clone());
        teardown_on_main();
        if let Some(cb) = exit_cb {
            cb();
        }
        return;
    }
    let updated = MAIN_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        if !st.active {
            let mut unused = next_windows;
            close_windows_on_main(&mut unused);
            return false;
        }
        if st.hud_visible {
            for (_, view) in &next_windows {
                view.set_hud_visible(true);
            }
        }
        if st.drift_step != 0 {
            for (_, view) in &next_windows {
                view.set_drift_step(st.drift_step);
            }
        }
        close_windows_on_main(&mut st.windows);
        st.windows = next_windows;
        true
    });
    if updated {
        iwr_capture::macos_set_privacy_curtain_windows(pairs);
    }
}

fn apply_curtain_on_main(
    mtm: MainThreadMarker,
    enabled: bool,
    desired_target: &Arc<DesiredCurtainTarget>,
    tap: &Arc<MacosTapController>,
    on_local_exit: &Arc<dyn Fn() + Send + Sync>,
    remote_input: Option<Arc<RemoteInputTracker>>,
) -> bool {
    if !enabled {
        teardown_on_main();
        return false;
    }
    teardown_on_main();
    let (windows, pairs) = build_windows_on_main(mtm);
    if windows.is_empty() {
        return false;
    }
    let on_local_activity: Arc<dyn Fn() + Send + Sync> = Arc::new(notify_local_activity);
    let _tap_ok = tap.start(on_local_exit.clone(), on_local_activity.clone());
    let local_monitor = Some(install_local_esc_monitor(
        tap.tap_active_flag(),
        on_local_exit.clone(),
        on_local_activity,
    ));
    // SAFETY: [Category 8 — FFI] Registering display reconfiguration callback with static fn pointer.
    let reconfig_ok =
        unsafe { CGDisplayRegisterReconfigurationCallback(display_reconfig_cb, null_mut()) == 0 };

    DRIFT_STEP_TARGET.store(0, Ordering::Release);
    let poll_stop = Arc::new(AtomicBool::new(false));
    let poll_stop_bg = poll_stop.clone();
    let desired_bg = Arc::clone(desired_target);
    let _ = std::thread::Builder::new()
        .name("iwr-curtain-hud-poll".to_string())
        .spawn(move || {
            let started_at = Instant::now();
            let mut last_drift_step = 0u64;
            while !poll_stop_bg.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(300));
                if poll_stop_bg.load(Ordering::Acquire) {
                    break;
                }
                if !desired_bg.is_desired() {
                    poll_stop_bg.store(true, Ordering::Release);
                    let ctx = Box::into_raw(Box::new(Arc::clone(&desired_bg))).cast::<c_void>();
                    // SAFETY: [Category 8 — FFI] Dispatching self-healing curtain teardown onto `_dispatch_main_q`
                    // with heap-owned `Arc<DesiredCurtainTarget>` reclaimed inside `watchdog_teardown_trampoline`.
                    unsafe {
                        dispatch_async_f(
                            addr_of!(_dispatch_main_q),
                            ctx,
                            watchdog_teardown_trampoline,
                        );
                    }
                    break;
                }
                let next_step = started_at.elapsed().as_secs() / GUARDIAN_DRIFT_STEP_SECS;
                if next_step != last_drift_step {
                    last_drift_step = next_step;
                    DRIFT_STEP_TARGET.store(next_step, Ordering::Release);
                    // SAFETY: [Category 8 — FFI] Dispatching parameterless guardian drift update onto `_dispatch_main_q`.
                    unsafe {
                        dispatch_async_f(
                            addr_of!(_dispatch_main_q),
                            null_mut(),
                            drift_step_main_trampoline,
                        );
                    }
                }
                if let Some(idle_secs) = raw_os_hid_idle_secs_f64() {
                    let recent_remote = remote_input
                        .as_ref()
                        .and_then(|r| r.since_last_remote_input_ms())
                        .is_some_and(|ms| ms <= 500);
                    if idle_secs < 0.35 && !recent_remote {
                        notify_local_activity();
                    }
                }
            }
        });

    MAIN_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        st.active = true;
        st.windows = windows;
        st.local_monitor = local_monitor;
        st.reconfig_registered = reconfig_ok;
        st.tap = Some(tap.clone());
        st.on_local_exit = Some(on_local_exit.clone());
        st.hud_visible = false;
        st.hud_deadline = None;
        st.drift_step = 0;
        st.poll_stop = Some(poll_stop);
    });
    iwr_capture::macos_set_privacy_curtain_windows(pairs);
    show_hud_on_main();
    true
}

struct MainDispatchTask {
    enabled: bool,
    epoch: u64,
    desired_target: Arc<DesiredCurtainTarget>,
    tap: Arc<MacosTapController>,
    on_local_exit: Arc<dyn Fn() + Send + Sync>,
    remote_input: Option<Arc<RemoteInputTracker>>,
    ack: Option<mpsc::Sender<bool>>,
}

extern "C" fn main_dispatch_trampoline(ctx: *mut c_void) {
    // SAFETY: [Category 3/12 — Ownership] `ctx` was allocated via `Box::into_raw` in `sync_macos_curtain`
    // and is reclaimed exactly once here on the main thread.
    let task = unsafe { Box::from_raw(ctx.cast::<MainDispatchTask>()) };
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        if task.enabled {
            if !task.desired_target.should_apply_enable(task.epoch) {
                if !task.desired_target.is_desired() {
                    teardown_on_main();
                }
                return false;
            }
        } else if !task.desired_target.should_apply_disable(task.epoch) {
            return true;
        }
        apply_curtain_on_main(
            mtm,
            task.enabled,
            &task.desired_target,
            &task.tap,
            &task.on_local_exit,
            task.remote_input.clone(),
        )
    }))
    .unwrap_or(false);
    if let Some(ack) = task.ack {
        let _ = ack.send(res);
    }
}

pub(super) struct MacosCurtainDriver {
    tap: Arc<MacosTapController>,
    on_local_exit: Arc<dyn Fn() + Send + Sync>,
    remote_input: Mutex<Option<Arc<RemoteInputTracker>>>,
    desired_target: Arc<DesiredCurtainTarget>,
}

impl MacosCurtainDriver {
    pub(super) fn new(
        on_local_exit: Arc<dyn Fn() + Send + Sync>,
        desired_target: Arc<DesiredCurtainTarget>,
    ) -> Self {
        Self {
            tap: Arc::new(MacosTapController::new()),
            on_local_exit,
            remote_input: Mutex::new(None),
            desired_target,
        }
    }

    pub(super) fn set_remote_input_tracker(&self, tracker: Arc<RemoteInputTracker>) {
        *self
            .remote_input
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(tracker);
    }

    pub(super) fn dispatch_compensating_disable_with_epoch(&self, epoch: u64) {
        self.tap.stop();
        if !has_appkit_gui() {
            return;
        }
        if MainThreadMarker::new().is_some() {
            if self.desired_target.should_apply_disable(epoch) {
                teardown_on_main();
            }
            return;
        }
        let task = Box::new(MainDispatchTask {
            enabled: false,
            epoch,
            desired_target: Arc::clone(&self.desired_target),
            tap: self.tap.clone(),
            on_local_exit: self.on_local_exit.clone(),
            remote_input: None,
            ack: None,
        });
        let ctx = Box::into_raw(task).cast::<c_void>();
        // SAFETY: [Category 8 — FFI] Dispatching compensating disable `MainDispatchTask` onto `_dispatch_main_q`.
        unsafe {
            dispatch_async_f(addr_of!(_dispatch_main_q), ctx, main_dispatch_trampoline);
        }
    }

    pub(super) fn sync(&self, enabled: bool) -> bool {
        let epoch = self.desired_target.begin_sync(enabled);
        if !has_appkit_gui() {
            if !enabled {
                self.tap.stop();
            }
            return false;
        }
        let remote_input = self
            .remote_input
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(mtm) = MainThreadMarker::new() {
            if enabled && !self.desired_target.should_apply_enable(epoch) {
                if !self.desired_target.is_desired() {
                    teardown_on_main();
                }
                return false;
            }
            return apply_curtain_on_main(
                mtm,
                enabled,
                &self.desired_target,
                &self.tap,
                &self.on_local_exit,
                remote_input,
            );
        }
        let (ack_tx, ack_rx) = mpsc::channel();
        let task = Box::new(MainDispatchTask {
            enabled,
            epoch,
            desired_target: Arc::clone(&self.desired_target),
            tap: self.tap.clone(),
            on_local_exit: self.on_local_exit.clone(),
            remote_input,
            ack: Some(ack_tx),
        });
        let ctx = Box::into_raw(task).cast::<c_void>();
        // SAFETY: [Category 8 — FFI] Dispatching `MainDispatchTask` onto GCD `_dispatch_main_q`.
        unsafe {
            dispatch_async_f(addr_of!(_dispatch_main_q), ctx, main_dispatch_trampoline);
        }
        let timeout = if enabled {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(1)
        };
        if enabled {
            match ack_rx.recv_timeout(timeout) {
                Ok(applied) => applied,
                Err(_) => {
                    let comp_epoch = self.desired_target.begin_sync(false);
                    self.dispatch_compensating_disable_with_epoch(comp_epoch);
                    false
                }
            }
        } else {
            let _ = ack_rx.recv_timeout(timeout);
            self.tap.stop();
            false
        }
    }
}
