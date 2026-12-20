// UNVERIFIED-ON-MACOS: CoreGraphics CGEvent input injection FFI.
#[path = "macos_ascii.rs"]
mod macos_ascii;

use std::ffi::{c_char, c_void};
use std::ptr::{addr_of, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use crate::keymap::{
    dom_code_to_macos, segment_text, truncate_text_chars, TextSegment, MAX_TYPE_TEXT_CHARS,
};
use crate::{
    is_macos_modifier_code, macos_pen::MacosPenInjector, DisplayBounds, InputBackend,
    MacClickTracker, MacModifierFlags, PenSample, WheelAccumulator,
};

pub(crate) const CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
pub(crate) const CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
pub(crate) const CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
pub(crate) const CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
pub(crate) const CG_EVENT_MOUSE_MOVED: u32 = 5;
pub(crate) const CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
pub(crate) const CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
const CG_EVENT_FLAGS_CHANGED: u32 = 12;
const CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

const CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const CG_MOUSE_EVENT_DELTA_X: u32 = 4;
const CG_MOUSE_EVENT_DELTA_Y: u32 = 5;
const CG_SCROLL_UNIT_PIXEL: u32 = 0;
const CG_HID_EVENT_TAP: u32 = 0;
const CG_EVENT_SOURCE_STATE_PRIVATE: i32 = -1;
const CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE: i32 = 1;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
const K_VK_SHIFT: u16 = 0x38;
const K_VK_NON_ASCII_UNICODE_FALLBACK: u16 = 0x00;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CGPoint {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventSourceSetUserData(source: *mut c_void, user_data: i64);
    pub(crate) fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
    pub(crate) fn CGEventCreateMouseEvent(
        source: *const c_void,
        mouse_type: u32,
        position: CGPoint,
        button: u32,
    ) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *const c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    pub(crate) fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    pub(crate) fn CGEventSetDoubleValueField(event: *mut c_void, field: u32, value: f64);
    pub(crate) fn CGEventSetFlags(event: *mut c_void, flags: u64);
    pub(crate) fn CGEventSetType(event: *mut c_void, event_type: u32);
    fn CGEventKeyboardSetUnicodeString(
        event: *mut c_void,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventPost(tap: u32, event: *mut c_void);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    fn CFRelease(cf: *const c_void);
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
}

pub fn accessibility_permitted() -> bool {
    // SAFETY: [Category 8 — FFI Boundary UB] `AXIsProcessTrusted` takes no arguments and returns
    // macOS `Boolean` (`unsigned char` / `u8`), avoiding invalid Rust `bool` discriminant UB.
    unsafe { AXIsProcessTrusted() != 0 }
}

pub fn request_accessibility() -> bool {
    // SAFETY: [Category 8 — FFI Boundary UB] Builds a 1-entry CFDictionary
    // `{ AXTrustedCheckOptionPrompt: true }`, queries `AXIsProcessTrustedWithOptions` as `u8`,
    // and releases all +1 retained CF objects cleanly.
    unsafe {
        let key = CFStringCreateWithCString(
            null(),
            c"AXTrustedCheckOptionPrompt".as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        );
        if key.is_null() {
            return AXIsProcessTrusted() != 0;
        }
        let keys = [key];
        let values = [kCFBooleanTrue];
        let opts = CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            addr_of!(kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
            addr_of!(kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
        );
        let trusted = if opts.is_null() {
            AXIsProcessTrusted() != 0
        } else {
            let res = AXIsProcessTrustedWithOptions(opts) != 0;
            CFRelease(opts);
            res
        };
        CFRelease(key);
        trusted
    }
}

pub(crate) struct EventSourceGuard(*mut c_void);

// SAFETY: `CGEventSourceRef` is an immutable, reference-counted CoreFoundation object safe to share
// across threads when passed read-only into `CGEventCreate*` functions.
unsafe impl Send for EventSourceGuard {}
unsafe impl Sync for EventSourceGuard {}

impl EventSourceGuard {
    fn with_state(state_id: i32) -> Self {
        // SAFETY: [Category 8 — FFI Boundary UB] `state_id` is a valid CoreGraphics source state ID
        // (`kCGEventSourceStatePrivate = -1` or `kCGEventSourceStateHIDSystemState = 1`); when non-null,
        // `ptr` is a +1 retained `CGEventSourceRef` tagged with `IWR_INJECTED_EVENT_MAGIC`.
        let ptr = unsafe {
            let ptr = CGEventSourceCreate(state_id);
            if !ptr.is_null() {
                CGEventSourceSetUserData(ptr, crate::IWR_INJECTED_EVENT_MAGIC);
            }
            ptr
        };
        Self(ptr)
    }

    pub(crate) fn hid() -> Self {
        Self::with_state(CG_EVENT_SOURCE_STATE_HID_SYSTEM_STATE)
    }

    fn private() -> Self {
        Self::with_state(CG_EVENT_SOURCE_STATE_PRIVATE)
    }

    pub(crate) fn as_ptr(&self) -> *const c_void {
        self.0.cast_const()
    }
}

impl Drop for EventSourceGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was obtained from `CGEventSourceCreate` and is uniquely owned here.
            unsafe { CFRelease(self.0) };
            self.0 = null_mut();
        }
    }
}

