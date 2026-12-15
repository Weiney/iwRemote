use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::detector::{QuadClickDetector, TripleEscDetector};
use super::macos_tap_ffi::ffi::{
    kCFRunLoopCommonModes, CFMachPortCreateRunLoopSource, CFMachPortInvalidate, CFRelease,
    CFRetain, CFRunLoopAddSource, CFRunLoopGetCurrent, CFRunLoopRemoveSource, CFRunLoopRun,
    CGEventGetFlags, CGEventGetIntegerValueField, CGEventTapCreate, CGEventTapEnable, SendPtr,
    TapShared, K_CG_EVENT_FLAGS_CHANGED, K_CG_EVENT_FLAG_MASK_ALTERNATE,
    K_CG_EVENT_FLAG_MASK_CONTROL, K_CG_EVENT_KEY_DOWN, K_CG_EVENT_KEY_UP,
    K_CG_EVENT_LEFT_MOUSE_DOWN, K_CG_EVENT_LEFT_MOUSE_DRAGGED, K_CG_EVENT_MOUSE_MOVED,
    K_CG_EVENT_OTHER_MOUSE_DOWN, K_CG_EVENT_RIGHT_MOUSE_DOWN, K_CG_EVENT_SCROLL_WHEEL,
    K_CG_EVENT_SOURCE_UNIX_PROCESS_ID, K_CG_EVENT_SOURCE_USER_DATA,
    K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT, K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT,
    K_CG_EVENT_TAP_OPTION_DEFAULT, K_CG_EVENT_TAP_OPTION_LISTEN_ONLY, K_CG_HEAD_INSERT_EVENT_TAP,
    K_CG_HID_EVENT_TAP, K_CG_KEYBOARD_EVENT_AUTOREPEAT, K_CG_KEYBOARD_EVENT_KEYCODE,
    MACOS_VK_ESCAPE,
};
use super::macos_tap_ffi::{is_physical_esc_event, is_physical_hid_event};

struct TapCallbackCtx {
    shared: Arc<TapShared>,
    tap_port: AtomicPtr<c_void>,
    origin: Instant,
    detector: TripleEscDetector,
    click_detector: QuadClickDetector,
    on_local_exit: Arc<dyn Fn() + Send + Sync>,
    on_local_activity: Arc<dyn Fn() + Send + Sync>,
}

fn trigger_local_exit(shared: &TapShared, on_local_exit: &Arc<dyn Fn() + Send + Sync>) {
    shared.active.store(false, Ordering::Release);
    let exit_cb = on_local_exit.clone();
    let _ = std::thread::Builder::new()
        .name("iwr-curtain-exit".to_string())
        .spawn(move || exit_cb());
}

