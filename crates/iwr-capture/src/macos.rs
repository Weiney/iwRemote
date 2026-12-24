// UNVERIFIED-ON-MACOS: CoreGraphics display enumeration and capture FFI.
#[path = "macos_audio.rs"]
mod macos_audio;
#[path = "macos_bitmap.rs"]
mod bitmap;
#[path = "macos_cursor.rs"]
mod macos_cursor;
#[path = "macos_sck.rs"]
mod macos_sck;
#[path = "macos_sck_ffi.rs"]
mod macos_sck_ffi;

pub(crate) use macos_audio::start_macos_audio_capture;

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use bitmap::CachedBitmapContext;
use iwr_protocol::{DisplayInfo, RemoteCursorShape};
use macos_cursor::MacosCursorTracker;
use macos_sck::{MacosSckManager, SckCaptureTarget};

use crate::synthetic::render_standby_rgba_into;
use crate::{
    classify_macos_display_with_model, downscale_rgba_frame_if_needed, scaled_even_dimensions,
    CaptureBackend, CaptureFrameStatus, NativeCaptureOutcome, RawRgbaFrame,
    MACOS_SNUG_PORTRAIT_PRODUCT_ID, MACOS_SNUG_REAL_VENDOR_ID, MACOS_SNUG_VENDOR_ID,
};

type CGDirectDisplayID = u32;
type CGError = i32;
type CoreDisplayCreateInfoFn = unsafe extern "C" fn(CGDirectDisplayID) -> *const c_void;

const DISPLAY_CACHE_TTL: Duration = Duration::from_millis(200);
const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
const K_CG_BITMAP_BYTE_ORDER_32_BIG: u32 = 4 << 12;
pub(super) const BITMAP_INFO_RGBX: u32 =
    K_CG_IMAGE_ALPHA_NONE_SKIP_LAST | K_CG_BITMAP_BYTE_ORDER_32_BIG;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_BELOW_WINDOW: u32 = 1 << 2;
const K_CG_WINDOW_IMAGE_DEFAULT: u32 = 0;

static PRIVACY_CURTAIN_WINDOWS: OnceLock<RwLock<Vec<(u32, u32)>>> = OnceLock::new();
static PRIVACY_CURTAIN_EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn macos_set_privacy_curtain_windows(entries: Vec<(u32, u32)>) {
    let lock = PRIVACY_CURTAIN_WINDOWS.get_or_init(|| RwLock::new(Vec::new()));
    let mut guard = lock.write().unwrap_or_else(|e| e.into_inner());
    *guard = entries;
    PRIVACY_CURTAIN_EPOCH.fetch_add(1, Ordering::AcqRel);
}

pub(super) fn current_curtain_snapshot_for_display(cg_id: CGDirectDisplayID) -> (u64, Vec<u32>) {
    let Some(lock) = PRIVACY_CURTAIN_WINDOWS.get() else {
        return (PRIVACY_CURTAIN_EPOCH.load(Ordering::Acquire), Vec::new());
    };
    let guard = lock.read().unwrap_or_else(|e| e.into_inner());
    let epoch = PRIVACY_CURTAIN_EPOCH.load(Ordering::Acquire);
    let ids = guard
        .iter()
        .filter(|(disp, _)| *disp == cg_id)
        .map(|(_, wid)| *wid)
        .collect();
    (epoch, ids)
}