pub struct MacosInputBackend {
    source: EventSourceGuard,
    pen: MacosPenInjector,
    held_buttons: AtomicU8,
    caps_lock_toggled: AtomicBool,
    last_pos: Mutex<Option<CGPoint>>,
    click_tracker: Mutex<MacClickTracker>,
    modifiers: Mutex<MacModifierFlags>,
    wheel_acc: Mutex<WheelAccumulator>,
}

impl Default for MacosInputBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MacosInputBackend {
    pub fn new() -> Self {
        Self {
            source: EventSourceGuard::hid(),
            pen: MacosPenInjector::new(),
            held_buttons: AtomicU8::new(0),
            caps_lock_toggled: AtomicBool::new(false),
            last_pos: Mutex::new(None),
            click_tracker: Mutex::new(MacClickTracker::new()),
            modifiers: Mutex::new(MacModifierFlags::new()),
            wheel_acc: Mutex::new(WheelAccumulator::new()),
        }
    }

    fn emit_caps_lock_tap(&self) {
        let Some(vk) = dom_code_to_macos("CapsLock") else {
            return;
        };
        let flags = self.current_flags();
        post_keyboard_event(
            self.source.as_ptr(),
            KeyEventSpec {
                vk,
                down: true,
                flags,
                is_modifier: true,
            },
            None,
        );
        post_keyboard_event(
            self.source.as_ptr(),
            KeyEventSpec {
                vk,
                down: false,
                flags,
                is_modifier: true,
            },
            None,
        );
    }

    fn current_flags(&self) -> u64 {
        self.modifiers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flags()
    }

    fn post_mouse_motion(&self, pt: CGPoint, delta: Option<(i32, i32)>) {
        {
            let mut last = self.last_pos.lock().unwrap_or_else(|e| e.into_inner());
            *last = Some(pt);
        }
        let mask = self.held_buttons.load(Ordering::Acquire);
        let (ev_type, cg_btn) = motion_event_type_and_button(mask);
        let flags = self.current_flags();
        let drag_click_state = held_drag_button(mask).map(|btn| {
            self.click_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .click_state_for_button(btn)
        });
        unsafe {
            let ev = CGEventCreateMouseEvent(self.source.as_ptr(), ev_type, pt, cg_btn);
            if !ev.is_null() {
                if let Some((dx, dy)) = delta {
                    CGEventSetIntegerValueField(ev, CG_MOUSE_EVENT_DELTA_X, i64::from(dx));
                    CGEventSetIntegerValueField(ev, CG_MOUSE_EVENT_DELTA_Y, i64::from(dy));
                }
                if let Some(click_state) = drag_click_state {
                    CGEventSetIntegerValueField(ev, CG_MOUSE_EVENT_CLICK_STATE, click_state);
                }
                CGEventSetFlags(ev, flags);
                post_and_release(ev);
            }
        }
    }
}