unsafe extern "C" fn tap_callback(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if user_info.is_null() {
            return;
        }
        // SAFETY: [Category 1/3 — Aliasing & Lifetime] `user_info` points to the `Box<TapCallbackCtx>`
        // owned by the tap thread for the duration of `CFRunLoopRun()`, executing serially on this thread.
        let ctx = unsafe { &mut *user_info.cast::<TapCallbackCtx>() };
        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
            || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
        {
            let tap = ctx.tap_port.load(Ordering::Acquire);
            if !tap.is_null() && ctx.shared.active.load(Ordering::Acquire) {
                // SAFETY: [Category 8 — FFI] `tap` is an active `CFMachPortRef` owned by this thread.
                unsafe { CGEventTapEnable(tap, true) };
            }
            return;
        }
        if !ctx.shared.active.load(Ordering::Acquire) || event.is_null() {
            return;
        }
        if matches!(
            event_type,
            K_CG_EVENT_LEFT_MOUSE_DOWN
                | K_CG_EVENT_RIGHT_MOUSE_DOWN
                | K_CG_EVENT_OTHER_MOUSE_DOWN
                | K_CG_EVENT_SCROLL_WHEEL
                | K_CG_EVENT_MOUSE_MOVED
                | K_CG_EVENT_LEFT_MOUSE_DRAGGED
        ) {
            // SAFETY: [Category 8 — FFI] Reading source fields from the live `CGEventRef`.
            let (user_data, unix_pid) = unsafe {
                (
                    CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA),
                    CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_UNIX_PROCESS_ID),
                )
            };
            if is_physical_hid_event(user_data, unix_pid) {
                (ctx.on_local_activity)();
                if event_type == K_CG_EVENT_LEFT_MOUSE_DOWN {
                    let now_ms =
                        u64::try_from(ctx.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
                    if ctx.click_detector.poll(now_ms) {
                        trigger_local_exit(&ctx.shared, &ctx.on_local_exit);
                    }
                }
            }
            return;
        }
        if event_type != K_CG_EVENT_KEY_DOWN && event_type != K_CG_EVENT_KEY_UP {
            return;
        }
        let is_down = event_type == K_CG_EVENT_KEY_DOWN;
        // SAFETY: [Category 8 — FFI] Reading integer/flag fields from the live `CGEventRef`.
        let (keycode, autorepeat, user_data, unix_pid, flags) = unsafe {
            (
                CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE),
                if is_down {
                    CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_AUTOREPEAT)
                } else {
                    0
                },
                CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA),
                CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_UNIX_PROCESS_ID),
                CGEventGetFlags(event),
            )
        };
        if is_down && is_physical_esc_event(user_data, unix_pid, autorepeat) {
            (ctx.on_local_activity)();
        }
        if keycode != MACOS_VK_ESCAPE {
            return;
        }
        if is_physical_esc_event(user_data, unix_pid, autorepeat) {
            let ctrl = (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0;
            let alt = (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0;
            let now_ms = u64::try_from(ctx.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
            if ctx.detector.poll_with_modifiers(now_ms, is_down, ctrl, alt) {
                trigger_local_exit(&ctx.shared, &ctx.on_local_exit);
            }
        }
    }));
    event
}

pub(crate) struct MacosTapController {
    tap_active: Arc<AtomicBool>,
    inner: Mutex<Option<(Arc<TapShared>, JoinHandle<()>)>>,
}

impl MacosTapController {
    pub(crate) fn new() -> Self {
        Self {
            tap_active: Arc::new(AtomicBool::new(false)),
            inner: Mutex::new(None),
        }
    }

    pub(crate) fn tap_active_flag(&self) -> Arc<AtomicBool> {
        self.tap_active.clone()
    }