fn curtain_window_for_display(cg_id: CGDirectDisplayID) -> Option<u32> {
    let lock = PRIVACY_CURTAIN_WINDOWS.get()?;
    let guard = lock.read().unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .find(|(disp, _)| *disp == cg_id)
        .map(|(_, wid)| *wid)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CGPoint {
    pub(super) x: f64,
    pub(super) y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CGSize {
    pub(super) width: f64,
    pub(super) height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct CGRect {
    pub(super) origin: CGPoint,
    pub(super) size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut CGDirectDisplayID,
        display_count: *mut u32,
    ) -> CGError;
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
    fn CGDisplayPixelsHigh(display: CGDirectDisplayID) -> usize;
    fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> *mut c_void;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
    fn CGDisplayModeRelease(mode: *const c_void);
    fn CGDisplayIsBuiltin(display: CGDirectDisplayID) -> u32;
    fn CGDisplayVendorNumber(display: CGDirectDisplayID) -> u32;
    fn CGDisplayModelNumber(display: CGDirectDisplayID) -> u32;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGDisplayCreateImage(display_id: CGDirectDisplayID) -> *mut c_void;
    fn CGWindowListCreateImage(
        screen_bounds: CGRect,
        list_option: u32,
        window_id: u32,
        image_option: u32,
    ) -> *mut c_void;
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> *const c_void;
    fn CFStringGetLength(the_string: *const c_void) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(
        the_string: *const c_void,
        buffer: *mut u8,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFDictionaryGetValue(the_dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFDictionaryGetCount(the_dict: *const c_void) -> isize;
    fn CFDictionaryGetKeysAndValues(
        the_dict: *const c_void,
        keys: *mut *const c_void,
        values: *mut *const c_void,
    );
}

pub(super) struct CfOwned(pub(super) *const c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `CfOwned` exclusively owns a CoreFoundation object obtained via a Create/Copy rule.
            unsafe { CFRelease(self.0) };
            self.0 = null();
        }
    }
}

pub fn screen_capture_permitted() -> bool {
    // SAFETY: `CGPreflightScreenCaptureAccess` takes no pointers and queries TCC status safely.
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn request_screen_capture() -> bool {
    // SAFETY: `CGRequestScreenCaptureAccess` triggers/queries the macOS Screen Recording TCC prompt.
    unsafe { CGRequestScreenCaptureAccess() }
}

fn load_core_display_info_fn() -> Option<CoreDisplayCreateInfoFn> {
    static FN: OnceLock<Option<CoreDisplayCreateInfoFn>> = OnceLock::new();
    *FN.get_or_init(|| {
        // SAFETY: `dlsym(RTLD_DEFAULT, ...)` probes the loaded CoreDisplay symbol safely at runtime.
        unsafe {
            let sym = libc::dlsym(
                libc::RTLD_DEFAULT,
                c"CoreDisplay_DisplayCreateInfoDictionary".as_ptr(),
            );
            if sym.is_null() {
                None
            } else {
                Some(core::mem::transmute::<*mut c_void, CoreDisplayCreateInfoFn>(sym))
            }
        }
    })
}

fn cf_string_to_rust(cf_str: *const c_void) -> Option<String> {
    if cf_str.is_null() {
        return None;
    }
    // SAFETY: Type-checked against `CFStringGetTypeID()` before calling `CFString*` getters.
    unsafe {
        if CFGetTypeID(cf_str) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(cf_str);
        if len <= 0 {
            return None;
        }
        let max_bytes = CFStringGetMaximumSizeForEncoding(len, CF_STRING_ENCODING_UTF8);
        if max_bytes <= 0 {
            return None;
        }
        let mut buf = vec![0u8; (max_bytes as usize).saturating_add(1)];
        let ok = CFStringGetCString(
            cf_str,
            buf.as_mut_ptr(),
            buf.len() as isize,
            CF_STRING_ENCODING_UTF8,
        );
        if ok == 0 {
            return None;
        }
        let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let text = String::from_utf8_lossy(&buf[..nul]).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }
}

fn cf_dict_get_utf8_key(dict: *const c_void, key: &str) -> *const c_void {
    if dict.is_null() {
        return null();
    }
    // SAFETY: Creates a temporary CFString key, queries borrowed value, and releases the key via `CfOwned`.
    unsafe {
        let cf_key = CfOwned(CFStringCreateWithBytes(
            null(),
            key.as_ptr(),
            key.len() as isize,
            CF_STRING_ENCODING_UTF8,
            0,
        ));
        if cf_key.0.is_null() {
            return null();
        }
        CFDictionaryGetValue(dict, cf_key.0)
    }
}

fn query_display_product_name(cg_id: CGDirectDisplayID) -> Option<String> {
    let create_info = load_core_display_info_fn()?;
    // SAFETY: `CoreDisplay_DisplayCreateInfoDictionary` returns a +1 retained CFDictionary (or NULL).
    let info_dict = CfOwned(unsafe { create_info(cg_id) });
    if info_dict.0.is_null() {
        return None;
    }
    unsafe {
        if CFGetTypeID(info_dict.0) != CFDictionaryGetTypeID() {
            return None;
        }
        let product_val = cf_dict_get_utf8_key(info_dict.0, "DisplayProductName");
        if product_val.is_null() {
            return None;
        }
        let val_type = CFGetTypeID(product_val);
        if val_type == CFStringGetTypeID() {
            return cf_string_to_rust(product_val);
        }
        if val_type != CFDictionaryGetTypeID() {
            return None;
        }
        for locale in ["en_US", "en", "en-US"] {
            let localized = cf_dict_get_utf8_key(product_val, locale);
            if let Some(name) = cf_string_to_rust(localized) {
                return Some(name);
            }
        }
        let count = CFDictionaryGetCount(product_val);
        if count <= 0 || count > 1024 {
            return None;
        }
        let mut values = vec![null::<c_void>(); count as usize];
        CFDictionaryGetKeysAndValues(product_val, null_mut(), values.as_mut_ptr());
        for val in values {
            if let Some(name) = cf_string_to_rust(val) {
                return Some(name);
            }
        }
        None
    }
}

type CachedDisplayList = (Instant, Vec<(CGDirectDisplayID, DisplayInfo)>);

pub struct MacosCaptureBackend {
    simulated_virtual: RwLock<Vec<DisplayInfo>>,
    display_cache: Mutex<Option<CachedDisplayList>>,
    bitmap_cache: Mutex<CachedBitmapContext>,
    sck: MacosSckManager,
    cursor_tracker: MacosCursorTracker,
    target_fps: AtomicU32,
}

impl Default for MacosCaptureBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MacosCaptureBackend {
    pub fn new() -> Self {
        Self {
            simulated_virtual: RwLock::new(Vec::new()),
            display_cache: Mutex::new(None),
            bitmap_cache: Mutex::new(CachedBitmapContext::new()),
            sck: MacosSckManager::new(),
            cursor_tracker: MacosCursorTracker::new(),
            target_fps: AtomicU32::new(60),
        }
    }

    fn invalidate_display_cache(&self) {
        let mut cache = self.display_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = None;
    }

    fn refresh_cg_displays(&self) -> Vec<(CGDirectDisplayID, DisplayInfo)> {
        let fresh = enumerate_cg_displays();
        let mut cache = self.display_cache.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some((Instant::now(), fresh.clone()));
        fresh
    }

    fn cached_cg_displays(&self) -> Vec<(CGDirectDisplayID, DisplayInfo)> {
        let mut cache = self.display_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((fetched_at, ref displays)) = *cache {
            if fetched_at.elapsed() < DISPLAY_CACHE_TTL {
                return displays.clone();
            }
        }
        let fresh = enumerate_cg_displays();
        *cache = Some((Instant::now(), fresh.clone()));
        fresh
    }
}

struct DisplayModeGuard(*mut c_void);

impl Drop for DisplayModeGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: [Category 8 — FFI] `self.0` was returned by `CGDisplayCopyDisplayMode` (+1 retain).
            unsafe { CGDisplayModeRelease(self.0) };
            self.0 = null_mut();
        }
    }
}

