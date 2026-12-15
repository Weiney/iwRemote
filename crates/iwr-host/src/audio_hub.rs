use std::collections::HashSet;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use iwr_capture::{
    audio::AudioChunkCallback, start_system_audio_capture, AudioCaptureHandle, AUDIO_SAMPLE_RATE,
};
use iwr_protocol::encode_audio_packet;
use tokio::sync::broadcast;

const AUDIO_BROADCAST_CAPACITY: usize = 16;
const SILENCE_PEAK_THRESHOLD: i16 = 4;
const TRAILING_SILENT_PACKETS: u8 = 3;
const AUDIO_RETRY_INTERVAL: Duration = Duration::from_millis(1500);

type CaptureFactory =
    Arc<dyn Fn(AudioChunkCallback) -> Result<HubCapture, String> + Send + Sync>;

enum HubCapture {
    Real(AudioCaptureHandle),
    #[cfg(test)]
    Test(Option<Box<dyn FnOnce() + Send>>),
}

impl Drop for HubCapture {
    fn drop(&mut self) {
        match self {
            Self::Real(handle) => handle.stop(),
            #[cfg(test)]
            Self::Test(cb) => {
                if let Some(f) = cb.take() {
                    f();
                }
            }
        }
    }
}

fn drop_capture_async(old_capture: Option<HubCapture>) {
    if let Some(cap) = old_capture {
        std::thread::spawn(move || drop(cap));
    }
}

fn build_chunk_callback(
    tx: broadcast::Sender<Arc<Vec<u8>>>,
    seq_counter: Arc<AtomicU16>,
) -> AudioChunkCallback {
    let encoder_state = Mutex::new(((0u8, 0u8), 0u8));
    Box::new(move |samples: &[i16]| {
        if samples.len() < 2 {
            return;
        }
        let peak = samples
            .iter()
            .map(|&s| s.saturating_abs())
            .max()
            .unwrap_or(0);
        let mut st = encoder_state.lock().unwrap_or_else(|e| e.into_inner());
        if peak < SILENCE_PEAK_THRESHOLD {
            if st.1 >= TRAILING_SILENT_PACKETS {
                return;
            }
            st.1 += 1;
        } else {
            st.1 = 0;
        }
        let seq = seq_counter.fetch_add(1, Ordering::Relaxed);
        let pkt = encode_audio_packet(AUDIO_SAMPLE_RATE, seq, samples, &mut st.0);
        let _ = tx.send(Arc::new(pkt));
    })
}

struct AudioHubInner {
    listeners: HashSet<String>,
    capture: Option<HubCapture>,
    share_enabled: bool,
    seq: Arc<AtomicU16>,
    retry_thread_active: bool,
    shut_down: bool,
}

struct AudioHubCore {
    tx: broadcast::Sender<Arc<Vec<u8>>>,
    inner: Mutex<AudioHubInner>,
    start_gate: Mutex<()>,
    retry_cv: Condvar,
    retry_interval: Duration,
    factory: CaptureFactory,
}

/// Demand-driven system audio hub: captures and encodes stereo IMA ADPCM only
/// while at least one authenticated session is actively listening and
/// `share_audio` is enabled.
pub struct AudioHub {
    core: Arc<AudioHubCore>,
}

impl AudioHub {
    pub fn new(fake_capture: bool, share_enabled: bool) -> Self {
        Self::new_with_factory(
            share_enabled,
            AUDIO_RETRY_INTERVAL,
            Arc::new(move |cb| start_system_audio_capture(fake_capture, cb).map(HubCapture::Real)),
        )
    }

