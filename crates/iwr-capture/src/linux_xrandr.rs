use std::collections::HashSet;

use iwr_protocol::DisplayInfo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawXrandrCrtc {
    pub crtc_id: usize,
    pub output_id: usize,
    pub output_name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub fn clamp_capture_rect(rect: CaptureRect, root_size: (u32, u32)) -> Option<CaptureRect> {
    if rect.width == 0 || rect.height == 0 || root_size.0 == 0 || root_size.1 == 0 {
        return None;
    }
    let (x0, y0) = (i64::from(rect.x).max(0), i64::from(rect.y).max(0));
    let x1 = (i64::from(rect.x) + i64::from(rect.width)).min(i64::from(root_size.0));
    let y1 = (i64::from(rect.y) + i64::from(rect.height)).min(i64::from(root_size.1));
    (x1 > x0 && y1 > y0).then(|| CaptureRect {
        x: i32::try_from(x0).unwrap_or(0),
        y: i32::try_from(y0).unwrap_or(0),
        width: u32::try_from(x1 - x0).unwrap_or(1),
        height: u32::try_from(y1 - y0).unwrap_or(1),
    })
}

pub fn normalize_xrandr_crtcs(raw: &[RawXrandrCrtc], primary_output: usize) -> Vec<DisplayInfo> {
    let mut active: Vec<&RawXrandrCrtc> =
        raw.iter().filter(|c| c.width > 0 && c.height > 0).collect();
    if active.is_empty() {
        return Vec::new();
    }
    active.sort_by_key(|c| (c.x, c.y, c.crtc_id, c.output_id));
    let primary_crtc = active
        .iter()
        .find(|c| primary_output != 0 && c.output_id == primary_output)
        .or_else(|| active.iter().find(|c| c.x == 0 && c.y == 0))
        .unwrap_or(&active[0])
        .crtc_id;
    active.sort_by_key(|c| (c.crtc_id != primary_crtc, c.x, c.y, c.crtc_id));

    let mut used = HashSet::with_capacity(active.len());
    active
        .into_iter()
        .enumerate()
        .map(|(idx, c)| {
            let t = c.output_name.trim();
            let name = if t.is_empty() { format!("Display {}", idx + 1) } else { t.to_string() };
            let base = if t.is_empty() { format!("xrandr-crtc-{}", c.crtc_id) } else { format!("xrandr-{t}") };
            let id = if used.insert(base.clone()) {
                base
            } else {
                let alt = format!("{base}-{}", c.crtc_id);
                used.insert(alt.clone());
                alt
            };
            DisplayInfo {
                id, name, x: c.x, y: c.y, width: c.width, height: c.height,
                scale_factor: 1.0, primary: c.crtc_id == primary_crtc, is_virtual: Some(false), preset: None,
            }
        })
        .collect()
}

pub fn select_display<'a>(displays: &'a [DisplayInfo], display_id: &str) -> Option<&'a DisplayInfo> {
    if display_id.is_empty() || display_id == "primary" {
        displays.iter().find(|d| d.primary).or_else(|| displays.first())
    } else {
        displays.iter().find(|d| d.id == display_id)
    }
}

#[cfg(target_os = "linux")]
mod ffi {
    use std::ffi::{c_char, c_int, c_uint, c_ulong, c_ushort, c_void};
    use std::sync::OnceLock;

    use iwr_protocol::DisplayInfo;

    use super::{normalize_xrandr_crtcs, RawXrandrCrtc};

    const RR_DISCONNECTED: c_ushort = 1;

    #[repr(C)]
    struct XRRScreenResources {
        timestamps: [c_ulong; 2],
        ncrtc: c_int,
        crtcs: *mut c_ulong,
        noutput: c_int,
        outputs: *mut c_ulong,
        nmode: c_int,
        modes: *mut c_void,
    }

    #[repr(C)]
    struct XRRCrtcInfo {
        timestamp: c_ulong,
        pos: [c_int; 2],
        dims: [c_uint; 2],
        mode: c_ulong,
        rotation: c_ushort,
        noutput: c_int,
        outputs: *mut c_ulong,
        rotations: c_ushort,
        npossible: c_int,
        possible: *mut c_ulong,
    }

