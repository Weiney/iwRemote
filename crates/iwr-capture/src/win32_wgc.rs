use std::cell::Cell;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::time::Duration;

use windows::core::{h, AgileReference, Interface};
use windows::Foundation::Metadata::ApiInformation;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{BOOL, HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, InvalidateRect, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::bgra::{copy_dxgi_strided_to_rgba, PixelRotation, SourcePixelFormat};
use crate::RawRgbaFrame;

thread_local! {
    static WINRT_MTA_INIT: Cell<bool> = const { Cell::new(false) };
}

fn ensure_winrt_mta() {
    WINRT_MTA_INIT.with(|init| {
        if !init.get() {
            // SAFETY: [Category 8 — FFI] Ensures WinRT MTA initialization once per thread.
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            init.set(true);
        }
    });
}

struct UnmapGuard<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
impl Drop for UnmapGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: [Category 8 — FFI] `self.1` subresource 0 was mapped via `Map`.
        unsafe { self.0.Unmap(self.1, 0) };
    }
}

struct FrameCloseGuard(Option<Direct3D11CaptureFrame>);
impl Drop for FrameCloseGuard {
    fn drop(&mut self) {
        if let Some(frame) = self.0.take() {
            let _ = frame.Close();
        }
    }
}

fn utf16_nul_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

struct MonitorMatchCtx<'a> {
    target_device: &'a str,
    matched: Option<HMONITOR>,
}

unsafe extern "system" fn enum_monitor_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: [Category 8 — FFI] `lparam` points to `MonitorMatchCtx` for the duration of `EnumDisplayMonitors`.
        let ctx = unsafe { &mut *(lparam.0 as *mut MonitorMatchCtx<'_>) };
        let mut mi: MONITORINFOEXW = unsafe { zeroed() };
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let ok = unsafe {
            GetMonitorInfoW(hmon, (&mut mi as *mut MONITORINFOEXW).cast::<MONITORINFO>())
        };
        if ok.0 != 0 && utf16_nul_to_string(&mi.szDevice).eq_ignore_ascii_case(ctx.target_device)
        {
            ctx.matched = Some(hmon);
            return BOOL(0);
        }
        BOOL(1)
    }))
    .unwrap_or(BOOL(1))
}

fn resolve_hmonitor_for_device(display_id: &str) -> Result<HMONITOR, String> {
    let mut ctx = MonitorMatchCtx {
        target_device: display_id,
        matched: None,
    };
    // SAFETY: [Category 8 — FFI] Synchronously enumerates monitors with stack-pinned `MonitorMatchCtx`.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC(null_mut()),
            None,
            Some(enum_monitor_cb),
            LPARAM((&mut ctx as *mut MonitorMatchCtx<'_>) as isize),
        );
    }
    ctx.matched
        .ok_or_else(|| format!("wgc_monitor_not_found: {display_id}"))
}

fn map_wgc_dxgi_format(format: DXGI_FORMAT) -> Option<SourcePixelFormat> {
    if format == DXGI_FORMAT_B8G8R8A8_UNORM || format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB {
        Some(SourcePixelFormat::Bgra8)
    } else if format == DXGI_FORMAT_R10G10B10A2_UNORM {
        Some(SourcePixelFormat::R10G10B10A2Unorm)
    } else if format == DXGI_FORMAT_R16G16B16A16_FLOAT {
        Some(SourcePixelFormat::R16G16B16A16Float)
    } else {
        None
    }
}

fn drain_latest_frame(frame_pool: &Direct3D11CaptureFramePool) -> Option<Direct3D11CaptureFrame> {
    let mut latest: Option<Direct3D11CaptureFrame> = None;
    for _ in 0..16 {
        match frame_pool.TryGetNextFrame() {
            Ok(frame) => {
                if let Some(prev) = latest.replace(frame) {
                    let _ = prev.Close();
                }
            }
            Err(_) => break,
        }
    }
    latest
}

