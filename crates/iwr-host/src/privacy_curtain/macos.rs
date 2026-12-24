use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{addr_of, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyObject;
use objc2_foundation::MainThreadMarker;

use crate::diag_log::DiagnosticLogger;

use super::detector::CURTAIN_HUD_DURATION_MS;
use super::guardian::GUARDIAN_DRIFT_STEP_SECS;
use super::macos_tap::MacosTapController;
use super::macos_window::{
    cg_window_is_onscreen, enumerate_physical_screens, install_local_esc_monitor,
    install_workspace_observers, remove_local_esc_monitor, remove_workspace_observers,
    IwrPrivacyCurtainView, IwrPrivacyCurtainWindow, LocalEscMonitors, WorkspaceObservers,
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
    screen_ids: Vec<u32>,
    local_monitor: Option<LocalEscMonitors>,
    workspace_observers: Option<WorkspaceObservers>,
    reconfig_registered: bool,
    tap: Option<Arc<MacosTapController>>,
    on_local_exit: Option<Arc<dyn Fn() + Send + Sync>>,
    diag_log: Option<Arc<DiagnosticLogger>>,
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
            reconcile_on_main_with_reason(mtm, "display_reconfig");
        }
    });
}

extern "C" fn workspace_space_change_trampoline(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if let Some(mtm) = MainThreadMarker::new() {
            reassert_or_reconcile_on_main(mtm, "active_space_change");
        }
    });
}

extern "C" fn workspace_screens_wake_trampoline(_ctx: *mut c_void) {
    let _ = std::panic::catch_unwind(|| {
        if let Some(mtm) = MainThreadMarker::new() {
            reassert_or_reconcile_on_main(mtm, "screens_did_wake");
        }
    });
}

fn close_windows_on_main(windows: &mut Vec<CurtainWindowPair>) {
    for (win, _) in windows.drain(..) {
        win.orderOut(None);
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
        st.screen_ids.clear();
        close_windows_on_main(&mut st.windows);
        if let Some(mon) = st.local_monitor.take() {
            remove_local_esc_monitor(mon);
        }
        if let Some(obs) = st.workspace_observers.take() {
            remove_workspace_observers(obs);
        }
        st.on_local_exit = None;
        st.diag_log = None;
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

fn build_windows_on_main(
    mtm: MainThreadMarker,
) -> (Vec<CurtainWindowPair>, Vec<(u32, u32)>, Vec<u32>) {
    autoreleasepool(|_| {
        let mut windows = Vec::new();
        let mut pairs = Vec::new();
        let mut screen_ids = Vec::new();
        for (cg_id, screen) in enumerate_physical_screens(mtm) {
            screen_ids.push(cg_id);
            let (win, view) = IwrPrivacyCurtainWindow::new_for_screen(&screen, mtm);
            if let Some(wid) = win.window_id() {
                pairs.push((cg_id, wid));
            }
            windows.push((win, view));
        }
        (windows, pairs, screen_ids)
    })
}

pub(super) fn is_curtain_activation_effective(
    window_count: usize,
    on_active_space_count: usize,
    cg_checked_count: usize,
    cg_onscreen_count: usize,
) -> bool {
    if window_count == 0 || on_active_space_count == 0 {
        return false;
    }
    if cg_checked_count > 0 && cg_onscreen_count == 0 {
        return false;
    }
    true
}

struct CurtainVerificationReport {
    effective: bool,
    on_active_space: usize,
    cg_checked: usize,
    cg_onscreen: usize,
}

fn verify_windows_effective_on_main(
    windows: &[CurtainWindowPair],
    pairs: &[(u32, u32)],
) -> CurtainVerificationReport {
    let measure = || {
        let on_active_space = windows
            .iter()
            .filter(|(win, _)| win.is_effective_on_active_space())
            .count();
        let mut cg_checked = 0usize;
        let mut cg_onscreen = 0usize;
        for &(_, wid) in pairs {
            if let Some(is_onscreen) = cg_window_is_onscreen(wid) {
                cg_checked += 1;
                if is_onscreen {
                    cg_onscreen += 1;
                }
            }
        }
        (on_active_space, cg_checked, cg_onscreen)
    };

    let (mut on_active_space, mut cg_checked, mut cg_onscreen) = measure();
    if on_active_space < windows.len() || (cg_checked > 0 && cg_onscreen == 0) {
        for (win, _) in windows {
            win.reassert_front();
        }
        (on_active_space, cg_checked, cg_onscreen) = measure();
    }

    let effective = is_curtain_activation_effective(
        windows.len(),
        on_active_space,
        cg_checked,
        cg_onscreen,
    );
    CurtainVerificationReport {
        effective,
        on_active_space,
        cg_checked,
        cg_onscreen,
    }
}

fn reassert_or_reconcile_on_main(mtm: MainThreadMarker, reason: &str) {
    let (active, prev_screen_ids, diag_log) = MAIN_STATE.with(|cell| {
        let st = cell.borrow();
        (st.active, st.screen_ids.clone(), st.diag_log.clone())
    });
    if !active {
        return;
    }
    let current_screen_ids: Vec<u32> = enumerate_physical_screens(mtm)
        .into_iter()
        .map(|(cg_id, _)| cg_id)
        .collect();
    if current_screen_ids != prev_screen_ids {
        reconcile_on_main_with_reason(mtm, reason);
        return;
    }
    let (win_count, on_active_space) = MAIN_STATE.with(|cell| {
        let st = cell.borrow();
        if !st.active {
            return (0, 0);
        }
        for (win, _) in &st.windows {
            win.reassert_front();
        }
        let on_space = st
            .windows
            .iter()
            .filter(|(win, _)| win.is_effective_on_active_space())
            .count();
        (st.windows.len(), on_space)
    });
    if win_count == 0 || on_active_space < win_count {
        reconcile_on_main_with_reason(mtm, reason);
        return;
    }
    if let Some(ref log) = diag_log {
        log.log_event(
            "privacy_curtain_reconcile",
            &format!("reason={reason} windows={win_count} on_active_space={on_active_space} rebuilt=false"),
        );
    }
}

fn reconcile_on_main_with_reason(mtm: MainThreadMarker, reason: &str) {
    let (still_active, diag_log) = MAIN_STATE.with(|cell| {
        let st = cell.borrow();
        (st.active, st.diag_log.clone())
    });
    if !still_active {
        return;
    }
    let (next_windows, pairs, next_screen_ids) = build_windows_on_main(mtm);
    let verify = verify_windows_effective_on_main(&next_windows, &pairs);
    if !verify.effective {
        let mut failed_windows = next_windows;
        close_windows_on_main(&mut failed_windows);
        if let Some(ref log) = diag_log {
            log.log_event(
                "privacy_curtain_reconcile",
                &format!(
                    "reason={reason} windows={} on_active_space={} cg_onscreen={}/{} rebuilt=true ok=false",
                    next_screen_ids.len(),
                    verify.on_active_space,
                    verify.cg_onscreen,
                    verify.cg_checked
                ),
            );
            log.log_event("privacy_curtain_exit", &format!("reason={reason}_failed"));
        }
        let exit_cb = MAIN_STATE.with(|cell| cell.borrow().on_local_exit.clone());
        teardown_on_main();
        if let Some(cb) = exit_cb {
            cb();
        }
        return;
    }
    let next_win_count = next_windows.len();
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
        st.screen_ids = next_screen_ids;
        true
    });
    if updated {
        iwr_capture::macos_set_privacy_curtain_windows(pairs);
        if let Some(ref log) = diag_log {
            log.log_event(
                "privacy_curtain_reconcile",
                &format!(
                    "reason={reason} windows={next_win_count} on_active_space={} cg_onscreen={}/{} rebuilt=true ok=true",
                    verify.on_active_space,
                    verify.cg_onscreen,
                    verify.cg_checked
                ),
            );
        }
    }
}

