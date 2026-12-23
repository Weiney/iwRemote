pub mod audio;
#[cfg(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux",
    test
))]
mod bgra;
pub mod encode;
pub mod h264;
mod h264_bitstream;
mod h264_ipcm;
mod jpeg;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(target_os = "linux", test))]
pub mod linux_audio;
#[cfg(any(target_os = "linux", test))]
pub mod linux_wayland;
#[cfg(any(target_os = "linux", test))]
pub mod linux_xrandr;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
mod macos_pixel_buffer;
#[cfg(target_os = "macos")]
mod macos_vt_annexb;
#[cfg(target_os = "macos")]
mod macos_vt_ffi;
#[cfg(target_os = "macos")]
pub mod macos_vt_h264;
mod quality;
pub mod synthetic;
mod tile_pool;
#[cfg(windows)]
pub mod win32;
#[cfg(windows)]
pub mod win_audio;

use std::sync::Arc;

use iwr_protocol::DisplayInfo;
pub use iwr_protocol::RemoteCursorShape;

pub use audio::{
    start_system_audio_capture, AudioCaptureHandle, AUDIO_CHUNK_FRAMES, AUDIO_CHUNK_SAMPLES,
    AUDIO_SAMPLE_RATE,
};
pub use encode::{
    compute_frame_hash64, encode_jpeg_frame, encode_jpeg_frame_with_hash, encode_lossless_png,
    encode_png_frame, encode_png_frame_with_hash, encode_subrect_jpeg, encode_subrect_png,
    jpeg_quality_for_settings, streaming_jpeg_quality, target_fps_for_settings, EncodedFrame,
    TiledStreamEncoder,
};
pub use h264::{h264_bitrate_kbps_for_settings, h264_level52_capped_fps, H264StreamEncoder};
#[cfg(target_os = "macos")]
pub use macos_pixel_buffer::MacosPixelBuffer;
pub use synthetic::{
    render_standby_rgba_into, render_synthetic_rgba, render_synthetic_rgba_into,
    SyntheticCaptureBackend,
};

pub const WORKER_CAPTURE_HEADER_LEN: usize = 13;
const MAX_WORKER_CAPTURE_RGBA_BYTES: usize = 256 * 1024 * 1024;

pub fn encode_worker_capture_header(
    width: u32,
    height: u32,
    rgba_len: u32,
) -> [u8; WORKER_CAPTURE_HEADER_LEN] {
    let mut hdr = [0u8; WORKER_CAPTURE_HEADER_LEN];
    hdr[0] = 1;
    hdr[1..5].copy_from_slice(&width.to_le_bytes());
    hdr[5..9].copy_from_slice(&height.to_le_bytes());
    hdr[9..13].copy_from_slice(&rgba_len.to_le_bytes());
    hdr
}

pub fn decode_worker_capture_header(
    hdr: &[u8; WORKER_CAPTURE_HEADER_LEN],
) -> Result<(u32, u32, usize), String> {
    if hdr[0] != 1 {
        return Err("winlogon worker capture returned failure".to_string());
    }
    let width = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
    let height = u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]);
    let rgba_len = u32::from_le_bytes([hdr[9], hdr[10], hdr[11], hdr[12]]) as usize;
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "winlogon worker capture dimensions overflow".to_string())?;
    if width == 0
        || height == 0
        || rgba_len != expected
        || rgba_len > MAX_WORKER_CAPTURE_RGBA_BYTES
    {
        return Err("winlogon worker capture header invalid".to_string());
    }
    Ok((width, height, rgba_len))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RawRgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFrameStatus {
    Captured,
    Unchanged,
}

/// Platform-native GPU pixel buffer returned when zero-copy hardware encoding is active.
#[derive(Debug, Clone)]
pub struct NativePixelFrame {
    #[cfg(target_os = "macos")]
    pub width: u32,
    #[cfg(target_os = "macos")]
    pub height: u32,
    #[cfg(target_os = "macos")]
    pub seq: u64,
    #[cfg(target_os = "macos")]
    pub pixel_buffer: MacosPixelBuffer,
}

