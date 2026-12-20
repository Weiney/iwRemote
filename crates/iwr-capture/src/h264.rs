use std::time::{Duration, Instant};

use iwr_protocol::{
    encode_h264_video_payload, QualityPreset, QualitySettings, TiledVideoPayload, VideoTileRect,
    TILE_FLAG_LOSSLESS_SETTLE, VIDEO_CODEC_H264, VIDEO_CODEC_PNG, VIDEO_CODEC_TILED,
};

use crate::encode::{
    compute_frame_hash64, encode_lossless_png, validate_rgba_frame, EncodedFrame,
};
use crate::h264_ipcm::SoftwareIpcmH264Encoder;
#[cfg(target_os = "macos")]
use crate::macos_vt_h264::MacosVtH264Encoder;
use crate::{NativePixelFrame, RawRgbaFrame};

const H264_LOSSLESS_SETTLE_DELAY: Duration = Duration::from_millis(180);
/// Cap full-frame PNG lossless settle in H.264 mode to <= 1 MP and <= 512 KiB so high-res
/// Retina displays never stall the stream with multi-megabyte full-screen PNG frames.
pub const H264_MAX_LOSSLESS_SETTLE_PIXELS: u64 = 1_048_576;
pub const H264_MAX_LOSSLESS_SETTLE_BYTES: usize = 512 * 1024;
/// H.264 Level 5.2 (`level_idc = 52 / 0x34`) macroblock rate ceiling with 5% headroom
/// (ITU-T H.264 Table A-1 max is 2,073,600 MB/s; keeping ~1,969,920 MB/s caps 3840x2160
/// to 60 fps = Level 5.2 while keeping 1080p, tablet 2420x1668, and phone 1320x2322
/// at full 120 fps, preventing VideoToolbox from promoting 4K@120 to Level 6.0 `avc1.42003c`
/// which Apple WebKit `VideoDecoder.isConfigSupported` rejects).
const H264_LEVEL52_SAFE_MBPS: u64 = 1_969_920;

pub fn h264_level52_capped_fps(width: u32, height: u32, requested_fps: u32) -> u32 {
    let clamped = requested_fps.clamp(15, 144);
    if width == 0 || height == 0 {
        return clamped;
    }
    let mb_w = u64::from(width.div_ceil(16));
    let mb_h = u64::from(height.div_ceil(16));
    let frame_mbs = mb_w.saturating_mul(mb_h).max(1);
    let max_fps = u32::try_from((H264_LEVEL52_SAFE_MBPS / frame_mbs).clamp(15, 144)).unwrap_or(60);
    clamped.min(max_fps)
}

pub fn h264_bitrate_kbps_for_settings(settings: &QualitySettings, abr_scale_permille: u16) -> u32 {
    let base_kbps = match settings.preset {
        QualityPreset::Smooth => 3_000,
        QualityPreset::Balanced => 8_000,
        QualityPreset::Hd => 20_000,
        QualityPreset::Custom => settings.bitrate_kbps.unwrap_or(8_000).clamp(1_000, 100_000),
    };
    let scale = u64::from(abr_scale_permille.clamp(250, 1000));
    let scaled = (u64::from(base_kbps) * scale + 500) / 1_000;
    u32::try_from(scaled.clamp(500, 100_000)).unwrap_or(8_000)
}

enum H264Backend {
    #[cfg(target_os = "macos")]
    VideoToolbox(MacosVtH264Encoder),
    SoftwareIpcm(SoftwareIpcmH264Encoder),
}

pub struct H264StreamEncoder {
    backend: H264Backend,
    last_dims: Option<(u32, u32)>,
    last_hash64: Option<u64>,
    #[cfg(target_os = "macos")]
    last_native_seq: Option<u64>,
    lossy_since: Option<Instant>,
}

impl H264StreamEncoder {
    /// Creates an H.264 encoder: uses deterministic pure-Rust Baseline `I_PCM` when
    /// `fake_capture` is active, and native hardware encoding (`VideoToolbox` on macOS)
    /// in real capture mode (returning `Err` on platforms without native hardware H.264).
    pub fn new(fake_capture: bool) -> Result<Self, String> {
        if fake_capture {
            return Ok(Self::new_software());
        }
        Self::new_hardware()
    }