pub(super) struct WgcMonitorCapturer {
    display_id: String,
    x: i32,
    y: i32,
    #[allow(dead_code)]
    width: u32,
    #[allow(dead_code)]
    height: u32,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    d3d_device_agile: AgileReference<IDirect3DDevice>,
    _item: GraphicsCaptureItem,
    frame_pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    staging: Option<(DXGI_FORMAT, u32, u32, ID3D11Texture2D)>,
    cached_rgba: Vec<u8>,
    cached_w: u32,
    cached_h: u32,
}

impl WgcMonitorCapturer {
    pub(super) fn create(
        display_id: &str,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        ensure_winrt_mta();
        if width == 0 || height == 0 {
            return Err("wgc_zero_dimensions".to_string());
        }
        let hmon = resolve_hmonitor_for_device(display_id)?;

        let levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];
        let (mut device_opt, mut context_opt) = (None, None);
        // SAFETY: [Category 8 — FFI] Creates hardware D3D11 device with BGRA support for WinRT interop.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
        }
        .map_err(|e| format!("wgc_d3d11_create_device: {e}"))?;
        let device = device_opt.ok_or_else(|| "wgc_d3d11_missing_device".to_string())?;
        let context = context_opt.ok_or_else(|| "wgc_d3d11_missing_context".to_string())?;
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            // SAFETY: [Category 8 — FFI] Protects D3D11 device/context accessed across Tokio blocking workers and WGC free-threaded pool.
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        let dxgi_device: IDXGIDevice = device
            .cast()
            .map_err(|e| format!("wgc_cast_dxgi_device: {e}"))?;
        // SAFETY: [Category 8 — FFI] Wraps `IDXGIDevice` into a WinRT `IDirect3DDevice`.
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
            .map_err(|e| format!("wgc_create_winrt_device: {e}"))?;
        let d3d_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| format!("wgc_cast_winrt_device: {e}"))?;
        let d3d_device_agile = AgileReference::new(&d3d_device)
            .map_err(|e| format!("wgc_agile_d3d_device: {e}"))?;

        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| format!("wgc_interop_factory: {e}"))?;
        // SAFETY: [Category 8 — FFI] `hmon` was resolved via `EnumDisplayMonitors`.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(hmon) }
            .map_err(|e| format!("wgc_create_for_monitor: {e}"))?;
        let item_size = item
            .Size()
            .map_err(|e| format!("wgc_item_size: {e}"))?;
        if item_size.Width <= 0 || item_size.Height <= 0 {
            return Err("wgc_item_empty_size".to_string());
        }

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &d3d_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            item_size,
        )
        .map_err(|e| format!("wgc_create_frame_pool: {e}"))?;
        let session = frame_pool
            .CreateCaptureSession(&item)
            .map_err(|e| format!("wgc_create_session: {e}"))?;

        if ApiInformation::IsPropertyPresent(
            h!("Windows.Graphics.Capture.GraphicsCaptureSession"),
            h!("IsCursorCaptureEnabled"),
        )
        .unwrap_or(false)
        {
            let _ = session.SetIsCursorCaptureEnabled(false);
        }
        if ApiInformation::IsPropertyPresent(
            h!("Windows.Graphics.Capture.GraphicsCaptureSession"),
            h!("IsBorderRequired"),
        )
        .unwrap_or(false)
        {
            let _ = session.SetIsBorderRequired(false);
        }

        session
            .StartCapture()
            .map_err(|e| format!("wgc_start_capture: {e}"))?;

        Ok(Self {
            display_id: display_id.to_string(),
            x,
            y,
            width,
            height,
            device,
            context,
            d3d_device_agile,
            _item: item,
            frame_pool,
            session,
            pool_size: item_size,
            staging: None,
            cached_rgba: Vec::new(),
            cached_w: 0,
            cached_h: 0,
        })
    }

    pub(super) fn matches(&self, display_id: &str, x: i32, y: i32) -> bool {
        self.display_id == display_id && self.x == x && self.y == y
    }

    fn ensure_staging(
        &mut self,
        format: DXGI_FORMAT,
        tex_width: u32,
        tex_height: u32,
    ) -> Result<ID3D11Texture2D, String> {
        if let Some((fmt, w, h, ref tex)) = self.staging {
            if fmt == format && w == tex_width && h == tex_height {
                return Ok(tex.clone());
            }
        }
        let cpu_read = u32::try_from(D3D11_CPU_ACCESS_READ.0)
            .map_err(|_| "wgc_cpu_read_flag".to_string())?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: tex_width,
            Height: tex_height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_read,
            MiscFlags: 0,
        };
        let mut tex_opt: Option<ID3D11Texture2D> = None;
        // SAFETY: [Category 8 — FFI] `self.device` is valid and `desc` describes a staging texture.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut tex_opt)) }
            .map_err(|e| format!("wgc_staging_tex: {e}"))?;
        let tex = tex_opt.ok_or_else(|| "wgc_staging_null".to_string())?;
        self.staging = Some((format, tex_width, tex_height, tex.clone()));
        Ok(tex)
    }

    pub(super) fn capture_into(&mut self, out: &mut RawRgbaFrame) -> Result<(), String> {
        ensure_winrt_mta();
        let mut frame = drain_latest_frame(&self.frame_pool);
        if frame.is_none() && self.cached_rgba.is_empty() {
            // Wake DWM composition once when a brand-new virtual monitor hasn't presented yet.
            // SAFETY: [Category 8 — FFI] Passing NULL HWND invalidates desktop composition harmlessly.
            unsafe {
                let _ = InvalidateRect(HWND(null_mut()), None, BOOL(0));
            }
            for _ in 0..12 {
                std::thread::sleep(Duration::from_millis(10));
                frame = drain_latest_frame(&self.frame_pool);
                if frame.is_some() {
                    break;
                }
            }
        }

        let Some(frame) = frame else {
            if super::is_input_desktop_inaccessible() {
                self.cached_rgba.clear();
                self.cached_w = 0;
                self.cached_h = 0;
                return Err("wgc_input_desktop_inaccessible".to_string());
            }
            if !self.cached_rgba.is_empty() {
                out.width = self.cached_w;
                out.height = self.cached_h;
                out.rgba.resize(self.cached_rgba.len(), 0);
                out.rgba.copy_from_slice(&self.cached_rgba);
                return Ok(());
            }
            return Err("wgc_no_frame_arrived".to_string());
        };

        let extract_parts = |frame_ref: &Direct3D11CaptureFrame| {
            let content_size = frame_ref
                .ContentSize()
                .map_err(|e| format!("wgc_content_size: {e}"))?;
            let surface = frame_ref
                .Surface()
                .map_err(|e| format!("wgc_frame_surface: {e}"))?;
            let access: IDirect3DDxgiInterfaceAccess = surface
                .cast()
                .map_err(|e| format!("wgc_surface_access: {e}"))?;
            // SAFETY: [Category 8 — FFI] `surface` wraps a D3D11 texture2D created on our device.
            let src_tex: ID3D11Texture2D = unsafe { access.GetInterface() }
                .map_err(|e| format!("wgc_get_tex2d: {e}"))?;
            let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: [Category 8 — FFI] `src_tex` is a valid `ID3D11Texture2D`.
            unsafe { src_tex.GetDesc(&mut tex_desc) };
            Ok::<_, String>((content_size, surface, src_tex, tex_desc))
        };

        let mut frame_guard = FrameCloseGuard(Some(frame));
        let (mut content_size, mut surface, mut src_tex, mut tex_desc) = {
            let frame_ref = frame_guard
                .0
                .as_ref()
                .ok_or_else(|| "wgc_frame_missing".to_string())?;
            extract_parts(frame_ref)?
        };

        if content_size.Width > 0 && content_size.Height > 0 {
            let cw = content_size.Width as u32;
            let ch = content_size.Height as u32;
            if content_size != self.pool_size || (cw, ch) != (tex_desc.Width, tex_desc.Height) {
                if let Ok(d3d_dev) = self.d3d_device_agile.resolve() {
                    if self
                        .frame_pool
                        .Recreate(
                            &d3d_dev,
                            DirectXPixelFormat::B8G8R8A8UIntNormalized,
                            2,
                            content_size,
                        )
                        .is_ok()
                    {
                        self.pool_size = content_size;
                        self.width = cw;
                        self.height = ch;
                    }
                }
                if tex_desc.Width < cw || tex_desc.Height < ch {
                    drop(src_tex);
                    let _ = surface.Close();
                    drop(surface);
                    drop(frame_guard);
                    self.cached_rgba.clear();
                    self.cached_w = 0;
                    self.cached_h = 0;
                    // SAFETY: [Category 8 — FFI] Passing NULL HWND invalidates desktop composition harmlessly.
                    unsafe {
                        let _ = InvalidateRect(HWND(null_mut()), None, false);
                    }
                    let mut next_frame = None;
                    for _ in 0..16 {
                        std::thread::sleep(Duration::from_millis(5));
                        if let Some(f) = drain_latest_frame(&self.frame_pool) {
                            next_frame = Some(f);
                            break;
                        }
                    }
                    let Some(new_frame) = next_frame else {
                        return Err("wgc_no_frame_arrived".to_string());
                    };
                    frame_guard = FrameCloseGuard(Some(new_frame));
                    let frame_ref = frame_guard
                        .0
                        .as_ref()
                        .ok_or_else(|| "wgc_frame_missing".to_string())?;
                    (content_size, surface, src_tex, tex_desc) = extract_parts(frame_ref)?;
                }
            }
        }

        let src_format = map_wgc_dxgi_format(tex_desc.Format)
            .ok_or_else(|| format!("wgc_unsupported_format: {}", tex_desc.Format.0))?;

        let (copy_w, copy_h) = if content_size.Width > 0 && content_size.Height > 0 {
            (
                (content_size.Width as u32).min(tex_desc.Width),
                (content_size.Height as u32).min(tex_desc.Height),
            )
        } else {
            (tex_desc.Width, tex_desc.Height)
        };
        if copy_w == 0 || copy_h == 0 {
            return Err("wgc_empty_copy_region".to_string());
        }

        let staging = self.ensure_staging(tex_desc.Format, copy_w, copy_h)?;
        if copy_w == tex_desc.Width && copy_h == tex_desc.Height {
            // SAFETY: [Category 8 — FFI] `staging` and `src_tex` share device, size, and format.
            unsafe { self.context.CopyResource(&staging, &src_tex) };
        } else {
            let src_box = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: copy_w,
                bottom: copy_h,
                back: 1,
            };
            // SAFETY: [Category 8 — FFI] `src_box` fits within `src_tex` and `staging` has size `(copy_w, copy_h)`.
            unsafe {
                self.context.CopySubresourceRegion(
                    &staging,
                    0,
                    0,
                    0,
                    0,
                    &src_tex,
                    0,
                    Some(&src_box),
                );
            }
        }

        {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: [Category 8 — FFI] `staging` is CPU-readable `D3D11_USAGE_STAGING`.
            unsafe {
                self.context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            }
            .map_err(|e| format!("wgc_map_failed: {e}"))?;
            let _unmap = UnmapGuard(&self.context, &staging);

            if mapped.pData.is_null() || mapped.RowPitch == 0 {
                return Err("wgc_mapped_null".to_string());
            }
            let pitch = usize::try_from(mapped.RowPitch)
                .map_err(|_| "wgc_pitch_overflow".to_string())?;
            let h_usize =
                usize::try_from(copy_h).map_err(|_| "wgc_height_overflow".to_string())?;
            let src_len = pitch
                .checked_mul(h_usize)
                .ok_or_else(|| "wgc_len_overflow".to_string())?;
            // SAFETY: [Category 10 — Bounds] `mapped.pData` is valid for `pitch * copy_h` bytes until `_unmap`.
            let src = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), src_len) };
            copy_dxgi_strided_to_rgba(
                src,
                pitch,
                copy_w,
                copy_h,
                src_format,
                PixelRotation::Identity,
                out,
            )?;
        }

        self.cached_w = out.width;
        self.cached_h = out.height;
        self.cached_rgba.resize(out.rgba.len(), 0);
        self.cached_rgba.copy_from_slice(&out.rgba);

        let _ = surface.Close();
        Ok(())
    }
}

impl Drop for WgcMonitorCapturer {
    fn drop(&mut self) {
        ensure_winrt_mta();
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}
