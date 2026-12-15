use std::collections::VecDeque;
use std::time::{Duration, Instant};

const MIN_SCALE: u16 = 250;
const MAX_SCALE: u16 = 1000;
const DOWN_COOLDOWN: Duration = Duration::from_millis(200);
const UP_COOLDOWN: Duration = Duration::from_millis(250);

const QUEUE_STEP_DOWN_MS: u64 = 100;
const RTT_STEP_DOWN_MS: u64 = 250;
const QUEUE_STEP_UP_MS: u64 = 40;
const RTT_STEP_UP_MS: u64 = 150;
const BAD_STREAK_STEP_DOWN: u8 = 2;

const MIN_THROUGHPUT_SAMPLE_BYTES: usize = 32_768;
const DEFAULT_THROUGHPUT_BPMS: f64 = 10_000.0;
const MAX_UNACKED_TRACKED: usize = 64;

#[derive(Debug, Clone, Copy)]
struct SentFrameEntry {
    seq: u32,
    sent_at: Instant,
    bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrDecision {
    pub target_fps: u32,
    pub max_jpeg_quality: Option<u8>,
    pub allow_lossless_settle: bool,
    pub scale_permille: u16,
}

#[derive(Debug, Clone)]
pub struct AbrController {
    unacked_motion: VecDeque<SentFrameEntry>,
    bucket_start: Option<Instant>,
    curr_min_rtt_ms: Option<u64>,
    prev_min_rtt_ms: Option<u64>,
    srtt_ms: Option<f64>,
    throughput_bpms: Option<f64>,
    scale_permille: u16,
    healthy_streak: u8,
    bad_streak: u8,
    last_step_down: Option<Instant>,
    last_step_up: Option<Instant>,
}

impl Default for AbrController {
    fn default() -> Self {
        Self::new()
    }
}

impl AbrController {
    pub fn new() -> Self {
        Self {
            unacked_motion: VecDeque::with_capacity(16),
            bucket_start: None,
            curr_min_rtt_ms: None,
            prev_min_rtt_ms: None,
            srtt_ms: None,
            throughput_bpms: None,
            scale_permille: MAX_SCALE,
            healthy_streak: 0,
            bad_streak: 0,
            last_step_down: None,
            last_step_up: None,
        }
    }

    pub fn reset(&mut self) {
        self.scale_permille = MAX_SCALE;
        self.healthy_streak = 0;
        self.bad_streak = 0;
        self.last_step_down = None;
        self.last_step_up = None;
    }

    pub fn scale_permille(&self) -> u16 {
        self.scale_permille
    }

    pub fn srtt_ms(&self) -> Option<f64> {
        self.srtt_ms
    }

    pub fn inflight_count(&self) -> u32 {
        u32::try_from(self.unacked_motion.len()).unwrap_or(u32::MAX)
    }