    #[repr(C)]
    struct XRROutputInfo {
        timestamp: c_ulong,
        crtc: c_ulong,
        name: *mut c_char,
        name_len: c_int,
        mm_dims: [c_ulong; 2],
        connection: c_ushort,
        subpixel_order: c_ushort,
        ncrtc: c_int,
        crtcs: *mut c_ulong,
        nclone: c_int,
        clones: *mut c_ulong,
        mode_counts: [c_int; 2],
        modes: *mut c_ulong,
    }

    type GetResFn = unsafe extern "C" fn(*mut c_void, c_ulong) -> *mut XRRScreenResources;
    type GetCrtcFn = unsafe extern "C" fn(*mut c_void, *mut XRRScreenResources, c_ulong) -> *mut XRRCrtcInfo;
    type GetOutFn = unsafe extern "C" fn(*mut c_void, *mut XRRScreenResources, c_ulong) -> *mut XRROutputInfo;
    type FreeCrtcFn = unsafe extern "C" fn(*mut XRRCrtcInfo);
    type FreeOutFn = unsafe extern "C" fn(*mut XRROutputInfo);
    type FreeResFn = unsafe extern "C" fn(*mut XRRScreenResources);
    type GetPrimaryFn = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_ulong;

    struct XRandrLib {
        get_res: GetResFn,
        get_crtc: GetCrtcFn,
        get_out: GetOutFn,
        free_crtc: FreeCrtcFn,
        free_out: FreeOutFn,
        free_res: FreeResFn,
        get_primary: GetPrimaryFn,
    }

    // SAFETY: [Category 9 — Send/Sync] Function pointers come from persistent `libXrandr.so.2`.
    unsafe impl Send for XRandrLib {}
    // SAFETY: [Category 9 — Send/Sync] Immutable function pointers carry no interior mutability.
    unsafe impl Sync for XRandrLib {}

