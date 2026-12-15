use std::ffi::{c_char, c_void, CStr};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use iwr_input::InputBackend;

use super::ScreenLockStatus;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_IOPM_USER_ACTIVE_LOCAL: u32 = 0;
const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;
const CG_EVENT_MOUSE_MOVED: u32 = 5;
const CG_MOUSE_EVENT_DELTA_X: u32 = 4;
const CG_MOUSE_EVENT_DELTA_Y: u32 = 5;
const CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
const K_VK_RETURN: u16 = 0x24;
const K_VK_SPACE: u16 = 0x31;
const K_VK_DELETE: u16 = 0x33;
const K_VK_RIGHT_ARROW: u16 = 0x7c;
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(120);
const LOCK_POLL_TIMEOUT: Duration = Duration::from_millis(5500);

static KEEP_AWAKE_ASSERTION: Mutex<Option<u32>> = Mutex::new(None);
static WAKE_ACTIVITY_ASSERTION: Mutex<u32> = Mutex::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
    fn CGDisplayIsBuiltin(display: u32) -> u32;
    fn CGDisplayVendorNumber(display: u32) -> u32;
    fn CGDisplayModelNumber(display: u32) -> u32;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
    fn CGEventCreateMouseEvent(
        source: *const c_void,
        mouse_type: u32,
        position: CGPoint,
        button: u32,
    ) -> *mut c_void;
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPMAssertionDeclareUserActivity(
        assertion_name: *const c_void,
        user_type: u32,
        assertion_id: *mut u32,
    ) -> i32;
    fn IOPMAssertionCreateWithName(
        assertion_type: *const c_void,
        assertion_level: u32,
        assertion_name: *const c_void,
        assertion_id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(assertion_id: u32) -> i32;
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(main_port: u32, matching: *const c_void) -> u32;
    fn IORegistryEntrySetCFProperty(
        entry: u32,
        property_name: *const c_void,
        property: *const c_void,
    ) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanFalse: *const c_void;
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFDictionaryGetValue(the_dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
}

struct CfGuard(*const c_void);

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is an owned CoreFoundation object from Create/Copy.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_str(s: &CStr) -> Option<CfGuard> {
    // SAFETY: `s` is a valid NUL-terminated C string.
    let ptr = unsafe { CFStringCreateWithCString(null(), s.as_ptr(), K_CF_STRING_ENCODING_UTF8) };
    (!ptr.is_null()).then_some(CfGuard(ptr))
}

pub(super) fn detect_status(allow_remote_unlock: bool) -> ScreenLockStatus {
    let trusted = iwr_input::macos_accessibility_permitted();
    // SAFETY: Queries current Quartz session dictionary and releases retained dictionary.
    let locked = unsafe {
        let dict_ptr = CGSessionCopyCurrentDictionary();
        if dict_ptr.is_null() {
            false
        } else {
            let _dict = CfGuard(dict_ptr);
            let Some(key) = cf_str(c"CGSSessionScreenIsLocked") else {
                return ScreenLockStatus {
                    locked: false,
                    can_unlock: allow_remote_unlock && trusted,
                    requires_service: None,
                };
            };
            let val = CFDictionaryGetValue(dict_ptr, key.0);
            !val.is_null() && CFGetTypeID(val) == CFBooleanGetTypeID() && CFBooleanGetValue(val)
        }
    };
    ScreenLockStatus {
        locked,
        can_unlock: allow_remote_unlock && trusted,
        requires_service: None,
    }
}

pub(super) fn lock_now(input: &dyn InputBackend) {
    type SacLockFn = unsafe extern "C" fn();
    static SAC_LOCK_FN: OnceLock<Option<SacLockFn>> = OnceLock::new();

    // SAFETY: [Category 8 — FFI Boundary UB] Opens Apple's private `login.framework` once with
    // `RTLD_LAZY` and resolves `SACLockScreenImmediate` (`unsafe extern "C" fn()`), which takes
    // no arguments and returns void.
    let func = *SAC_LOCK_FN.get_or_init(|| unsafe {
        let handle = libc::dlopen(
            c"/System/Library/PrivateFrameworks/login.framework/Versions/A/login".as_ptr(),
            libc::RTLD_LAZY,
        );
        if handle.is_null() {
            return None;
        }
        let sym = libc::dlsym(handle, c"SACLockScreenImmediate".as_ptr());
        if sym.is_null() {
            if libc::dlclose(handle) != 0 {
                eprintln!("[iwr-host] dlclose failed for login.framework");
            }
            return None;
        }
        Some(core::mem::transmute::<*mut c_void, SacLockFn>(sym))
    });

    if let Some(lock_fn) = func {
        // SAFETY: `SACLockScreenImmediate` takes no arguments and locks the current GUI session.
        unsafe { lock_fn() };
    } else {
        input.special(iwr_protocol::SpecialAction::LockScreen);
    }
}

pub(crate) fn should_wake_physical_displays(displays: &[(u32, bool, bool)]) -> bool {
    let mut physical_count = 0usize;
    for &(_cg_id, is_virtual, is_asleep) in displays {
        if !is_virtual {
            physical_count += 1;
            if is_asleep {
                return true;
            }
        }
    }
    physical_count == 0
}

pub(super) fn is_display_asleep() -> bool {
    let mut displays = [0u32; 32];
    let mut count: u32 = 0;
    // SAFETY: [Category 8 — FFI Boundary UB] `displays` provides 32 `CGDirectDisplayID` slots
    // matching `max_displays = 32`, and `count` is a valid aligned `u32` out-pointer.
    let rc = unsafe { CGGetActiveDisplayList(32, displays.as_mut_ptr(), &mut count) };
    if rc != 0 {
        // SAFETY: [Category 8 — FFI Boundary UB] `CGMainDisplayID` and `CGDisplayIsAsleep` take value IDs.
        return unsafe { CGDisplayIsAsleep(CGMainDisplayID()) != 0 };
    }
    let len = usize::try_from(count)
        .unwrap_or(displays.len())
        .min(displays.len());
    let mut classified = Vec::with_capacity(len);
    for (idx, &id) in displays[..len].iter().enumerate() {
        // SAFETY: [Category 8 — FFI Boundary UB] CoreGraphics display property queries take a valid
        // active `CGDirectDisplayID` by value.
        let (builtin, vendor_id, model_id, asleep) = unsafe {
            (
                CGDisplayIsBuiltin(id) != 0,
                CGDisplayVendorNumber(id),
                CGDisplayModelNumber(id),
                CGDisplayIsAsleep(id) != 0,
            )
        };
        let (_label, is_virtual) = iwr_capture::classify_macos_display_with_model(
            id, idx, builtin, vendor_id, model_id, None,
        );
        classified.push((id, is_virtual, asleep));
    }
    should_wake_physical_displays(&classified)
}

fn declare_wake_user_activity() {
    let Some(name) = cf_str(c"iwRemote.WakeActivity") else {
        return;
    };
    let mut guard = WAKE_ACTIVITY_ASSERTION
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut id = *guard;
    // SAFETY: [Category 8 — FFI Boundary UB] `name.0` is a valid non-null CFStringRef and
    // `id` is a stack `IOPMAssertionID` reused across calls per `IOPMLib.h`.
    let rc = unsafe { IOPMAssertionDeclareUserActivity(name.0, K_IOPM_USER_ACTIVE_LOCAL, &mut id) };
    if rc == 0 && id != 0 {
        *guard = id;
    } else if rc != 0 {
        eprintln!("[iwr-host] IOPMAssertionDeclareUserActivity failed with code {rc}");
    }
}

fn release_wake_user_activity() {
    let wake_id = {
        let mut guard = WAKE_ACTIVITY_ASSERTION
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *guard, 0)
    };
    if wake_id != 0 {
        // SAFETY: [Category 8 — FFI Boundary UB] `wake_id` was obtained from
        // `IOPMAssertionDeclareUserActivity` and is released once here.
        let rc = unsafe { IOPMAssertionRelease(wake_id) };
        if rc != 0 {
            eprintln!("[iwr-host] IOPMAssertionRelease({wake_id}) failed with code {rc}");
        }
    }
}

