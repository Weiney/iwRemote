use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_MODE_ROTATION,
    DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_ROTATE180, DXGI_MODE_ROTATION_ROTATE270,
    DXGI_MODE_ROTATION_ROTATE90, DXGI_MODE_ROTATION_UNSPECIFIED, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};

use crate::bgra::{copy_dxgi_strided_to_rgba, PixelRotation, SourcePixelFormat};
use crate::RawRgbaFrame;

pub(super) enum DxgiCaptureError {
    Transient(String),
    ResetRequired(String),
}

struct FrameGuard(IDXGIOutputDuplication);
impl Drop for FrameGuard {
    fn drop(&mut self) {
        // SAFETY: [Category 8 — FFI] `AcquireNextFrame` succeeded for this duplication handle.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

struct UnmapGuard<'a>(&'a ID3D11DeviceContext, &'a ID3D11Texture2D);
impl Drop for UnmapGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: [Category 8 — FFI] `self.1` subresource 0 was mapped via `Map`.
        unsafe { self.0.Unmap(self.1, 0) };
    }
}

fn utf16_nul_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

fn map_dxgi_rotation(rotation: DXGI_MODE_ROTATION) -> Option<PixelRotation> {
    if rotation == DXGI_MODE_ROTATION_IDENTITY || rotation == DXGI_MODE_ROTATION_UNSPECIFIED {
        Some(PixelRotation::Identity)
    } else if rotation == DXGI_MODE_ROTATION_ROTATE90 {
        Some(PixelRotation::Rotate90)
    } else if rotation == DXGI_MODE_ROTATION_ROTATE180 {
        Some(PixelRotation::Rotate180)
    } else if rotation == DXGI_MODE_ROTATION_ROTATE270 {
        Some(PixelRotation::Rotate270)
    } else {
        None
    }
}