fn apply_curtain_on_main(
    mtm: MainThreadMarker,
    enabled: bool,
    desired_target: &Arc<DesiredCurtainTarget>,
    tap: &Arc<MacosTapController>,
    on_local_exit: &Arc<dyn Fn() + Send + Sync>,
    remote_input: Option<Arc<RemoteInputTracker>>,
    diag_log: Option<Arc<DiagnosticLogger>>,
) -> bool {
    if !enabled {
        teardown_on_main();
        return false;
    }
    let started = Instant::now();
    teardown_on_main();
    let (windows, pairs, screen_ids) = build_windows_on_main(mtm);
    let verify = verify_windows_effective_on_main(&windows, &pairs);
    let elapsed_ms = started.elapsed().as_millis();
    if !verify.effective {
        let screen_count = screen_ids.len();
        let win_count = windows.len();
        let mut failed_windows = windows;
        close_windows_on_main(&mut failed_windows);
        if let Some(ref log) = diag_log {
            log.log_event(
                "privacy_curtain_apply",
                &format!(
                    "ok=false screens={screen_count} windows={win_count} on_active_space={} cg_onscreen={}/{} elapsed_ms={elapsed_ms}",
                    verify.on_active_space, verify.cg_onscreen, verify.cg_checked
                ),
            );
            log.log_event("privacy_curtain_exit", "reason=apply_failed");
        }
        return false;
    }
    let on_local_activity: Arc<dyn Fn() + Send + Sync> = Arc::new(notify_local_activity);
    let _tap_ok = tap.start(on_local_exit.clone(), on_local_activity.clone());
    let local_monitor = Some(install_local_esc_monitor(
        tap.tap_active_flag(),
        on_local_exit.clone(),
        on_local_activity,
    ));
    let workspace_observers = install_workspace_observers(
        Arc::new(|| {
            // SAFETY: [Category 8 — FFI] Dispatching parameterless Space-change check onto `_dispatch_main_q`.
            unsafe {
                dispatch_async_f(
                    addr_of!(_dispatch_main_q),
                    null_mut(),
                    workspace_space_change_trampoline,
                );
            }
        }),
        Arc::new(|| {
            // SAFETY: [Category 8 — FFI] Dispatching parameterless wake check onto `_dispatch_main_q`.
            unsafe {
                dispatch_async_f(
                    addr_of!(_dispatch_main_q),
                    null_mut(),
                    workspace_screens_wake_trampoline,
                );
            }
        }),
    );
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

    let screen_count = screen_ids.len();
    let win_count = windows.len();
    if let Some(ref log) = diag_log {
        log.log_event(
            "privacy_curtain_apply",
            &format!(
                "ok=true screens={screen_count} windows={win_count} on_active_space={} cg_onscreen={}/{} elapsed_ms={elapsed_ms}",
                verify.on_active_space, verify.cg_onscreen, verify.cg_checked
            ),
        );
    }

    MAIN_STATE.with(|cell| {
        let mut st = cell.borrow_mut();
        st.active = true;
        st.windows = windows;
        st.screen_ids = screen_ids;
        st.local_monitor = local_monitor;
        st.workspace_observers = workspace_observers;
        st.reconfig_registered = reconfig_ok;
        st.tap = Some(tap.clone());
        st.on_local_exit = Some(on_local_exit.clone());
        st.diag_log = diag_log;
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
    diag_log: Option<Arc<DiagnosticLogger>>,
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
            task.diag_log.clone(),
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
    diag_log: Mutex<Option<Arc<DiagnosticLogger>>>,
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
            diag_log: Mutex::new(None),
            desired_target,
        }
    }

    pub(super) fn set_remote_input_tracker(&self, tracker: Arc<RemoteInputTracker>) {
        *self
            .remote_input
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(tracker);
    }

    pub(super) fn set_diag_log(&self, diag_log: Arc<DiagnosticLogger>) {
        *self.diag_log.lock().unwrap_or_else(|e| e.into_inner()) = Some(diag_log);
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
            diag_log: None,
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
        let diag_log = self
            .diag_log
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
                diag_log,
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
            diag_log,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::privacy_curtain::macos_window::{
        curtain_panel_collection_behavior, curtain_panel_style_mask, IwrPrivacyCurtainWindow,
        PRIVACY_CURTAIN_WINDOW_LEVEL,
    };
    use objc2::{msg_send, sel, ClassType};
    use objc2_app_kit::{
        NSPanel, NSScreenSaverWindowLevel, NSWindowCollectionBehavior, NSWindowStyleMask,
    };

    #[test]
    fn macos_curtain_window_inherits_nspanel_with_nonactivating_fullscreen_policy_and_elevated_level() {
        let cls = IwrPrivacyCurtainWindow::class();
        // SAFETY: `isSubclassOfClass:` is a standard Objective-C class hierarchy check.
        let is_panel_subclass: bool = unsafe { msg_send![cls, isSubclassOfClass: NSPanel::class()] };
        assert!(
            is_panel_subclass,
            "IwrPrivacyCurtainWindow must inherit NSPanel to join native Fullscreen Spaces"
        );
        assert!(cls.instance_method(sel!(canBecomeKeyWindow)).is_some());
        assert!(cls.instance_method(sel!(canBecomeMainWindow)).is_some());
        assert!(cls.instance_method(sel!(constrainFrameRect:toScreen:)).is_some());

        let mask = curtain_panel_style_mask();
        assert!(mask.contains(NSWindowStyleMask::NonactivatingPanel));
        assert!(!mask.contains(NSWindowStyleMask::Titled));

        let behavior = curtain_panel_collection_behavior();
        assert!(behavior.contains(NSWindowCollectionBehavior::CanJoinAllSpaces));
        assert!(behavior.contains(NSWindowCollectionBehavior::Stationary));
        assert!(behavior.contains(NSWindowCollectionBehavior::FullScreenAuxiliary));
        assert!(behavior.contains(NSWindowCollectionBehavior::IgnoresCycle));
        assert!(behavior.contains(NSWindowCollectionBehavior::FullScreenDisallowsTiling));

        assert!(
            PRIVACY_CURTAIN_WINDOW_LEVEL > NSScreenSaverWindowLevel,
            "curtain level ({PRIVACY_CURTAIN_WINDOW_LEVEL}) must exceed NSScreenSaverWindowLevel ({NSScreenSaverWindowLevel})"
        );
    }

    #[test]
    fn curtain_activation_verification_rejects_offscreen_or_wrong_space_panels() {
        assert!(!is_curtain_activation_effective(0, 0, 0, 0));
        // Window created, but trapped on background Desktop Space (0 on active Space).
        assert!(!is_curtain_activation_effective(1, 0, 1, 0));
        assert!(!is_curtain_activation_effective(1, 0, 0, 0));
        // AppKit reports active Space, but WindowServer reports 0 windows on-screen.
        assert!(!is_curtain_activation_effective(1, 1, 1, 0));
        // Valid on-active-space panel verified on-screen by WindowServer.
        assert!(is_curtain_activation_effective(1, 1, 1, 1));
        // Valid when WindowServer CG query is unavailable (0 checked) but AppKit reports on active space.
        assert!(is_curtain_activation_effective(1, 1, 0, 0));
        // Multi-monitor where at least one physical panel is active and on-screen.
        assert!(is_curtain_activation_effective(2, 1, 2, 1));
    }
}