fn query_display_pixel_dims(cg_id: CGDirectDisplayID) -> (u32, u32) {
    // SAFETY: [Category 8 — FFI] `CGDisplayCopyDisplayMode` returns +1 retained `CGDisplayModeRef` or NULL.
    let mode = DisplayModeGuard(unsafe { CGDisplayCopyDisplayMode(cg_id) });
    if !mode.0.is_null() {
        // SAFETY: [Category 8 — FFI] `mode.0` is verified non-null and retained by `DisplayModeGuard`.
        let (pw, ph) = unsafe {
            (
                CGDisplayModeGetPixelWidth(mode.0),
                CGDisplayModeGetPixelHeight(mode.0),
            )
        };
        if pw > 0 && ph > 0 {
            return (
                u32::try_from(pw).unwrap_or(u32::MAX),
                u32::try_from(ph).unwrap_or(u32::MAX),
            );
        }
    }
    // SAFETY: [Category 8 — FFI] Fallback `CGDisplayPixelsWide`/`High` take `CGDirectDisplayID` by value.
    let (lw, lh) = unsafe { (CGDisplayPixelsWide(cg_id), CGDisplayPixelsHigh(cg_id)) };
    (
        u32::try_from(lw.max(1)).unwrap_or(u32::MAX),
        u32::try_from(lh.max(1)).unwrap_or(u32::MAX),
    )
}

