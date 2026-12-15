use std::f64::consts::TAU;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_CHUNK_FRAMES: usize = 960;
pub const AUDIO_CHUNK_SAMPLES: usize = AUDIO_CHUNK_FRAMES * 2;

pub type AudioChunkCallback = Box<dyn Fn(&[i16]) + Send + Sync + 'static>;

pub struct AudioCaptureHandle {
    stop_fn: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl AudioCaptureHandle {
    pub(crate) fn from_stop(stop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            stop_fn: Mutex::new(Some(Box::new(stop))),
        }
    }

    pub fn stop(&self) {
        let stop = self
            .stop_fn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(f) = stop {
            f();
        }
    }
}

impl Drop for AudioCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[inline]
fn f32_to_i16(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[inline]
pub(crate) fn decode_i24_le_packed_to_f32_into(bytes: &[u8], out: &mut Vec<f32>) {
    out.clear();
    let count = bytes.len() / 3;
    if count == 0 {
        return;
    }
    out.reserve(count);
    for &[b0, b1, b2] in bytes.as_chunks::<3>().0 {
        let val = i32::from_le_bytes([0, b0, b1, b2]) >> 8;
        out.push(val as f32 / 8_388_608.0);
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[inline]
pub(crate) fn decode_i24_in_i32_to_f32_into(
    bytes: &[u8],
    aligned_high: bool,
    out: &mut Vec<f32>,
) {
    out.clear();
    let count = bytes.len() / 4;
    if count == 0 {
        return;
    }
    out.reserve(count);
    for &chunk in bytes.as_chunks::<4>().0 {
        let raw = i32::from_le_bytes(chunk);
        if aligned_high {
            out.push(raw as f32 / 2_147_483_648.0);
        } else {
            let signed24 = (raw << 8) >> 8;
            out.push(signed24 as f32 / 8_388_608.0);
        }
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[inline]
pub(crate) fn decode_i32_le_to_f32_into(bytes: &[u8], out: &mut Vec<f32>) {
    out.clear();
    let count = bytes.len() / 4;
    if count == 0 {
        return;
    }
    out.reserve(count);
    for &chunk in bytes.as_chunks::<4>().0 {
        let val = i32::from_le_bytes(chunk);
        out.push(val as f32 / 2_147_483_648.0);
    }
}

#[inline]
fn downmix_frame_f32<F: Fn(usize) -> f32>(channels: usize, sample_at: F) -> [f32; 2] {
    match channels {
        0 => [0.0, 0.0],
        1 => {
            let m = sample_at(0);
            [m, m]
        }
        2 => [sample_at(0), sample_at(1)],
        3..=5 => {
            let c = sample_at(2) * 0.70710677;
            [sample_at(0) + c, sample_at(1) + c]
        }
        _ => {
            let c = sample_at(2) * 0.70710677;
            let l = sample_at(0) + c + sample_at(4) * 0.5;
            let r = sample_at(1) + c + sample_at(5) * 0.5;
            [l, r]
        }
    }
}

/// Accumulates stereo PCM frames from arbitrary sample rates / channel layouts,
/// linearly resamples to 48 kHz when needed, and emits exact 960-frame (20 ms)
/// interleaved `[L, R]` `i16` chunks.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) struct StereoChunker {
    on_chunk: AudioChunkCallback,
    chunk_buf: Vec<i16>,
    resample_scratch: Vec<[f32; 2]>,
    frac_pos: f64,
    prev_frame: [f32; 2],
    has_prev: bool,
    last_src_rate: f64,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl StereoChunker {
    pub(crate) fn new(on_chunk: AudioChunkCallback) -> Self {
        Self {
            on_chunk,
            chunk_buf: Vec::with_capacity(AUDIO_CHUNK_SAMPLES * 2),
            resample_scratch: Vec::new(),
            frac_pos: 0.0,
            prev_frame: [0.0, 0.0],
            has_prev: false,
            last_src_rate: f64::from(AUDIO_SAMPLE_RATE),
        }
    }

    #[inline]
    fn push_stereo_i16(&mut self, l: i16, r: i16) {
        self.chunk_buf.push(l);
        self.chunk_buf.push(r);
        if self.chunk_buf.len() >= AUDIO_CHUNK_SAMPLES {
            (self.on_chunk)(&self.chunk_buf[..AUDIO_CHUNK_SAMPLES]);
            self.chunk_buf.drain(..AUDIO_CHUNK_SAMPLES);
        }
    }

    fn push_stereo_f32_frames(&mut self, src_rate: f64, frames: &[[f32; 2]]) {
        if frames.is_empty() || !src_rate.is_finite() || src_rate <= 0.0 {
            return;
        }
        if (src_rate - f64::from(AUDIO_SAMPLE_RATE)).abs() < 0.5 {
            self.has_prev = false;
            self.frac_pos = 0.0;
            self.last_src_rate = src_rate;
            for &[l, r] in frames {
                self.push_stereo_i16(f32_to_i16(l), f32_to_i16(r));
            }
            return;
        }

        if (self.last_src_rate - src_rate).abs() >= 0.5 {
            self.has_prev = false;
            self.frac_pos = 0.0;
            self.last_src_rate = src_rate;
        }

        let step = src_rate / f64::from(AUDIO_SAMPLE_RATE);
        let n = frames.len();
        let limit = (n as f64) - 1.0;

        if !self.has_prev && self.frac_pos < 0.0 {
            self.frac_pos = 0.0;
        }

        while self.frac_pos < limit {
            let (f0, f1, t) = if self.frac_pos < 0.0 {
                (self.prev_frame, frames[0], self.frac_pos + 1.0)
            } else {
                let i0 = self.frac_pos as usize;
                let i1 = (i0 + 1).min(n - 1);
                (frames[i0], frames[i1], self.frac_pos - (i0 as f64))
            };
            let t32 = t as f32;
            let l = f0[0] + (f1[0] - f0[0]) * t32;
            let r = f0[1] + (f1[1] - f0[1]) * t32;
            self.push_stereo_i16(f32_to_i16(l), f32_to_i16(r));
            self.frac_pos += step;
        }

        self.prev_frame = frames[n - 1];
        self.has_prev = true;
        self.frac_pos -= n as f64;
    }

    pub(crate) fn push_planar_f32(&mut self, src_rate: f64, left: &[f32], right: Option<&[f32]>) {
        let n = match right {
            Some(r) => left.len().min(r.len()),
            None => left.len(),
        };
        if n == 0 {
            return;
        }
        if (src_rate - f64::from(AUDIO_SAMPLE_RATE)).abs() < 0.5 {
            self.has_prev = false;
            self.frac_pos = 0.0;
            self.last_src_rate = src_rate;
            match right {
                Some(r) => {
                    for i in 0..n {
                        self.push_stereo_i16(f32_to_i16(left[i]), f32_to_i16(r[i]));
                    }
                }
                None => {
                    for &s in &left[..n] {
                        let v = f32_to_i16(s);
                        self.push_stereo_i16(v, v);
                    }
                }
            }
            return;
        }

        self.resample_scratch.clear();
        self.resample_scratch.reserve(n);
        match right {
            Some(r) => {
                for i in 0..n {
                    self.resample_scratch.push([left[i], r[i]]);
                }
            }
            None => {
                for &s in &left[..n] {
                    self.resample_scratch.push([s, s]);
                }
            }
        }
        let mut scratch = std::mem::take(&mut self.resample_scratch);
        self.push_stereo_f32_frames(src_rate, &scratch);
        scratch.clear();
        self.resample_scratch = scratch;
    }

    pub(crate) fn push_interleaved_f32(
        &mut self,
        src_rate: f64,
        samples: &[f32],
        channels: usize,
    ) {
        if channels == 0 || samples.len() < channels {
            return;
        }
        let n = samples.len() / channels;
        if (src_rate - f64::from(AUDIO_SAMPLE_RATE)).abs() < 0.5 {
            self.has_prev = false;
            self.frac_pos = 0.0;
            self.last_src_rate = src_rate;
            for frame in samples.chunks_exact(channels) {
                let [l, r] = downmix_frame_f32(channels, |c| frame[c]);
                self.push_stereo_i16(f32_to_i16(l), f32_to_i16(r));
            }
            return;
        }

        self.resample_scratch.clear();
        self.resample_scratch.reserve(n);
        for frame in samples.chunks_exact(channels) {
            self.resample_scratch
                .push(downmix_frame_f32(channels, |c| frame[c]));
        }
        let mut scratch = std::mem::take(&mut self.resample_scratch);
        self.push_stereo_f32_frames(src_rate, &scratch);
        scratch.clear();
        self.resample_scratch = scratch;
    }

    pub(crate) fn push_planar_i16(&mut self, src_rate: f64, left: &[i16], right: Option<&[i16]>) {
        let n = match right {
            Some(r) => left.len().min(r.len()),
            None => left.len(),
        };
        if n == 0 {
            return;
        }
        if (src_rate - f64::from(AUDIO_SAMPLE_RATE)).abs() < 0.5 {
            self.has_prev = false;
            self.frac_pos = 0.0;
            self.last_src_rate = src_rate;
            match right {
                Some(r) => {
                    for i in 0..n {
                        self.push_stereo_i16(left[i], r[i]);
                    }
                }
                None => {
                    for &s in &left[..n] {
                        self.push_stereo_i16(s, s);
                    }
                }
            }
            return;
        }

        self.resample_scratch.clear();
        self.resample_scratch.reserve(n);
        match right {
            Some(r) => {
                for i in 0..n {
                    self.resample_scratch
                        .push([f32::from(left[i]) / 32768.0, f32::from(r[i]) / 32768.0]);
                }
            }
            None => {
                for &s in &left[..n] {
                    let v = f32::from(s) / 32768.0;
                    self.resample_scratch.push([v, v]);
                }
            }
        }
        let mut scratch = std::mem::take(&mut self.resample_scratch);
        self.push_stereo_f32_frames(src_rate, &scratch);
        scratch.clear();
        self.resample_scratch = scratch;
    }

    pub(crate) fn push_interleaved_i16(
        &mut self,
        src_rate: f64,
        samples: &[i16],
        channels: usize,
    ) {
        if channels == 0 || samples.len() < channels {
            return;
        }
        let n = samples.len() / channels;
        if (src_rate - f64::from(AUDIO_SAMPLE_RATE)).abs() < 0.5 && channels <= 2 {
            self.has_prev = false;
            self.frac_pos = 0.0;
            self.last_src_rate = src_rate;
            if channels == 2 {
                for &[l, r] in samples.as_chunks::<2>().0 {
                    self.push_stereo_i16(l, r);
                }
            } else {
                for &s in samples {
                    self.push_stereo_i16(s, s);
                }
            }
            return;
        }

        self.resample_scratch.clear();
        self.resample_scratch.reserve(n);
        for frame in samples.chunks_exact(channels) {
            self.resample_scratch
                .push(downmix_frame_f32(channels, |c| f32::from(frame[c]) / 32768.0));
        }
        let mut scratch = std::mem::take(&mut self.resample_scratch);
        self.push_stereo_f32_frames(src_rate, &scratch);
        scratch.clear();
        self.resample_scratch = scratch;
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn push_interleaved_i32(
        &mut self,
        src_rate: f64,
        samples: &[i32],
        channels: usize,
    ) {
        if channels == 0 || samples.len() < channels {
            return;
        }
        let n = samples.len() / channels;
        if (src_rate - f64::from(AUDIO_SAMPLE_RATE)).abs() < 0.5 && channels <= 2 {
            self.has_prev = false;
            self.frac_pos = 0.0;
            self.last_src_rate = src_rate;
            if channels == 2 {
                for &[l, r] in samples.as_chunks::<2>().0 {
                    self.push_stereo_i16((l >> 16) as i16, (r >> 16) as i16);
                }
            } else {
                for &s in samples {
                    let v = (s >> 16) as i16;
                    self.push_stereo_i16(v, v);
                }
            }
            return;
        }

        self.resample_scratch.clear();
        self.resample_scratch.reserve(n);
        for frame in samples.chunks_exact(channels) {
            self.resample_scratch.push(downmix_frame_f32(channels, |c| {
                (frame[c] as f64 / 2_147_483_648.0) as f32
            }));
        }
        let mut scratch = std::mem::take(&mut self.resample_scratch);
        self.push_stereo_f32_frames(src_rate, &scratch);
        scratch.clear();
        self.resample_scratch = scratch;
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn push_silence(&mut self, src_rate: f64, num_frames: usize) {
        if num_frames == 0 || !src_rate.is_finite() || src_rate <= 0.0 {
            return;
        }
        let out_frames = if (src_rate - f64::from(AUDIO_SAMPLE_RATE)).abs() < 0.5 {
            num_frames
        } else {
            ((num_frames as f64) * f64::from(AUDIO_SAMPLE_RATE) / src_rate)
                .round()
                .max(1.0) as usize
        };
        for _ in 0..out_frames {
            self.push_stereo_i16(0, 0);
        }
    }
}

fn start_fake_audio_capture(on_chunk: AudioChunkCallback) -> Result<AudioCaptureHandle, String> {
    let stop_pair = Arc::new((Mutex::new(false), Condvar::new()));
    let thread_stop = Arc::clone(&stop_pair);

    let join = std::thread::Builder::new()
        .name("iwr-fake-audio".to_string())
        .spawn(move || {
            let mut chunk = vec![0i16; AUDIO_CHUNK_SAMPLES];
            let phase_step = TAU * 440.0 / f64::from(AUDIO_SAMPLE_RATE);
            let mut phase = 0.0f64;
            let tick = Duration::from_millis(20);
            let mut next_tick = Instant::now();

            loop {
                for frame in 0..AUDIO_CHUNK_FRAMES {
                    let s = (6000.0 * phase.sin()).round() as i16;
                    chunk[frame * 2] = s;
                    chunk[frame * 2 + 1] = s;
                    phase = (phase + phase_step) % TAU;
                }
                on_chunk(&chunk);

                next_tick += tick;
                let now = Instant::now();
                if next_tick < now {
                    next_tick = now;
                }
                let wait = next_tick.saturating_duration_since(now);
                let guard = thread_stop.0.lock().unwrap_or_else(|e| e.into_inner());
                if *guard {
                    break;
                }
                if !wait.is_zero() {
                    let (guard, _) = thread_stop
                        .1
                        .wait_timeout_while(guard, wait, |stopped| !*stopped)
                        .unwrap_or_else(|e| e.into_inner());
                    if *guard {
                        break;
                    }
                }
            }
        })
        .map_err(|e| format!("failed to spawn fake audio thread: {e}"))?;

    let mut join_opt = Some(join);
    Ok(AudioCaptureHandle::from_stop(move || {
        *stop_pair.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        stop_pair.1.notify_all();
        if let Some(handle) = join_opt.take() {
            let _ = handle.join();
        }
    }))
}

pub fn start_system_audio_capture(
    fake_mode: bool,
    on_chunk: AudioChunkCallback,
) -> Result<AudioCaptureHandle, String> {
    let env_fake = std::env::var("IWR_FAKE_CAPTURE")
        .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
        .unwrap_or(false);
    if fake_mode || env_fake {
        return start_fake_audio_capture(on_chunk);
    }

    #[cfg(target_os = "macos")]
    {
        crate::macos::start_macos_audio_capture(on_chunk)
    }
    #[cfg(windows)]
    {
        crate::win_audio::start_win_audio_capture(on_chunk)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_audio::start_linux_audio_capture(on_chunk)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = on_chunk;
        Err("system audio capture unsupported on this platform".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn stereo_chunker_batches_48khz_and_resamples_44100hz_cleanly() {
        let chunks = Arc::new(Mutex::new(Vec::<Vec<i16>>::new()));
        let cb_chunks = Arc::clone(&chunks);
        let mut chunker = StereoChunker::new(Box::new(move |s| {
            cb_chunks.lock().unwrap().push(s.to_vec());
        }));

        // 48 kHz planar f32: 1920 frames -> exactly 2 chunks of 1920 samples.
        let left: Vec<f32> = (0..1920).map(|i| ((i as f32) * 0.01).sin() * 0.5).collect();
        let right: Vec<f32> = (0..1920).map(|i| ((i as f32) * 0.02).sin() * 0.4).collect();
        chunker.push_planar_f32(48_000.0, &left[..500], Some(&right[..500]));
        chunker.push_planar_f32(48_000.0, &left[500..], Some(&right[500..]));
        {
            let got = chunks.lock().unwrap();
            assert_eq!(got.len(), 2);
            assert_eq!(got[0].len(), AUDIO_CHUNK_SAMPLES);
            assert_eq!(got[1].len(), AUDIO_CHUNK_SAMPLES);
        }

        // 44.1 kHz interleaved f32: 4410 frames (~100ms) -> ~4800 output frames -> 5 chunks.
        chunks.lock().unwrap().clear();
        let mut in_44k = Vec::with_capacity(4410 * 2);
        for i in 0..4410 {
            let v = ((i as f32) * TAU as f32 * 440.0 / 44100.0).sin() * 0.5;
            in_44k.push(v);
            in_44k.push(-v);
        }
        for slice in in_44k.chunks(441 * 2) {
            chunker.push_interleaved_f32(44_100.0, slice, 2);
        }
        let got_44k = chunks.lock().unwrap();
        assert!(
            (4..=5).contains(&got_44k.len()),
            "expected 4-5 resampled 20ms chunks from 100ms @ 44.1kHz, got {}",
            got_44k.len()
        );
        assert!(got_44k.iter().all(|c| c.len() == AUDIO_CHUNK_SAMPLES));
    }

    #[test]
    fn fake_audio_capture_emits_440hz_chunks_and_stops_cleanly() {
        let count = Arc::new(AtomicUsize::new(0));
        let peak_seen = Arc::new(Mutex::new(0i16));
        let c_cb = Arc::clone(&count);
        let p_cb = Arc::clone(&peak_seen);

        let handle = start_system_audio_capture(
            true,
            Box::new(move |samples| {
                assert_eq!(samples.len(), AUDIO_CHUNK_SAMPLES);
                c_cb.fetch_add(1, Ordering::Relaxed);
                let peak = samples.iter().map(|&s| s.saturating_abs()).max().unwrap_or(0);
                let mut g = p_cb.lock().unwrap();
                if peak > *g {
                    *g = peak;
                }
            }),
        )
        .expect("start fake audio capture");

        std::thread::sleep(Duration::from_millis(120));
        handle.stop();
        let stopped_count = count.load(Ordering::Relaxed);
        assert!(stopped_count >= 3, "expected >=3 fake audio chunks, got {stopped_count}");
        assert!(*peak_seen.lock().unwrap() > 5000, "expected ~6000 amplitude sine wave");

        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(
            count.load(Ordering::Relaxed),
            stopped_count,
            "no further chunks should fire after stop()"
        );
    }

    #[test]
    fn pcm_24bit_and_32bit_decoders_handle_signed_extremes_and_chunker() {
        // 24-bit packed LE: 0, +fullscale (0x7FFFFF -> [0xFF, 0xFF, 0x7F]), -fullscale (0x800000 -> [0x00, 0x00, 0x80]), -1 ([0xFF, 0xFF, 0xFF])
        let packed24 = [
            0x00, 0x00, 0x00, 0xFF, 0xFF, 0x7F, 0x00, 0x00, 0x80, 0xFF, 0xFF, 0xFF,
        ];
        let mut out_f32 = Vec::new();
        decode_i24_le_packed_to_f32_into(&packed24, &mut out_f32);
        assert_eq!(out_f32.len(), 4);
        assert_eq!(out_f32[0], 0.0);
        assert!((out_f32[1] - 1.0).abs() < 1e-6);
        assert_eq!(out_f32[2], -1.0);
        assert!((out_f32[3] + (1.0 / 8_388_608.0)).abs() < 1e-9);

        // 24-bit in 32-bit container (low-aligned vs high-aligned)
        let mut in32_low = Vec::new();
        in32_low.extend_from_slice(&0x007F_FFFFi32.to_le_bytes());
        in32_low.extend_from_slice(&(-8_388_608i32).to_le_bytes());
        decode_i24_in_i32_to_f32_into(&in32_low, false, &mut out_f32);
        assert!((out_f32[0] - 1.0).abs() < 1e-6);
        assert_eq!(out_f32[1], -1.0);

        let mut in32_high = Vec::new();
        in32_high.extend_from_slice(&(0x7FFF_FF00u32 as i32).to_le_bytes());
        in32_high.extend_from_slice(&(0x8000_0000u32 as i32).to_le_bytes());
        decode_i24_in_i32_to_f32_into(&in32_high, true, &mut out_f32);
        assert!((out_f32[0] - 1.0).abs() < 1e-6);
        assert_eq!(out_f32[1], -1.0);

        // 32-bit signed integer PCM
        let mut pcm32 = Vec::new();
        pcm32.extend_from_slice(&i32::MAX.to_le_bytes());
        pcm32.extend_from_slice(&i32::MIN.to_le_bytes());
        pcm32.extend_from_slice(&0i32.to_le_bytes());
        decode_i32_le_to_f32_into(&pcm32, &mut out_f32);
        assert!((out_f32[0] - 1.0).abs() < 1e-6);
        assert_eq!(out_f32[1], -1.0);
        assert_eq!(out_f32[2], 0.0);

        // Feed 960 stereo frames of 24-bit packed LE into StereoChunker via push_interleaved_f32
        let chunks = Arc::new(Mutex::new(Vec::<Vec<i16>>::new()));
        let cb_chunks = Arc::clone(&chunks);
        let mut chunker = StereoChunker::new(Box::new(move |s| {
            cb_chunks.lock().unwrap().push(s.to_vec());
        }));
        let mut stereo_24 = Vec::with_capacity(AUDIO_CHUNK_FRAMES * 2 * 3);
        for _ in 0..AUDIO_CHUNK_FRAMES {
            // Left: +half scale (0x400000), Right: -half scale (-0x400000 = 0xC00000)
            stereo_24.extend_from_slice(&[0x00, 0x00, 0x40]);
            stereo_24.extend_from_slice(&[0x00, 0x00, 0xC0]);
        }
        decode_i24_le_packed_to_f32_into(&stereo_24, &mut out_f32);
        chunker.push_interleaved_f32(48_000.0, &out_f32, 2);
        let got = chunks.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].len(), AUDIO_CHUNK_SAMPLES);
        assert!((got[0][0] - 16384).abs() <= 1);
        assert!((got[0][1] + 16384).abs() <= 1);
    }
}
