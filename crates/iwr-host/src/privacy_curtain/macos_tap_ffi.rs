/// Returns `true` iff the `CGEvent` originated from physical HID hardware
/// (neither tagged by `iwr-input`, nor originating from a non-zero user-space PID).
pub(crate) fn is_physical_hid_event(user_data: i64, unix_pid: i64) -> bool {
    user_data != iwr_input::IWR_INJECTED_EVENT_MAGIC && unix_pid == 0
}

/// Returns `true` iff the `CGEvent` represents a fresh physical Escape key press/release
/// (neither tagged by `iwr-input`, nor originating from a non-zero user-space PID, nor auto-repeat).
pub(crate) fn is_physical_esc_event(user_data: i64, unix_pid: i64, autorepeat: i64) -> bool {
    is_physical_hid_event(user_data, unix_pid) && autorepeat == 0
}

#[cfg(target_os = "macos")]
pub(super) mod ffi {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    pub(crate) const K_CG_HID_EVENT_TAP: u32 = 0;
    pub(crate) const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    pub(crate) const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;
    pub(crate) const K_CG_EVENT_TAP_OPTION_LISTEN_ONLY: u32 = 1;
    pub(crate) const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
    pub(crate) const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
    pub(crate) const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
    pub(crate) const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
    pub(crate) const K_CG_EVENT_KEY_DOWN: u32 = 10;
    pub(crate) const K_CG_EVENT_KEY_UP: u32 = 11;
    pub(crate) const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
    pub(crate) const K_CG_EVENT_SCROLL_WHEEL: u32 = 22;
    pub(crate) const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
    pub(crate) const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
    pub(crate) const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: u32 = 0xFFFF_FFFF;
    pub(crate) const K_CG_KEYBOARD_EVENT_AUTOREPEAT: u32 = 8;
    pub(crate) const K_CG_KEYBOARD_EVENT_KEYCODE: u32 = 9;
    pub(crate) const K_CG_EVENT_SOURCE_UNIX_PROCESS_ID: u32 = 41;
    pub(crate) const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
    pub(crate) const MACOS_VK_ESCAPE: i64 = 0x35;
    pub(crate) const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
    pub(crate) const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;

    pub(crate) type CGEventTapCallBack = unsafe extern "C" fn(
        proxy: *mut c_void,
        event_type: u32,
        event: *mut c_void,
        user_info: *mut c_void,
    ) -> *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        pub(crate) fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: CGEventTapCallBack,
            user_info: *mut c_void,
        ) -> *mut c_void;
        pub(crate) fn CGEventTapEnable(tap: *mut c_void, enable: bool);
        pub(crate) fn CGEventGetIntegerValueField(event: *const c_void, field: u32) -> i64;
        pub(crate) fn CGEventGetFlags(event: *const c_void) -> u64;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        pub(crate) static kCFRunLoopCommonModes: *const c_void;
        pub(crate) fn CFRetain(cf: *const c_void) -> *const c_void;
        pub(crate) fn CFRelease(cf: *const c_void);
        pub(crate) fn CFMachPortCreateRunLoopSource(
            allocator: *const c_void,
            port: *mut c_void,
            order: isize,
        ) -> *mut c_void;
        pub(crate) fn CFMachPortInvalidate(port: *mut c_void);
        pub(crate) fn CFRunLoopGetCurrent() -> *mut c_void;
        pub(crate) fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
        pub(crate) fn CFRunLoopRemoveSource(
            rl: *mut c_void,
            source: *mut c_void,
            mode: *const c_void,
        );
        pub(crate) fn CFRunLoopRun();
        pub(crate) fn CFRunLoopStop(rl: *mut c_void);
        pub(crate) fn CFRunLoopWakeUp(rl: *mut c_void);
    }

    pub(crate) struct SendPtr(pub(crate) *mut c_void);

    // SAFETY: [Category 9 — Send/Sync] `SendPtr` wraps retained CoreFoundation `CFRunLoopRef` or
    // `CFMachPortRef` pointers whose shutdown functions (`CFRunLoopStop`, `CFRunLoopWakeUp`,
    // `CGEventTapEnable`) are thread-safe and guarded by `Mutex<Option<SendPtr>>`.
    unsafe impl Send for SendPtr {}

    pub(crate) struct TapShared {
        pub(crate) active: AtomicBool,
        pub(crate) tap_active: Arc<AtomicBool>,
        pub(crate) run_loop: Mutex<Option<SendPtr>>,
        pub(crate) mach_port: Mutex<Option<SendPtr>>,
    }

    impl TapShared {
        pub(crate) fn stop_and_release_handles(&self) {
            self.active.store(false, Ordering::Release);
            if let Some(port) = self
                .mach_port
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                // SAFETY: [Category 3/8 — FFI] `port.0` was `CFRetain`ed before storing into `mach_port`.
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
                // SAFETY: [Category 3/8 — FFI] `rl.0` was `CFRetain`ed before storing into `run_loop`.
                unsafe {
                    CFRunLoopStop(rl.0);
                    CFRunLoopWakeUp(rl.0);
                    CFRelease(rl.0);
                }
            }
        }

        pub(crate) fn release_stored_handles(&self) {
            if let Some(port) = self
                .mach_port
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                // SAFETY: [Category 12 — Resource] Releasing retained `mach_port` reference.
                unsafe { CFRelease(port.0) };
            }
            if let Some(rl) = self
                .run_loop
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                // SAFETY: [Category 12 — Resource] Releasing retained `run_loop` reference.
                unsafe { CFRelease(rl.0) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_physical_esc_event;

    #[test]
    fn physical_esc_filter_accepts_hid_events_and_rejects_injected_pid_and_autorepeat() {
        assert!(is_physical_esc_event(0, 0, 0));
        assert!(!is_physical_esc_event(
            iwr_input::IWR_INJECTED_EVENT_MAGIC,
            0,
            0
        ));
        assert!(!is_physical_esc_event(0, 4242, 0));
        assert!(!is_physical_esc_event(
            iwr_input::IWR_INJECTED_EVENT_MAGIC,
            4242,
            0
        ));
        assert!(!is_physical_esc_event(0, 0, 1));
    }
}