fn enumerate_cg_displays() -> Vec<(CGDirectDisplayID, DisplayInfo)> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: `ids` has capacity 16 and `count` is valid out pointer.
    let rc = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
    if rc != 0 || count == 0 {
        return Vec::new();
    }
    let main_id = unsafe { CGMainDisplayID() };
    let mut out = Vec::new();
    for (idx, &cg_id) in ids.iter().take(count as usize).enumerate() {
        let bounds = unsafe { CGDisplayBounds(cg_id) };
        let (px_w, px_h) = query_display_pixel_dims(cg_id);
        let builtin = unsafe { CGDisplayIsBuiltin(cg_id) } != 0;
        let vendor_id = unsafe { CGDisplayVendorNumber(cg_id) };
        let product_id = unsafe { CGDisplayModelNumber(cg_id) };
        let product_name = query_display_product_name(cg_id);
        let (name, is_virtual) = classify_macos_display_with_model(
            cg_id,
            idx,
            builtin,
            vendor_id,
            product_id,
            product_name.as_deref(),
        );
        let is_snug = !builtin
            && (vendor_id == MACOS_SNUG_REAL_VENDOR_ID
                || vendor_id == MACOS_SNUG_VENDOR_ID
                || name.to_ascii_lowercase().contains("snug"));
        let preset = if is_snug {
            if product_id == MACOS_SNUG_PORTRAIT_PRODUCT_ID || px_h > px_w {
                Some(iwr_protocol::VirtualDisplayPreset::Phone)
            } else {
                Some(iwr_protocol::VirtualDisplayPreset::Tablet)
            }
        } else {
            None
        };
        let scale = if bounds.size.width > 1.0 {
            (f64::from(px_w) / bounds.size.width).clamp(1.0, 4.0)
        } else {
            1.0
        };
        out.push((
            cg_id,
            DisplayInfo {
                id: format!("cg-{cg_id}"),
                name,
                x: bounds.origin.x.round() as i32,
                y: bounds.origin.y.round() as i32,
                width: px_w,
                height: px_h,
                scale_factor: scale,
                primary: cg_id == main_id,
                is_virtual: Some(is_virtual),
                preset,
            },
        ));
    }
    out
}

const ARROW_W: usize = 12;
const ARROW_H: usize = 18;
#[rustfmt::skip]
const ARROW_MASK: [[u8; ARROW_W]; ARROW_H] = [
    [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 2, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0],
    [1, 2, 2, 2, 1, 0, 0, 0, 0, 0, 0, 0],
    [1, 2, 2, 2, 2, 1, 0, 0, 0, 0, 0, 0],
    [1, 2, 2, 2, 2, 2, 1, 0, 0, 0, 0, 0],
    [1, 2, 2, 2, 2, 2, 2, 1, 0, 0, 0, 0],
    [1, 2, 2, 2, 2, 2, 2, 2, 1, 0, 0, 0],
    [1, 2, 2, 2, 2, 2, 2, 2, 2, 1, 0, 0],
    [1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 0],
    [1, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1],
    [1, 2, 2, 2, 1, 2, 2, 1, 0, 0, 0, 0],
    [1, 2, 2, 1, 0, 1, 2, 2, 1, 0, 0, 0],
    [1, 2, 1, 0, 0, 1, 2, 2, 1, 0, 0, 0],
    [1, 1, 0, 0, 0, 0, 1, 2, 2, 1, 0, 0],
    [0, 0, 0, 0, 0, 0, 1, 2, 2, 1, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0],
];