fn poke_display_wrangler() {
    let Some(req_idle_key) = cf_str(c"IORequestIdle") else {
        return;
    };
    // SAFETY: [Category 8 — FFI Boundary UB] `c"IODisplayWrangler"` is a valid NUL-terminated
    // C string; `IOServiceGetMatchingService` consumes one reference to the returned dictionary.
    let matching = unsafe { IOServiceMatching(c"IODisplayWrangler".as_ptr()) };
    if matching.is_null() {
        return;
    }
    // SAFETY: [Category 8 — FFI Boundary UB] `matching` is a non-null dictionary created by
    // `IOServiceMatching` and its ownership transfers into `IOServiceGetMatchingService`.
    let entry = unsafe { IOServiceGetMatchingService(0, matching) };
    if entry != 0 {
        // SAFETY: [Category 8 — FFI Boundary UB] `entry` is a valid `io_service_t` object,
        // `req_idle_key.0` is a valid `CFStringRef`, and `kCFBooleanFalse` is CoreFoundation's
        // static false singleton; `entry` is released immediately afterwards.
        unsafe {
            let _ = IORegistryEntrySetCFProperty(entry, req_idle_key.0, kCFBooleanFalse);
            let _ = IOObjectRelease(entry);
        }
    }
}

fn post_mouse_wake_nudge() {
    // SAFETY: [Category 8 — FFI Boundary UB] Queries current cursor via CoreGraphics and posts a
    // +1px/-1px relative mouse move nudge to `kCGHIDEventTap`, releasing every retained `CGEventRef`.
    unsafe {
        let cur_ev = CGEventCreate(null());
        let pt = if !cur_ev.is_null() {
            let p = CGEventGetLocation(cur_ev);
            CFRelease(cur_ev);
            p
        } else {
            CGPoint { x: 100.0, y: 100.0 }
        };
        let nudged = CGPoint {
            x: pt.x + 1.0,
            y: pt.y,
        };
        for (target, dx) in [(nudged, 1i64), (pt, -1i64)] {
            let ev = CGEventCreateMouseEvent(null(), CG_EVENT_MOUSE_MOVED, target, 0);
            if !ev.is_null() {
                CGEventSetIntegerValueField(ev, CG_MOUSE_EVENT_DELTA_X, dx);
                CGEventSetIntegerValueField(ev, CG_MOUSE_EVENT_DELTA_Y, 0);
                CGEventSetIntegerValueField(
                    ev,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    iwr_input::IWR_INJECTED_EVENT_MAGIC,
                );
                CGEventPost(CG_HID_EVENT_TAP, ev);
                CFRelease(ev);
            }
        }
    }
}