    pub fn new_software() -> Self {
        Self {
            backend: H264Backend::SoftwareIpcm(SoftwareIpcmH264Encoder::default()),
            last_dims: None,
            last_hash64: None,
            #[cfg(target_os = "macos")]
            last_native_seq: None,
            lossy_since: None,
        }
    }

    pub fn new_hardware() -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            let vt = MacosVtH264Encoder::new()?;
            Ok(Self {
                backend: H264Backend::VideoToolbox(vt),
                last_dims: None,
                last_hash64: None,
                last_native_seq: None,
                lossy_since: None,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err("hardware H.264 encoder unavailable on this platform".to_string())
        }
    }

    pub const fn is_hardware(&self) -> bool {
        match self.backend {
            #[cfg(target_os = "macos")]
            H264Backend::VideoToolbox(_) => true,
            H264Backend::SoftwareIpcm(_) => false,
        }
    }

    pub fn reset(&mut self) {
        match &mut self.backend {
            #[cfg(target_os = "macos")]
            H264Backend::VideoToolbox(vt) => vt.reset(),
            H264Backend::SoftwareIpcm(sw) => sw.reset(),
        }
        self.last_dims = None;
        self.last_hash64 = None;
        #[cfg(target_os = "macos")]
        {
            self.last_native_seq = None;
        }
        self.lossy_since = None;
    }

    pub const fn has_pending_lossless_settle(&self) -> bool {
        self.lossy_since.is_some()
    }

    pub fn should_emit_lossless_settle(&self, now: Instant) -> bool {
        self.lossy_since
            .is_some_and(|t| now.saturating_duration_since(t) >= H264_LOSSLESS_SETTLE_DELAY)
    }

    pub fn clear_pending_lossless_settle(&mut self) {
        self.lossy_since = None;
    }