fn motion_event_type_and_button(mask: u8) -> (u32, u32) {
    if (mask & (1 << 0)) != 0 {
        (CG_EVENT_LEFT_MOUSE_DRAGGED, 0)
    } else if (mask & (1 << 2)) != 0 {
        (CG_EVENT_RIGHT_MOUSE_DRAGGED, 1)
    } else if (mask & (1 << 1)) != 0 {
        (CG_EVENT_OTHER_MOUSE_DRAGGED, 2)
    } else if (mask & (1 << 3)) != 0 {
        (CG_EVENT_OTHER_MOUSE_DRAGGED, 3)
    } else if (mask & (1 << 4)) != 0 {
        (CG_EVENT_OTHER_MOUSE_DRAGGED, 4)
    } else {
        (CG_EVENT_MOUSE_MOVED, 0)
    }
}

fn held_drag_button(mask: u8) -> Option<u8> {
    if (mask & (1 << 0)) != 0 {
        Some(0)
    } else if (mask & (1 << 2)) != 0 {
        Some(2)
    } else if (mask & (1 << 1)) != 0 {
        Some(1)
    } else if (mask & (1 << 3)) != 0 {
        Some(3)
    } else if (mask & (1 << 4)) != 0 {
        Some(4)
    } else {
        None
    }
}

fn current_cursor_location() -> CGPoint {
    unsafe {
        let ev = CGEventCreate(null());
        if ev.is_null() {
            return CGPoint { x: 0.0, y: 0.0 };
        }
        let pt = CGEventGetLocation(ev);
        CFRelease(ev);
        pt
    }
}

pub(crate) fn post_and_release(ev: *mut c_void) {
    if ev.is_null() {
        return;
    }
    // SAFETY: [Category 8 — FFI Boundary UB] `ev` is a non-null owned `CGEventRef`; stamping
    // `kCGEventSourceUserData` before posting at `kCGHIDEventTap` lets local event taps
    // distinguish synthetic remote input from physical HID hardware.
    unsafe {
        CGEventSetIntegerValueField(
            ev,
            K_CG_EVENT_SOURCE_USER_DATA,
            crate::IWR_INJECTED_EVENT_MAGIC,
        );
        CGEventPost(CG_HID_EVENT_TAP, ev);
        CFRelease(ev);
    }
}

impl InputBackend for MacosInputBackend {
    fn move_abs(&self, x: i32, y: i32, _virtual_bounds: DisplayBounds) {
        let pt = CGPoint {
            x: f64::from(x),
            y: f64::from(y),
        };
        self.post_mouse_motion(pt, None);
    }

    fn move_rel(&self, dx: i32, dy: i32) {
        let cur = current_cursor_location();
        let next = CGPoint {
            x: cur.x + f64::from(dx),
            y: cur.y + f64::from(dy),
        };
        self.post_mouse_motion(next, Some((dx, dy)));
    }

    fn move_rel_clamped(
        &self,
        dx: i32,
        dy: i32,
        clamp_bounds: Option<DisplayBounds>,
        _virtual_bounds: DisplayBounds,
    ) {
        let Some(cb) = clamp_bounds.filter(|b| b.width > 0 && b.height > 0) else {
            self.move_rel(dx, dy);
            return;
        };
        let cur = current_cursor_location();
        let cur_x = if cur.x.is_finite() {
            cur.x
                .round()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        } else {
            cb.x
        };
        let cur_y = if cur.y.is_finite() {
            cur.y
                .round()
                .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        } else {
            cb.y
        };
        let (sx, sy) = crate::clamp_point_to_bounds(cur_x, cur_y, cb);
        let (nx, ny) = crate::clamp_relative_step(cur_x, cur_y, dx, dy, cb);
        let applied_dx = nx.saturating_sub(sx);
        let applied_dy = ny.saturating_sub(sy);
        self.post_mouse_motion(
            CGPoint {
                x: f64::from(nx),
                y: f64::from(ny),
            },
            Some((applied_dx, applied_dy)),
        );
    }