impl NativePixelFrame {
    #[cfg(target_os = "macos")]
    pub const fn dims(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    #[cfg(not(target_os = "macos"))]
    pub const fn dims(&self) -> (u32, u32) {
        (0, 0)
    }

    #[cfg(target_os = "macos")]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    #[cfg(not(target_os = "macos"))]
    pub const fn seq(&self) -> u64 {
        0
    }

    #[cfg(target_os = "macos")]
    pub fn copy_to_rgba(&self, out: &mut RawRgbaFrame) -> Result<(), String> {
        self.pixel_buffer.copy_to_rgba(out)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn copy_to_rgba(&self, _out: &mut RawRgbaFrame) -> Result<(), String> {
        Err("native pixel buffer unavailable on this platform".to_string())
    }
}

#[derive(Debug, Clone)]
pub enum NativeCaptureOutcome {
    Captured(NativePixelFrame),
    Unchanged,
    Unsupported,
}

pub fn scaled_even_dimensions(native_w: u32, native_h: u32, permille: u16) -> (u32, u32) {
    let w = native_w.max(2);
    let h = native_h.max(2);
    let p = u32::from(permille.clamp(250, 1000));
    if p >= 1000 {
        return (native_w.max(1), native_h.max(1));
    }
    let sw = ((u64::from(w) * u64::from(p) + 500) / 1000) as u32;
    let sh = ((u64::from(h) * u64::from(p) + 500) / 1000) as u32;
    let even_w = (sw & !1).clamp(2, w);
    let even_h = (sh & !1).clamp(2, h);
    (even_w, even_h)
}

pub fn downscale_rgba_frame_if_needed(frame: &mut RawRgbaFrame, permille: u16) {
    if permille >= 1000 || frame.width < 2 || frame.height < 2 {
        return;
    }
    let src_w = frame.width;
    let src_h = frame.height;
    let (dst_w, dst_h) = scaled_even_dimensions(src_w, src_h, permille);
    if dst_w >= src_w && dst_h >= src_h {
        return;
    }
    let needed = (src_w as usize)
        .saturating_mul(src_h as usize)
        .saturating_mul(4);
    if frame.rgba.len() < needed {
        return;
    }
    let src_w_us = src_w as usize;
    let dst_w_us = dst_w as usize;
    let dst_h_us = dst_h as usize;
    let src_h_u64 = u64::from(src_h);
    let dst_h_u64 = u64::from(dst_h);
    let src_w_u64 = u64::from(src_w);
    let dst_w_u64 = u64::from(dst_w);
    for dy in 0..dst_h_us {
        let sy = ((dy as u64 * src_h_u64) / dst_h_u64) as usize;
        let src_row_off = sy * src_w_us * 4;
        let dst_row_off = dy * dst_w_us * 4;
        for dx in 0..dst_w_us {
            let sx = ((dx as u64 * src_w_u64) / dst_w_u64) as usize;
            let s = src_row_off + sx * 4;
            let d = dst_row_off + dx * 4;
            if s != d {
                let px = [
                    frame.rgba[s],
                    frame.rgba[s + 1],
                    frame.rgba[s + 2],
                    frame.rgba[s + 3],
                ];
                frame.rgba[d..d + 4].copy_from_slice(&px);
            }
        }
    }
    frame.rgba.truncate(dst_w_us * dst_h_us * 4);
    frame.width = dst_w;
    frame.height = dst_h;
}

pub trait CaptureBackend: Send + Sync {
    fn list_displays(&self) -> Vec<DisplayInfo>;
    fn refresh_displays(&self) -> Vec<DisplayInfo> {
        self.list_displays()
    }
    fn capture_rgba(&self, display_id: &str) -> Result<RawRgbaFrame, String>;

    fn capture_rgba_into(
        &self,
        display_id: &str,
        include_cursor: bool,
        out: &mut RawRgbaFrame,
    ) -> Result<(), String> {
        let _ = include_cursor;
        *out = self.capture_rgba(display_id)?;
        Ok(())
    }

    fn capture_rgba_if_changed_scaled(
        &self,
        display_id: &str,
        include_cursor: bool,
        output_scale_permille: u16,
        last_seq: &mut u64,
        out: &mut RawRgbaFrame,
    ) -> Result<CaptureFrameStatus, String> {
        let _ = last_seq;
        self.capture_rgba_into(display_id, include_cursor, out)?;
        downscale_rgba_frame_if_needed(out, output_scale_permille);
        Ok(CaptureFrameStatus::Captured)
    }

    fn capture_native_if_changed_scaled(
        &self,
        _display_id: &str,
        _include_cursor: bool,
        _output_scale_permille: u16,
        _last_seq: &mut u64,
    ) -> Result<NativeCaptureOutcome, String> {
        Ok(NativeCaptureOutcome::Unsupported)
    }

    fn query_cursor_shape(&self) -> RemoteCursorShape {
        RemoteCursorShape::Default
    }

    fn upsert_virtual_display(&self, _info: DisplayInfo) {}

    fn remove_virtual_display(&self, _id: &str) -> bool {
        false
    }

    fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
        Vec::new()
    }

    fn set_target_fps(&self, _fps: u32) {}
}

pub const MACOS_SNUG_VENDOR_ID: u32 = 0x736e_7567;
pub const MACOS_SNUG_REAL_VENDOR_ID: u32 = 0x534E;
pub const MACOS_SNUG_PORTRAIT_PRODUCT_ID: u32 = 0x00F0;
pub const MACOS_SNUG_LANDSCAPE_PRODUCT_ID: u32 = 0x00F1;
/// EDID PNP vendor ID `GSM` (LG Electronics), historically reused by some third-party
/// virtual display EDID templates. Must NOT unconditionally mark a display as virtual
/// because real LG physical monitors report this exact vendor ID.
pub const MACOS_VIRTUAL_EDID_VENDOR_ID: u32 = 0x1e6d;

#[cfg(target_os = "macos")]
pub use macos::macos_set_privacy_curtain_windows;

pub fn macos_screen_capture_permitted() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::screen_capture_permitted()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn macos_request_screen_capture() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::request_screen_capture()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn classify_macos_display(
    cg_id: u32,
    idx: usize,
    builtin: bool,
    vendor_id: u32,
    product_name: Option<&str>,
) -> (String, bool) {
    classify_macos_display_with_model(cg_id, idx, builtin, vendor_id, 0, product_name)
}

pub fn classify_macos_display_with_model(
    _cg_id: u32,
    idx: usize,
    builtin: bool,
    vendor_id: u32,
    product_id: u32,
    product_name: Option<&str>,
) -> (String, bool) {
    let trimmed_name = product_name.map(str::trim).filter(|s| !s.is_empty());
    let is_snug_vendor =
        vendor_id == MACOS_SNUG_REAL_VENDOR_ID || vendor_id == MACOS_SNUG_VENDOR_ID;
    let name_has_snug = trimmed_name.is_some_and(|n| n.to_ascii_lowercase().contains("snug"));

    let display_name = if let Some(name) = trimmed_name {
        if !builtin && is_snug_vendor && !name_has_snug {
            format!("{name} (Snug)")
        } else {
            name.to_string()
        }
    } else if is_snug_vendor {
        if product_id == MACOS_SNUG_PORTRAIT_PRODUCT_ID {
            "Snug 手机屏".to_string()
        } else if product_id == MACOS_SNUG_LANDSCAPE_PRODUCT_ID {
            "Snug 平板屏".to_string()
        } else if vendor_id == MACOS_SNUG_VENDOR_ID && product_id == 0 {
            "Snug Display".to_string()
        } else {
            format!("Snug 虚拟屏 {}", idx + 1)
        }
    } else if builtin {
        "Built-in Display".to_string()
    } else {
        format!("Display {}", idx + 1)
    };

    let name_matches_virtual = trimmed_name.is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        [
            "snug",
            "virtual",
            "dummy",
            "betterdisplay",
            "deskpad",
            "parsec",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
    });

