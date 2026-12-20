use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use iwr_protocol::H264_FLAG_KEYFRAME;

use crate::encode::validate_rgba_frame;
use crate::h264::h264_level52_capped_fps;
use crate::macos_vt_annexb::extract_annex_b_from_sample_buffer;
use crate::macos_vt_ffi::{
    create_single_cf_dict, kCFBooleanFalse, kCFBooleanTrue,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxFrameDelayCount,
    kVTCompressionPropertyKey_MaxKeyFrameInterval, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_RealTime, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTProfileLevel_H264_Baseline_AutoLevel, release_arc_bgra_bytes, set_vt_f64_property,
    set_vt_i32_property, vt_h264_constrained_baseline_profile_level,
    vt_low_latency_rate_control_key, CFRelease, CMTime,
    CVPixelBufferCreateWithBytes, CfGuard, OSStatus, VTCompressionSessionCompleteFrames,
    VTCompressionSessionCreate, VTCompressionSessionEncodeFrame, VTCompressionSessionInvalidate,
    VTCompressionSessionPrepareToEncodeFrames, VTSessionSetProperty, CM_TIME_INVALID,
    K_CM_VIDEO_CODEC_TYPE_H264, K_CV_PIXEL_FORMAT_TYPE_32_BGRA,
};
use crate::{MacosPixelBuffer, RawRgbaFrame};

const MAX_QUEUED_VT_OUTPUTS: usize = 8;
const VT_ASYNC_WAIT_NORMAL: Duration = Duration::from_millis(50);
const VT_ASYNC_WAIT_KEYFRAME: Duration = Duration::from_millis(500);

type EncodedSample = Result<(u8, Vec<u8>), String>;

#[derive(Default)]
struct VtOutputQueue {
    items: Mutex<VecDeque<EncodedSample>>,
    cv: Condvar,
}

impl VtOutputQueue {
    fn push(&self, sample: EncodedSample) {
        if let Ok(mut guard) = self.items.lock() {
            while guard.len() >= MAX_QUEUED_VT_OUTPUTS {
                guard.pop_front();
            }
            guard.push_back(sample);
            self.cv.notify_one();
        }
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.items.lock() {
            guard.clear();
        }
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<Option<EncodedSample>, String> {
        let guard = self
            .items
            .lock()
            .map_err(|_| "VideoToolbox output mutex poisoned".to_string())?;
        if let Some(item) = {
            let mut g = guard;
            if let Some(front) = g.pop_front() {
                return Ok(Some(front));
            }
            let deadline = Instant::now() + timeout;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break None;
                }
                let (next_guard, wait_res) = self
                    .cv
                    .wait_timeout(g, remaining)
                    .map_err(|_| "VideoToolbox output mutex poisoned".to_string())?;
                g = next_guard;
                if let Some(front) = g.pop_front() {
                    break Some(front);
                }
                if wait_res.timed_out() {
                    break None;
                }
            }
        } {
            Ok(Some(item))
        } else {
            Ok(None)
        }
    }
}

struct VtSessionInner {
    raw: *mut c_void,
    queue_ptr: *const VtOutputQueue,
}

// SAFETY: [Category 9 — Send/Sync] `VtSessionInner` is exclusively accessed through `&mut MacosVtH264Encoder`.
unsafe impl Send for VtSessionInner {}

impl Drop for VtSessionInner {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: [Category 8 — FFI] Drains pending async frames cleanly on teardown/reconfigure only.
            unsafe {
                let _ = VTCompressionSessionCompleteFrames(self.raw, CM_TIME_INVALID);
                VTCompressionSessionInvalidate(self.raw);
                CFRelease(self.raw);
            }
            self.raw = null_mut();
        }
        if !self.queue_ptr.is_null() {
            // SAFETY: [Category 12 — Single Free] Reclaims `Arc::into_raw` pointer after callbacks have ceased.
            let _ = unsafe { Arc::from_raw(self.queue_ptr) };
            self.queue_ptr = null();
        }
    }
}

unsafe extern "C" fn vt_output_callback(
    ref_con: *mut c_void,
    _frame_ref_con: *mut c_void,
    status: OSStatus,
    _info_flags: u32,
    sample_buffer: *mut c_void,
) {
    let _ = std::panic::catch_unwind(|| {
        if ref_con.is_null() {
            return;
        }
        // SAFETY: [Category 1 — Aliasing] `ref_con` points to live `VtOutputQueue` owned by `Arc` until session invalidation.
        let queue = unsafe { &*ref_con.cast::<VtOutputQueue>() };
        let outcome = if status != 0 {
            Err(format!("VideoToolbox encode callback error: {status}"))
        } else {
            extract_annex_b_from_sample_buffer(sample_buffer).map(|(is_key, annex_b)| {
                (if is_key { H264_FLAG_KEYFRAME } else { 0 }, annex_b)
            })
        };
        queue.push(outcome);
    });
}