    pub fn encode_lossless_settle_if_due(
        &mut self,
        frame: &RawRgbaFrame,
        allow_lossless_settle: bool,
        use_tiled_settle: bool,
        now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        if !allow_lossless_settle || !self.should_emit_lossless_settle(now) {
            return Ok(None);
        }
        let (w16, h16) = validate_rgba_frame(frame)?;
        let total_pixels = u64::from(frame.width).saturating_mul(u64::from(frame.height));
        if total_pixels > H264_MAX_LOSSLESS_SETTLE_PIXELS {
            self.lossy_since = None;
            return Ok(None);
        }
        if self.last_dims != Some((frame.width, frame.height)) {
            return Ok(None);
        }
        let hash64 = compute_frame_hash64(frame);
        if self.last_hash64 != Some(hash64) {
            return Ok(None);
        }
        let png = encode_lossless_png(frame)?;
        self.lossy_since = None;
        if png.len() > H264_MAX_LOSSLESS_SETTLE_BYTES {
            return Ok(None);
        }
        if !use_tiled_settle {
            return Ok(Some(EncodedFrame {
                codec: VIDEO_CODEC_PNG,
                width: w16,
                height: h16,
                bytes: png,
                hash64,
                is_lossless_settle: true,
            }));
        }
        let payload = TiledVideoPayload {
            flags: TILE_FLAG_LOSSLESS_SETTLE,
            tiles: vec![VideoTileRect {
                x: 0,
                y: 0,
                w: w16,
                h: h16,
                codec: VIDEO_CODEC_PNG,
                bytes: png,
            }],
        };
        Ok(Some(EncodedFrame {
            codec: VIDEO_CODEC_TILED,
            width: w16,
            height: h16,
            bytes: payload.encode(),
            hash64,
            is_lossless_settle: true,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode_next(
        &mut self,
        frame: &RawRgbaFrame,
        settings: &QualitySettings,
        abr_scale_permille: u16,
        abr_fps: u32,
        force_keyframe: bool,
        allow_lossless_settle: bool,
        now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        let (w16, h16) = validate_rgba_frame(frame)?;
        let dims = (frame.width, frame.height);
        let hash64 = compute_frame_hash64(frame);
        let need_keyframe = force_keyframe || self.last_dims != Some(dims) || self.last_hash64.is_none();

        if !need_keyframe && self.last_hash64 == Some(hash64) {
            return Ok(None);
        }

        #[cfg(target_os = "macos")]
        let bitrate_kbps = h264_bitrate_kbps_for_settings(settings, abr_scale_permille);
        #[cfg(target_os = "macos")]
        let fps = abr_fps.clamp(15, 144);
        #[cfg(not(target_os = "macos"))]
        let _ = (settings, abr_scale_permille, abr_fps);
        let encoded_pair = match &mut self.backend {
            #[cfg(target_os = "macos")]
            H264Backend::VideoToolbox(vt) => {
                vt.encode_frame(frame, bitrate_kbps, fps, need_keyframe)?
            }
            H264Backend::SoftwareIpcm(sw) => sw.encode_frame(frame, need_keyframe)?,
        };

        let Some((flags, annex_b)) = encoded_pair else {
            self.last_dims = Some(dims);
            self.last_hash64 = Some(hash64);
            #[cfg(target_os = "macos")]
            {
                self.last_native_seq = None;
            }
            return Ok(None);
        };

        let total_pixels = u64::from(frame.width).saturating_mul(u64::from(frame.height));
        self.last_dims = Some(dims);
        self.last_hash64 = Some(hash64);
        #[cfg(target_os = "macos")]
        {
            self.last_native_seq = None;
        }
        self.lossy_since = (allow_lossless_settle
            && total_pixels <= H264_MAX_LOSSLESS_SETTLE_PIXELS)
            .then_some(now);

        Ok(Some(EncodedFrame {
            codec: VIDEO_CODEC_H264,
            width: w16,
            height: h16,
            bytes: encode_h264_video_payload(flags, &annex_b),
            hash64,
            is_lossless_settle: false,
        }))
    }

    /// Zero-copy hardware H.264 encode directly from a native macOS `CVPixelBuffer`,
    /// avoiding BGRA->RGBA->BGRA software conversion and full-screen CPU hashing.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_next_native(
        &mut self,
        frame: &NativePixelFrame,
        settings: &QualitySettings,
        abr_scale_permille: u16,
        abr_fps: u32,
        force_keyframe: bool,
        _allow_lossless_settle: bool,
        _now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        #[cfg(target_os = "macos")]
        {
            let (width, height) = frame.dims();
            if width == 0 || height == 0 {
                return Err("native frame dimensions must be non-zero".to_string());
            }
            let w16 = u16::try_from(width)
                .map_err(|_| format!("native frame width {width} exceeds u16::MAX"))?;
            let h16 = u16::try_from(height)
                .map_err(|_| format!("native frame height {height} exceeds u16::MAX"))?;
            let dims = (width, height);
            let seq = frame.seq();
            let need_keyframe = force_keyframe
                || self.last_dims != Some(dims)
                || (self.last_native_seq.is_none() && self.last_hash64.is_none());

            if !need_keyframe && seq != 0 && self.last_native_seq == Some(seq) {
                return Ok(None);
            }

            let bitrate_kbps = h264_bitrate_kbps_for_settings(settings, abr_scale_permille);
            let fps = abr_fps.clamp(15, 144);
            let encoded_pair = match &mut self.backend {
                H264Backend::VideoToolbox(vt) => {
                    vt.encode_pixel_buffer(&frame.pixel_buffer, bitrate_kbps, fps, need_keyframe)?
                }
                H264Backend::SoftwareIpcm(_) => {
                    return Err("software H.264 encoder requires RGBA frame".to_string());
                }
            };

            let Some((flags, annex_b)) = encoded_pair else {
                self.last_dims = Some(dims);
                self.last_native_seq = Some(seq);
                return Ok(None);
            };

            self.last_dims = Some(dims);
            self.last_hash64 = None;
            self.last_native_seq = Some(seq);
            // Zero-copy native VideoToolbox stream skips full-screen PNG readback settle.
            self.lossy_since = None;

            Ok(Some(EncodedFrame {
                codec: VIDEO_CODEC_H264,
                width: w16,
                height: h16,
                bytes: encode_h264_video_payload(flags, &annex_b),
                hash64: seq,
                is_lossless_settle: false,
            }))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (frame, settings, abr_scale_permille, abr_fps, force_keyframe);
            Err("native pixel buffer H.264 encoding is unavailable on this platform".to_string())
        }
    }
}