fn map_dxgi_format(format: DXGI_FORMAT) -> Option<SourcePixelFormat> {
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

pub(super) struct DxgiDuplicator {
    display_id: String,
    width: u32,
    height: u32,
    rotation: DXGI_MODE_ROTATION,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: Option<(DXGI_FORMAT, u32, u32, ID3D11Texture2D)>,
    cached_rgba: Vec<u8>,
}

impl DxgiDuplicator {
    pub(super) fn acquire_or_create(
        display_id: &str,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("dxgi_zero_dimensions".to_string());
        }
        // SAFETY: [Category 8 — FFI] Creates a valid `IDXGIFactory1` COM instance.
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }
            .map_err(|e| format!("dxgi_create_factory: {e}"))?;
        let levels = [
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];

        let mut adapter_idx = 0u32;
        // SAFETY: [Category 8 — FFI] `factory` is valid for `EnumAdapters1` enumeration.
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
            adapter_idx += 1;
            let mut output_idx = 0u32;
            // SAFETY: [Category 8 — FFI] `adapter` is valid for `EnumOutputs` enumeration.
            while let Ok(output) = unsafe { adapter.EnumOutputs(output_idx) } {
                output_idx += 1;
                // SAFETY: [Category 8 — FFI] `output` is a valid `IDXGIOutput`.
                let Ok(desc) = (unsafe { output.GetDesc() }) else {
                    continue;
                };
                if desc.AttachedToDesktop.0 == 0
                    || map_dxgi_rotation(desc.Rotation).is_none()
                    || utf16_nul_to_string(&desc.DeviceName) != display_id
                {
                    continue;
                }
                let (mut device_opt, mut context_opt) = (None, None);
                // SAFETY: [Category 8 — FFI] Creates D3D11 device + context on matched adapter.
                unsafe {
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device_opt),
                        None,
                        Some(&mut context_opt),
                    )
                }
                .map_err(|e| format!("d3d11_create_device: {e}"))?;
                let device = device_opt.ok_or_else(|| "d3d11_missing_device".to_string())?;
                let context = context_opt.ok_or_else(|| "d3d11_missing_context".to_string())?;
                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|e| format!("dxgi_cast_output1: {e}"))?;
                // SAFETY: [Category 8 — FFI] `output1` and `device` share the same adapter.
                let duplication = unsafe { output1.DuplicateOutput(&device) }
                    .map_err(|e| format!("dxgi_duplicate_output: {e}"))?;
                return Ok(Self {
                    display_id: display_id.to_string(),
                    width,
                    height,
                    rotation: desc.Rotation,
                    device,
                    context,
                    duplication,
                    staging: None,
                    cached_rgba: Vec::new(),
                });
            }
        }
        Err(format!("dxgi_output_not_found: {display_id}"))
    }

    pub(super) fn matches(&self, display_id: &str, width: u32, height: u32) -> bool {
        self.display_id == display_id && self.width == width && self.height == height
    }

    fn ensure_staging(
        &mut self,
        format: DXGI_FORMAT,
        tex_width: u32,
        tex_height: u32,
    ) -> Result<ID3D11Texture2D, DxgiCaptureError> {
        if let Some((fmt, w, h, ref tex)) = self.staging {
            if fmt == format && w == tex_width && h == tex_height {
                return Ok(tex.clone());
            }
        }
        let cpu_read = u32::try_from(D3D11_CPU_ACCESS_READ.0)
            .map_err(|_| DxgiCaptureError::ResetRequired("dxgi_cpu_read_flag".to_string()))?;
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
            .map_err(|e| DxgiCaptureError::ResetRequired(format!("d3d11_staging_tex: {e}")))?;
        let tex = tex_opt
            .ok_or_else(|| DxgiCaptureError::ResetRequired("d3d11_staging_null".to_string()))?;
        self.staging = Some((format, tex_width, tex_height, tex.clone()));
        Ok(tex)
    }

    fn acquire_frame(
        &self,
        timeout_ms: u32,
    ) -> Result<(DXGI_OUTDUPL_FRAME_INFO, IDXGIResource, FrameGuard), DxgiCaptureError> {
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_res: Option<IDXGIResource> = None;
        // SAFETY: [Category 8 — FFI] `self.duplication` is a valid `IDXGIOutputDuplication`.
        let acquire_res = unsafe {
            self.duplication
                .AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_res)
        };
        if let Err(err) = acquire_res {
            let code = err.code();
            if code == DXGI_ERROR_ACCESS_LOST || code == DXGI_ERROR_INVALID_CALL {
                return Err(DxgiCaptureError::ResetRequired(format!(
                    "dxgi_acquire_lost: {err}"
                )));
            }
            if code == DXGI_ERROR_WAIT_TIMEOUT {
                return Err(DxgiCaptureError::Transient(
                    "dxgi_wait_timeout".to_string(),
                ));
            }
            return Err(DxgiCaptureError::Transient(format!(
                "dxgi_acquire_failed: {err}"
            )));
        }
        let guard = FrameGuard(self.duplication.clone());
        let resource = desktop_res
            .ok_or_else(|| DxgiCaptureError::Transient("dxgi_missing_resource".to_string()))?;
        Ok((frame_info, resource, guard))
    }

    fn copy_cached_into(&self, out: &mut RawRgbaFrame) {
        out.width = self.width;
        out.height = self.height;
        out.rgba.resize(self.cached_rgba.len(), 0);
        out.rgba.copy_from_slice(&self.cached_rgba);
    }

    pub(super) fn capture_into(&mut self, out: &mut RawRgbaFrame) -> Result<(), DxgiCaptureError> {
        let timeout_ms = if self.cached_rgba.is_empty() { 40 } else { 0 };
        let (mut frame_info, mut resource, mut frame_guard) = match self.acquire_frame(timeout_ms) {
            Ok(acquired) => acquired,
            Err(DxgiCaptureError::Transient(msg))
                if msg == "dxgi_wait_timeout" && !self.cached_rgba.is_empty() =>
            {
                if super::is_input_desktop_inaccessible() {
                    self.cached_rgba.clear();
                    return Err(DxgiCaptureError::Transient(
                        "dxgi_input_desktop_inaccessible".to_string(),
                    ));
                }
                self.copy_cached_into(out);
                return Ok(());
            }
            Err(err) => return Err(err),
        };

        // In DXGI Desktop Duplication, `LastPresentTime == 0` means only pointer/metadata changed
        // and `desktop_res` holds NO valid desktop image (before first DWM present it is black).
        if frame_info.LastPresentTime == 0 {
            drop(resource);
            drop(frame_guard);
            if super::is_input_desktop_inaccessible() {
                self.cached_rgba.clear();
                return Err(DxgiCaptureError::Transient(
                    "dxgi_input_desktop_inaccessible".to_string(),
                ));
            }
            if !self.cached_rgba.is_empty() {
                self.copy_cached_into(out);
                return Ok(());
            }
            let (retry_info, retry_res, retry_guard) = self.acquire_frame(45)?;
            if retry_info.LastPresentTime == 0 {
                drop(retry_res);
                drop(retry_guard);
                return Err(DxgiCaptureError::Transient(
                    "dxgi_no_desktop_image_yet".to_string(),
                ));
            }
            frame_info = retry_info;
            resource = retry_res;
            frame_guard = retry_guard;
        }
        let _ = frame_info.LastPresentTime;
        let _frame_guard = frame_guard;

        let src_tex: ID3D11Texture2D = resource
            .cast()
            .map_err(|e| DxgiCaptureError::Transient(format!("dxgi_cast_tex2d: {e}")))?;
        let mut tex_desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: [Category 8 — FFI] `src_tex` is a valid `ID3D11Texture2D`.
        unsafe { src_tex.GetDesc(&mut tex_desc) };

        let pixel_rotation = map_dxgi_rotation(self.rotation).ok_or_else(|| {
            DxgiCaptureError::ResetRequired(format!("dxgi_unsupported_rotation: {}", self.rotation.0))
        })?;
        let (expected_tex_w, expected_tex_h) = match pixel_rotation {
            PixelRotation::Rotate90 | PixelRotation::Rotate270 => (self.height, self.width),
            PixelRotation::Identity | PixelRotation::Rotate180 => (self.width, self.height),
        };
        if tex_desc.Width != expected_tex_w || tex_desc.Height != expected_tex_h {
            return Err(DxgiCaptureError::ResetRequired(
                "dxgi_dimension_mismatch".to_string(),
            ));
        }

        let src_format = map_dxgi_format(tex_desc.Format).ok_or_else(|| {
            DxgiCaptureError::ResetRequired(format!(
                "dxgi_unsupported_format: {}",
                tex_desc.Format.0
            ))
        })?;

        let staging = self.ensure_staging(tex_desc.Format, tex_desc.Width, tex_desc.Height)?;
        // SAFETY: [Category 8 — FFI] `staging` and `src_tex` share device, size, and pixel format.
        unsafe { self.context.CopyResource(&staging, &src_tex) };

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: [Category 8 — FFI] `staging` is CPU-readable `D3D11_USAGE_STAGING`.
        unsafe {
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(|e| DxgiCaptureError::Transient(format!("d3d11_map_failed: {e}")))?;
        let _unmap = UnmapGuard(&self.context, &staging);

        if mapped.pData.is_null() || mapped.RowPitch == 0 {
            return Err(DxgiCaptureError::Transient("d3d11_mapped_null".to_string()));
        }
        let pitch = usize::try_from(mapped.RowPitch)
            .map_err(|_| DxgiCaptureError::Transient("d3d11_pitch_overflow".to_string()))?;
        let h_usize = usize::try_from(tex_desc.Height)
            .map_err(|_| DxgiCaptureError::Transient("d3d11_height_overflow".to_string()))?;
        let src_len = pitch
            .checked_mul(h_usize)
            .ok_or_else(|| DxgiCaptureError::Transient("d3d11_len_overflow".to_string()))?;
        // SAFETY: [Category 10 — Bounds] `mapped.pData` is valid for `pitch * tex_desc.Height` bytes until `_unmap`.
        let src = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), src_len) };
        copy_dxgi_strided_to_rgba(
            src,
            pitch,
            tex_desc.Width,
            tex_desc.Height,
            src_format,
            pixel_rotation,
            out,
        )
        .map_err(DxgiCaptureError::Transient)?;

        self.cached_rgba.resize(out.rgba.len(), 0);
        self.cached_rgba.copy_from_slice(&out.rgba);
        Ok(())
    }
}