    pub(crate) fn start(
        &self,
        on_local_exit: Arc<dyn Fn() + Send + Sync>,
        on_local_activity: Arc<dyn Fn() + Send + Sync>,
    ) -> bool {
        self.stop();
        let shared = Arc::new(TapShared {
            active: AtomicBool::new(true),
            tap_active: self.tap_active.clone(),
            run_loop: Mutex::new(None),
            mach_port: Mutex::new(None),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_shared = shared.clone();
        let Ok(handle) = std::thread::Builder::new()
            .name("iwr-macos-curtain-tap".to_string())
            .spawn(move || {
                run_tap_thread(thread_shared, on_local_exit, on_local_activity, ready_tx)
            })
        else {
            return false;
        };
        let ok = ready_rx
            .recv_timeout(Duration::from_millis(500))
            .unwrap_or(false);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some((shared, handle));
        ok
    }

    pub(crate) fn stop(&self) {
        let taken = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.tap_active.store(false, Ordering::Release);
        let Some((shared, handle)) = taken else {
            return;
        };
        shared.stop_and_release_handles();
        if std::thread::current().id() != handle.thread().id() {
            let _ = handle.join();
        }
    }
}

impl Drop for MacosTapController {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_tap_thread(
    shared: Arc<TapShared>,
    on_local_exit: Arc<dyn Fn() + Send + Sync>,
    on_local_activity: Arc<dyn Fn() + Send + Sync>,
    ready_tx: mpsc::Sender<bool>,
) {
    let mut ctx = Box::new(TapCallbackCtx {
        shared: shared.clone(),
        tap_port: AtomicPtr::new(null_mut()),
        origin: Instant::now(),
        detector: TripleEscDetector::new(),
        click_detector: QuadClickDetector::new(),
        on_local_exit,
        on_local_activity,
    });
    let ctx_ptr = (&mut *ctx as *mut TapCallbackCtx).cast::<c_void>();
    let mask = (1u64 << K_CG_EVENT_KEY_DOWN)
        | (1u64 << K_CG_EVENT_KEY_UP)
        | (1u64 << K_CG_EVENT_FLAGS_CHANGED)
        | (1u64 << K_CG_EVENT_LEFT_MOUSE_DOWN)
        | (1u64 << K_CG_EVENT_RIGHT_MOUSE_DOWN)
        | (1u64 << K_CG_EVENT_OTHER_MOUSE_DOWN)
        | (1u64 << K_CG_EVENT_MOUSE_MOVED)
        | (1u64 << K_CG_EVENT_LEFT_MOUSE_DRAGGED)
        | (1u64 << K_CG_EVENT_SCROLL_WHEEL);

    // SAFETY: [Category 8 — FFI] Creating `CGEventTap` with `Default`, falling back to `ListenOnly`.
    let tap = unsafe {
        let primary = CGEventTapCreate(
            K_CG_HID_EVENT_TAP,
            K_CG_HEAD_INSERT_EVENT_TAP,
            K_CG_EVENT_TAP_OPTION_DEFAULT,
            mask,
            tap_callback,
            ctx_ptr,
        );
        if primary.is_null() {
            CGEventTapCreate(
                K_CG_HID_EVENT_TAP,
                K_CG_HEAD_INSERT_EVENT_TAP,
                K_CG_EVENT_TAP_OPTION_LISTEN_ONLY,
                mask,
                tap_callback,
                ctx_ptr,
            )
        } else {
            primary
        }
    };
    if tap.is_null() {
        let _ = ready_tx.send(false);
        return;
    }
    ctx.tap_port.store(tap, Ordering::Release);

    // SAFETY: [Category 8 — FFI] Creating run-loop source for valid `CFMachPortRef` `tap`.
    let source = unsafe { CFMachPortCreateRunLoopSource(null_mut(), tap, 0) };
    if source.is_null() {
        // SAFETY: [Category 12 — Resource] Releasing `tap` on source-creation failure.
        unsafe {
            CFMachPortInvalidate(tap);
            CFRelease(tap);
        }
        let _ = ready_tx.send(false);
        return;
    }

    // SAFETY: [Category 8 — FFI] Retaining `tap` and `CFRunLoopGetCurrent()` for cross-thread stop.
    let rl = unsafe {
        let rl = CFRunLoopGetCurrent();
        CFRetain(tap);
        CFRetain(rl);
        *shared.mach_port.lock().unwrap_or_else(|e| e.into_inner()) = Some(SendPtr(tap));
        *shared.run_loop.lock().unwrap_or_else(|e| e.into_inner()) = Some(SendPtr(rl));
        CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        rl
    };

    shared.tap_active.store(true, Ordering::Release);
    let _ = ready_tx.send(true);
    if shared.active.load(Ordering::Acquire) {
        // SAFETY: [Category 8 — FFI] Running the thread's `CFRunLoop` until `CFRunLoopStop`.
        unsafe { CFRunLoopRun() };
    }
    shared.tap_active.store(false, Ordering::Release);
    shared.release_stored_handles();

    // SAFETY: [Category 3/12 — Cleanup] Removing source, invalidating `tap`, and releasing owned CF refs
    // before `ctx` drops at the end of this function.
    unsafe {
        CFRunLoopRemoveSource(rl, source, kCFRunLoopCommonModes);
        CFMachPortInvalidate(tap);
        CFRelease(source);
        CFRelease(tap);
    }
    drop(ctx);
}
