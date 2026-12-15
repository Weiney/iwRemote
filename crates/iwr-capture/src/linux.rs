use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::null;
use std::sync::{Mutex, OnceLock, RwLock};

use iwr_protocol::DisplayInfo;

use crate::bgra::copy_bgra_strided_to_rgba;
use crate::linux_wayland::{capture_wayland_grim_into, is_pure_wayland_session};
use crate::linux_xrandr::{clamp_capture_rect, query_xrandr_displays, select_display, CaptureRect};
use crate::synthetic::render_standby_rgba_into;
use crate::{CaptureBackend, RawRgbaFrame};

const Z_PIXMAP: c_int = 2;
const ALL_PLANES: c_ulong = !0;

#[repr(C)]
struct XImage {
    width: c_int,
    height: c_int,
    xoffset: c_int,
    format: c_int,
    data: *mut u8,
    byte_order: c_int,
    bitmap_unit: c_int,
    bitmap_bit_order: c_int,
    bitmap_pad: c_int,
    depth: c_int,
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
    obdata: *mut c_void,
    destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
}

struct X11Lib {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    default_screen: unsafe extern "C" fn(*mut c_void) -> c_int,
    root_window: unsafe extern "C" fn(*mut c_void, c_int) -> c_ulong,
    display_width: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    display_height: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    get_image: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_ulong,
        c_int,
    ) -> *mut XImage,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
}

// SAFETY: [Category 9 — Send/Sync] `X11Lib` holds immutable function pointers from `libX11.so.6`.
unsafe impl Send for X11Lib {}
// SAFETY: [Category 9 — Send/Sync] Function pointers in `X11Lib` have no shared mutable state.
unsafe impl Sync for X11Lib {}

fn load_x11() -> Option<&'static X11Lib> {
    static LIB: OnceLock<Option<X11Lib>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: [Category 8 — FFI] Static NUL-terminated soname passed to `dlopen`.
        let handle = unsafe { libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_LAZY) };
        if handle.is_null() {
            return None;
        }
        macro_rules! sym {
            ($cname:expr, $ty:ty) => {{
                // SAFETY: [Category 8 — FFI] `handle` is non-null from `dlopen` and `$cname` is NUL-terminated.
                let p = unsafe { libc::dlsym(handle, $cname.as_ptr()) };
                if p.is_null() {
                    // SAFETY: [Category 8 — FFI] Closes `handle` when a required X11 symbol is missing.
                    unsafe {
                        let _ = libc::dlclose(handle);
                    }
                    return None;
                }
                // SAFETY: [Category 8 — FFI] `p` is a valid C function symbol matching `$ty` in `<X11/Xlib.h>`.
                unsafe { core::mem::transmute::<*mut c_void, $ty>(p) }
            }};
        }
        Some(X11Lib {
            open_display: sym!(
                c"XOpenDisplay",
                unsafe extern "C" fn(*const c_char) -> *mut c_void
            ),
            close_display: sym!(c"XCloseDisplay", unsafe extern "C" fn(*mut c_void) -> c_int),
            default_screen: sym!(
                c"XDefaultScreen",
                unsafe extern "C" fn(*mut c_void) -> c_int
            ),
            root_window: sym!(
                c"XRootWindow",
                unsafe extern "C" fn(*mut c_void, c_int) -> c_ulong
            ),
            display_width: sym!(
                c"XDisplayWidth",
                unsafe extern "C" fn(*mut c_void, c_int) -> c_int
            ),
            display_height: sym!(
                c"XDisplayHeight",
                unsafe extern "C" fn(*mut c_void, c_int) -> c_int
            ),
            get_image: sym!(
                c"XGetImage",
                unsafe extern "C" fn(
                    *mut c_void,
                    c_ulong,
                    c_int,
                    c_int,
                    c_uint,
                    c_uint,
                    c_ulong,
                    c_int,
                ) -> *mut XImage
            ),
            free: sym!(c"XFree", unsafe extern "C" fn(*mut c_void) -> c_int),
        })
    })
    .as_ref()
}

struct CachedX11Display(*mut c_void);

// SAFETY: [Category 9 — Send] Access to `Display*` is serialized behind `LinuxCaptureBackend::x11_display` Mutex.
unsafe impl Send for CachedX11Display {}

