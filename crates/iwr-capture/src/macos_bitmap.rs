use std::ffi::c_void;
use std::ptr::{self, null_mut, NonNull};

use super::{CGPoint, CGRect, CGSize, CfOwned, BITMAP_INFO_RGBX};
use crate::RawRgbaFrame;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *const c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGBitmapContextGetData(context: *const c_void) -> *mut c_void;
    fn CGBitmapContextGetBytesPerRow(context: *const c_void) -> usize;
    fn CGContextDrawImage(context: *const c_void, rect: CGRect, image: *const c_void);
}

struct CachedCtx {
    width: usize,
    height: usize,
    bytes_per_row: usize,
    byte_len: usize,
    ctx: CfOwned,
    data: NonNull<u8>,
}

// SAFETY: [Category 9 — Send/Sync] `CachedCtx` owns a `CGBitmapContext` created
// with `data = NULL` (CoreGraphics-managed backing store) and its backing pointer.
// Access is serialized by `Mutex<CachedBitmapContext>` on `MacosCaptureBackend`.
unsafe impl Send for CachedCtx {}

/// Reuses CoreGraphics color space and bitmap context across frames of matching dimensions.
pub(super) struct CachedBitmapContext {
    color_space: Option<CfOwned>,
    ctx: Option<CachedCtx>,
}

// SAFETY: [Category 9 — Send/Sync] `CGColorSpaceRef` from `CGColorSpaceCreateDeviceRGB`
// is an immutable CoreGraphics singleton and `CachedCtx` is `Send`; callers guard with `Mutex`.
unsafe impl Send for CachedBitmapContext {}

impl CachedBitmapContext {
    pub(super) const fn new() -> Self {
        Self {
            color_space: None,
            ctx: None,
        }
    }

    fn ensure_color_space(&mut self) -> Result<*const c_void, String> {
        if let Some(ref cs) = self.color_space {
            return Ok(cs.0);
        }
        // SAFETY: [Category 8 — FFI] `CGColorSpaceCreateDeviceRGB` takes no arguments and
        // returns a +1 retained `CGColorSpaceRef` (or NULL) immediately wrapped in `CfOwned`.
        let cs = CfOwned(unsafe { CGColorSpaceCreateDeviceRGB() });
        if cs.0.is_null() {
            return Err("CGColorSpaceCreateDeviceRGB returned NULL".to_string());
        }
        let ptr = cs.0;
        self.color_space = Some(cs);
        Ok(ptr)
    }

    fn ensure_context(
        &mut self,
        width: usize,
        height: usize,
        bytes_per_row: usize,
    ) -> Result<&CachedCtx, String> {
        let needs_recreate = !matches!(
            self.ctx,
            Some(ref c) if c.width == width && c.height == height
        );
        if needs_recreate {
            let cs = self.ensure_color_space()?;
            // SAFETY: [Category 8 — FFI] `cs` is a valid retained `CGColorSpaceRef`; passing
            // `null_mut()` requests CoreGraphics-owned backing memory freed on `CFRelease`.
            let ctx = CfOwned(unsafe {
                CGBitmapContextCreate(
                    null_mut(),
                    width,
                    height,
                    8,
                    bytes_per_row,
                    cs,
                    BITMAP_INFO_RGBX,
                )
            });
            if ctx.0.is_null() {
                return Err("CGBitmapContextCreate returned NULL".to_string());
            }

            // SAFETY: [Category 8 — FFI] `ctx.0` was verified non-null above and is a valid
            // `CGBitmapContextRef` created with CoreGraphics-managed backing storage.
            let raw_data = unsafe { CGBitmapContextGetData(ctx.0) }.cast::<u8>();
            let data = NonNull::new(raw_data)
                .ok_or_else(|| "CGBitmapContextGetData returned NULL".to_string())?;

            // SAFETY: [Category 8 — FFI] `ctx.0` is a valid non-null `CGBitmapContextRef`.
            let cg_bpr = unsafe { CGBitmapContextGetBytesPerRow(ctx.0) };
            if cg_bpr < bytes_per_row {
                return Err("CGBitmapContext stride smaller than expected".to_string());
            }
            let cg_len = cg_bpr
                .checked_mul(height)
                .ok_or_else(|| "CGBitmapContext backing buffer size overflow".to_string())?;

            // Pre-fill once on creation so ignored `NoneSkipLast` alpha slots start at 255.
            // SAFETY: [Category 4 / 10 — Uninitialized / Bounds] `data` points to the `cg_len`-byte
            // backing allocation owned by `ctx` (`cg_bpr * height`), and no alias exists.
            unsafe { ptr::write_bytes(data.as_ptr(), 255, cg_len) };

            self.ctx = Some(CachedCtx {
                width,
                height,
                bytes_per_row: cg_bpr,
                byte_len: cg_len,
                ctx,
                data,
            });
        }
        self.ctx
            .as_ref()
            .ok_or_else(|| "cached bitmap context missing".to_string())
    }