    struct XrrGuard<T>(*mut T, unsafe extern "C" fn(*mut T));
    impl<T> Drop for XrrGuard<T> {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: [Category 8 — FFI] Frees non-null XRandR struct allocation once.
                unsafe { (self.1)(self.0) };
            }
        }
    }

    fn load_xrandr() -> Option<&'static XRandrLib> {
        static LIB: OnceLock<Option<XRandrLib>> = OnceLock::new();
        LIB.get_or_init(|| {
            // SAFETY: [Category 8 — FFI] Static NUL-terminated library name passed to `dlopen`.
            let h = unsafe { libc::dlopen(c"libXrandr.so.2".as_ptr(), libc::RTLD_LAZY) };
            if h.is_null() { return None; }
            let mut ptrs = [core::ptr::null_mut(); 7];
            let names = [
                c"XRRGetScreenResourcesCurrent", c"XRRGetCrtcInfo", c"XRRGetOutputInfo",
                c"XRRFreeCrtcInfo", c"XRRFreeOutputInfo", c"XRRFreeScreenResources", c"XRRGetOutputPrimary",
            ];
            for (slot, name) in ptrs.iter_mut().zip(names) {
                // SAFETY: [Category 8 — FFI] `h` is non-null from `dlopen` and `name` is NUL-terminated.
                *slot = unsafe { libc::dlsym(h, name.as_ptr()) };
                if slot.is_null() {
                    // SAFETY: [Category 8 — FFI] Closes `h` when a required symbol is missing.
                    unsafe { let _ = libc::dlclose(h); }
                    return None;
                }
            }
            // SAFETY: [Category 8 — FFI] Each non-null `dlsym` symbol matches `<X11/extensions/Xrandr.h>`.
            unsafe {
                Some(XRandrLib {
                    get_res: core::mem::transmute::<*mut c_void, GetResFn>(ptrs[0]),
                    get_crtc: core::mem::transmute::<*mut c_void, GetCrtcFn>(ptrs[1]),
                    get_out: core::mem::transmute::<*mut c_void, GetOutFn>(ptrs[2]),
                    free_crtc: core::mem::transmute::<*mut c_void, FreeCrtcFn>(ptrs[3]),
                    free_out: core::mem::transmute::<*mut c_void, FreeOutFn>(ptrs[4]),
                    free_res: core::mem::transmute::<*mut c_void, FreeResFn>(ptrs[5]),
                    get_primary: core::mem::transmute::<*mut c_void, GetPrimaryFn>(ptrs[6]),
                })
            }
        }).as_ref()
    }

    pub(crate) fn query_xrandr_displays(dpy: *mut c_void, root: c_ulong) -> Option<Vec<DisplayInfo>> {
        if dpy.is_null() || root == 0 { return None; }
        let xr = load_xrandr()?;
        // SAFETY: [Category 8 — FFI] `dpy` is caller-locked X11 `Display*` and `root` is valid XID.
        let res_ptr = unsafe { (xr.get_res)(dpy, root) };
        let _rg = XrrGuard(res_ptr, xr.free_res);
        if res_ptr.is_null() { return None; }
        // SAFETY: [Category 8 — FFI] `res_ptr` is non-null and alive until `_rg` drops.
        let res = unsafe { &*res_ptr };
        let ncrtc = usize::try_from(res.ncrtc).ok().filter(|&n| n > 0 && !res.crtcs.is_null())?;
        // SAFETY: [Category 10 — Bounds] XRandR populates `ncrtc` `RRCrtc` XIDs at `res.crtcs`.
        let crtcs = unsafe { core::slice::from_raw_parts(res.crtcs.cast_const(), ncrtc) };
        // SAFETY: [Category 8 — FFI] Queries primary `RROutput` XID on `(dpy, root)`.
        let primary_out = usize::try_from(unsafe { (xr.get_primary)(dpy, root) }).unwrap_or(0);

        let mut raw = Vec::with_capacity(ncrtc);
        for &cid in crtcs {
            // SAFETY: [Category 8 — FFI] Queries `XRRCrtcInfo` for valid `cid` in `res_ptr`.
            let cp = unsafe { (xr.get_crtc)(dpy, res_ptr, cid) };
            let _cg = XrrGuard(cp, xr.free_crtc);
            if cp.is_null() { continue; }
            // SAFETY: [Category 8 — FFI] `cp` is non-null and alive until `_cg` drops.
            let c = unsafe { &*cp };
            let Ok(nout) = usize::try_from(c.noutput) else { continue };
            if c.mode == 0 || c.dims[0] == 0 || c.dims[1] == 0 || nout == 0 || c.outputs.is_null() { continue; }
            // SAFETY: [Category 10 — Bounds] `c.outputs` holds `nout` `RROutput` XIDs.
            let outs = unsafe { core::slice::from_raw_parts(c.outputs.cast_const(), nout) };
            let (mut oid, mut oname) = (usize::try_from(outs[0]).unwrap_or(0), String::new());
            for &ox in outs {
                // SAFETY: [Category 8 — FFI] Queries `XRROutputInfo` for `ox` within `res_ptr`.
                let op = unsafe { (xr.get_out)(dpy, res_ptr, ox) };
                let _og = XrrGuard(op, xr.free_out);
                if op.is_null() { continue; }
                // SAFETY: [Category 8 — FFI] `op` is non-null and alive until `_og` drops.
                let info = unsafe { &*op };
                if info.connection == RR_DISCONNECTED && oname.is_empty() && outs.len() > 1 { continue; }
                oid = usize::try_from(ox).unwrap_or(0);
                if let (false, Ok(len)) = (info.name.is_null(), usize::try_from(info.name_len)) {
                    if len > 0 {
                        // SAFETY: [Category 10 — Bounds] `info.name` holds `info.name_len` bytes.
                        let bytes = unsafe { core::slice::from_raw_parts(info.name.cast::<u8>(), len) };
                        oname = String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or(bytes)).into_owned();
                    }
                }
                if oid == primary_out || info.connection != RR_DISCONNECTED { break; }
            }
            raw.push(RawXrandrCrtc { crtc_id: usize::try_from(cid).unwrap_or(0), output_id: oid, output_name: oname, x: c.pos[0], y: c.pos[1], width: c.dims[0], height: c.dims[1] });
        }
        let list = normalize_xrandr_crtcs(&raw, primary_out);
        (!list.is_empty()).then_some(list)
    }
}

#[cfg(target_os = "linux")]
pub(crate) use ffi::query_xrandr_displays;
