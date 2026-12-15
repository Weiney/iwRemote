use crate::keymap::dom_code_to_evdev;
use crate::DisplayBounds;

pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;
pub const EV_ABS: u16 = 0x03;
pub const SYN_REPORT: u16 = 0x00;
pub const REL_X: u16 = 0x00;
pub const REL_Y: u16 = 0x01;
pub const REL_HWHEEL: u16 = 0x06;
pub const REL_WHEEL: u16 = 0x08;
pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const UINPUT_ABS_MAX: i32 = 65535;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;
pub const BTN_SIDE: u16 = 0x113;
pub const BTN_EXTRA: u16 = 0x114;
pub const BUS_USB: u16 = 0x03;
pub const UINPUT_MAX_NAME_SIZE: usize = 80;

pub const UI_DEV_CREATE: u32 = 0x5501;
pub const UI_DEV_DESTROY: u32 = 0x5502;
pub const UI_DEV_SETUP: u32 = 0x405C_5503;
pub const UI_ABS_SETUP: u32 = 0x401C_5504;
pub const UI_SET_EVBIT: u32 = 0x4004_5564;
pub const UI_SET_KEYBIT: u32 = 0x4004_5565;
pub const UI_SET_RELBIT: u32 = 0x4004_5566;
pub const UI_SET_ABSBIT: u32 = 0x4004_5567;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinuxInputEvent {
    pub tv_sec: isize,
    pub tv_usec: isize,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputId { pub bustype: u16, pub vendor: u16, pub product: u16, pub version: u16 }

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UinputSetup { pub id: InputId, pub name: [u8; UINPUT_MAX_NAME_SIZE], pub ff_effects_max: u32 }

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputAbsInfo { pub value: i32, pub minimum: i32, pub maximum: i32, pub fuzz: i32, pub flat: i32, pub resolution: i32 }

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UinputAbsSetup { pub code: u16, pub pad: u16, pub absinfo: InputAbsInfo }

const _: () = assert!(core::mem::size_of::<UinputSetup>() == 92);
const _: () = assert!(core::mem::size_of::<UinputAbsSetup>() == 28);
const _: () = assert!(core::mem::size_of::<LinuxInputEvent>() == 2 * core::mem::size_of::<isize>() + 8);

pub fn normalize_uinput_axis(pixel: i32, origin: i32, span: i32) -> i32 {
    if span <= 1 {
        return 0;
    }
    let max_idx = i64::from(span) - 1;
    let offset = (i64::from(pixel) - i64::from(origin)).clamp(0, max_idx);
    if offset == 0 { return 0; }
    if offset == max_idx { return UINPUT_ABS_MAX; }
    let scaled = (offset * i64::from(UINPUT_ABS_MAX) + (max_idx / 2)) / max_idx;
    i32::try_from(scaled.clamp(0, i64::from(UINPUT_ABS_MAX))).unwrap_or(UINPUT_ABS_MAX)
}

pub const fn mouse_button_to_evdev(button: u8) -> Option<u16> {
    match button {
        0 => Some(BTN_LEFT),
        1 => Some(BTN_MIDDLE),
        2 => Some(BTN_RIGHT),
        3 => Some(BTN_SIDE),
        4 => Some(BTN_EXTRA),
        _ => None,
    }
}

pub const fn make_input_event(type_: u16, code: u16, value: i32) -> LinuxInputEvent {
    LinuxInputEvent { tv_sec: 0, tv_usec: 0, type_, code, value }
}

pub const fn syn_report_event() -> LinuxInputEvent {
    make_input_event(EV_SYN, SYN_REPORT, 0)
}

pub fn frame_abs_motion(x: i32, y: i32, bounds: DisplayBounds) -> [LinuxInputEvent; 3] {
    let ax = normalize_uinput_axis(x, bounds.x, bounds.width);
    let ay = normalize_uinput_axis(y, bounds.y, bounds.height);
    [make_input_event(EV_ABS, ABS_X, ax), make_input_event(EV_ABS, ABS_Y, ay), syn_report_event()]
}

pub const fn frame_rel_motion(dx: i32, dy: i32) -> [LinuxInputEvent; 3] {
    [make_input_event(EV_REL, REL_X, dx), make_input_event(EV_REL, REL_Y, dy), syn_report_event()]
}

pub const fn frame_evdev_key(evdev_code: u16, down: bool) -> [LinuxInputEvent; 2] {
    [make_input_event(EV_KEY, evdev_code, if down { 1 } else { 0 }), syn_report_event()]
}

pub fn frame_dom_key(dom_code: &str, down: bool) -> Option<[LinuxInputEvent; 2]> {
    dom_code_to_evdev(dom_code).map(|ev| frame_evdev_key(ev, down))
}

pub fn frame_mouse_button(button: u8, down: bool) -> Option<[LinuxInputEvent; 2]> {
    mouse_button_to_evdev(button).map(|btn| frame_evdev_key(btn, down))
}

pub fn frame_wheel_notches(h_notches: i32, v_notches: i32) -> Vec<LinuxInputEvent> {
    let mut events = Vec::with_capacity(3);
    if v_notches != 0 { events.push(make_input_event(EV_REL, REL_WHEEL, v_notches)); }
    if h_notches != 0 { events.push(make_input_event(EV_REL, REL_HWHEEL, h_notches)); }
    if !events.is_empty() { events.push(syn_report_event()); }
    events
}

pub fn encode_input_event_le(ev: LinuxInputEvent) -> Vec<u8> {
    let mut out = Vec::with_capacity(core::mem::size_of::<LinuxInputEvent>());
    out.extend_from_slice(&ev.tv_sec.to_le_bytes());
    out.extend_from_slice(&ev.tv_usec.to_le_bytes());
    out.extend_from_slice(&ev.type_.to_le_bytes());
    out.extend_from_slice(&ev.code.to_le_bytes());
    out.extend_from_slice(&ev.value.to_le_bytes());
    out
}

pub fn build_uinput_setup(device_name: &str) -> UinputSetup {
    let mut name = [0u8; UINPUT_MAX_NAME_SIZE];
    let bytes = device_name.as_bytes();
    let n = bytes.len().min(UINPUT_MAX_NAME_SIZE - 1);
    name[..n].copy_from_slice(&bytes[..n]);
    UinputSetup { id: InputId { bustype: BUS_USB, vendor: 0x534E, product: 0x0104, version: 1 }, name, ff_effects_max: 0 }
}

pub const fn build_uinput_abs_setup(axis_code: u16) -> UinputAbsSetup {
    UinputAbsSetup {
        code: axis_code,
        pad: 0,
        absinfo: InputAbsInfo { value: 0, minimum: 0, maximum: UINPUT_ABS_MAX, fuzz: 0, flat: 0, resolution: 0 },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UinputOpenError {
    PermissionDenied,
    Unavailable(String),
}

#[cfg(target_os = "linux")]
mod sys {
    use std::ffi::{c_int, c_void};
    use std::io;
    use std::sync::Mutex;

    use super::*;

    struct OwnedUinputFd { fd: c_int, created: bool }

    impl Drop for OwnedUinputFd {
        fn drop(&mut self) {
            if self.fd >= 0 {
                if self.created {
                    // SAFETY: [Category 8 — FFI] Destroys created virtual device on valid `/dev/uinput` fd.
                    unsafe { let _ = libc::ioctl(self.fd, UI_DEV_DESTROY as libc::Ioctl); }
                }
                // SAFETY: [Category 12 — Resource Ownership] Closes owned file descriptor once.
                unsafe { let _ = libc::close(self.fd); }
                self.fd = -1;
            }
        }
    }

    pub struct UinputBackend { inner: Mutex<OwnedUinputFd> }

    fn check_ioctl(rc: c_int, label: &str) -> Result<(), UinputOpenError> {
        if rc < 0 {
            Err(UinputOpenError::Unavailable(format!("{label}: {}", io::Error::last_os_error())))
        } else {
            Ok(())
        }
    }

    fn set_bit(fd: c_int, req: u32, bit: u16) -> Result<(), UinputOpenError> {
        // SAFETY: [Category 8 — FFI] `UI_SET_*BIT` passes an integer capability bit by value.
        check_ioctl(unsafe { libc::ioctl(fd, req as libc::Ioctl, c_int::from(bit)) }, "UI_SET_BIT")
    }

    impl UinputBackend {
        pub fn open() -> Result<Self, UinputOpenError> {
            let (mut raw_fd, mut last_err) = (-1, None);
            for path in [c"/dev/uinput", c"/dev/input/uinput"] {
                // SAFETY: [Category 8 — FFI] Static NUL-terminated path passed to `libc::open`.
                let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_NONBLOCK) };
                if fd >= 0 { raw_fd = fd; break; }
                last_err = Some(io::Error::last_os_error());
            }
            if raw_fd < 0 {
                let err = last_err.unwrap_or_else(io::Error::last_os_error);
                return if matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM)) {
                    Err(UinputOpenError::PermissionDenied)
                } else {
                    Err(UinputOpenError::Unavailable(format!("open /dev/uinput: {err}")))
                };
            }

            let mut guard = OwnedUinputFd { fd: raw_fd, created: false };
            for ev in [EV_SYN, EV_KEY, EV_REL, EV_ABS] { set_bit(guard.fd, UI_SET_EVBIT, ev)?; }
            for key in 1u16..=248u16 { set_bit(guard.fd, UI_SET_KEYBIT, key)?; }
            for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] { set_bit(guard.fd, UI_SET_KEYBIT, btn)?; }
            for rel in [REL_X, REL_Y, REL_WHEEL, REL_HWHEEL] { set_bit(guard.fd, UI_SET_RELBIT, rel)?; }
            for axis in [ABS_X, ABS_Y] {
                set_bit(guard.fd, UI_SET_ABSBIT, axis)?;
                let abs_cfg = build_uinput_abs_setup(axis);
                // SAFETY: [Category 8 — FFI] `UI_ABS_SETUP` reads 28-byte `#[repr(C)] UinputAbsSetup`.
                check_ioctl(unsafe { libc::ioctl(guard.fd, UI_ABS_SETUP as libc::Ioctl, &abs_cfg as *const UinputAbsSetup) }, "UI_ABS_SETUP")?;
            }
            let setup = build_uinput_setup("iwRemote Virtual Input");
            // SAFETY: [Category 8 — FFI] `UI_DEV_SETUP` reads 92-byte `#[repr(C)] UinputSetup`.
            check_ioctl(unsafe { libc::ioctl(guard.fd, UI_DEV_SETUP as libc::Ioctl, &setup as *const UinputSetup) }, "UI_DEV_SETUP")?;
            // SAFETY: [Category 8 — FFI] `UI_DEV_CREATE` materializes the virtual input device.
            check_ioctl(unsafe { libc::ioctl(guard.fd, UI_DEV_CREATE as libc::Ioctl) }, "UI_DEV_CREATE")?;
            guard.created = true;
            Ok(Self { inner: Mutex::new(guard) })
        }

        pub fn emit(&self, events: &[LinuxInputEvent]) {
            let Some(len) = (!events.is_empty()).then(|| events.len().checked_mul(core::mem::size_of::<LinuxInputEvent>())).flatten() else { return; };
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.fd >= 0 {
                // SAFETY: [Category 10 — Bounds] `events` points to `len` initialized `#[repr(C)]` bytes.
                unsafe { let _ = libc::write(guard.fd, events.as_ptr().cast::<c_void>(), len); }
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use sys::UinputBackend;