    pub(super) fn draw_into(
        &mut self,
        img: *const c_void,
        out: &mut RawRgbaFrame,
    ) -> Result<(), String> {
        if img.is_null() {
            return Err("CGImage is NULL".to_string());
        }
        // SAFETY: [Category 8 — FFI] `img` is checked non-null above and points to a valid `CGImageRef`.
        let width_usize = unsafe { CGImageGetWidth(img) };
        // SAFETY: [Category 8 — FFI] `img` is checked non-null above and points to a valid `CGImageRef`.
        let height_usize = unsafe { CGImageGetHeight(img) };
        if width_usize == 0 || height_usize == 0 {
            return Err("CGImage has zero dimensions".to_string());
        }
        let width = u32::try_from(width_usize).map_err(|_| "CGImage width overflow".to_string())?;
        let height =
            u32::try_from(height_usize).map_err(|_| "CGImage height overflow".to_string())?;
        let bytes_per_row = width_usize
            .checked_mul(4)
            .ok_or_else(|| "CGImage stride overflow".to_string())?;
        let total_bytes = bytes_per_row
            .checked_mul(height_usize)
            .ok_or_else(|| "CGImage buffer size overflow".to_string())?;

        let cached = self.ensure_context(width_usize, height_usize, bytes_per_row)?;
        let rect = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: f64::from(width),
                height: f64::from(height),
            },
        };
        // SAFETY: [Category 8 — FFI] `cached.ctx.0` is a valid `CGBitmapContextRef` owned by `self`
        // (exclusively borrowed via `&mut self`) and `img` is a valid `CGImageRef`.
        unsafe { CGContextDrawImage(cached.ctx.0, rect, img) };

        out.width = width;
        out.height = height;
        out.rgba.resize(total_bytes, 255);

        // SAFETY: [Category 1 / 10 — Aliasing / Bounds] `cached.data` covers `cached.byte_len`
        // bytes (`cached.bytes_per_row * cached.height`), initialized on creation and written by
        // `CGContextDrawImage` above; no mutable reference to `cached.data` exists here.
        let src = unsafe { std::slice::from_raw_parts(cached.data.as_ptr(), cached.byte_len) };
        if cached.bytes_per_row == bytes_per_row {
            out.rgba.copy_from_slice(&src[..total_bytes]);
        } else {
            for row in 0..height_usize {
                let src_start = row * cached.bytes_per_row;
                let dst_start = row * bytes_per_row;
                out.rgba[dst_start..dst_start + bytes_per_row]
                    .copy_from_slice(&src[src_start..src_start + bytes_per_row]);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn cached_context_ptr(&self) -> Option<*const c_void> {
        self.ctx.as_ref().map(|c| c.ctx.0)
    }

    #[cfg(test)]
    fn cached_color_space_ptr(&self) -> Option<*const c_void> {
        self.color_space.as_ref().map(|c| c.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGBitmapContextCreateImage(context: *const c_void) -> *mut c_void;
        fn CGContextSetRGBFillColor(
            context: *const c_void,
            red: f64,
            green: f64,
            blue: f64,
            alpha: f64,
        );
        fn CGContextFillRect(context: *const c_void, rect: CGRect);
    }

    fn make_solid_cg_image(w: usize, h: usize, r: f64, g: f64, b: f64) -> CfOwned {
        // SAFETY: Test-only CoreGraphics calls with valid stack/owned pointers guarded by `CfOwned`.
        unsafe {
            let cs = CfOwned(CGColorSpaceCreateDeviceRGB());
            assert!(!cs.0.is_null());
            let mut src_buf = vec![0u8; w * h * 4];
            let src_ctx = CfOwned(CGBitmapContextCreate(
                src_buf.as_mut_ptr().cast::<c_void>(),
                w,
                h,
                8,
                w * 4,
                cs.0,
                BITMAP_INFO_RGBX,
            ));
            assert!(!src_ctx.0.is_null());
            CGContextSetRGBFillColor(src_ctx.0, r, g, b, 1.0);
            CGContextFillRect(
                src_ctx.0,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: w as f64,
                        height: h as f64,
                    },
                },
            );
            let img = CfOwned(CGBitmapContextCreateImage(src_ctx.0));
            assert!(!img.0.is_null());
            img
        }
    }

    #[test]
    fn cached_bitmap_context_reuses_buffer_and_recreates_only_on_dimension_change() {
        let mut cache = CachedBitmapContext::new();
        let img_red_4x4 = make_solid_cg_image(4, 4, 1.0, 0.0, 0.0);
        let img_blue_4x4 = make_solid_cg_image(4, 4, 0.0, 0.0, 1.0);
        let img_green_8x6 = make_solid_cg_image(8, 6, 0.0, 1.0, 0.0);

        let mut out = RawRgbaFrame {
            width: 0,
            height: 0,
            rgba: Vec::with_capacity(64),
        };
        let ptr = out.rgba.as_ptr();
        let cap = out.rgba.capacity();

        cache
            .draw_into(img_red_4x4.0, &mut out)
            .expect("draw red 4x4");
        assert_eq!((out.width, out.height), (4, 4));
        assert_eq!(out.rgba.as_ptr(), ptr, "buffer capacity must be reused");
        assert_eq!(out.rgba.capacity(), cap);
        for px in out.rgba.as_chunks::<4>().0 {
            assert_eq!(*px, [255, 0, 0, 255]);
        }

        let cs_ptr_1 = cache.cached_color_space_ptr().expect("color space cached");
        let ctx_ptr_1 = cache.cached_context_ptr().expect("context cached");

        // Second frame with identical dimensions reuses both color space and bitmap context.
        cache
            .draw_into(img_blue_4x4.0, &mut out)
            .expect("draw blue 4x4");
        assert_eq!(cache.cached_color_space_ptr(), Some(cs_ptr_1));
        assert_eq!(cache.cached_context_ptr(), Some(ctx_ptr_1));
        for px in out.rgba.as_chunks::<4>().0 {
            assert_eq!(*px, [0, 0, 255, 255]);
        }

        // Dimension change keeps cached color space and recreates bitmap context.
        cache
            .draw_into(img_green_8x6.0, &mut out)
            .expect("draw green 8x6");
        assert_eq!((out.width, out.height), (8, 6));
        assert_eq!(cache.cached_color_space_ptr(), Some(cs_ptr_1));
        assert_ne!(cache.cached_context_ptr(), Some(ctx_ptr_1));
        for px in out.rgba.as_chunks::<4>().0 {
            assert_eq!(*px, [0, 255, 0, 255]);
        }
    }
}
