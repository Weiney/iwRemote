use std::ffi::c_void;
use std::fmt;
use std::ptr::NonNull;

use crate::bgra::copy_bgra_strided_to_rgba;
use crate::RawRgbaFrame;

const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferLockBaseAddress(pixel_buffer: *mut c_void, lock_flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixel_buffer: *mut c_void, unlock_flags: u64) -> i32;
    fn CVPixelBufferGetWidth(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetBytesPerRow(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetBaseAddress(pixel_buffer: *mut c_void) -> *mut c_void;
}

/// RAII-retained CoreVideo `CVPixelBufferRef` (BGRA) captured from ScreenCaptureKit.
///
/// Retaining the pixel buffer directly lets the macOS VideoToolbox H.264 encoder consume
/// the native IOSurface-backed `CVPixelBuffer` with zero `BGRA -> RGBA -> BGRA` copies.
pub struct MacosPixelBuffer {
    raw: NonNull<c_void>,
    width: u32,
    height: u32,
}

// SAFETY: [Category 9 — Send/Sync] `CVPixelBufferRef` is CoreFoundation reference-counted and
// treated strictly read-only here (locked read-only for CPU readback or passed to VideoToolbox).
unsafe impl Send for MacosPixelBuffer {}
// SAFETY: [Category 9 — Send/Sync] Same immutable CoreFoundation reference-counting invariant.
unsafe impl Sync for MacosPixelBuffer {}

impl MacosPixelBuffer {
    /// Retains a borrowed non-null `CVPixelBufferRef` (+1 `CFRetain`) and reads its dimensions.
    ///
    /// # Safety
    /// `ptr` must be a valid `CVPixelBufferRef` (or NULL, in which case `None` is returned).
    pub unsafe fn retain_raw(ptr: *mut c_void) -> Option<Self> {
        let non_null = NonNull::new(ptr)?;
        let w = u32::try_from(CVPixelBufferGetWidth(non_null.as_ptr())).ok()?;
        let h = u32::try_from(CVPixelBufferGetHeight(non_null.as_ptr())).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let retained = CFRetain(non_null.as_ptr().cast());
        let raw = NonNull::new(retained.cast_mut())?;
        Some(Self {
            raw,
            width: w,
            height: h,
        })
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.raw.as_ptr()
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Materializes tightly-packed RGBA pixels from this read-only BGRA `CVPixelBuffer`.
    pub fn copy_to_rgba(&self, out: &mut RawRgbaFrame) -> Result<(), String> {
        struct LockGuard(*mut c_void);
        impl Drop for LockGuard {
            fn drop(&mut self) {
                // SAFETY: [Category 8 — FFI] Unlocks the read-only lock acquired below.
                let _ = unsafe {
                    CVPixelBufferUnlockBaseAddress(self.0, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY)
                };
            }
        }

        let pb = self.raw.as_ptr();
        // SAFETY: [Category 8 — FFI] `pb` is a valid retained `CVPixelBufferRef`.
        if unsafe { CVPixelBufferLockBaseAddress(pb, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) } != 0 {
            return Err("CVPixelBufferLockBaseAddress failed".to_string());
        }
        let _guard = LockGuard(pb);

        // SAFETY: [Category 8 — FFI] `pb` is read-only locked for the lifetime of `_guard`.
        let w = unsafe { CVPixelBufferGetWidth(pb) };
        let h = unsafe { CVPixelBufferGetHeight(pb) };
        let bpr = unsafe { CVPixelBufferGetBytesPerRow(pb) };
        let base = unsafe { CVPixelBufferGetBaseAddress(pb) };
        let (Ok(w32), Ok(h32)) = (u32::try_from(w), u32::try_from(h)) else {
            return Err("CVPixelBuffer dimensions exceed u32".to_string());
        };
        let total_bytes = bpr
            .checked_mul(h)
            .ok_or_else(|| "CVPixelBuffer byte size overflow".to_string())?;
        if w32 == 0 || h32 == 0 || bpr == 0 || base.is_null() {
            return Err("CVPixelBuffer has empty dimensions or null base address".to_string());
        }
        // SAFETY: [Category 10 — Bounds] `base` is locked read-only for `bpr * h` bytes.
        let src = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), total_bytes) };
        copy_bgra_strided_to_rgba(src, bpr, w32, h32, out)
    }
}

impl Clone for MacosPixelBuffer {
    fn clone(&self) -> Self {
        // SAFETY: [Category 12 — Resource Ownership] Retains +1 reference balanced by `Drop::drop`.
        let retained = unsafe { CFRetain(self.raw.as_ptr().cast()) };
        Self {
            raw: NonNull::new(retained.cast_mut()).unwrap_or(self.raw),
            width: self.width,
            height: self.height,
        }
    }
}

impl Drop for MacosPixelBuffer {
    fn drop(&mut self) {
        // SAFETY: [Category 12 — Resource Ownership] Releases the +1 `CFRetain` held by `self`.
        unsafe { CFRelease(self.raw.as_ptr().cast()) };
    }
}

impl fmt::Debug for MacosPixelBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MacosPixelBuffer")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}