fn convert_rgba_to_bgra(rgba: &[u8], bgra: &mut Vec<u8>) {
    bgra.resize(rgba.len(), 0);
    let (src_px, _) = rgba.as_chunks::<4>();
    let (dst_px, _) = bgra.as_chunks_mut::<4>();
    for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
        *d = [s[2], s[1], s[0], 255];
    }
}

pub struct MacosVtH264Encoder {
    session: Option<VtSessionInner>,
    queue: Arc<VtOutputQueue>,
    bgra_buf: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    bitrate_bps: i32,
    fps: u32,
    pts_counter: i64,
}

impl MacosVtH264Encoder {
    pub fn new() -> Result<Self, String> {
        let mut enc = Self {
            session: None,
            queue: Arc::new(VtOutputQueue::default()),
            bgra_buf: Arc::new(Vec::new()),
            width: 0,
            height: 0,
            bitrate_bps: 0,
            fps: 0,
            pts_counter: 0,
        };
        enc.ensure_session(64, 64, 4_000_000, 60)?;
        enc.reset();
        Ok(enc)
    }

    pub fn flush(&mut self) {
        if let Some(ref sess) = self.session {
            // SAFETY: [Category 8 — FFI] `sess.raw` is a valid active `VTCompressionSessionRef`.
            unsafe {
                let _ = VTCompressionSessionCompleteFrames(sess.raw, CM_TIME_INVALID);
            }
        }
    }

    pub fn reset(&mut self) {
        self.session = None;
        self.queue.clear();
        self.width = 0;
        self.height = 0;
        self.bitrate_bps = 0;
        self.fps = 0;
    }

