use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use iwr_input::{
    CG_EVENT_FLAG_MASK_ALTERNATE, CG_EVENT_FLAG_MASK_COMMAND, CG_EVENT_FLAG_MASK_CONTROL,
    CG_EVENT_FLAG_MASK_SHIFT, IWR_INJECTED_EVENT_MAGIC, NX_DEVICE_LALT_KEY_MASK,
    NX_DEVICE_LCMD_KEY_MASK, NX_DEVICE_LCTL_KEY_MASK, NX_DEVICE_LSHIFT_KEY_MASK,
    NX_DEVICE_RALT_KEY_MASK, NX_DEVICE_RCMD_KEY_MASK, NX_DEVICE_RCTL_KEY_MASK,
    NX_DEVICE_RSHIFT_KEY_MASK,
};
use tao::event_loop::EventLoopProxy;

use super::{GrabDecision, GrabPlatform, NativeKeyInput, NativeModifierSnapshot, ShortcutGrabEngine};
use crate::ipc::DesktopUiCmd;

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;

const K_CG_EVENT_KEY_DOWN: u32 = 10;
const K_CG_EVENT_KEY_UP: u32 = 11;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;

const K_CG_KEYBOARD_EVENT_AUTOREPEAT: u32 = 8;
const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;

type CGEventTapCallBack = unsafe extern "C" fn(
    proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        events_of_interest: u64,
        callback: CGEventTapCallBack,
        user_info: *mut c_void,
    ) -> *mut c_void;
    fn CGEventTapEnable(tap: *mut c_void, enable: bool);
    fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
    fn CGEventGetFlags(event: *const c_void) -> u64;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
    fn CFMachPortCreateRunLoopSource(
        allocator: *const c_void,
        port: *mut c_void,
        order: isize,
    ) -> *mut c_void;
    fn CFMachPortInvalidate(port: *mut c_void);
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRemoveSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRun();
    fn CFRunLoopStop(rl: *mut c_void);
    fn CFRunLoopWakeUp(rl: *mut c_void);
}

struct SendPtr(*mut c_void);

// SAFETY: `SendPtr` wraps retained CoreFoundation `CFMachPortRef` or `CFRunLoopRef` pointers
// whose control APIs (`CGEventTapEnable`, `CFRunLoopStop`, `CFRunLoopWakeUp`, `CFRelease`) are
// thread-safe and guarded by `Mutex<Option<SendPtr>>`.
unsafe impl Send for SendPtr {}

pub struct SyncTargetResult {
    pub active: bool,
    pub permission_missing: bool,
    pub platform_supported: bool,
    pub reset_webview_id: Option<String>,
}

struct SharedTapState {
    running: AtomicBool,
    escape_listen: AtomicBool,
    active_grab: AtomicBool,
    has_swallowed: AtomicBool,
    target_webview_id: Mutex<Option<String>>,
    engine: Mutex<ShortcutGrabEngine>,
    run_loop: Mutex<Option<SendPtr>>,
    mach_port: Mutex<Option<SendPtr>>,
    proxy: EventLoopProxy<DesktopUiCmd>,
}

impl SharedTapState {
    fn stop_and_release_handles(&self) {
        self.running.store(false, Ordering::Release);
        self.escape_listen.store(false, Ordering::Release);
        self.active_grab.store(false, Ordering::Release);
        if let Some(port) = self
            .mach_port
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            // SAFETY: `port.0` was retained before storing into `mach_port`.
            unsafe {
                CGEventTapEnable(port.0, false);
                CFRelease(port.0);
            }
        }
        if let Some(rl) = self
            .run_loop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            // SAFETY: `rl.0` was retained before storing into `run_loop`.
            unsafe {
                CFRunLoopStop(rl.0);
                CFRunLoopWakeUp(rl.0);
                CFRelease(rl.0);
            }
        }
    }

    fn release_stored_handles(&self) {
        if let Some(port) = self
            .mach_port
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            // SAFETY: Releasing retained `mach_port` reference.
            unsafe { CFRelease(port.0) };
        }
        if let Some(rl) = self
            .run_loop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            // SAFETY: Releasing retained `run_loop` reference.
            unsafe { CFRelease(rl.0) };
        }
    }
}

