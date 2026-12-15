use std::ffi::c_void;
use std::sync::Mutex;

use crate::macos::{
    post_and_release, CGEventCreate, CGEventCreateMouseEvent, CGEventSetDoubleValueField,
    CGEventSetFlags, CGEventSetIntegerValueField, CGEventSetType, CGPoint, EventSourceGuard,
    CG_EVENT_LEFT_MOUSE_DOWN, CG_EVENT_LEFT_MOUSE_DRAGGED, CG_EVENT_LEFT_MOUSE_UP,
    CG_EVENT_MOUSE_MOVED, CG_EVENT_RIGHT_MOUSE_DOWN, CG_EVENT_RIGHT_MOUSE_DRAGGED,
    CG_EVENT_RIGHT_MOUSE_UP,
};
use crate::{PenPhase, PenSample, IWR_INJECTED_EVENT_MAGIC};

pub const K_CG_EVENT_TABLET_PROXIMITY: u32 = 24;
pub const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
pub const K_CG_MOUSE_EVENT_PRESSURE: u32 = 2;
pub const K_CG_MOUSE_EVENT_SUBTYPE: u32 = 7;
pub const K_CG_TABLET_EVENT_POINT_BUTTONS: u32 = 18;
pub const K_CG_TABLET_EVENT_POINT_PRESSURE: u32 = 19;
pub const K_CG_TABLET_EVENT_TILT_X: u32 = 20;
pub const K_CG_TABLET_EVENT_TILT_Y: u32 = 21;
pub const K_CG_TABLET_EVENT_ROTATION: u32 = 22;
pub const K_CG_TABLET_EVENT_DEVICE_ID: u32 = 24;
pub const K_CG_TABLET_PROXIMITY_EVENT_DEVICE_ID: u32 = 31;
pub const K_CG_TABLET_PROXIMITY_EVENT_CAPABILITY_MASK: u32 = 36;
pub const K_CG_TABLET_PROXIMITY_EVENT_POINTER_TYPE: u32 = 37;
pub const K_CG_TABLET_PROXIMITY_EVENT_ENTER_PROXIMITY: u32 = 38;
pub const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;

pub const K_CG_EVENT_MOUSE_SUBTYPE_TABLET_POINT: i64 = 1;
pub const NX_TABLET_POINTER_PEN: i64 = 1;
pub const NX_TABLET_POINTER_ERASER: i64 = 3;
pub const NX_TABLET_CAPABILITY_MASK: i64 = 0x25C7;
const DEVICE_ID: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MacosPenFields {
    pub mouse_event_type: u32,
    pub mouse_button: u32,
    pub subtype: i64,
    pub pointer_type: i64,
    pub tablet_buttons: i64,
    pub pressure: f64,
    pub tilt_x: f64,
    pub tilt_y: f64,
    pub rotation: f64,
    pub enter_proximity: bool,
}

pub const fn pointing_device_type(eraser: bool) -> i64 {
    if eraser {
        NX_TABLET_POINTER_ERASER
    } else {
        NX_TABLET_POINTER_PEN
    }
}

pub fn normalize_macos_pressure(phase: PenPhase, pressure: f32) -> f64 {
    if matches!(phase, PenPhase::Down | PenPhase::Move) && pressure.is_finite() {
        f64::from(pressure.clamp(0.0, 1.0))
    } else {
        0.0
    }
}

pub fn normalize_macos_tilt(tilt_deg: i8) -> f64 {
    (f64::from(tilt_deg.clamp(-90, 90)) / 90.0).clamp(-1.0, 1.0)
}

pub fn normalize_macos_rotation(twist: u16) -> f64 {
    f64::from(twist.min(359))
}

pub fn compute_macos_pen_fields(s: PenSample) -> MacosPenFields {
    let (ty, btn, contact) = match (s.phase, s.barrel) {
        (PenPhase::Hover, _) => (CG_EVENT_MOUSE_MOVED, 0, false),
        (PenPhase::Down, false) => (CG_EVENT_LEFT_MOUSE_DOWN, 0, true),
        (PenPhase::Down, true) => (CG_EVENT_RIGHT_MOUSE_DOWN, 1, true),
        (PenPhase::Move, false) => (CG_EVENT_LEFT_MOUSE_DRAGGED, 0, true),
        (PenPhase::Move, true) => (CG_EVENT_RIGHT_MOUSE_DRAGGED, 1, true),
        (PenPhase::Up | PenPhase::Cancel, false) => (CG_EVENT_LEFT_MOUSE_UP, 0, false),
        (PenPhase::Up | PenPhase::Cancel, true) => (CG_EVENT_RIGHT_MOUSE_UP, 1, false),
    };
    let buttons = if !contact {
        0
    } else if s.barrel {
        0x03
    } else {
        0x01
    };
    MacosPenFields {
        mouse_event_type: ty,
        mouse_button: btn,
        subtype: K_CG_EVENT_MOUSE_SUBTYPE_TABLET_POINT,
        pointer_type: pointing_device_type(s.eraser),
        tablet_buttons: buttons,
        pressure: normalize_macos_pressure(s.phase, s.pressure),
        tilt_x: normalize_macos_tilt(s.tilt_x),
        tilt_y: normalize_macos_tilt(s.tilt_y),
        rotation: normalize_macos_rotation(s.twist),
        enter_proximity: s.phase != PenPhase::Cancel,
    }
}