    let is_virtual = !builtin && (is_snug_vendor || name_matches_virtual);

    (display_name, is_virtual)
}

pub fn create_capture_backend(fake: bool) -> Arc<dyn CaptureBackend> {
    let env_fake = std::env::var("IWR_FAKE_CAPTURE")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
        .unwrap_or(false);
    if fake || env_fake {
        return Arc::new(SyntheticCaptureBackend::new());
    }
    #[cfg(windows)]
    {
        Arc::new(win32::Win32CaptureBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosCaptureBackend::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux::LinuxCaptureBackend::new())
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Arc::new(SyntheticCaptureBackend::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iwr_protocol::{DisplayInfo, VirtualDisplayPreset, VIDEO_CODEC_JPEG};

    #[test]
    fn synthetic_backend_supports_portrait_and_landscape_virtual_display_resize() {
        let backend = SyntheticCaptureBackend::new();
        let initial = backend.list_displays();
        assert_eq!(initial.len(), 1);
        assert!(initial[0].primary);

        backend.upsert_virtual_display(DisplayInfo {
            id: "vdd-mobile-1".to_string(),
            name: "Snug Mobile Display".to_string(),
            x: 1280,
            y: 0,
            width: 393,
            height: 852,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });

        let portrait = backend
            .capture_rgba("vdd-mobile-1")
            .expect("capture 393x852 portrait virtual display");
        assert_eq!(portrait.width, 393);
        assert_eq!(portrait.height, 852);
        assert_eq!(portrait.rgba.len(), 393 * 852 * 4);

        // Rotate virtual display to 852x393 landscape.
        backend.upsert_virtual_display(DisplayInfo {
            id: "vdd-mobile-1".to_string(),
            name: "Snug Mobile Display".to_string(),
            x: 1280,
            y: 0,
            width: 852,
            height: 393,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Phone),
        });

        let landscape = backend
            .capture_rgba("vdd-mobile-1")
            .expect("capture 852x393 landscape virtual display");
        assert_eq!(landscape.width, 852);
        assert_eq!(landscape.height, 393);
        assert_eq!(landscape.rgba.len(), 852 * 393 * 4);
        assert_eq!(backend.list_virtual_displays().len(), 1);

        assert!(backend.remove_virtual_display("vdd-mobile-1"));
        assert!(backend.list_virtual_displays().is_empty());
        assert!(backend.capture_rgba("vdd-mobile-1").is_err());
    }

    #[test]
    fn encode_jpeg_and_lossless_png_produce_valid_headers_and_dimensions() {
        let backend = SyntheticCaptureBackend::with_primary(393, 852);
        let frame = backend.capture_rgba("primary").expect("capture primary");

        let jpeg = encode_jpeg_frame(&frame, 75).expect("encode JPEG frame");
        assert_eq!(jpeg.codec, VIDEO_CODEC_JPEG);
        assert_eq!(jpeg.width, 393);
        assert_eq!(jpeg.height, 852);
        assert!(jpeg.bytes.len() > 16);
        assert_eq!(
            &jpeg.bytes[0..2],
            &[0xff, 0xd8],
            "JPEG must start with SOI FF D8"
        );
        assert_eq!(
            &jpeg.bytes[jpeg.bytes.len() - 2..],
            &[0xff, 0xd9],
            "JPEG must end with EOI FF D9"
        );

        let png = encode_lossless_png(&frame).expect("encode lossless PNG");
        assert!(png.len() > 33);
        assert_eq!(
            &png[0..8],
            &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a],
            "PNG must start with 8-byte PNG signature"
        );
        assert_eq!(&png[12..16], b"IHDR");
        let ihdr_width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let ihdr_height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert_eq!(ihdr_width, 393);
        assert_eq!(ihdr_height, 852);
    }

    #[test]
    fn compute_frame_hash64_tracks_identical_and_changed_pixels() {
        let backend = SyntheticCaptureBackend::with_primary(160, 90);
        backend.set_animated(false);
        let f1 = backend.capture_rgba("primary").expect("frame 1");
        let f2 = backend.capture_rgba("primary").expect("frame 2");
        assert_eq!(
            compute_frame_hash64(&f1),
            compute_frame_hash64(&f2),
            "paused synthetic frames must produce identical hashes"
        );

        let mut modified = f1.clone();
        let mid = (modified.rgba.len() / 2) & !3;
        modified.rgba[mid] ^= 0xff;
        assert_ne!(
            compute_frame_hash64(&f1),
            compute_frame_hash64(&modified),
            "changing a pixel must produce a distinct hash64"
        );

        backend.set_animated(true);
        let a1 = backend.capture_rgba("primary").expect("anim 1");
        let a2 = backend.capture_rgba("primary").expect("anim 2");
        assert_ne!(
            compute_frame_hash64(&a1),
            compute_frame_hash64(&a2),
            "animated synthetic frames must advance and produce distinct hashes"
        );
    }

    #[test]
    fn classify_macos_display_identifies_snug_virtual_builtin_and_external_displays() {
        // Real Snug CGVirtualDisplay product name
        assert_eq!(
            classify_macos_display(42, 1, false, 0x0000_0000, Some("Snug")),
            ("Snug".to_string(), true)
        );
        // Snug vendor magic ('snug' = 0x736e7567) without product name
        assert_eq!(
            classify_macos_display(42, 1, false, MACOS_SNUG_VENDOR_ID, None),
            ("Snug Display".to_string(), true)
        );
        // Snug vendor magic with whitespace-only product name falls back cleanly
        assert_eq!(
            classify_macos_display(42, 1, false, MACOS_SNUG_VENDOR_ID, Some("   ")),
            ("Snug Display".to_string(), true)
        );
        // Real LG Electronics external monitors report EDID vendor 0x1e6d ("GSM") and MUST stay physical
        assert_eq!(
            classify_macos_display_with_model(
                7,
                1,
                false,
                MACOS_VIRTUAL_EDID_VENDOR_ID,
                0x5b55,
                Some("LG UltraFine"),
            ),
            ("LG UltraFine".to_string(), false)
        );
        assert_eq!(
            classify_macos_display_with_model(
                8,
                1,
                false,
                MACOS_VIRTUAL_EDID_VENDOR_ID,
                0x7708,
                None,
            ),
            ("Display 2".to_string(), false)
        );
        // Virtual display drivers reusing LG's 0x1e6d vendor ID are still detected via name markers
        assert_eq!(
            classify_macos_display_with_model(
                9,
                1,
                false,
                MACOS_VIRTUAL_EDID_VENDOR_ID,
                0x0001,
                Some("BetterDisplay Virtual 4K"),
            ),
            ("BetterDisplay Virtual 4K".to_string(), true)
        );
        assert_eq!(
            classify_macos_display(
                10,
                1,
                false,
                MACOS_VIRTUAL_EDID_VENDOR_ID,
                Some("HDMI Dummy"),
            ),
            ("HDMI Dummy".to_string(), true)
        );
        // Known virtual display markers (case-insensitive)
        for marker_name in [
            "BetterDisplay 4K",
            "DeskPad Virtual",
            "HDMI Dummy",
            "Parsec VDD",
            "Virtual Monitor",
        ] {
            let (name, is_virtual) = classify_macos_display(9, 2, false, 0x1234, Some(marker_name));
            assert_eq!(name, marker_name);
            assert!(is_virtual, "{marker_name} should be classified as virtual");
        }
        // Built-in panel is never marked virtual, even if vendor or name overlaps
        assert_eq!(
            classify_macos_display(1, 0, true, 0x0610, None),
            ("Built-in Display".to_string(), false)
        );
        assert_eq!(
            classify_macos_display(1, 0, true, MACOS_VIRTUAL_EDID_VENDOR_ID, Some("Color LCD")),
            ("Color LCD".to_string(), false)
        );
        assert_eq!(
            classify_macos_display(1, 0, true, MACOS_SNUG_VENDOR_ID, Some("Snug Builtin")),
            ("Snug Builtin".to_string(), false)
        );
        // Generic external physical monitor
        assert_eq!(
            classify_macos_display(2, 1, false, 0x10ac, None),
            ("Display 2".to_string(), false)
        );
        assert_eq!(
            classify_macos_display(3, 2, false, 0x10ac, Some("DELL U2723QE")),
            ("DELL U2723QE".to_string(), false)
        );
    }

    #[test]
    fn classify_macos_display_with_model_detects_real_snug_vendor_and_product_ids() {
        // Real upstream zephyr4123/snug vendor 0x534E with custom Chinese display name
        assert_eq!(
            classify_macos_display_with_model(
                42,
                1,
                false,
                MACOS_SNUG_REAL_VENDOR_ID,
                MACOS_SNUG_PORTRAIT_PRODUCT_ID,
                Some("手机屏"),
            ),
            ("手机屏 (Snug)".to_string(), true)
        );
        // If product_name already mentions Snug, preserve it verbatim
        assert_eq!(
            classify_macos_display_with_model(
                43,
                1,
                false,
                MACOS_SNUG_REAL_VENDOR_ID,
                MACOS_SNUG_PORTRAIT_PRODUCT_ID,
                Some("Snug Virtual 1"),
            ),
            ("Snug Virtual 1".to_string(), true)
        );
        // Empty/missing product names map by product_id
        assert_eq!(
            classify_macos_display_with_model(
                44,
                1,
                false,
                MACOS_SNUG_REAL_VENDOR_ID,
                MACOS_SNUG_PORTRAIT_PRODUCT_ID,
                None,
            ),
            ("Snug 手机屏".to_string(), true)
        );
        assert_eq!(
            classify_macos_display_with_model(
                45,
                2,
                false,
                MACOS_SNUG_REAL_VENDOR_ID,
                MACOS_SNUG_LANDSCAPE_PRODUCT_ID,
                None,
            ),
            ("Snug 平板屏".to_string(), true)
        );
        assert_eq!(
            classify_macos_display_with_model(
                46,
                2,
                false,
                MACOS_SNUG_REAL_VENDOR_ID,
                0x00FF,
                Some("   "),
            ),
            ("Snug 虚拟屏 3".to_string(), true)
        );
        // Legacy Snug vendor ID also preserves compatibility
        assert_eq!(
            classify_macos_display_with_model(47, 1, false, MACOS_SNUG_VENDOR_ID, 0, None,),
            ("Snug Display".to_string(), true)
        );
    }

    #[test]
    fn worker_capture_header_round_trips_and_validates_bounds() {
        let hdr = encode_worker_capture_header(1920, 1080, 1920 * 1080 * 4);
        assert_eq!(hdr[0], 1);
        assert_eq!(
            decode_worker_capture_header(&hdr),
            Ok((1920, 1080, 1920 * 1080 * 4))
        );

        let mut fail_hdr = hdr;
        fail_hdr[0] = 0;
        assert!(decode_worker_capture_header(&fail_hdr).is_err());

        let bad_len = encode_worker_capture_header(100, 100, 12);
        assert!(decode_worker_capture_header(&bad_len).is_err());

        let zero_dim = encode_worker_capture_header(0, 100, 0);
        assert!(decode_worker_capture_header(&zero_dim).is_err());
    }

    #[test]
    fn scaled_even_dimensions_and_downscale_preserve_even_bounds() {
        assert_eq!(scaled_even_dimensions(2420, 1668, 500), (1210, 834));
        assert_eq!(scaled_even_dimensions(2420, 1668, 1000), (2420, 1668));
        assert_eq!(scaled_even_dimensions(393, 852, 500), (196, 426));
        assert_eq!(scaled_even_dimensions(1920, 1080, 100), (480, 270)); // clamped to 250 permille

        let mut frame = render_synthetic_rgba(128, 64, 0);
        downscale_rgba_frame_if_needed(&mut frame, 1000);
        assert_eq!((frame.width, frame.height), (128, 64));
        downscale_rgba_frame_if_needed(&mut frame, 500);
        assert_eq!((frame.width, frame.height), (64, 32));
        assert_eq!(frame.rgba.len(), 64 * 32 * 4);
    }

    #[test]
    fn linux_xrandr_crtc_normalization_sorts_selects_primary_and_clamps_bounds() {
        use crate::linux_xrandr::{
            clamp_capture_rect, normalize_xrandr_crtcs, select_display, CaptureRect, RawXrandrCrtc,
        };

        let raw = vec![
            RawXrandrCrtc {
                crtc_id: 20,
                output_id: 200,
                output_name: "DP-1".to_string(),
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
            },
            RawXrandrCrtc {
                crtc_id: 10,
                output_id: 100,
                output_name: "HDMI-1".to_string(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            RawXrandrCrtc {
                crtc_id: 30,
                output_id: 300,
                output_name: String::new(),
                x: -1280,
                y: 0,
                width: 1280,
                height: 1024,
            },
            RawXrandrCrtc {
                crtc_id: 40,
                output_id: 400,
                output_name: "DP-1".to_string(),
                x: 4480,
                y: 0,
                width: 1920,
                height: 1080,
            },
            RawXrandrCrtc {
                crtc_id: 50,
                output_id: 500,
                output_name: "OFF".to_string(),
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
        ];

        let by_primary = normalize_xrandr_crtcs(&raw, 200);
        assert_eq!(by_primary.len(), 4);
        assert_eq!(by_primary[0].id, "xrandr-DP-1");
        assert!(by_primary[0].primary);
        assert_eq!(by_primary[1].id, "xrandr-crtc-30");
        assert_eq!(by_primary[1].name, "Display 2");
        assert!(!by_primary[1].primary);
        assert_eq!(by_primary[2].id, "xrandr-HDMI-1");
        assert_eq!(by_primary[3].id, "xrandr-DP-1-40");

        let by_origin = normalize_xrandr_crtcs(&raw, 0);
        assert_eq!(by_origin[0].id, "xrandr-HDMI-1");
        assert!(by_origin[0].primary);
        assert_eq!(select_display(&by_origin, ""), Some(&by_origin[0]));
        assert_eq!(select_display(&by_origin, "primary"), Some(&by_origin[0]));
        assert_eq!(
            select_display(&by_origin, "xrandr-DP-1"),
            Some(&by_origin[2])
        );
        assert_eq!(select_display(&by_origin, "unknown"), None);

        assert_eq!(
            clamp_capture_rect(
                CaptureRect {
                    x: -100,
                    y: -50,
                    width: 500,
                    height: 400,
                },
                (1920, 1080),
            ),
            Some(CaptureRect {
                x: 0,
                y: 0,
                width: 400,
                height: 350,
            })
        );
        assert_eq!(
            clamp_capture_rect(
                CaptureRect {
                    x: 1920,
                    y: 0,
                    width: 800,
                    height: 600,
                },
                (1920, 1080),
            ),
            None
        );
    }
}