    fn mouse_button(&self, button: u8, down: bool) {
        let (ev_type, cg_btn) = match (button, down) {
            (0, true) => (CG_EVENT_LEFT_MOUSE_DOWN, 0),
            (0, false) => (CG_EVENT_LEFT_MOUSE_UP, 0),
            (1, true) => (CG_EVENT_OTHER_MOUSE_DOWN, 2),
            (1, false) => (CG_EVENT_OTHER_MOUSE_UP, 2),
            (2, true) => (CG_EVENT_RIGHT_MOUSE_DOWN, 1),
            (2, false) => (CG_EVENT_RIGHT_MOUSE_UP, 1),
            (3, true) => (CG_EVENT_OTHER_MOUSE_DOWN, 3),
            (3, false) => (CG_EVENT_OTHER_MOUSE_UP, 3),
            (4, true) => (CG_EVENT_OTHER_MOUSE_DOWN, 4),
            (4, false) => (CG_EVENT_OTHER_MOUSE_UP, 4),
            _ => return,
        };
        let bit = 1u8 << button;
        if down {
            self.held_buttons.fetch_or(bit, Ordering::AcqRel);
        } else {
            self.held_buttons.fetch_and(!bit, Ordering::AcqRel);
        }
        let pt = {
            let mut last = self.last_pos.lock().unwrap_or_else(|e| e.into_inner());
            *last.get_or_insert_with(current_cursor_location)
        };
        let click_state = {
            let mut tracker = self.click_tracker.lock().unwrap_or_else(|e| e.into_inner());
            if down {
                tracker.on_mouse_down(button, pt.x, pt.y, Instant::now())
            } else {
                tracker.click_state_for_button(button)
            }
        };
        let flags = self.current_flags();
        unsafe {
            let ev = CGEventCreateMouseEvent(self.source.as_ptr(), ev_type, pt, cg_btn);
            if !ev.is_null() {
                CGEventSetIntegerValueField(ev, CG_MOUSE_EVENT_CLICK_STATE, click_state);
                CGEventSetFlags(ev, flags);
                post_and_release(ev);
            }
        }
    }

    fn wheel(&self, dx: i32, dy: i32) {
        let (raw_px, raw_py) = self
            .wheel_acc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .accumulate_scaled(dx, dy, 100, 120);
        let py = raw_py.clamp(-10_000, 10_000);
        let px = (-raw_px).clamp(-10_000, 10_000);
        if px == 0 && py == 0 {
            return;
        }
        let flags = self.current_flags();
        unsafe {
            let ev = CGEventCreateScrollWheelEvent2(
                self.source.as_ptr(),
                CG_SCROLL_UNIT_PIXEL,
                2,
                py,
                px,
                0,
            );
            if !ev.is_null() {
                CGEventSetFlags(ev, flags);
                post_and_release(ev);
            }
        }
    }

    fn key(&self, code: &str, down: bool) {
        let Some(vk) = dom_code_to_macos(code) else {
            return;
        };
        if code == "CapsLock" && down {
            let _ = self.caps_lock_toggled.fetch_nand(true, Ordering::AcqRel);
        }
        let flags = {
            let mut mods = self.modifiers.lock().unwrap_or_else(|e| e.into_inner());
            mods.update(code, down);
            mods.flags_for_key(code)
        };
        unsafe {
            let ev = CGEventCreateKeyboardEvent(self.source.as_ptr(), vk, down);
            if !ev.is_null() {
                CGEventSetFlags(ev, flags);
                if is_macos_modifier_code(code) {
                    CGEventSetType(ev, CG_EVENT_FLAGS_CHANGED);
                }
                post_and_release(ev);
            }
        }
    }