struct TapCallbackCtx {
    shared: Arc<SharedTapState>,
    tap_port: AtomicPtr<c_void>,
    origin: Instant,
}

fn snapshot_from_cg_flags(flags: u64) -> NativeModifierSnapshot {
    let shift = (flags & CG_EVENT_FLAG_MASK_SHIFT) != 0;
    let ctrl = (flags & CG_EVENT_FLAG_MASK_CONTROL) != 0;
    let alt = (flags & CG_EVENT_FLAG_MASK_ALTERNATE) != 0;
    let meta = (flags & CG_EVENT_FLAG_MASK_COMMAND) != 0;
    NativeModifierSnapshot {
        shift,
        ctrl,
        alt,
        meta,
        shift_right: (flags & NX_DEVICE_RSHIFT_KEY_MASK) != 0,
        ctrl_right: (flags & NX_DEVICE_RCTL_KEY_MASK) != 0,
        alt_right: (flags & NX_DEVICE_RALT_KEY_MASK) != 0,
        meta_right: (flags & NX_DEVICE_RCMD_KEY_MASK) != 0,
    }
}

fn modifier_is_down_for_vk(vk: u16, flags: u64) -> Option<bool> {
    let has_any_dev_bits = (flags
        & (NX_DEVICE_LCTL_KEY_MASK
            | NX_DEVICE_RCTL_KEY_MASK
            | NX_DEVICE_LSHIFT_KEY_MASK
            | NX_DEVICE_RSHIFT_KEY_MASK
            | NX_DEVICE_LCMD_KEY_MASK
            | NX_DEVICE_RCMD_KEY_MASK
            | NX_DEVICE_LALT_KEY_MASK
            | NX_DEVICE_RALT_KEY_MASK))
        != 0;
    match vk {
        0x37 => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_LCMD_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_COMMAND) != 0
        }),
        0x36 => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_RCMD_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_COMMAND) != 0
        }),
        0x38 => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_LSHIFT_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_SHIFT) != 0
        }),
        0x3C => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_RSHIFT_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_SHIFT) != 0
        }),
        0x3B => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_LCTL_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_CONTROL) != 0
        }),
        0x3E => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_RCTL_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_CONTROL) != 0
        }),
        0x3A => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_LALT_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_ALTERNATE) != 0
        }),
        0x3D => Some(if has_any_dev_bits {
            (flags & NX_DEVICE_RALT_KEY_MASK) != 0
        } else {
            (flags & CG_EVENT_FLAG_MASK_ALTERNATE) != 0
        }),
        _ => None,
    }
}

fn macos_vk_to_dom_code(vk: u16) -> Option<&'static str> {
    Some(match vk {
        0x00 => "KeyA",
        0x0B => "KeyB",
        0x08 => "KeyC",
        0x02 => "KeyD",
        0x0E => "KeyE",
        0x03 => "KeyF",
        0x05 => "KeyG",
        0x04 => "KeyH",
        0x22 => "KeyI",
        0x26 => "KeyJ",
        0x28 => "KeyK",
        0x25 => "KeyL",
        0x2E => "KeyM",
        0x2D => "KeyN",
        0x1F => "KeyO",
        0x23 => "KeyP",
        0x0C => "KeyQ",
        0x0F => "KeyR",
        0x01 => "KeyS",
        0x11 => "KeyT",
        0x20 => "KeyU",
        0x09 => "KeyV",
        0x0D => "KeyW",
        0x07 => "KeyX",
        0x10 => "KeyY",
        0x06 => "KeyZ",
        0x12 => "Digit1",
        0x13 => "Digit2",
        0x14 => "Digit3",
        0x15 => "Digit4",
        0x17 => "Digit5",
        0x16 => "Digit6",
        0x1A => "Digit7",
        0x1C => "Digit8",
        0x19 => "Digit9",
        0x1D => "Digit0",
        0x24 => "Enter",
        0x35 => "Escape",
        0x33 => "Backspace",
        0x30 => "Tab",
        0x31 => "Space",
        0x1B => "Minus",
        0x18 => "Equal",
        0x21 => "BracketLeft",
        0x1E => "BracketRight",
        0x2A => "Backslash",
        0x29 => "Semicolon",
        0x27 => "Quote",
        0x32 => "Backquote",
        0x2B => "Comma",
        0x2F => "Period",
        0x2C => "Slash",
        0x7B => "ArrowLeft",
        0x7C => "ArrowRight",
        0x7D => "ArrowDown",
        0x7E => "ArrowUp",
        0x3B => "ControlLeft",
        0x38 => "ShiftLeft",
        0x3A => "AltLeft",
        0x37 => "MetaLeft",
        0x3E => "ControlRight",
        0x3C => "ShiftRight",
        0x3D => "AltRight",
        0x36 => "MetaRight",
        _ => return None,
    })
}