impl Drop for CachedX11Display {
    fn drop(&mut self) {
        if !self.0.is_null() {
            if let Some(x11) = load_x11() {
                // SAFETY: [Category 8 — FFI] Closes owned non-null `Display*` connection once on drop.
                unsafe {
                    let _ = (x11.close_display)(self.0);
                }
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

pub struct LinuxCaptureBackend {
    simulated_virtual: RwLock<Vec<DisplayInfo>>,
    x11_display: Mutex<Option<CachedX11Display>>,
    wayland_dims: Mutex<(u32, u32)>,
}

impl Default for LinuxCaptureBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxCaptureBackend {
    pub fn new() -> Self {
        Self {
            simulated_virtual: RwLock::new(Vec::new()),
            x11_display: Mutex::new(None),
            wayland_dims: Mutex::new((1920, 1080)),
        }
    }

    fn with_x11_display<F, R>(&self, f: F) -> Option<R>
    where
        F: FnOnce(&X11Lib, *mut c_void) -> (R, bool),
    {
        std::env::var_os("DISPLAY")?;
        let x11 = load_x11()?;
        let mut guard = self.x11_display.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            // SAFETY: [Category 8 — FFI] `XOpenDisplay(NULL)` reads `DISPLAY` env var and returns `Display*` or NULL.
            let dpy = unsafe { (x11.open_display)(null()) };
            if dpy.is_null() {
                return None;
            }
            *guard = Some(CachedX11Display(dpy));
        }
        let dpy = guard.as_ref()?.0;
        let (res, keep_connection) = f(x11, dpy);
        if !keep_connection {
            *guard = None;
        }
        Some(res)
    }

    fn query_x11_displays(&self) -> Option<Vec<DisplayInfo>> {
        self.with_x11_display(|x11, dpy| {
            // SAFETY: [Category 8 — FFI] Queries default screen number, root window XID, and dimensions on valid `dpy`.
            let (root, w, h) = unsafe {
                let screen = (x11.default_screen)(dpy);
                let root = (x11.root_window)(dpy, screen);
                let rw = u32::try_from((x11.display_width)(dpy, screen).max(1)).unwrap_or(1);
                let rh = u32::try_from((x11.display_height)(dpy, screen).max(1)).unwrap_or(1);
                (root, rw, rh)
            };
            if let Some(xrandr_list) = query_xrandr_displays(dpy, root) {
                return (xrandr_list, true);
            }
            (
                vec![DisplayInfo {
                    id: "x11-0".to_string(),
                    name: "X11 Root Display".to_string(),
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                    scale_factor: 1.0,
                    primary: true,
                    is_virtual: Some(false),
                    preset: None,
                }],
                true,
            )
        })
    }

    fn capture_x11_region_into(
        &self,
        rect: CaptureRect,
        out: &mut RawRgbaFrame,
    ) -> Result<(), String> {
        if rect.width == 0 || rect.height == 0 {
            return Err("invalid zero-sized X11 capture region".to_string());
        }
        let Some(res) = self.with_x11_display(|x11, dpy| {
            // SAFETY: [Category 8 — FFI] Queries root window and screen bounds on locked `dpy`.
            let (root, root_w, root_h) = unsafe {
                let screen = (x11.default_screen)(dpy);
                let root = (x11.root_window)(dpy, screen);
                let rw = u32::try_from((x11.display_width)(dpy, screen).max(1)).unwrap_or(1);
                let rh = u32::try_from((x11.display_height)(dpy, screen).max(1)).unwrap_or(1);
                (root, rw, rh)
            };
            let Some(clamped) = clamp_capture_rect(rect, (root_w, root_h)) else {
                return (Err("X11 CRTC region outside root window bounds".to_string()), true);
            };
            // SAFETY: [Category 8 — FFI] `clamped` lies strictly within `[0..root_w, 0..root_h]` on `root`.
            let img = unsafe {
                (x11.get_image)(
                    dpy,
                    root,
                    clamped.x,
                    clamped.y,
                    clamped.width,
                    clamped.height,
                    ALL_PLANES,
                    Z_PIXMAP,
                )
            };
            if img.is_null() {
                return (Err("XGetImage returned NULL".to_string()), false);
            }
            // SAFETY: [Category 8 — FFI] `img` is non-null from `XGetImage` until destroyed below.
            let img_ref = unsafe { &*img };
            let copy_res = (|| -> Result<(), String> {
                if img_ref.data.is_null() {
                    return Err("XImage data pointer is NULL".to_string());
                }
                let layout = compute_ximage_layout(
                    (clamped.width, clamped.height),
                    img_ref.bytes_per_line,
                    img_ref.bits_per_pixel,
                )?;
                // SAFETY: [Category 10 — Bounds] `compute_ximage_layout` verified `total_src` bytes for `img_ref.data`.
                let src = unsafe { core::slice::from_raw_parts(img_ref.data.cast_const(), layout.total_src) };
                copy_ximage_bytes_to_rgba(src, layout, (clamped.width, clamped.height), out)
            })();

            if let Some(destroy) = img_ref.destroy_image {
                // SAFETY: [Category 8 — FFI] Invokes Xlib's `destroy_image` vtable hook on non-null `img`.
                unsafe {
                    let _ = destroy(img);
                }
            } else {
                if !img_ref.data.is_null() {
                    // SAFETY: [Category 8 — FFI] Frees heap buffer allocated by Xlib when `destroy_image` is absent.
                    unsafe { libc::free(img_ref.data.cast::<c_void>()) };
                }
                // SAFETY: [Category 8 — FFI] Frees `XImage` struct via `XFree`.
                unsafe {
                    let _ = (x11.free)(img.cast::<c_void>());
                }
            }
            (copy_res, true)
        }) else {
            return Err("libX11.so.6 or XOpenDisplay unavailable".to_string());
        };
        res
    }
}

#[derive(Clone, Copy)]
struct XImageLayout {
    bpp_bytes: usize,
    stride: usize,
    total_src: usize,
}

fn compute_ximage_layout(
    dims: (u32, u32),
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
) -> Result<XImageLayout, String> {
    let (width, height) = dims;
    if width == 0 || height == 0 {
        return Err("invalid zero-sized X11 capture region".to_string());
    }
    let bpp_bytes = match bits_per_pixel {
        32 => 4usize,
        24 => 3usize,
        other => return Err(format!("unsupported XImage bits_per_pixel: {other}")),
    };
    let w = usize::try_from(width).map_err(|_| "XImage width overflow".to_string())?;
    let h = usize::try_from(height).map_err(|_| "XImage height overflow".to_string())?;
    let stride = usize::try_from(bytes_per_line)
        .map_err(|_| format!("invalid negative XImage bytes_per_line: {bytes_per_line}"))?;
    let row_src_bytes = w
        .checked_mul(bpp_bytes)
        .ok_or_else(|| "XImage row byte length overflow".to_string())?;
    if stride < row_src_bytes {
        return Err(format!("XImage stride {stride} smaller than row bytes {row_src_bytes}"));
    }
    let _total_dst = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "XImage destination buffer size overflow".to_string())?;
    let total_src = (h - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(row_src_bytes))
        .ok_or_else(|| "XImage source buffer size overflow".to_string())?;
    Ok(XImageLayout {
        bpp_bytes,
        stride,
        total_src,
    })
}

fn copy_ximage_bytes_to_rgba(
    src: &[u8],
    layout: XImageLayout,
    dims: (u32, u32),
    out: &mut RawRgbaFrame,
) -> Result<(), String> {
    let (width, height) = dims;
    match layout.bpp_bytes {
        4 => copy_bgra_strided_to_rgba(src, layout.stride, width, height, out),
        3 => {
            let w = usize::try_from(width).map_err(|_| "XImage width overflow".to_string())?;
            let h = usize::try_from(height).map_err(|_| "XImage height overflow".to_string())?;
            let row_src = w.checked_mul(3).ok_or_else(|| "XImage row overflow".to_string())?;
            if src.len() < layout.total_src || layout.stride < row_src {
                return Err("XImage 24bpp buffer smaller than required layout".to_string());
            }
            let dst_row = w.checked_mul(4).ok_or_else(|| "RGBA row overflow".to_string())?;
            let total_dst = dst_row.checked_mul(h).ok_or_else(|| "RGBA size overflow".to_string())?;
            out.width = width;
            out.height = height;
            out.rgba.resize(total_dst, 0);
            for row in 0..h {
                let rs = &src[row * layout.stride..row * layout.stride + row_src];
                let rd = &mut out.rgba[row * dst_row..(row + 1) * dst_row];
                for (&s, d) in rs
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(rd.as_chunks_mut::<4>().0.iter_mut())
                {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            }
            Ok(())
        }
        other => Err(format!("unsupported XImage bpp_bytes: {other}")),
    }
}

impl CaptureBackend for LinuxCaptureBackend {
    fn list_displays(&self) -> Vec<DisplayInfo> {
        let mut list = self.query_x11_displays().unwrap_or_default();
        if list.is_empty()
            && is_pure_wayland_session(std::env::var("WAYLAND_DISPLAY").ok().as_deref(), false)
        {
            let (w, h) = *self.wayland_dims.lock().unwrap_or_else(|e| e.into_inner());
            list.push(DisplayInfo {
                id: "wayland-0".to_string(),
                name: "Wayland Display".to_string(),
                x: 0,
                y: 0,
                width: w,
                height: h,
                scale_factor: 1.0,
                primary: true,
                is_virtual: Some(false),
                preset: None,
            });
        }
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
        _include_cursor: bool,
        out: &mut RawRgbaFrame,
    ) -> Result<(), String> {
        {
            let sim = self
                .simulated_virtual
                .read()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(vd) = sim.iter().find(|d| d.id == display_id) {
                render_standby_rgba_into(vd.width, vd.height, out);
                return Ok(());
            }
        }

        if let Some(displays) = self.query_x11_displays() {
            let target = select_display(&displays, display_id)
                .ok_or_else(|| format!("unknown display id: {display_id}"))?;
            return self.capture_x11_region_into(
                CaptureRect {
                    x: target.x,
                    y: target.y,
                    width: target.width,
                    height: target.height,
                },
                out,
            );
        }

        if is_pure_wayland_session(std::env::var("WAYLAND_DISPLAY").ok().as_deref(), false) {
            if display_id.is_empty() || display_id == "primary" || display_id == "wayland-0" {
                if capture_wayland_grim_into(out).is_ok() && out.width > 0 && out.height > 0 {
                    *self.wayland_dims.lock().unwrap_or_else(|e| e.into_inner()) =
                        (out.width, out.height);
                } else {
                    let (w, h) = *self.wayland_dims.lock().unwrap_or_else(|e| e.into_inner());
                    render_standby_rgba_into(w, h, out);
                }
                return Ok(());
            }
            return Err(format!("unknown display id: {display_id}"));
        }

        if display_id.is_empty() || display_id == "primary" || display_id == "synthetic-0" {
            render_standby_rgba_into(1280, 720, out);
            return Ok(());
        }

        Err(format!("unknown display id: {display_id}"))
    }

    fn upsert_virtual_display(&self, mut info: DisplayInfo) {
        info.width = info.width.max(1);
        info.height = info.height.max(1);
        info.is_virtual = Some(true);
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

    fn remove_virtual_display(&self, id: &str) -> bool {
        let mut guard = self
            .simulated_virtual
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|d| d.id != id);
        guard.len() != before
    }

    fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
        self.simulated_virtual
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ximage_layout_rejects_zero_bad_bpp_small_stride_and_overflow() {
        assert!(compute_ximage_layout((0, 10), 40, 32).is_err());
        assert!(compute_ximage_layout((10, 0), 40, 32).is_err());
        assert!(compute_ximage_layout((10, 10), 40, 16).is_err());
        assert!(compute_ximage_layout((10, 10), -40, 32).is_err());
        assert!(compute_ximage_layout((10, 10), 29, 24).is_err());
        assert!(compute_ximage_layout((u32::MAX, u32::MAX), i32::MAX, 32).is_err());

        let l24 = compute_ximage_layout((2, 3), 8, 24).unwrap();
        assert_eq!((l24.bpp_bytes, l24.stride, l24.total_src), (3, 8, 22));
        let l32 = compute_ximage_layout((4, 2), 16, 32).unwrap();
        assert_eq!((l32.bpp_bytes, l32.stride, l32.total_src), (4, 16, 32));
    }

    #[test]
    fn ximage_24bpp_and_32bpp_conversion_respects_stride_without_overread() {
        let mut bgr24 = vec![0xAAu8; 14];
        bgr24[0..6].copy_from_slice(&[10, 20, 30, 40, 50, 60]);
        bgr24[8..14].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        let mut out = RawRgbaFrame::default();
        let l24 = compute_ximage_layout((2, 2), 8, 24).unwrap();
        copy_ximage_bytes_to_rgba(&bgr24, l24, (2, 2), &mut out).unwrap();
        assert_eq!((out.width, out.height), (2, 2));
        assert_eq!(
            out.rgba,
            [30, 20, 10, 255, 60, 50, 40, 255, 3, 2, 1, 255, 6, 5, 4, 255]
        );

        let bgra32 = [10, 20, 30, 0, 40, 50, 60, 128];
        let l32 = compute_ximage_layout((2, 1), 8, 32).unwrap();
        copy_ximage_bytes_to_rgba(&bgra32, l32, (2, 1), &mut out).unwrap();
        assert_eq!(out.rgba, [30, 20, 10, 255, 60, 50, 40, 255]);
    }
}
