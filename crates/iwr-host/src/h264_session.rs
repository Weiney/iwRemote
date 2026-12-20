use std::time::Instant;

use iwr_capture::{EncodedFrame, H264StreamEncoder, NativePixelFrame, RawRgbaFrame};
use iwr_protocol::QualitySettings;

type EncoderFactory = fn(bool) -> Result<H264StreamEncoder, String>;

pub struct H264StepRequest {
    pub quality: QualitySettings,
    pub abr_scale: u16,
    pub abr_fps: u32,
    pub force_keyframe: bool,
    pub needs_full_encode: bool,
    pub allow_lossless_settle: bool,
    pub allow_settle_pass: bool,
    pub use_tiled_settle: bool,
    pub measure_time: bool,
}

pub enum H264StepOutcome {
    Encoded {
        frame: EncodedFrame,
        encode_us: u64,
    },
    Idle,
    FallbackToTiled,
}

pub struct H264SessionDriver {
    encoder: Option<H264StreamEncoder>,
    factory: EncoderFactory,
    fake_capture: bool,
    hardware_failed: bool,
    active: bool,
}

fn elapsed_us(started: Option<Instant>) -> u64 {
    started.map_or(0, |t0| {
        u64::try_from(t0.elapsed().as_micros()).unwrap_or(u64::MAX)
    })
}

impl H264SessionDriver {
    pub fn new(fake_capture: bool) -> Self {
        Self::with_factory(fake_capture, H264StreamEncoder::new)
    }

    pub const fn with_factory(fake_capture: bool, factory: EncoderFactory) -> Self {
        Self {
            encoder: None,
            factory,
            fake_capture,
            hardware_failed: false,
            active: false,
        }
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }

    pub const fn is_unavailable(&self) -> bool {
        self.hardware_failed
    }

    pub fn has_pending_lossless_settle(&self) -> bool {
        self.encoder
            .as_ref()
            .is_some_and(H264StreamEncoder::has_pending_lossless_settle)
    }

    /// Marks H.264 inactive when switching to another codec; returns `true` if previously active.
    pub fn deactivate(&mut self) -> bool {
        let was_active = self.active;
        if was_active {
            self.active = false;
            if let Some(ref mut enc) = self.encoder {
                enc.reset();
            }
        }
        was_active
    }

    pub fn encode_step(
        &mut self,
        frame: &RawRgbaFrame,
        req: H264StepRequest,
        now: Instant,
    ) -> H264StepOutcome {
        if self.hardware_failed {
            self.active = false;
            return H264StepOutcome::FallbackToTiled;
        }
        if self.encoder.is_none() {
            match (self.factory)(self.fake_capture) {
                Ok(enc) => self.encoder = Some(enc),
                Err(err) => {
                    eprintln!(
                        "[iwr-host] H.264 encoder unavailable ({err}); falling back to VIDEO_CODEC_TILED"
                    );
                    self.hardware_failed = true;
                    self.active = false;
                    return H264StepOutcome::FallbackToTiled;
                }
            }
        }

        let force_keyframe = req.force_keyframe || !self.active;
        let needs_full_encode = req.needs_full_encode || !self.active;
        let Some(enc) = self.encoder.as_mut() else {
            return H264StepOutcome::FallbackToTiled;
        };

        if !needs_full_encode {
            if !req.allow_settle_pass || !enc.has_pending_lossless_settle() {
                self.active = true;
                return H264StepOutcome::Idle;
            }
            let t0 = req.measure_time.then(Instant::now);
            return match enc.encode_lossless_settle_if_due(
                frame,
                req.allow_lossless_settle,
                req.use_tiled_settle,
                now,
            ) {
                Ok(Some(encoded)) => {
                    self.active = true;
                    H264StepOutcome::Encoded {
                        frame: encoded,
                        encode_us: elapsed_us(t0),
                    }
                }
                Ok(None) | Err(_) => {
                    self.active = true;
                    H264StepOutcome::Idle
                }
            };
        }

        let t0 = req.measure_time.then(Instant::now);
        match enc.encode_next(
            frame,
            &req.quality,
            req.abr_scale,
            req.abr_fps,
            force_keyframe,
            req.allow_lossless_settle,
            now,
        ) {
            Ok(Some(encoded)) => {
                self.active = true;
                H264StepOutcome::Encoded {
                    frame: encoded,
                    encode_us: elapsed_us(t0),
                }
            }
            Ok(None) => {
                self.active = true;
                if req.allow_settle_pass && enc.has_pending_lossless_settle() {
                    if let Ok(Some(settle)) = enc.encode_lossless_settle_if_due(
                        frame,
                        req.allow_lossless_settle,
                        req.use_tiled_settle,
                        now,
                    ) {
                        return H264StepOutcome::Encoded {
                            frame: settle,
                            encode_us: elapsed_us(t0),
                        };
                    }
                }
                H264StepOutcome::Idle
            }
            Err(err) => {
                if !self.fake_capture {
                    eprintln!(
                        "[iwr-host] H.264 hardware encode error ({err}); falling back to VIDEO_CODEC_TILED"
                    );
                    self.encoder = None;
                    self.hardware_failed = true;
                    self.active = false;
                    H264StepOutcome::FallbackToTiled
                } else {
                    self.active = true;
                    H264StepOutcome::Idle
                }
            }
        }
    }

    pub fn encode_step_native(
        &mut self,
        frame: &NativePixelFrame,
        req: H264StepRequest,
        now: Instant,
    ) -> H264StepOutcome {
        if self.hardware_failed {
            self.active = false;
            return H264StepOutcome::FallbackToTiled;
        }
        if self.encoder.is_none() {
            match (self.factory)(self.fake_capture) {
                Ok(enc) => self.encoder = Some(enc),
                Err(err) => {
                    eprintln!(
                        "[iwr-host] H.264 encoder unavailable ({err}); falling back to VIDEO_CODEC_TILED"
                    );
                    self.hardware_failed = true;
                    self.active = false;
                    return H264StepOutcome::FallbackToTiled;
                }
            }
        }

        let force_keyframe = req.force_keyframe || !self.active;
        let needs_full_encode = req.needs_full_encode || !self.active;
        let Some(enc) = self.encoder.as_mut() else {
            return H264StepOutcome::FallbackToTiled;
        };

        if !needs_full_encode {
            self.active = true;
            return H264StepOutcome::Idle;
        }

        let t0 = req.measure_time.then(Instant::now);
        match enc.encode_next_native(
            frame,
            &req.quality,
            req.abr_scale,
            req.abr_fps,
            force_keyframe,
            req.allow_lossless_settle,
            now,
        ) {
            Ok(Some(encoded)) => {
                self.active = true;
                H264StepOutcome::Encoded {
                    frame: encoded,
                    encode_us: elapsed_us(t0),
                }
            }
            Ok(None) => {
                self.active = true;
                H264StepOutcome::Idle
            }
            Err(err) => {
                if !self.fake_capture {
                    eprintln!(
                        "[iwr-host] H.264 native hardware encode error ({err}); falling back to VIDEO_CODEC_TILED"
                    );
                    self.encoder = None;
                    self.hardware_failed = true;
                    self.active = false;
                    H264StepOutcome::FallbackToTiled
                } else {
                    self.active = true;
                    H264StepOutcome::Idle
                }
            }
        }
    }
}