unsafe extern "C" fn tap_callback(
    _proxy: *mut c_void,
    event_type: u32,
    event: *mut c_void,
    user_info: *mut c_void,
) -> *mut c_void {
    let swallow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if user_info.is_null() {
            return false;
        }
        // SAFETY: `user_info` points to the `Box<TapCallbackCtx>` owned by the tap thread
        // for the entire lifetime of `CFRunLoopRun()`.
        let ctx = unsafe { &*user_info.cast::<TapCallbackCtx>() };

        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
            || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
        {
            let tap = ctx.tap_port.load(Ordering::Acquire);
            if !tap.is_null() && ctx.shared.running.load(Ordering::Acquire) {
                // SAFETY: `tap` is an active `CFMachPortRef` owned by this thread.
                unsafe { CGEventTapEnable(tap, true) };
            }
            let webview_id = {
                let mut eng = ctx.shared.engine.lock().unwrap_or_else(|e| e.into_inner());
                eng.reset();
                ctx.shared.has_swallowed.store(false, Ordering::Release);
                ctx.shared
                    .target_webview_id
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            };
            let _ = ctx
                .shared
                .proxy
                .send_event(DesktopUiCmd::ShortcutGrabTapTimeout { webview_id });
            return false;
        }

        if !ctx.shared.running.load(Ordering::Acquire) || event.is_null() {
            return false;
        }

        let escape_listen = ctx.shared.escape_listen.load(Ordering::Acquire);
        let active_grab = ctx.shared.active_grab.load(Ordering::Acquire);
        let has_swallowed = ctx.shared.has_swallowed.load(Ordering::Acquire);
        if !escape_listen && !active_grab && !has_swallowed {
            return false;
        }

        if !matches!(
            event_type,
            K_CG_EVENT_KEY_DOWN | K_CG_EVENT_KEY_UP | K_CG_EVENT_FLAGS_CHANGED
        ) {
            return false;
        }

        // SAFETY: Reading scalar fields from the live `CGEventRef`.
        let (user_data, vk_raw, flags, autorepeat) = unsafe {
            (
                CGEventGetIntegerValueField(event, K_CG_EVENT_SOURCE_USER_DATA),
                CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE),
                CGEventGetFlags(event),
                if event_type == K_CG_EVENT_KEY_DOWN {
                    CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_AUTOREPEAT)
                } else {
                    0
                },
            )
        };

        // Never intercept synthetic events posted by `iwr-input` (loopback safety).
        if user_data == IWR_INJECTED_EVENT_MAGIC {
            return false;
        }

        let Ok(vk) = u16::try_from(vk_raw) else {
            return false;
        };
        let Some(code) = macos_vk_to_dom_code(vk) else {
            return false;
        };

        let down = match event_type {
            K_CG_EVENT_KEY_DOWN => true,
            K_CG_EVENT_KEY_UP => false,
            K_CG_EVENT_FLAGS_CHANGED => match modifier_is_down_for_vk(vk, flags) {
                Some(d) => d,
                None => return false,
            },
            _ => return false,
        };

        let mods = snapshot_from_cg_flags(flags);
        let now_ms = u64::try_from(ctx.origin.elapsed().as_millis()).unwrap_or(u64::MAX);
        let repeat = event_type == K_CG_EVENT_KEY_DOWN && autorepeat != 0;

        let (decision, webview_id) = {
            let mut eng = ctx.shared.engine.lock().unwrap_or_else(|e| e.into_inner());
            let d = eng.handle_key_event(NativeKeyInput {
                escape_listen,
                active_grab,
                now_ms,
                code,
                down,
                repeat,
                mods,
            });
            ctx.shared
                .has_swallowed
                .store(eng.has_swallowed_keys(), Ordering::Release);
            let wid = ctx
                .shared
                .target_webview_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            (d, wid)
        };

        match decision {
            GrabDecision::PassThrough { sync_events } => {
                if !sync_events.is_empty() {
                    if let Some(wid) = webview_id {
                        let _ = ctx.shared.proxy.send_event(DesktopUiCmd::ViewerNativeKeyBatch {
                            webview_id: wid,
                            events: sync_events,
                        });
                    }
                }
                false
            }
            GrabDecision::SwallowAndEmit(events) => {
                if let Some(wid) = webview_id {
                    let _ = ctx.shared.proxy.send_event(DesktopUiCmd::ViewerNativeKeyBatch {
                        webview_id: wid,
                        events,
                    });
                }
                true
            }
            GrabDecision::ToggleEscapeAndReset => {
                if let Some(wid) = webview_id {
                    let _ = ctx
                        .shared
                        .proxy
                        .send_event(DesktopUiCmd::ShortcutGrabEscapeToggled { webview_id: wid });
                }
                false
            }
        }
    }))
    .unwrap_or(false);

    if swallow {
        null_mut()
    } else {
        event
    }
}