    fn type_text(&self, text: &str) {
        let capped = truncate_text_chars(text, MAX_TYPE_TEXT_CHARS);
        for seg in segment_text(capped) {
            match seg {
                TextSegment::Key(code) => {
                    self.key(code, true);
                    self.key(code, false);
                }
                TextSegment::Text(run) => inject_text_run_private(&run, false),
            }
        }
    }

    fn pen_event(
        &self,
        sample: PenSample,
        _display: DisplayBounds,
        _virtual_bounds: DisplayBounds,
    ) {
        {
            let mut last = self.last_pos.lock().unwrap_or_else(|e| e.into_inner());
            *last = Some(CGPoint {
                x: f64::from(sample.x),
                y: f64::from(sample.y),
            });
        }
        self.pen.inject(sample, self.current_flags());
    }

    fn reset_caps_lock(&self) {
        self.modifiers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_caps_lock();
        if self.caps_lock_toggled.swap(false, Ordering::AcqRel) {
            self.emit_caps_lock_tap();
        }
    }

    fn reset_state(&self) {
        self.pen.reset();
        self.modifiers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset();
        self.click_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset();
        self.held_buttons.store(0, Ordering::Release);
        *self.wheel_acc.lock().unwrap_or_else(|e| e.into_inner()) = WheelAccumulator::new();
        if self.caps_lock_toggled.swap(false, Ordering::AcqRel) {
            self.emit_caps_lock_tap();
        }
    }
}

#[derive(Clone, Copy)]
struct KeyEventSpec {
    vk: u16,
    down: bool,
    flags: u64,
    is_modifier: bool,
}

fn post_keyboard_event(source: *const c_void, spec: KeyEventSpec, unicode: Option<&[u16]>) {
    // SAFETY: [Category 8 — FFI Boundary UB] `source` is either NULL or a valid `CGEventSourceRef`;
    // `unicode` slice pointer/length remain valid for the synchronous `CGEventKeyboardSetUnicodeString` call.
    unsafe {
        let ev = CGEventCreateKeyboardEvent(source, spec.vk, spec.down);
        if !ev.is_null() {
            CGEventSetFlags(ev, spec.flags);
            if spec.is_modifier {
                CGEventSetType(ev, CG_EVENT_FLAGS_CHANGED);
            }
            if let Some(slice) = unicode {
                CGEventKeyboardSetUnicodeString(ev, slice.len(), slice.as_ptr());
            }
            post_and_release(ev);
        }
    }
}

/// Posts a single key down+up tap using an isolated `kCGEventSourceStatePrivate` source
/// so physical hardware modifier/CapsLock state never leaks into synthetic unlock keys.
pub fn post_private_key_tap(vk: u16, flags: u64, is_modifier: bool) {
    let src = EventSourceGuard::private();
    post_keyboard_event(
        src.as_ptr(),
        KeyEventSpec {
            vk,
            down: true,
            flags,
            is_modifier,
        },
        None,
    );
    std::thread::sleep(std::time::Duration::from_millis(4));
    let up_flags = if is_modifier { 0 } else { flags };
    post_keyboard_event(
        src.as_ptr(),
        KeyEventSpec {
            vk,
            down: false,
            flags: up_flags,
            is_modifier,
        },
        None,
    );
}