pub(crate) fn composite_arrow_cursor(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    tip_x: i32,
    tip_y: i32,
    scale: u32,
) {
    let Some(expected_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return;
    };
    if width == 0 || height == 0 || rgba.len() < expected_len {
        return;
    }
    let s = scale.clamp(1, 3) as i32;
    let w_i32 = i32::try_from(width).unwrap_or(i32::MAX);
    let h_i32 = i32::try_from(height).unwrap_or(i32::MAX);
    for (my, row) in ARROW_MASK.iter().enumerate() {
        for (mx, &cell) in row.iter().enumerate() {
            if cell == 0 {
                continue;
            }
            let color: [u8; 4] = if cell == 1 {
                [255, 255, 255, 255]
            } else {
                [16, 16, 16, 255]
            };
            let base_x = tip_x.saturating_add((mx as i32) * s);
            let base_y = tip_y.saturating_add((my as i32) * s);
            for dy in 0..s {
                let py = base_y.saturating_add(dy);
                if py < 0 || py >= h_i32 {
                    continue;
                }
                for dx in 0..s {
                    let px = base_x.saturating_add(dx);
                    if px < 0 || px >= w_i32 {
                        continue;
                    }
                    let idx = ((py as usize) * (width as usize) + (px as usize)) * 4;
                    rgba[idx..idx + 4].copy_from_slice(&color);
                }
            }
        }
    }
}

fn capture_cg_display_into(
    cg_id: CGDirectDisplayID,
    include_cursor: bool,
    bitmap_cache: &Mutex<CachedBitmapContext>,
    out: &mut RawRgbaFrame,
) -> Result<(), String> {
    if !screen_capture_permitted() {
        return Err("macos_screen_permission_denied".to_string());
    }
    let img = if let Some(curtain_wid) = curtain_window_for_display(cg_id) {
        // SAFETY: [Category 8 — FFI] `CGDisplayBounds` takes `CGDirectDisplayID` by value.
        let bounds = unsafe { CGDisplayBounds(cg_id) };
        // SAFETY: [Category 8 — FFI] `CGWindowListCreateImage` returns a +1 retained `CGImageRef`
        // (or NULL if the curtain window is tearing down) guarded by `CfOwned`.
        let below = CfOwned(unsafe {
            CGWindowListCreateImage(
                bounds,
                K_CG_WINDOW_LIST_OPTION_ON_SCREEN_BELOW_WINDOW,
                curtain_wid,
                K_CG_WINDOW_IMAGE_DEFAULT,
            )
        });
        if !below.0.is_null() {
            below
        } else {
            // SAFETY: [Category 8 — FFI] `CGDisplayCreateImage` returns a +1 retained `CGImageRef` guarded by `CfOwned`.
            CfOwned(unsafe { CGDisplayCreateImage(cg_id) })
        }
    } else {
        // SAFETY: [Category 8 — FFI] `CGDisplayCreateImage` returns a +1 retained `CGImageRef` guarded by `CfOwned`.
        CfOwned(unsafe { CGDisplayCreateImage(cg_id) })
    };
    if img.0.is_null() {
        return Err(
            "CGDisplayCreateImage returned NULL (Screen Recording permission required)".to_string(),
        );
    }
    {
        let mut cache = bitmap_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.draw_into(img.0, out)?;
    }
    if include_cursor {
        // SAFETY: `CGEventCreate(NULL)` returns a +1 retained `CGEventRef` (or NULL) guarded by `CfOwned`.
        let event = CfOwned(unsafe { CGEventCreate(null()) });
        if !event.0.is_null() {
            // SAFETY: `event.0` is a valid non-null `CGEventRef` and `CGDisplayBounds` takes a display ID by value.
            let cursor = unsafe { CGEventGetLocation(event.0) };
            let bounds = unsafe { CGDisplayBounds(cg_id) };
            if bounds.size.width > 1.0
                && bounds.size.height > 1.0
                && cursor.x >= bounds.origin.x
                && cursor.x < bounds.origin.x + bounds.size.width
                && cursor.y >= bounds.origin.y
                && cursor.y < bounds.origin.y + bounds.size.height
            {
                let tip_x = (((cursor.x - bounds.origin.x) / bounds.size.width)
                    * f64::from(out.width))
                .round() as i32;
                let tip_y = (((cursor.y - bounds.origin.y) / bounds.size.height)
                    * f64::from(out.height))
                .round() as i32;
                let scale = (f64::from(out.width) / bounds.size.width)
                    .round()
                    .clamp(1.0, 3.0) as u32;
                composite_arrow_cursor(&mut out.rgba, out.width, out.height, tip_x, tip_y, scale);
            }
        }
    }
    Ok(())
}