    pub fn min_rtt_ms(&self) -> Option<u64> {
        match (self.curr_min_rtt_ms, self.prev_min_rtt_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    fn expected_transmit_ms(&self, bytes: usize) -> u64 {
        let bpms = self
            .throughput_bpms
            .unwrap_or(DEFAULT_THROUGHPUT_BPMS)
            .max(1.0);
        let ms = (bytes as f64) / bpms;
        if ms.is_finite() && ms > 0.0 {
            ms.round() as u64
        } else {
            0
        }
    }

    pub fn on_frame_sent(&mut self, seq: u32, bytes: usize, now: Instant) {
        if self.unacked_motion.len() >= MAX_UNACKED_TRACKED {
            self.unacked_motion.pop_front();
        }
        self.unacked_motion.push_back(SentFrameEntry {
            seq,
            sent_at: now,
            bytes,
        });
    }

    fn record_rtt(&mut self, rtt_ms: u64, now: Instant) {
        let elapsed = self.bucket_start.map(|s| now.saturating_duration_since(s));
        if elapsed.is_none_or(|e| e >= Duration::from_secs(30)) {
            self.bucket_start = Some(now);
            self.prev_min_rtt_ms = None;
            self.curr_min_rtt_ms = Some(rtt_ms);
        } else if elapsed.is_some_and(|e| e >= Duration::from_secs(15)) {
            self.prev_min_rtt_ms = self.curr_min_rtt_ms;
            self.curr_min_rtt_ms = Some(rtt_ms);
            self.bucket_start = Some(now);
        } else {
            self.curr_min_rtt_ms = Some(self.curr_min_rtt_ms.map_or(rtt_ms, |m| m.min(rtt_ms)));
        }
        let rtt_f = f64::from(u32::try_from(rtt_ms).unwrap_or(u32::MAX));
        self.srtt_ms = Some(self.srtt_ms.map_or(rtt_f, |p| p * 0.875 + rtt_f * 0.125));
    }

    fn update_throughput(&mut self, bytes: usize, rtt_ms: u64) {
        if bytes < MIN_THROUGHPUT_SAMPLE_BYTES {
            return;
        }
        let sample_bpms = (bytes as f64) / (rtt_ms.max(1) as f64);
        if !sample_bpms.is_finite() || sample_bpms <= 0.0 {
            return;
        }
        self.throughput_bpms = Some(
            self.throughput_bpms
                .map_or(sample_bpms, |prev| prev * 0.75 + sample_bpms * 0.25),
        );
    }

    fn step_down(&mut self, now: Instant) {
        if self
            .last_step_down
            .is_some_and(|t| now.saturating_duration_since(t) < DOWN_COOLDOWN)
        {
            return;
        }
        let next = ((u32::from(self.scale_permille) * 75) / 100).max(u32::from(MIN_SCALE));
        self.scale_permille = u16::try_from(next).unwrap_or(MIN_SCALE);
        self.healthy_streak = 0;
        self.bad_streak = 0;
        self.last_step_down = Some(now);
    }

    pub fn on_video_ack(&mut self, ack_seq: u32, _sent_seq: u32, max_inflight: u32, now: Instant) {
        let mut matched_entry: Option<SentFrameEntry> = None;
        while let Some(front) = self.unacked_motion.front().copied() {
            if front.seq > ack_seq {
                break;
            }
            self.unacked_motion.pop_front();
            if front.seq == ack_seq {
                matched_entry = Some(front);
            }
        }
        let Some(entry) = matched_entry else {
            return;
        };

        let rtt_ms = u64::try_from(now.saturating_duration_since(entry.sent_at).as_millis())
            .unwrap_or(u64::MAX);
        self.record_rtt(rtt_ms, now);
        let min_rtt = self.min_rtt_ms().unwrap_or(rtt_ms);
        let expected_tx_ms = self.expected_transmit_ms(entry.bytes);
        let queue_delay_ms = rtt_ms
            .saturating_sub(min_rtt)
            .saturating_sub(expected_tx_ms);

        if queue_delay_ms > QUEUE_STEP_DOWN_MS || rtt_ms > RTT_STEP_DOWN_MS {
            self.bad_streak = self.bad_streak.saturating_add(1);
            self.healthy_streak = 0;
            if self.bad_streak >= BAD_STREAK_STEP_DOWN {
                self.step_down(now);
            }
        } else {
            self.bad_streak = 0;
            self.update_throughput(entry.bytes, rtt_ms);
            if self.inflight_count() <= (max_inflight / 2).max(1)
                && queue_delay_ms <= QUEUE_STEP_UP_MS
                && rtt_ms <= RTT_STEP_UP_MS
                && self
                    .last_step_up
                    .is_none_or(|t| now.saturating_duration_since(t) >= UP_COOLDOWN)
                && self
                    .last_step_down
                    .is_none_or(|t| now.saturating_duration_since(t) >= UP_COOLDOWN)
            {
                let step = if self.healthy_streak >= 2 { 100 } else { 65 };
                self.scale_permille = self.scale_permille.saturating_add(step).min(MAX_SCALE);
                self.healthy_streak = self.healthy_streak.saturating_add(1);
                self.last_step_up = Some(now);
            }
        }
    }

    pub fn on_window_stall(&mut self, _sent_seq: u32, _acked_seq: u32, now: Instant) {
        let Some(oldest) = self.unacked_motion.front().copied() else {
            return;
        };
        let base_ms = self
            .min_rtt_ms()
            .unwrap_or(25)
            .saturating_mul(3)
            .clamp(150, 500);
        let stall_ms = base_ms.saturating_add(self.expected_transmit_ms(oldest.bytes));
        if now.saturating_duration_since(oldest.sent_at) >= Duration::from_millis(stall_ms) {
            self.step_down(now);
        }
    }

    pub fn decide(
        &self,
        ceiling_fps: u32,
        ceiling_jpeg_q: u8,
        user_allow_settle: bool,
    ) -> AbrDecision {
        if self.scale_permille >= 980 {
            return AbrDecision {
                target_fps: ceiling_fps,
                max_jpeg_quality: None,
                allow_lossless_settle: user_allow_settle,
                scale_permille: self.scale_permille,
            };
        }
        let target_fps = ((ceiling_fps.saturating_mul(u32::from(self.scale_permille)) + 500)
            / 1000)
            .clamp(15.min(ceiling_fps), ceiling_fps);
        let floor_q = 40u8.min(ceiling_jpeg_q);
        let q_span = u32::from(ceiling_jpeg_q.saturating_sub(floor_q));
        let s_span = u32::from(self.scale_permille.saturating_sub(MIN_SCALE));
        let scaled_q = floor_q.saturating_add(u8::try_from((q_span * s_span) / 750).unwrap_or(0));
        AbrDecision {
            target_fps,
            max_jpeg_quality: Some(scaled_q),
            allow_lossless_settle: user_allow_settle && self.scale_permille >= 750,
            scale_permille: self.scale_permille,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ack_sized(
        abr: &mut AbrController,
        seq: u32,
        bytes: usize,
        sent: Instant,
        acked_in_ms: u64,
    ) {
        abr.on_frame_sent(seq, bytes, sent);
        abr.on_video_ack(seq, seq, 6, sent + Duration::from_millis(acked_in_ms));
    }

    fn ack(abr: &mut AbrController, seq: u32, sent: Instant, acked_in_ms: u64) {
        ack_sized(abr, seq, 8_000, sent, acked_in_ms);
    }

    #[test]
    fn backs_off_on_two_bad_samples_and_size_aware_window_stall() {
        let ms = Duration::from_millis;
        let (mut abr, t0) = (AbrController::new(), Instant::now());
        ack(&mut abr, 1, t0, 10);
        assert_eq!(abr.scale_permille(), 1000);

        // Single slow outlier must NOT halve/step down immediately.
        ack(&mut abr, 2, t0 + ms(20), 150);
        assert_eq!(abr.scale_permille(), 1000);
        // Recovery sample clears bad streak.
        ack(&mut abr, 3, t0 + ms(200), 15);
        assert_eq!(abr.scale_permille(), 1000);

        // Two consecutive bad samples step down.
        ack(&mut abr, 4, t0 + ms(250), 130);
        assert_eq!(abr.scale_permille(), 1000);
        ack(&mut abr, 5, t0 + ms(400), 130);
        assert_eq!(abr.scale_permille(), 750);

        // Sustained high RTT steps all the way down to 250 respecting DOWN_COOLDOWN.
        let mut now = t0 + ms(650);
        let mut seq = 6u32;
        while abr.scale_permille() > 250 {
            ack(&mut abr, seq, now, 280);
            seq += 1;
            ack(&mut abr, seq, now + ms(300), 280);
            seq += 1;
            now += ms(650);
        }
        assert_eq!(abr.scale_permille(), 250);
        let d = abr.decide(60, 88, true);
        assert_eq!(
            (d.target_fps, d.max_jpeg_quality, d.allow_lossless_settle),
            (15, Some(40), false)
        );

        // Size-aware window stall: min_rtt=60 -> base = 180ms; 500KB frame adds ~50ms -> 230ms.
        let mut abr2 = AbrController::new();
        ack(&mut abr2, 11, now, 60);
        abr2.on_frame_sent(12, 500_000, now + ms(70));
        abr2.on_window_stall(12, 11, now + ms(290)); // 220ms < 230ms
        assert_eq!(abr2.scale_permille(), 1000);
        abr2.on_window_stall(12, 11, now + ms(310)); // 240ms >= 230ms
        assert_eq!(abr2.scale_permille(), 750);
    }

    #[test]
    fn large_frame_high_rtt_does_not_step_down_when_throughput_explains_it() {
        let ms = Duration::from_millis;
        let (mut abr, mut t) = (AbrController::new(), Instant::now());
        // Establish min_rtt = 10ms with small frames.
        ack_sized(&mut abr, 1, 4_000, t, 10);
        t += ms(20);
        // Calibrate delivered throughput around 10 MB/s (10_000 B/ms) with 500KB frames at 50ms RTT.
        for seq in 2..=6 {
            ack_sized(&mut abr, seq, 500_000, t, 50);
            t += ms(70);
        }
        assert_eq!(abr.scale_permille(), 1000);

        // Now send huge 1.5 MB keyframes with RTT = 175 ms (raw excess 165ms > 100ms,
        // but expected transmit is ~150ms so queue_delay <= 15ms <= 100ms).
        for seq in 7..=10 {
            ack_sized(&mut abr, seq, 1_500_000, t, 175);
            t += ms(200);
        }
        assert_eq!(
            abr.scale_permille(),
            1000,
            "large frames explained by throughput must not trigger ABR backoff"
        );
    }

    #[test]
    fn genuine_queueing_steps_down() {
        let ms = Duration::from_millis;
        let (mut abr, mut t) = (AbrController::new(), Instant::now());
        ack_sized(&mut abr, 1, 4_000, t, 10);
        t += ms(20);
        for seq in 2..=5 {
            ack_sized(&mut abr, seq, 400_000, t, 40);
            t += ms(60);
        }
        assert_eq!(abr.scale_permille(), 1000);

        // Genuine queueing on 400KB frames: expected ~40ms, min_rtt=10ms, actual rtt=210ms -> queue_delay ~160ms > 100ms.
        ack_sized(&mut abr, 6, 400_000, t, 210);
        t += ms(230);
        ack_sized(&mut abr, 7, 400_000, t, 210);
        assert_eq!(abr.scale_permille(), 750);
    }

    #[test]
    fn recovers_from_250_to_1000_faster_than_before_and_reset_restores() {
        let ms = Duration::from_millis;
        let (mut abr, mut t) = (AbrController::new(), Instant::now());
        ack(&mut abr, 1, t, 10);
        t += ms(20);
        // Step down repeatedly to 250.
        let mut seq = 2u32;
        while abr.scale_permille() > 250 {
            ack(&mut abr, seq, t, 280);
            seq += 1;
            ack(&mut abr, seq, t + ms(290), 280);
            seq += 1;
            t += ms(600);
        }
        assert_eq!(abr.scale_permille(), 250);

        // Recover with 260ms spacing (< old 450ms UP_COOLDOWN); must hit 1000 within 2.6s.
        let recovery_start = t;
        for _ in 0..10 {
            t += ms(260);
            ack(&mut abr, seq, t, 20);
            seq += 1;
        }
        assert_eq!(abr.scale_permille(), 1000);
        assert!(t.saturating_duration_since(recovery_start) <= ms(2600));
        assert_eq!(abr.decide(60, 88, true).max_jpeg_quality, None);

        abr.step_down(t + ms(500));
        assert_eq!(abr.scale_permille(), 750);
        abr.reset();
        assert_eq!(abr.scale_permille(), 1000);
    }

    #[test]
    fn unrecorded_settle_frames_do_not_trigger_backoff_or_stall() {
        let ms = Duration::from_millis;
        let (mut abr, t0) = (AbrController::new(), Instant::now());
        ack(&mut abr, 1, t0, 10);
        assert_eq!(abr.inflight_count(), 0);
        // Seq 2 is a lossless-settle frame: not passed to on_frame_sent(2, ...).
        // Even with a 250ms client PNG decode delay or stall check, ABR stays at 1000.
        abr.on_window_stall(2, 1, t0 + ms(250));
        abr.on_video_ack(2, 2, 6, t0 + ms(260));
        assert_eq!(abr.scale_permille(), 1000);

        // A motion frame (seq 3) followed by settle (seq 4) and motion (seq 5):
        // ACKing settle seq 4 clears seq 3 from inflight, while seq 5 remains inflight
        // and still triggers stall when stalled.
        abr.on_frame_sent(3, 10_000, t0 + ms(300));
        abr.on_frame_sent(5, 10_000, t0 + ms(320));
        assert_eq!(abr.inflight_count(), 2);
        abr.on_video_ack(4, 5, 6, t0 + ms(330));
        assert_eq!(abr.inflight_count(), 1);
        abr.on_window_stall(5, 4, t0 + ms(520));
        assert_eq!(abr.scale_permille(), 750);
    }
}