pub(super) fn wake_display() {
    declare_wake_user_activity();
    poke_display_wrangler();

    if let Ok(mut child) = Command::new("/usr/bin/caffeinate")
        .args(["-u", "-t", "5"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Err(err) = std::thread::Builder::new()
            .name("iwr-caffeinate-reap".to_string())
            .spawn(move || {
                if let Err(wait_err) = child.wait() {
                    eprintln!("[iwr-host] caffeinate wait failed: {wait_err}");
                }
            })
        {
            eprintln!("[iwr-host] failed to spawn caffeinate reaper thread: {err}");
        }
    }

    post_mouse_wake_nudge();

    std::thread::sleep(Duration::from_millis(180));
    if is_display_asleep() {
        poke_display_wrangler();
        declare_wake_user_activity();
        post_mouse_wake_nudge();
    }
}

pub(super) fn set_session_keep_awake(active: bool) {
    let release_keep_awake = {
        let mut guard = KEEP_AWAKE_ASSERTION
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if active {
            if guard.is_some() {
                return;
            }
            let Some(cf_type) = cf_str(c"PreventUserIdleDisplaySleep") else {
                return;
            };
            let Some(cf_name) = cf_str(c"iwRemote.ActiveSession") else {
                return;
            };
            let mut id: u32 = 0;
            // SAFETY: [Category 8 — FFI Boundary UB] Both CFStringRefs are non-null and `id` is stack `u32`.
            let rc = unsafe {
                IOPMAssertionCreateWithName(
                    cf_type.0,
                    K_IOPM_ASSERTION_LEVEL_ON,
                    cf_name.0,
                    &mut id,
                )
            };
            if rc == 0 && id != 0 {
                *guard = Some(id);
            }
            return;
        }
        guard.take()
    };
    if let Some(id) = release_keep_awake {
        // SAFETY: [Category 8 — FFI Boundary UB] `id` was obtained from `IOPMAssertionCreateWithName`.
        let rc = unsafe { IOPMAssertionRelease(id) };
        if rc != 0 {
            eprintln!("[iwr-host] IOPMAssertionRelease({id}) failed with code {rc}");
        }
    }
    release_wake_user_activity();
}

pub(super) fn attempt_unlock_os(
    password: &str,
    allow_remote_unlock: bool,
    _input: &dyn InputBackend,
) -> bool {
    let was_asleep = is_display_asleep();
    wake_display();
    if was_asleep {
        let wake_deadline = Instant::now() + Duration::from_millis(1800);
        while is_display_asleep() && Instant::now() < wake_deadline {
            std::thread::sleep(Duration::from_millis(80));
        }
        std::thread::sleep(Duration::from_millis(380));
    } else {
        std::thread::sleep(Duration::from_millis(250));
    }

    // Expand collapsed Touch ID / "Enter Password" pill if collapsed, or insert 1 char if focused.
    iwr_input::macos::post_private_key_tap(K_VK_SPACE, 0, false);
    std::thread::sleep(Duration::from_millis(220));

    // Move caret to end and delete the wake space plus any prior partial text (`Cmd+A` beeps in loginwindow).
    iwr_input::macos::post_private_key_tap(K_VK_RIGHT_ARROW, 0, false);
    let clear_count = password.chars().count().saturating_add(16).clamp(36, 96);
    for _ in 0..clear_count {
        iwr_input::macos::post_private_key_tap(K_VK_DELETE, 0, false);
        std::thread::sleep(Duration::from_millis(3));
    }
    std::thread::sleep(Duration::from_millis(50));

    iwr_input::macos::type_password_for_unlock(password);
    std::thread::sleep(Duration::from_millis(80));

    iwr_input::macos::post_private_key_tap(K_VK_RETURN, 0, false);

    let deadline = Instant::now() + LOCK_POLL_TIMEOUT;
    loop {
        std::thread::sleep(LOCK_POLL_INTERVAL);
        if !detect_status(allow_remote_unlock).locked {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
    }
}