    fn ensure_session(
        &mut self,
        width: u32,
        height: u32,
        bitrate_bps: i32,
        fps: u32,
    ) -> Result<bool, String> {
        let w_i32 = i32::try_from(width).map_err(|_| "width exceeds i32::MAX".to_string())?;
        let h_i32 = i32::try_from(height).map_err(|_| "height exceeds i32::MAX".to_string())?;
        let fps_clamped = h264_level52_capped_fps(width, height, fps);
        if self.session.is_some() && self.width == width && self.height == height {
            if let Some(ref sess) = self.session {
                if self.fps != fps_clamped {
                    // SAFETY: [Category 8 — FFI] `kVTCompressionPropertyKey_ExpectedFrameRate` is a static CFString.
                    let _ = set_vt_f64_property(
                        sess.raw,
                        unsafe { kVTCompressionPropertyKey_ExpectedFrameRate },
                        f64::from(fps_clamped),
                    );
                    self.fps = fps_clamped;
                }
                if (self.bitrate_bps - bitrate_bps).unsigned_abs()
                    > (bitrate_bps.unsigned_abs() / 20)
                {
                    // SAFETY: [Category 8 — FFI] `kVTCompressionPropertyKey_AverageBitRate` is a static CFString.
                    let _ = set_vt_i32_property(
                        sess.raw,
                        unsafe { kVTCompressionPropertyKey_AverageBitRate },
                        bitrate_bps,
                    );
                    self.bitrate_bps = bitrate_bps;
                }
            }
            return Ok(false);
        }

        // Dropping the old session drains/invalidates before clearing queued stale outputs.
        self.session = None;
        self.queue.clear();

        let queue_ptr = Arc::into_raw(Arc::clone(&self.queue));
        let low_latency_spec = vt_low_latency_rate_control_key()
            // SAFETY: [Category 8 — FFI] `kCFBooleanTrue` is a static CFBoolean constant.
            .and_then(|key| create_single_cf_dict(key, unsafe { kCFBooleanTrue }));
        let mut raw_session: *mut c_void = null_mut();
        // SAFETY: [Category 8 — FFI] Creates a low-latency H.264 `VTCompressionSessionRef` with `Arc`-backed async output queue.
        let mut rc = unsafe {
            VTCompressionSessionCreate(
                null(),
                w_i32,
                h_i32,
                K_CM_VIDEO_CODEC_TYPE_H264,
                low_latency_spec.as_ref().map_or(null(), |g| g.0),
                null(),
                null(),
                Some(vt_output_callback),
                queue_ptr.cast_mut().cast(),
                &mut raw_session,
            )
        };
        if (rc != 0 || raw_session.is_null()) && low_latency_spec.is_some() {
            raw_session = null_mut();
            // SAFETY: [Category 8 — FFI] Fallback to default encoder specification when low-latency rate control is unsupported (e.g. paravirtualized macOS VMs).
            rc = unsafe {
                VTCompressionSessionCreate(
                    null(),
                    w_i32,
                    h_i32,
                    K_CM_VIDEO_CODEC_TYPE_H264,
                    null(),
                    null(),
                    null(),
                    Some(vt_output_callback),
                    queue_ptr.cast_mut().cast(),
                    &mut raw_session,
                )
            };
        }
        if rc != 0 || raw_session.is_null() {
            // SAFETY: [Category 12 — Single Free] Reclaim `queue_ptr` immediately on session creation failure.
            let _ = unsafe { Arc::from_raw(queue_ptr) };
            return Err(format!("VTCompressionSessionCreate failed with OSStatus {rc}"));
        }

        let inner = VtSessionInner {
            raw: raw_session,
            queue_ptr,
        };
        let profile_level = vt_h264_constrained_baseline_profile_level();
        // SAFETY: [Category 8 — FFI] Configures real-time low-latency non-reordered H.264 properties on `inner.raw`.
        unsafe {
            let _ = VTSessionSetProperty(
                inner.raw,
                kVTCompressionPropertyKey_RealTime,
                kCFBooleanTrue,
            );
            let _ = VTSessionSetProperty(
                inner.raw,
                kVTCompressionPropertyKey_AllowFrameReordering,
                kCFBooleanFalse,
            );
            let profile_rc = VTSessionSetProperty(
                inner.raw,
                kVTCompressionPropertyKey_ProfileLevel,
                profile_level,
            );
            if profile_rc != 0 {
                // Apple's software H.264 encoder (e.g. paravirtualized macOS VMs) rejects
                // ConstrainedBaseline with kVTParameterErr (-12902) and leaves ProfileLevel
                // unset unless we explicitly fall back to Baseline_AutoLevel.
                let _ = VTSessionSetProperty(
                    inner.raw,
                    kVTCompressionPropertyKey_ProfileLevel,
                    kVTProfileLevel_H264_Baseline_AutoLevel,
                );
            }
            let _ = set_vt_i32_property(inner.raw, kVTCompressionPropertyKey_MaxFrameDelayCount, 1);
            let _ = set_vt_f64_property(
                inner.raw,
                kVTCompressionPropertyKey_ExpectedFrameRate,
                f64::from(fps_clamped),
            );
            let _ = set_vt_i32_property(
                inner.raw,
                kVTCompressionPropertyKey_AverageBitRate,
                bitrate_bps,
            );
            let max_kf = i32::try_from(fps_clamped.saturating_mul(2)).unwrap_or(120);
            let _ = set_vt_i32_property(
                inner.raw,
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                max_kf,
            );
            let _ = VTCompressionSessionPrepareToEncodeFrames(inner.raw);
        }

        self.session = Some(inner);
        self.width = width;
        self.height = height;
        self.bitrate_bps = bitrate_bps;
        self.fps = fps_clamped;
        Ok(true)
    }