fn run_tap_thread(shared: Arc<SharedTapState>, ready_tx: mpsc::Sender<bool>) {
    let ctx = Box::new(TapCallbackCtx {
        shared: shared.clone(),
        tap_port: AtomicPtr::new(null_mut()),
        origin: Instant::now(),
    });
    let ctx_ptr = (&*ctx as *const TapCallbackCtx).cast::<c_void>().cast_mut();
    let mask = (1u64 << K_CG_EVENT_KEY_DOWN)
        | (1u64 << K_CG_EVENT_KEY_UP)
        | (1u64 << K_CG_EVENT_FLAGS_CHANGED);

    // Prefer `kCGHIDEventTap` (intercepts before WindowServer symbolic hotkeys including Cmd+Tab &
    // Mission Control), falling back to `kCGSessionEventTap` if unavailable.
    // SAFETY: Creating an active intercepting `CGEventTap` with valid callback & context pointer.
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
                K_CG_SESSION_EVENT_TAP,
                K_CG_HEAD_INSERT_EVENT_TAP,
                K_CG_EVENT_TAP_OPTION_DEFAULT,
                mask,
                tap_callback,
                ctx_ptr,
            )
        } else {
            primary
        }
    };
    if tap.is_null() {
        shared.running.store(false, Ordering::Release);
        let _ = ready_tx.send(false);
        return;
    }
    ctx.tap_port.store(tap, Ordering::Release);

    // SAFETY: Creating a run-loop source for valid `CFMachPortRef` `tap`.
    let source = unsafe { CFMachPortCreateRunLoopSource(null_mut(), tap, 0) };
    if source.is_null() {
        // SAFETY: Releasing `tap` on source-creation failure.
        unsafe {
            CFMachPortInvalidate(tap);
            CFRelease(tap);
        }
        shared.running.store(false, Ordering::Release);
        let _ = ready_tx.send(false);
        return;
    }

    // SAFETY: Retaining `tap` and `CFRunLoopGetCurrent()` for cross-thread stop and running loop.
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

    let _ = ready_tx.send(true);
    if shared.running.load(Ordering::Acquire) {
        // SAFETY: Runs this thread's `CFRunLoop` until `CFRunLoopStop`.
        unsafe { CFRunLoopRun() };
    }
    shared.running.store(false, Ordering::Release);
    shared.release_stored_handles();

    // SAFETY: Cleaning up CF run-loop source and mach port before `ctx` drops.
    unsafe {
        CFRunLoopRemoveSource(rl, source, kCFRunLoopCommonModes);
        CFMachPortInvalidate(tap);
        CFRelease(source);
        CFRelease(tap);
    }
    drop(ctx);
}

pub struct NativeShortcutGrabController {
    shared: Arc<SharedTapState>,
    thread: Option<JoinHandle<()>>,
    was_active_webview: Option<String>,
}