fn inject_text_run_private(run: &str, paced_for_unlock: bool) {
    let src = EventSourceGuard::private();
    for ch in run.chars() {
        let mut buf = [0u16; 2];
        let slice = ch.encode_utf16(&mut buf);
        if let Some((vk, shift)) = macos_ascii::ascii_to_macos_key(ch) {
            let char_flags = if shift {
                crate::CG_EVENT_FLAG_MASK_SHIFT
            } else {
                0
            };
            if shift {
                post_keyboard_event(
                    src.as_ptr(),
                    KeyEventSpec {
                        vk: K_VK_SHIFT,
                        down: true,
                        flags: crate::CG_EVENT_FLAG_MASK_SHIFT,
                        is_modifier: true,
                    },
                    None,
                );
                if paced_for_unlock {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
            }
            post_keyboard_event(
                src.as_ptr(),
                KeyEventSpec {
                    vk,
                    down: true,
                    flags: char_flags,
                    is_modifier: false,
                },
                Some(slice),
            );
            if paced_for_unlock {
                std::thread::sleep(std::time::Duration::from_millis(6));
            }
            post_keyboard_event(
                src.as_ptr(),
                KeyEventSpec {
                    vk,
                    down: false,
                    flags: char_flags,
                    is_modifier: false,
                },
                Some(slice),
            );
            if shift {
                if paced_for_unlock {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                }
                post_keyboard_event(
                    src.as_ptr(),
                    KeyEventSpec {
                        vk: K_VK_SHIFT,
                        down: false,
                        flags: 0,
                        is_modifier: true,
                    },
                    None,
                );
            }
        } else {
            post_keyboard_event(
                src.as_ptr(),
                KeyEventSpec {
                    vk: K_VK_NON_ASCII_UNICODE_FALLBACK,
                    down: true,
                    flags: 0,
                    is_modifier: false,
                },
                Some(slice),
            );
            if paced_for_unlock {
                std::thread::sleep(std::time::Duration::from_millis(6));
            }
            post_keyboard_event(
                src.as_ptr(),
                KeyEventSpec {
                    vk: K_VK_NON_ASCII_UNICODE_FALLBACK,
                    down: false,
                    flags: 0,
                    is_modifier: false,
                },
                Some(slice),
            );
        }
        if paced_for_unlock {
            std::thread::sleep(std::time::Duration::from_millis(14));
        }
    }
}

/// Injects an OS lock-screen password using isolated `kCGEventSourceStatePrivate` events,
/// real US-ANSI `CGKeyCode` + `kVK_Shift` transitions, and `14ms` pacing for `loginwindow`.
pub fn type_password_for_unlock(password: &str) {
    inject_text_run_private(password, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CG_EVENT_FLAG_MASK_ALPHA_SHIFT, CG_EVENT_FLAG_MASK_COMMAND,
        CG_EVENT_FLAG_MASK_NON_COALESCED, CG_EVENT_FLAG_MASK_SHIFT, NX_DEVICE_LCMD_KEY_MASK,
        NX_DEVICE_LSHIFT_KEY_MASK,
    };

    #[test]
    fn macos_modifier_flags_and_wheel_scale_match_expected_transitions() {
        let mut mods = MacModifierFlags::new();
        assert_eq!(
            mods.update("MetaLeft", true),
            CG_EVENT_FLAG_MASK_NON_COALESCED
                | CG_EVENT_FLAG_MASK_COMMAND
                | NX_DEVICE_LCMD_KEY_MASK
        );
        assert_eq!(
            mods.update("ShiftLeft", true),
            CG_EVENT_FLAG_MASK_NON_COALESCED
                | CG_EVENT_FLAG_MASK_COMMAND
                | NX_DEVICE_LCMD_KEY_MASK
                | CG_EVENT_FLAG_MASK_SHIFT
                | NX_DEVICE_LSHIFT_KEY_MASK
        );
        assert_eq!(
            mods.update("MetaLeft", false),
            CG_EVENT_FLAG_MASK_NON_COALESCED
                | CG_EVENT_FLAG_MASK_SHIFT
                | NX_DEVICE_LSHIFT_KEY_MASK
        );
        assert_eq!(
            mods.update("ShiftLeft", false),
            CG_EVENT_FLAG_MASK_NON_COALESCED
        );
        assert_eq!(
            mods.update("CapsLock", true),
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_ALPHA_SHIFT
        );
        assert_eq!(
            mods.update("CapsLock", false),
            CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_ALPHA_SHIFT
        );
        assert_eq!(
            mods.update("CapsLock", true),
            CG_EVENT_FLAG_MASK_NON_COALESCED
        );

        for code in [
            "ShiftLeft",
            "ShiftRight",
            "ControlLeft",
            "ControlRight",
            "AltLeft",
            "AltRight",
            "MetaLeft",
            "MetaRight",
            "CapsLock",
        ] {
            assert!(
                is_macos_modifier_code(code),
                "{code} must trigger kCGEventFlagsChanged"
            );
        }
        assert!(!is_macos_modifier_code("Space"));

        let mut acc = WheelAccumulator::new();
        let (px, py) = acc.accumulate_scaled(120, 120, 100, 120);
        assert_eq!((px, py), (100, 100));
    }

    #[test]
    fn non_ascii_unicode_fallback_is_7bit_and_utf16_encodes_cjk_and_emoji() {
        let vk = std::hint::black_box(K_VK_NON_ASCII_UNICODE_FALLBACK);
        assert!(
            vk <= 0x7F,
            "K_VK_NON_ASCII_UNICODE_FALLBACK must be valid 7-bit CGKeyCode, got {vk:#x}"
        );
        assert_eq!(vk, 0x00);

        let bmp = "你好，。！？";
        assert_eq!(segment_text(bmp), vec![TextSegment::Text(bmp.to_string())]);
        let bmp_units: Vec<Vec<u16>> = bmp
            .chars()
            .map(|ch| {
                assert_eq!(macos_ascii::ascii_to_macos_key(ch), None);
                let mut buf = [0u16; 2];
                ch.encode_utf16(&mut buf).to_vec()
            })
            .collect();
        assert_eq!(
            bmp_units,
            vec![
                vec![0x4F60],
                vec![0x597D],
                vec![0xFF0C],
                vec![0x3002],
                vec![0xFF01],
                vec![0xFF1F],
            ]
        );

        let emoji = "😀";
        assert_eq!(
            segment_text(emoji),
            vec![TextSegment::Text(emoji.to_string())]
        );
        let emoji_ch = emoji.chars().next().expect("emoji scalar");
        assert_eq!(macos_ascii::ascii_to_macos_key(emoji_ch), None);
        let mut buf = [0u16; 2];
        assert_eq!(emoji_ch.encode_utf16(&mut buf), &[0xD83D, 0xDE00]);
    }

    #[test]
    fn macos_backend_reset_clears_caps_lock_on_session_reset_and_release_all() {
        let backend = std::sync::Arc::new(MacosInputBackend::new());
        let caps = CG_EVENT_FLAG_MASK_NON_COALESCED | CG_EVENT_FLAG_MASK_ALPHA_SHIFT;
        let shift_l = CG_EVENT_FLAG_MASK_NON_COALESCED
            | CG_EVENT_FLAG_MASK_SHIFT
            | NX_DEVICE_LSHIFT_KEY_MASK;
        {
            let mut mods = backend.modifiers.lock().unwrap();
            assert_eq!(mods.update("CapsLock", true), caps);
            assert_eq!(mods.update("ShiftLeft", true), caps | shift_l);
        }
        assert_eq!(backend.current_flags(), caps | shift_l);

        backend.reset_caps_lock();
        assert_eq!(backend.current_flags(), shift_l);

        {
            let mut mods = backend.modifiers.lock().unwrap();
            assert_eq!(mods.update("CapsLock", true), caps | shift_l);
        }
        let dispatcher = crate::TrackedInputDispatcher::new(backend.clone());
        dispatcher.inject(
            "s1",
            DisplayBounds::default(),
            DisplayBounds::default(),
            &iwr_protocol::InputEvent::Reset,
        );
        assert_eq!(backend.current_flags(), CG_EVENT_FLAG_MASK_NON_COALESCED);

        {
            let mut mods = backend.modifiers.lock().unwrap();
            assert_eq!(mods.update("CapsLock", true), caps);
        }
        dispatcher.release_all();
        assert_eq!(backend.current_flags(), CG_EVENT_FLAG_MASK_NON_COALESCED);
    }
}
