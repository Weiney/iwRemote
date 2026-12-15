use core::ffi::c_void;
use core::mem::MaybeUninit;

use crate::{PenPhase, PenSample};

pub const PT_PEN: i32 = 3;
pub const POINTER_FEEDBACK_DEFAULT: i32 = 1;

pub const PEN_FLAG_BARREL: u32 = 1;
pub const PEN_FLAG_ERASER: u32 = 4;

pub const PEN_MASK_PRESSURE: u32 = 1;
pub const PEN_MASK_ROTATION: u32 = 2;
pub const PEN_MASK_TILT_X: u32 = 4;
pub const PEN_MASK_TILT_Y: u32 = 8;
pub const PEN_MASK_ALL: u32 =
    PEN_MASK_PRESSURE | PEN_MASK_ROTATION | PEN_MASK_TILT_X | PEN_MASK_TILT_Y;

pub const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
pub const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
pub const POINTER_FLAG_CANCELED: u32 = 0x0000_8000;
pub const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
pub const POINTER_FLAG_UPDATE: u32 = 0x0002_0000;
pub const POINTER_FLAG_UP: u32 = 0x0004_0000;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinPoint {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct POINTER_INFO {
    pub pointer_type: i32,
    pub pointer_id: u32,
    pub frame_id: u32,
    pub pointer_flags: u32,
    pub source_device: *mut c_void,
    pub hwnd_target: *mut c_void,
    pub pt_pixel_location: WinPoint,
    pub pt_himetric_location: WinPoint,
    pub pt_pixel_location_raw: WinPoint,
    pub pt_himetric_location_raw: WinPoint,
    pub dw_time: u32,
    pub history_count: u32,
    pub input_data: i32,
    pub dw_key_states: u32,
    pub performance_count: u64,
    pub button_change_type: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct POINTER_PEN_INFO {
    pub pointer_info: POINTER_INFO,
    pub pen_flags: u32,
    pub pen_mask: u32,
    pub pressure: u32,
    pub rotation: u32,
    pub tilt_x: i32,
    pub tilt_y: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct POINTER_TOUCH_INFO {
    pub pointer_info: POINTER_INFO,
    pub touch_flags: u32,
    pub touch_mask: u32,
    pub rc_contact: WinRect,
    pub rc_contact_raw: WinRect,
    pub orientation: u32,
    pub pressure: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union POINTER_TYPE_INFO_0 {
    pub touch_info: POINTER_TOUCH_INFO,
    pub pen_info: POINTER_PEN_INFO,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct POINTER_TYPE_INFO {
    pub r#type: i32,
    pub anonymous: POINTER_TYPE_INFO_0,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(core::mem::size_of::<POINTER_INFO>() == 96);
    assert!(core::mem::size_of::<POINTER_PEN_INFO>() == 120);
    assert!(core::mem::size_of::<POINTER_TOUCH_INFO>() == 144);
    assert!(core::mem::size_of::<POINTER_TYPE_INFO>() == 152);
};

impl POINTER_TYPE_INFO {
    pub const fn as_pen_info(&self) -> Option<POINTER_PEN_INFO> {
        if self.r#type != PT_PEN {
            return None;
        }
        // SAFETY: [Category 5 — Invalid Values] `self.r#type == PT_PEN` guarantees `anonymous`
        // holds a fully initialized `POINTER_PEN_INFO` written by `build_win32_pen_type_info`.
        Some(unsafe { self.anonymous.pen_info })
    }
}

pub const fn compute_win32_pointer_flags(phase: PenPhase) -> u32 {
    match phase {
        PenPhase::Hover => POINTER_FLAG_INRANGE | POINTER_FLAG_UPDATE,
        PenPhase::Down => POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_DOWN,
        PenPhase::Move => POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT | POINTER_FLAG_UPDATE,
        PenPhase::Up => POINTER_FLAG_INRANGE | POINTER_FLAG_UP,
        PenPhase::Cancel => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
    }
}

pub const fn compute_win32_pen_flags(eraser: bool, barrel: bool) -> u32 {
    (if barrel { PEN_FLAG_BARREL } else { 0 }) | (if eraser { PEN_FLAG_ERASER } else { 0 })
}

pub fn map_win32_pen_pressure(phase: PenPhase, pressure: f32) -> u32 {
    if matches!(phase, PenPhase::Down | PenPhase::Move) && pressure.is_finite() {
        (pressure.clamp(0.0, 1.0) * 1024.0).round() as u32
    } else {
        0
    }
}

pub fn build_win32_pen_type_info(sample: PenSample) -> POINTER_TYPE_INFO {
    // SAFETY: [Category 4 & 5 — Uninitialized Memory / Invalid Values] `POINTER_TYPE_INFO` and
    // `POINTER_INFO` are `#[repr(C)]` POD aggregates of integers and raw pointers; zeroing initializes all bytes.
    let mut info: POINTER_TYPE_INFO = unsafe { MaybeUninit::zeroed().assume_init() };
    // SAFETY: [Category 4 & 5] Same POD zero-initialization invariant for `POINTER_INFO`.
    let mut pointer_info: POINTER_INFO = unsafe { MaybeUninit::zeroed().assume_init() };
    let pt = WinPoint {
        x: sample.x,
        y: sample.y,
    };
    pointer_info.pointer_type = PT_PEN;
    pointer_info.pointer_flags = compute_win32_pointer_flags(sample.phase);
    pointer_info.pt_pixel_location = pt;
    pointer_info.pt_pixel_location_raw = pt;
    info.r#type = PT_PEN;
    info.anonymous.pen_info = POINTER_PEN_INFO {
        pointer_info,
        pen_flags: compute_win32_pen_flags(sample.eraser, sample.barrel),
        pen_mask: PEN_MASK_ALL,
        pressure: map_win32_pen_pressure(sample.phase, sample.pressure),
        rotation: u32::from(sample.twist.min(359)),
        tilt_x: i32::from(sample.tilt_x.clamp(-90, 90)),
        tilt_y: i32::from(sample.tilt_y.clamp(-90, 90)),
    };
    info
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };

    type CreateFn = unsafe extern "system" fn(i32, u32, i32) -> *mut c_void;
    type InjectFn = unsafe extern "system" fn(*mut c_void, *const POINTER_TYPE_INFO, u32) -> i32;
    type DestroyFn = unsafe extern "system" fn(*mut c_void);

    struct SyntheticPointerApi {
        create: CreateFn,
        inject: InjectFn,
        destroy: DestroyFn,
    }

    fn resolve_api() -> Option<&'static SyntheticPointerApi> {
        static API: OnceLock<Option<SyntheticPointerApi>> = OnceLock::new();
        API.get_or_init(|| {
            const USER32: [u16; 11] = [117, 115, 101, 114, 51, 50, 46, 100, 108, 108, 0];
            // SAFETY: [Category 8 — FFI Boundary UB] `USER32` is NUL-terminated UTF-16 `user32.dll`;
            // `GetProcAddress` resolves non-null Win32 `extern "system"` entrypoints matching WinUser.h.
            unsafe {
                let mut h = GetModuleHandleW(USER32.as_ptr());
                if h.is_null() {
                    h = LoadLibraryW(USER32.as_ptr());
                }
                if h.is_null() {
                    return None;
                }
                let c = GetProcAddress(h, c"CreateSyntheticPointerDevice".as_ptr().cast())?;
                let i = GetProcAddress(h, c"InjectSyntheticPointerInput".as_ptr().cast())?;
                let d = GetProcAddress(h, c"DestroySyntheticPointerDevice".as_ptr().cast())?;
                Some(SyntheticPointerApi {
                    create: core::mem::transmute::<unsafe extern "system" fn() -> isize, CreateFn>(c),
                    inject: core::mem::transmute::<unsafe extern "system" fn() -> isize, InjectFn>(i),
                    destroy: core::mem::transmute::<unsafe extern "system" fn() -> isize, DestroyFn>(d),
                })
            }
        })
        .as_ref()
    }

    pub struct Win32PenInjector {
        device: Mutex<*mut c_void>,
    }

    // SAFETY: [Category 9 — Send/Sync] `HSYNTHETICPOINTERDEVICE` access is serialized by `device: Mutex`.
    unsafe impl Send for Win32PenInjector {}
    // SAFETY: [Category 9 — Send/Sync] `HSYNTHETICPOINTERDEVICE` access is serialized by `device: Mutex`.
    unsafe impl Sync for Win32PenInjector {}

    impl Default for Win32PenInjector {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Win32PenInjector {
        pub fn new() -> Self {
            Self {
                device: Mutex::new(core::ptr::null_mut()),
            }
        }

        pub fn inject(&self, sample: PenSample) -> bool {
            let Some(api) = resolve_api() else {
                return false;
            };
            let info = build_win32_pen_type_info(sample);
            let mut guard = self.device.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_null() {
                // SAFETY: [Category 8 — FFI Boundary UB] Creates a 1-contact `PT_PEN` synthetic device.
                *guard = unsafe { (api.create)(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) };
                if guard.is_null() {
                    return false;
                }
            }
            // SAFETY: [Category 8 — FFI Boundary UB] `*guard` is live and `&info` is 1 initialized record.
            if unsafe { (api.inject)(*guard, &info, 1) } != 0 {
                return true;
            }
            // SAFETY: [Category 12 — Double Free] Destroys failed handle once and nulls `*guard`.
            unsafe { (api.destroy)(*guard) };
            *guard = core::ptr::null_mut();
            false
        }

        pub fn reset(&self) {
            let mut g = self.device.lock().unwrap_or_else(|e| e.into_inner());
            let prev = core::mem::replace(&mut *g, core::ptr::null_mut());
            if !prev.is_null() {
                if let Some(api) = resolve_api() {
                    // SAFETY: [Category 12 — Double Free] `prev` was uniquely owned and nulled above.
                    unsafe { (api.destroy)(prev) };
                }
            }
        }
    }

    impl Drop for Win32PenInjector {
        fn drop(&mut self) {
            self.reset();
        }
    }
}

#[cfg(windows)]
pub use imp::Win32PenInjector;