impl MacosCaptureBackend {
    fn capture_with_options(
        &self,
        display_id: &str,
        include_cursor: bool,
        output_scale_permille: u16,
        last_seq: Option<&mut u64>,
        out: &mut RawRgbaFrame,
    ) -> Result<CaptureFrameStatus, String> {
        {
            let sim = self
                .simulated_virtual
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(vd) = sim.iter().find(|d| d.id == display_id) {
                render_standby_rgba_into(vd.width, vd.height, out);
                downscale_rgba_frame_if_needed(out, output_scale_permille);
                return Ok(CaptureFrameStatus::Captured);
            }
        }
        let find_target =
            |list: &[(CGDirectDisplayID, DisplayInfo)]| -> Option<(CGDirectDisplayID, u32, u32)> {
                if display_id.is_empty() || display_id == "primary" {
                    list.iter()
                        .find(|(_, d)| d.primary)
                        .or_else(|| list.first())
                        .map(|(id, d)| (*id, d.width, d.height))
                } else {
                    list.iter()
                        .find(|(_, d)| d.id == display_id)
                        .map(|(id, d)| (*id, d.width, d.height))
                }
            };

        let mut cg_list = self.cached_cg_displays();
        let target = match find_target(&cg_list) {
            Some(found) => Some(found),
            None => {
                cg_list = self.refresh_cg_displays();
                find_target(&cg_list)
            }
        };

        if cg_list.is_empty()
            && (display_id.is_empty() || display_id == "primary" || display_id == "synthetic-0")
        {
            render_standby_rgba_into(1280, 720, out);
            downscale_rgba_frame_if_needed(out, output_scale_permille);
            return Ok(CaptureFrameStatus::Captured);
        }

        let (cg_id, px_w, px_h) =
            target.ok_or_else(|| format!("unknown display id: {display_id}"))?;
        let (target_w, target_h) = scaled_even_dimensions(px_w, px_h, output_scale_permille);
        if let Ok(status) = self.sck.capture_into(
            SckCaptureTarget {
                cg_id,
                width: target_w,
                height: target_h,
                include_cursor,
                max_fps: self.target_fps.load(Ordering::Relaxed),
            },
            last_seq,
            out,
        ) {
            return Ok(status);
        }
        capture_cg_display_into(cg_id, include_cursor, &self.bitmap_cache, out)?;
        downscale_rgba_frame_if_needed(out, output_scale_permille);
        Ok(CaptureFrameStatus::Captured)
    }
}