impl NativeShortcutGrabController {
    pub fn new(proxy: EventLoopProxy<DesktopUiCmd>) -> Self {
        Self {
            shared: Arc::new(SharedTapState {
                running: AtomicBool::new(false),
                escape_listen: AtomicBool::new(false),
                active_grab: AtomicBool::new(false),
                has_swallowed: AtomicBool::new(false),
                target_webview_id: Mutex::new(None),
                engine: Mutex::new(ShortcutGrabEngine::new(GrabPlatform::Macos)),
                run_loop: Mutex::new(None),
                mach_port: Mutex::new(None),
                proxy,
            }),
            thread: None,
            was_active_webview: None,
        }
    }

    fn ensure_tap_started(&mut self) -> bool {
        if self.thread.is_some() && self.shared.running.load(Ordering::Acquire) {
            return true;
        }
        self.stop_thread_only();
        self.shared.running.store(true, Ordering::Release);
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_shared = self.shared.clone();
        let Ok(handle) = std::thread::Builder::new()
            .name("iwr-shortcut-grab-tap".to_string())
            .spawn(move || run_tap_thread(thread_shared, ready_tx))
        else {
            self.shared.running.store(false, Ordering::Release);
            return false;
        };
        let ok = ready_rx
            .recv_timeout(Duration::from_millis(500))
            .unwrap_or(false);
        if ok {
            self.thread = Some(handle);
            true
        } else {
            self.shared.stop_and_release_handles();
            let _ = handle.join();
            false
        }
    }

    fn stop_thread_only(&mut self) {
        self.shared.stop_and_release_handles();
        if let Some(handle) = self.thread.take() {
            if std::thread::current().id() != handle.thread().id() {
                let _ = handle.join();
            }
        }
    }

    pub fn sync_target(
        &mut self,
        webview_id: Option<&str>,
        _window_handle: isize,
        escape_listen: bool,
        active_grab: bool,
    ) -> SyncTargetResult {
        let prev_active = self.was_active_webview.clone();
        let target_changed = prev_active.as_deref() != webview_id;

        let mut reset_webview_id = None;
        if let Some(prev_id) = prev_active {
            if target_changed || !active_grab {
                let had_keys = {
                    let mut eng = self.shared.engine.lock().unwrap_or_else(|e| e.into_inner());
                    eng.reset()
                };
                self.shared.has_swallowed.store(false, Ordering::Release);
                if had_keys {
                    reset_webview_id = Some(prev_id);
                }
            }
        }

        let Some(wid) = webview_id else {
            self.shared.escape_listen.store(false, Ordering::Release);
            self.shared.active_grab.store(false, Ordering::Release);
            *self
                .shared
                .target_webview_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.was_active_webview = None;
            return SyncTargetResult {
                active: false,
                permission_missing: !iwr_host::macos_accessibility_permitted(),
                platform_supported: true,
                reset_webview_id,
            };
        };

        if !escape_listen {
            self.shared.escape_listen.store(false, Ordering::Release);
            self.shared.active_grab.store(false, Ordering::Release);
            *self
                .shared
                .target_webview_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(wid.to_string());
            self.was_active_webview = None;
            return SyncTargetResult {
                active: false,
                permission_missing: !iwr_host::macos_accessibility_permitted(),
                platform_supported: true,
                reset_webview_id,
            };
        }

        if !iwr_host::macos_accessibility_permitted() {
            self.stop_thread_only();
            self.was_active_webview = None;
            return SyncTargetResult {
                active: false,
                permission_missing: true,
                platform_supported: true,
                reset_webview_id,
            };
        }

        if !self.ensure_tap_started() {
            self.was_active_webview = None;
            return SyncTargetResult {
                active: false,
                permission_missing: true,
                platform_supported: true,
                reset_webview_id,
            };
        }

        *self
            .shared
            .target_webview_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(wid.to_string());
        self.shared.escape_listen.store(true, Ordering::Release);
        self.shared
            .active_grab
            .store(active_grab, Ordering::Release);
        self.was_active_webview = active_grab.then(|| wid.to_string());

        SyncTargetResult {
            active: active_grab,
            permission_missing: false,
            platform_supported: true,
            reset_webview_id,
        }
    }

    pub fn stop(&mut self) {
        self.was_active_webview = None;
        self.stop_thread_only();
    }
}

impl Drop for NativeShortcutGrabController {
    fn drop(&mut self) {
        self.stop();
    }
}