    /// Submits a `CVPixelBufferRef` directly to VideoToolbox without per-frame synchronous
    /// `VTCompressionSessionCompleteFrames`, awaiting the async output callback up to a bounded timeout.
    fn encode_pixel_buffer_raw(
        &mut self,
        pixel_buf: *mut c_void,
        width: u32,
        height: u32,
        bitrate_kbps: u32,
        fps: u32,
        force_keyframe: bool,
    ) -> Result<Option<(u8, Vec<u8>)>, String> {
        let bitrate_bps = i32::try_from(
            u64::from(bitrate_kbps.clamp(500, 100_000))
                .saturating_mul(1_000)
                .min(100_000_000),
        )
        .unwrap_or(8_000_000);
        let fps_capped = h264_level52_capped_fps(width, height, fps);
        let recreated = self.ensure_session(width, height, bitrate_bps, fps_capped)?;
        let effective_force = force_keyframe || recreated;

        let frame_props = if effective_force {
            // SAFETY: [Category 8 — FFI] Static VideoToolbox ForceKeyFrame option key and `kCFBooleanTrue`.
            unsafe { create_single_cf_dict(kVTEncodeFrameOptionKey_ForceKeyFrame, kCFBooleanTrue) }
        } else {
            None
        };
        let props_ref = frame_props.as_ref().map_or(null(), |g| g.0);
        let timescale = i32::try_from(fps_capped).unwrap_or(60) * 1_000;
        let pts = CMTime::valid(self.pts_counter * 1_000, timescale);
        let dur = CMTime::valid(1_000, timescale);
        self.pts_counter = self.pts_counter.wrapping_add(1);

        let Some(ref sess) = self.session else {
            return Err("VideoToolbox session missing".to_string());
        };
        let mut info_flags = 0u32;
        // SAFETY: [Category 8 — FFI] `sess.raw` and `pixel_buf` are valid; `props_ref` is NULL or valid CFDictionary.
        // VideoToolbox retains `pixel_buf` internally for asynchronous encoding without blocking the hardware pipeline.
        let enc_rc = unsafe {
            VTCompressionSessionEncodeFrame(
                sess.raw,
                pixel_buf,
                pts,
                dur,
                props_ref,
                null_mut(),
                &mut info_flags,
            )
        };
        if enc_rc != 0 {
            return Err(format!("VTCompressionSessionEncodeFrame failed: {enc_rc}"));
        }

        let wait_budget = if effective_force {
            VT_ASYNC_WAIT_KEYFRAME
        } else {
            VT_ASYNC_WAIT_NORMAL
        };
        match self.queue.recv_timeout(wait_budget)? {
            Some(Ok(sample)) => Ok(Some(sample)),
            Some(Err(err)) => Err(err),
            None => Ok(None),
        }
    }

    /// Zero-copy H.264 encode directly from an SCK-retained native BGRA `CVPixelBuffer`.
    pub fn encode_pixel_buffer(
        &mut self,
        pb: &MacosPixelBuffer,
        bitrate_kbps: u32,
        fps: u32,
        force_keyframe: bool,
    ) -> Result<Option<(u8, Vec<u8>)>, String> {
        let (width, height) = (pb.width(), pb.height());
        if width == 0 || height == 0 {
            return Err("native CVPixelBuffer dimensions must be non-zero".to_string());
        }
        self.encode_pixel_buffer_raw(pb.as_ptr(), width, height, bitrate_kbps, fps, force_keyframe)
    }

    /// Fallback RGBA encode path (used for cropped/synthetic frames without a native `CVPixelBuffer`).
    pub fn encode_frame(
        &mut self,
        frame: &RawRgbaFrame,
        bitrate_kbps: u32,
        fps: u32,
        force_keyframe: bool,
    ) -> Result<Option<(u8, Vec<u8>)>, String> {
        let _ = validate_rgba_frame(frame)?;

        // `Arc::make_mut` allocates a fresh buffer if VideoToolbox still retains the previous frame asynchronously.
        convert_rgba_to_bgra(&frame.rgba, Arc::make_mut(&mut self.bgra_buf));
        let arc_for_cv = Arc::clone(&self.bgra_buf);
        let base_ptr = arc_for_cv.as_ptr().cast_mut().cast::<c_void>();
        let ref_con = Arc::into_raw(arc_for_cv).cast_mut().cast::<c_void>();

        let (w_us, h_us) = (frame.width as usize, frame.height as usize);
        let mut pixel_buf: *mut c_void = null_mut();
        // SAFETY: [Category 8 — FFI] `base_ptr` holds `w_us * h_us * 4` BGRA bytes kept alive by `ref_con` until `release_arc_bgra_bytes`.
        let cv_rc = unsafe {
            CVPixelBufferCreateWithBytes(
                null(),
                w_us,
                h_us,
                K_CV_PIXEL_FORMAT_TYPE_32_BGRA,
                base_ptr,
                w_us * 4,
                Some(release_arc_bgra_bytes),
                ref_con,
                null(),
                &mut pixel_buf,
            )
        };
        if cv_rc != 0 || pixel_buf.is_null() {
            // SAFETY: [Category 12 — Single Free] Reclaim `ref_con` when `CVPixelBufferCreateWithBytes` fails.
            unsafe { release_arc_bgra_bytes(ref_con, null()) };
            return Err(format!("CVPixelBufferCreateWithBytes failed: {cv_rc}"));
        }
        let _pb_guard = CfGuard(pixel_buf);

        self.encode_pixel_buffer_raw(
            pixel_buf,
            frame.width,
            frame.height,
            bitrate_kbps,
            fps,
            force_keyframe,
        )
    }
}