    fn new_with_factory(
        share_enabled: bool,
        retry_interval: Duration,
        factory: CaptureFactory,
    ) -> Self {
        let (tx, _) = broadcast::channel(AUDIO_BROADCAST_CAPACITY);
        Self {
            core: Arc::new(AudioHubCore {
                tx,
                inner: Mutex::new(AudioHubInner {
                    listeners: HashSet::new(),
                    capture: None,
                    share_enabled,
                    seq: Arc::new(AtomicU16::new(1)),
                    retry_thread_active: false,
                    shut_down: false,
                }),
                start_gate: Mutex::new(()),
                retry_cv: Condvar::new(),
                retry_interval,
                factory,
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Vec<u8>>> {
        self.core.tx.subscribe()
    }

    pub fn listener_count(&self) -> usize {
        self.core
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listeners
            .len()
    }

    pub fn is_capturing(&self) -> bool {
        self.core
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .capture
            .is_some()
    }

    fn try_start_capture_or_schedule_retry(core: &Arc<AudioHubCore>) {
        let _start_guard = core.start_gate.lock().unwrap_or_else(|e| e.into_inner());
        let seq_counter = {
            let guard = core.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shut_down
                || guard.capture.is_some()
                || !guard.share_enabled
                || guard.listeners.is_empty()
            {
                return;
            }
            Arc::clone(&guard.seq)
        };

        let cb = build_chunk_callback(core.tx.clone(), seq_counter);
        match (core.factory)(cb) {
            Ok(handle) => {
                let stale = {
                    let mut guard = core.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if !guard.shut_down
                        && guard.share_enabled
                        && !guard.listeners.is_empty()
                        && guard.capture.is_none()
                    {
                        guard.capture = Some(handle);
                        core.retry_cv.notify_all();
                        None
                    } else {
                        Some(handle)
                    }
                };
                drop_capture_async(stale);
            }
            Err(err) => {
                eprintln!("[iwr-host] system audio capture start failed: {err}");
                let mut guard = core.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !guard.shut_down
                    && guard.share_enabled
                    && !guard.listeners.is_empty()
                    && guard.capture.is_none()
                    && !guard.retry_thread_active
                {
                    guard.retry_thread_active = true;
                    let retry_core = Arc::clone(core);
                    if std::thread::Builder::new()
                        .name("iwr-audio-hub-retry".to_string())
                        .spawn(move || Self::run_retry_loop(retry_core))
                        .is_err()
                    {
                        guard.retry_thread_active = false;
                    }
                }
            }
        }
    }

    fn run_retry_loop(core: Arc<AudioHubCore>) {
        loop {
            let seq_counter = {
                let guard = core.inner.lock().unwrap_or_else(|e| e.into_inner());
                let (mut guard, _) = core
                    .retry_cv
                    .wait_timeout_while(guard, core.retry_interval, |g| {
                        !g.shut_down
                            && g.share_enabled
                            && !g.listeners.is_empty()
                            && g.capture.is_none()
                    })
                    .unwrap_or_else(|e| e.into_inner());
                if guard.shut_down
                    || !guard.share_enabled
                    || guard.listeners.is_empty()
                    || guard.capture.is_some()
                {
                    guard.retry_thread_active = false;
                    return;
                }
                Arc::clone(&guard.seq)
            };

            let _start_guard = core.start_gate.lock().unwrap_or_else(|e| e.into_inner());
            {
                let mut guard = core.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.shut_down
                    || !guard.share_enabled
                    || guard.listeners.is_empty()
                    || guard.capture.is_some()
                {
                    guard.retry_thread_active = false;
                    return;
                }
            }

            let cb = build_chunk_callback(core.tx.clone(), seq_counter);
            match (core.factory)(cb) {
                Ok(handle) => {
                    let stale = {
                        let mut guard = core.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.retry_thread_active = false;
                        if !guard.shut_down
                            && guard.share_enabled
                            && !guard.listeners.is_empty()
                            && guard.capture.is_none()
                        {
                            guard.capture = Some(handle);
                            None
                        } else {
                            Some(handle)
                        }
                    };
                    drop_capture_async(stale);
                    return;
                }
                Err(err) => {
                    eprintln!("[iwr-host] system audio capture retry failed: {err}");
                }
            }
        }
    }

    pub fn set_session_listening(&self, session_id: &str, listening: bool) {
        let (should_start, old_capture) = {
            let mut guard = self.core.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shut_down {
                (false, guard.capture.take())
            } else if listening {
                guard.listeners.insert(session_id.to_string());
                let need_start = guard.share_enabled && guard.capture.is_none();
                (need_start, None)
            } else {
                guard.listeners.remove(session_id);
                let old = if guard.listeners.is_empty() {
                    self.core.retry_cv.notify_all();
                    guard.capture.take()
                } else {
                    None
                };
                (false, old)
            }
        };
        drop_capture_async(old_capture);
        if should_start {
            Self::try_start_capture_or_schedule_retry(&self.core);
        }
    }

    pub fn set_share_enabled(&self, enabled: bool) {
        let (should_start, old_capture) = {
            let mut guard = self.core.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.share_enabled = enabled;
            if !enabled {
                self.core.retry_cv.notify_all();
                (false, guard.capture.take())
            } else {
                let need_start =
                    !guard.shut_down && !guard.listeners.is_empty() && guard.capture.is_none();
                (need_start, None)
            }
        };
        drop_capture_async(old_capture);
        if should_start {
            Self::try_start_capture_or_schedule_retry(&self.core);
        }
    }

    pub fn shutdown(&self) {
        let old_capture = {
            let mut guard = self.core.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.shut_down = true;
            guard.share_enabled = false;
            guard.listeners.clear();
            self.core.retry_cv.notify_all();
            guard.capture.take()
        };
        drop_capture_async(old_capture);
    }
}

impl Drop for AudioHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn audio_hub_preserves_listeners_across_share_toggle_and_restarts_capture() {
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let starts_cb = Arc::clone(&starts);
        let stops_cb = Arc::clone(&stops);

        let hub = AudioHub::new_with_factory(
            true,
            Duration::from_millis(20),
            Arc::new(move |_cb| {
                starts_cb.fetch_add(1, Ordering::SeqCst);
                let s = Arc::clone(&stops_cb);
                Ok(HubCapture::Test(Some(Box::new(move || {
                    s.fetch_add(1, Ordering::SeqCst);
                }))))
            }),
        );

        hub.set_session_listening("sess-1", true);
        assert_eq!(hub.listener_count(), 1);
        assert!(hub.is_capturing());
        assert_eq!(starts.load(Ordering::SeqCst), 1);

        // Disabling host share stops capture but preserves active listener set.
        hub.set_share_enabled(false);
        assert_eq!(hub.listener_count(), 1);
        assert!(!hub.is_capturing());

        // Re-enabling host share immediately restarts capture for existing listeners.
        hub.set_share_enabled(true);
        assert_eq!(hub.listener_count(), 1);
        assert!(hub.is_capturing());
        assert_eq!(starts.load(Ordering::SeqCst), 2);

        hub.shutdown();
        assert_eq!(hub.listener_count(), 0);
        assert!(!hub.is_capturing());
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(stops.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn audio_hub_retries_failed_capture_startup_until_factory_succeeds() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_cb = Arc::clone(&attempts);

        let hub = AudioHub::new_with_factory(
            true,
            Duration::from_millis(25),
            Arc::new(move |cb| {
                let n = attempts_cb.fetch_add(1, Ordering::SeqCst) + 1;
                if n < 3 {
                    Err(format!("transient_failure_{n}"))
                } else {
                    cb(&[1200i16; 1920]);
                    Ok(HubCapture::Test(None))
                }
            }),
        );

        let mut rx = hub.subscribe();
        hub.set_session_listening("sess-retry", true);
        assert_eq!(hub.listener_count(), 1);
        assert!(!hub.is_capturing(), "initial failure should leave capture None");
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !hub.is_capturing() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(15));
        }

        assert!(hub.is_capturing(), "retry loop must recover capture once factory succeeds");
        assert!(attempts.load(Ordering::SeqCst) >= 3);
        assert!(rx.try_recv().is_ok(), "recovered capture should emit encoded audio packet");

        hub.shutdown();
    }
}