impl CaptureBackend for MacosCaptureBackend {
    fn list_displays(&self) -> Vec<DisplayInfo> {
        let mut list: Vec<DisplayInfo> = self
            .refresh_cg_displays()
            .into_iter()
            .map(|(_, d)| d)
            .collect();
        let sim = self
            .simulated_virtual
            .read()
            .unwrap_or_else(|e| e.into_inner());
        for vd in sim.iter() {
            if let Some(existing) = list.iter_mut().find(|d| d.id == vd.id) {
                *existing = vd.clone();
            } else {
                list.push(vd.clone());
            }
        }
        if list.is_empty() {
            list.push(DisplayInfo {
                id: "synthetic-0".to_string(),
                name: "Headless Fallback Display".to_string(),
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
                scale_factor: 1.0,
                primary: true,
                is_virtual: Some(false),
                preset: None,
            });
        }
        list
    }

    fn capture_rgba(&self, display_id: &str) -> Result<RawRgbaFrame, String> {
        let mut frame = RawRgbaFrame::default();
        self.capture_rgba_into(display_id, true, &mut frame)?;
        Ok(frame)
    }

    fn capture_rgba_into(
        &self,
        display_id: &str,
        include_cursor: bool,
        out: &mut RawRgbaFrame,
    ) -> Result<(), String> {
        self.capture_with_options(display_id, include_cursor, 1000, None, out)
            .map(|_| ())
    }

    fn capture_rgba_if_changed_scaled(
        &self,
        display_id: &str,
        include_cursor: bool,
        output_scale_permille: u16,
        last_seq: &mut u64,
        out: &mut RawRgbaFrame,
    ) -> Result<CaptureFrameStatus, String> {
        let prev_seq = *last_seq;
        let status = self.capture_with_options(
            display_id,
            include_cursor,
            output_scale_permille,
            Some(last_seq),
            out,
        )?;
        if matches!(status, CaptureFrameStatus::Captured) && *last_seq == prev_seq {
            // Fallback path (CGDisplayCreateImage / standby) didn't advance SCK seq.
            *last_seq = 0;
        }
        Ok(status)
    }

    fn capture_native_if_changed_scaled(
        &self,
        display_id: &str,
        include_cursor: bool,
        output_scale_permille: u16,
        last_seq: &mut u64,
    ) -> Result<NativeCaptureOutcome, String> {
        {
            let sim = self
                .simulated_virtual
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if sim.iter().any(|d| d.id == display_id) {
                return Ok(NativeCaptureOutcome::Unsupported);
            }
        }
        let find_target =
            |list: &[(CGDirectDisplayID, DisplayInfo)]| -> Option<(CGDirectDisplayID, u32, u32)> {
                if display_id.is_empty() || display_id == "primary" {
                    list.iter()
                        .find(|(_, d)| d.primary)
                        .or_else(|| list.first())
                        .map(|(id, d)| (*id, d.width, d.height))
                } else {
                    list.iter()
                        .find(|(_, d)| d.id == display_id)
                        .map(|(id, d)| (*id, d.width, d.height))
                }
            };

        let mut cg_list = self.cached_cg_displays();
        let target = match find_target(&cg_list) {
            Some(found) => Some(found),
            None => {
                cg_list = self.refresh_cg_displays();
                find_target(&cg_list)
            }
        };
        let Some((cg_id, px_w, px_h)) = target else {
            return Ok(NativeCaptureOutcome::Unsupported);
        };
        let (target_w, target_h) = scaled_even_dimensions(px_w, px_h, output_scale_permille);
        match self.sck.capture_native_into(
            SckCaptureTarget {
                cg_id,
                width: target_w,
                height: target_h,
                include_cursor,
                max_fps: self.target_fps.load(Ordering::Relaxed),
            },
            Some(last_seq),
        ) {
            Ok(outcome) => Ok(outcome),
            Err(err) if err == "macos_screen_permission_denied" => Err(err),
            Err(_) => Ok(NativeCaptureOutcome::Unsupported),
        }
    }

    fn query_cursor_shape(&self) -> RemoteCursorShape {
        self.cursor_tracker.query()
    }