pub(crate) fn build_proximity_event(src: *const c_void, ptr_type: i64, enter: bool) -> *mut c_void {
    // SAFETY: [Category 8 — FFI Boundary UB] `src` is null or a valid `CGEventSourceRef`; setting
    // `K_CG_EVENT_TABLET_PROXIMITY` (24) initializes CoreGraphics proximity storage before writing fields.
    unsafe {
        let ev = CGEventCreate(src);
        if !ev.is_null() {
            CGEventSetType(ev, K_CG_EVENT_TABLET_PROXIMITY);
            for (k, v) in [
                (K_CG_TABLET_PROXIMITY_EVENT_DEVICE_ID, DEVICE_ID),
                (
                    K_CG_TABLET_PROXIMITY_EVENT_CAPABILITY_MASK,
                    NX_TABLET_CAPABILITY_MASK,
                ),
                (K_CG_TABLET_PROXIMITY_EVENT_POINTER_TYPE, ptr_type),
                (
                    K_CG_TABLET_PROXIMITY_EVENT_ENTER_PROXIMITY,
                    i64::from(enter),
                ),
                (K_CG_EVENT_SOURCE_USER_DATA, IWR_INJECTED_EVENT_MAGIC),
            ] {
                CGEventSetIntegerValueField(ev, k, v);
            }
        }
        ev
    }
}

pub(crate) fn build_tablet_mouse_event(
    src: *const c_void,
    s: PenSample,
    f: MacosPenFields,
    flags: u64,
) -> *mut c_void {
    let pt = CGPoint {
        x: f64::from(s.x),
        y: f64::from(s.y),
    };
    // SAFETY: [Category 8 — FFI Boundary UB] Setting `K_CG_MOUSE_EVENT_SUBTYPE` to `TabletPoint` (1)
    // first initializes the tablet payload per `CGEvent.h` before setting pressure/tilt/rotation fields.
    unsafe {
        let ev = CGEventCreateMouseEvent(src, f.mouse_event_type, pt, f.mouse_button);
        if !ev.is_null() {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_SUBTYPE, f.subtype);
            CGEventSetIntegerValueField(ev, K_CG_TABLET_EVENT_DEVICE_ID, DEVICE_ID);
            CGEventSetIntegerValueField(ev, K_CG_TABLET_EVENT_POINT_BUTTONS, f.tablet_buttons);
            if s.phase != PenPhase::Hover {
                CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, 1);
            }
            for (k, v) in [
                (K_CG_MOUSE_EVENT_PRESSURE, f.pressure),
                (K_CG_TABLET_EVENT_POINT_PRESSURE, f.pressure),
                (K_CG_TABLET_EVENT_TILT_X, f.tilt_x),
                (K_CG_TABLET_EVENT_TILT_Y, f.tilt_y),
                (K_CG_TABLET_EVENT_ROTATION, f.rotation),
            ] {
                CGEventSetDoubleValueField(ev, k, v);
            }
            CGEventSetFlags(ev, flags);
            CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, IWR_INJECTED_EVENT_MAGIC);
        }
        ev
    }
}

pub struct MacosPenInjector {
    source: EventSourceGuard,
    active_pointer_type: Mutex<Option<i64>>,
}

impl Default for MacosPenInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl MacosPenInjector {
    pub fn new() -> Self {
        Self {
            source: EventSourceGuard::hid(),
            active_pointer_type: Mutex::new(None),
        }
    }

    pub fn inject(&self, sample: PenSample, modifier_flags: u64) {
        let f = compute_macos_pen_fields(sample);
        let src = self.source.as_ptr();
        let mut active = self
            .active_pointer_type
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let enter = f.enter_proximity && *active != Some(f.pointer_type);
        let leave = if f.enter_proximity {
            *active = Some(f.pointer_type);
            None
        } else {
            active.take()
        };
        drop(active);
        if enter {
            post_and_release(build_proximity_event(src, f.pointer_type, true));
        }
        post_and_release(build_tablet_mouse_event(src, sample, f, modifier_flags));
        if let Some(pt) = leave {
            post_and_release(build_proximity_event(src, pt, false));
        }
    }

    pub fn reset(&self) {
        let prev = self
            .active_pointer_type
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(pt) = prev {
            post_and_release(build_proximity_event(self.source.as_ptr(), pt, false));
        }
    }
}