    fn upsert_virtual_display(&self, mut info: DisplayInfo) {
        info.width = info.width.max(1);
        info.height = info.height.max(1);
        info.is_virtual = Some(true);
        {
            let mut guard = self
                .simulated_virtual
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.iter_mut().find(|d| d.id == info.id) {
                *existing = info;
            } else {
                guard.push(info);
            }
        }
        self.invalidate_display_cache();
    }

    fn remove_virtual_display(&self, id: &str) -> bool {
        let removed = {
            let mut guard = self
                .simulated_virtual
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let before = guard.len();
            guard.retain(|d| d.id != id);
            guard.len() != before
        };
        if removed {
            self.invalidate_display_cache();
        }
        removed
    }

    fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
        self.simulated_virtual
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_target_fps(&self, fps: u32) {
        let capped = if fps <= 60 { 60 } else { fps.clamp(61, 144) };
        self.target_fps.store(capped, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_arrow_cursor_draws_scaled_cursor_and_clips_at_edges() {
        let mut buf = vec![42u8; 40 * 40 * 4];
        // Scale 1x at (10, 10)
        composite_arrow_cursor(&mut buf, 40, 40, 10, 10, 1);
        let px_at = |b: &[u8], x: usize, y: usize| -> [u8; 4] {
            let i = (y * 40 + x) * 4;
            [b[i], b[i + 1], b[i + 2], b[i + 3]]
        };
        assert_eq!(px_at(&buf, 10, 10), [255, 255, 255, 255]);
        assert_eq!(px_at(&buf, 11, 12), [16, 16, 16, 255]);
        assert_eq!(px_at(&buf, 15, 10), [42, 42, 42, 42]);

        // Scale 2x (Retina) at (4, 4) -> 2x2 blocks per mask cell
        let mut buf2x = vec![99u8; 40 * 40 * 4];
        composite_arrow_cursor(&mut buf2x, 40, 40, 4, 4, 2);
        assert_eq!(px_at(&buf2x, 4, 4), [255, 255, 255, 255]);
        assert_eq!(px_at(&buf2x, 5, 5), [255, 255, 255, 255]);
        // Mask cell (mx=1, my=2) is black fill [16,16,16,255] at pixels (6..8, 8..10)
        assert_eq!(px_at(&buf2x, 6, 8), [16, 16, 16, 255]);
        assert_eq!(px_at(&buf2x, 7, 9), [16, 16, 16, 255]);
        assert_eq!(px_at(&buf2x, 12, 4), [99, 99, 99, 99]);

        // Edge clipping at (0, 0), (width - 1, height - 1), and negative coords must not panic
        composite_arrow_cursor(&mut buf2x, 40, 40, 0, 0, 3);
        composite_arrow_cursor(&mut buf2x, 40, 40, 39, 39, 3);
        composite_arrow_cursor(&mut buf2x, 40, 40, -5, -5, 2);
        assert_eq!(px_at(&buf2x, 39, 39), [255, 255, 255, 255]);
    }

    #[test]
    fn privacy_curtain_snapshot_filters_per_display_and_increments_epoch() {
        let (e0, _) = current_curtain_snapshot_for_display(1);
        macos_set_privacy_curtain_windows(vec![(1, 1001), (2, 2002)]);
        let (e1_d1, ids_d1) = current_curtain_snapshot_for_display(1);
        let (e1_d2, ids_d2) = current_curtain_snapshot_for_display(2);
        let (e1_vd, ids_vd) = current_curtain_snapshot_for_display(327);
        assert!(e1_d1 > e0);
        assert_eq!(e1_d1, e1_d2);
        assert_eq!(e1_d1, e1_vd);
        assert_eq!(ids_d1, vec![1001]);
        assert_eq!(ids_d2, vec![2002]);
        assert!(
            ids_vd.is_empty(),
            "virtual display without a curtain window must not inherit physical curtain IDs"
        );

        macos_set_privacy_curtain_windows(Vec::new());
        let (e2, ids2) = current_curtain_snapshot_for_display(1);
        assert!(e2 > e1_d1);
        assert!(ids2.is_empty());
    }
}
