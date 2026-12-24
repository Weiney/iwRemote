//! Privacy-safe, size-bounded rolling diagnostic log for host session lifecycle events.
//!
//! Only writes non-identifying session telemetry (anonymous session ID, platform enum,
//! session mode, codec transitions, ABR tier changes, backpressure stalls, and audio state).
//! Never records passwords, tokens, IP addresses, clipboard contents, or personal identifiers.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_DIAG_LOG_MAX_BYTES: u64 = 512 * 1024;
pub const DEFAULT_DIAG_LOG_MAX_BACKUPS: usize = 2;
const MIN_DIAG_LOG_MAX_BYTES: u64 = 1024;
const MAX_RATE_LIMIT_KEYS: usize = 128;

struct ActiveDiagFile {
    path: PathBuf,
    max_file_bytes: u64,
    max_backups: usize,
    file: Option<File>,
    current_bytes: u64,
}

impl ActiveDiagFile {
    fn new(path: PathBuf, max_file_bytes: u64, max_backups: usize) -> Self {
        Self {
            path,
            max_file_bytes: max_file_bytes.max(MIN_DIAG_LOG_MAX_BYTES),
            max_backups,
            file: None,
            current_bytes: 0,
        }
    }

    fn backup_path(base: &Path, idx: usize) -> PathBuf {
        let mut os = base.as_os_str().to_os_string();
        os.push(format!(".{idx}"));
        PathBuf::from(os)
    }

    fn ensure_open(&mut self) -> Option<&mut File> {
        if self.file.is_none() {
            if let Some(parent) = self.path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .ok()?;
            self.current_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
            self.file = Some(file);
        }
        self.file.as_mut()
    }

    fn rotate(&mut self) {
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
        }
        self.current_bytes = 0;

        if self.max_backups == 0 {
            let _ = fs::remove_file(&self.path);
            return;
        }

        let oldest = Self::backup_path(&self.path, self.max_backups);
        let _ = fs::remove_file(&oldest);

        for idx in (1..self.max_backups).rev() {
            let from = Self::backup_path(&self.path, idx);
            let to = Self::backup_path(&self.path, idx + 1);
            if from.exists() {
                let _ = fs::rename(&from, &to);
            }
        }

        if self.path.exists() {
            let first_backup = Self::backup_path(&self.path, 1);
            let _ = fs::rename(&self.path, &first_backup);
        }
    }

    fn append_line(&mut self, line: &str) {
        let needed = u64::try_from(line.len()).unwrap_or(u64::MAX);
        if self.ensure_open().is_none() {
            return;
        }
        if self.current_bytes > 0 && self.current_bytes.saturating_add(needed) > self.max_file_bytes
        {
            self.rotate();
            if self.ensure_open().is_none() {
                return;
            }
        }
        if let Some(file) = self.file.as_mut() {
            if file.write_all(line.as_bytes()).is_ok() {
                let _ = file.flush();
                self.current_bytes = self.current_bytes.saturating_add(needed);
            }
        }
    }
}

pub struct DiagnosticLogger {
    inner: Option<Mutex<ActiveDiagFile>>,
    rate_limits: Mutex<HashMap<String, Instant>>,
}

impl DiagnosticLogger {
    pub fn disabled() -> Self {
        Self {
            inner: None,
            rate_limits: Mutex::new(HashMap::new()),
        }
    }

    pub fn new(path: Option<PathBuf>) -> Self {
        Self::with_limits(
            path,
            DEFAULT_DIAG_LOG_MAX_BYTES,
            DEFAULT_DIAG_LOG_MAX_BACKUPS,
        )
    }

    pub fn with_limits(path: Option<PathBuf>, max_file_bytes: u64, max_backups: usize) -> Self {
        match path {
            Some(p) => Self {
                inner: Some(Mutex::new(ActiveDiagFile::new(
                    p,
                    max_file_bytes,
                    max_backups,
                ))),
                rate_limits: Mutex::new(HashMap::new()),
            },
            None => Self::disabled(),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    pub fn log_event(&self, event: &str, details: &str) {
        let Some(ref lock) = self.inner else {
            return;
        };
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        // Strip control characters/newlines to guarantee one structured record per line.
        let clean_details: String = details
            .chars()
            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
            .collect();
        let line = format!("{ts_ms} {event} {clean_details}\n");
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.append_line(&line);
    }

    /// Logs an event at most once per `min_interval` for the given `key`.
    /// Returns `true` if the event was emitted, `false` if suppressed or disabled.
    pub fn log_event_rate_limited(
        &self,
        key: &str,
        min_interval: Duration,
        event: &str,
        details: &str,
    ) -> bool {
        if self.inner.is_none() {
            return false;
        }
        let now = Instant::now();
        {
            let mut limits = self.rate_limits.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&last) = limits.get(key) {
                if now.saturating_duration_since(last) < min_interval {
                    return false;
                }
            }
            if limits.len() >= MAX_RATE_LIMIT_KEYS && !limits.contains_key(key) {
                limits.retain(|_, ts| now.saturating_duration_since(*ts) < Duration::from_secs(300));
                if limits.len() >= MAX_RATE_LIMIT_KEYS {
                    limits.clear();
                }
            }
            limits.insert(key.to_string(), now);
        }
        self.log_event(event, details);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_log_dir(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "iwr-diag-log-test-{}-{}-{}",
            std::process::id(),
            label,
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn disabled_logger_is_noop() {
        let log = DiagnosticLogger::disabled();
        assert!(!log.is_enabled());
        log.log_event("session_connect", "sid=test platform=ios");
    }

    #[test]
    fn rolling_log_rotates_and_enforces_size_and_backup_bounds() {
        let dir = temp_log_dir("rotate");
        let log_path = dir.join("logs").join("host-diagnostics.log");
        let max_bytes = 1024;
        let max_backups = 2;
        let logger = DiagnosticLogger::with_limits(Some(log_path.clone()), max_bytes, max_backups);

        // Write enough entries (~120 bytes each) to force multiple rotations.
        for i in 0..45 {
            logger.log_event(
                "abr_transition",
                &format!(
                    "sid=s{i:04} from_scale=1000 to_scale=750 target_fps=60 inflight=8 detail=padding_{i:020}"
                ),
            );
        }

        let b1 = ActiveDiagFile::backup_path(&log_path, 1);
        let b2 = ActiveDiagFile::backup_path(&log_path, 2);
        let b3 = ActiveDiagFile::backup_path(&log_path, 3);

        assert!(log_path.exists(), "active diagnostic log should exist");
        assert!(b1.exists(), "first rotated backup should exist");
        assert!(b2.exists(), "second rotated backup should exist");
        assert!(!b3.exists(), "backups beyond max_backups must be pruned");

        for p in [&log_path, &b1, &b2] {
            let size = fs::metadata(p).unwrap().len();
            assert!(
                size <= max_bytes,
                "log file {} exceeded max_bytes ({} > {})",
                p.display(),
                size,
                max_bytes
            );
        }

        let active_text = fs::read_to_string(&log_path).unwrap();
        assert!(active_text.contains("abr_transition"));
        assert!(active_text.contains("sid=s0044"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_embedded_newlines_to_preserve_single_line_records() {
        let dir = temp_log_dir("newlines");
        let log_path = dir.join("diag.log");
        let logger = DiagnosticLogger::with_limits(Some(log_path.clone()), 4096, 1);
        logger.log_event("codec_switch", "sid=abc\nfrom=h264\rto=tiled");

        let text = fs::read_to_string(&log_path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("codec_switch sid=abc from=h264 to=tiled"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_limited_events_suppress_bursts_per_key() {
        let dir = temp_log_dir("rate-limit");
        let log_path = dir.join("diag.log");
        let logger = DiagnosticLogger::with_limits(Some(log_path.clone()), 4096, 1);

        assert!(logger.log_event_rate_limited(
            "uipi:5",
            Duration::from_secs(10),
            "win32_input_uipi_denied",
            "win32_error=5"
        ));
        assert!(!logger.log_event_rate_limited(
            "uipi:5",
            Duration::from_secs(10),
            "win32_input_uipi_denied",
            "win32_error=5"
        ));
        assert!(logger.log_event_rate_limited(
            "uipi:other",
            Duration::from_secs(10),
            "win32_input_uipi_denied",
            "win32_error=1400"
        ));

        let text = fs::read_to_string(&log_path).unwrap();
        assert_eq!(text.lines().count(), 2);

        let _ = fs::remove_dir_all(&dir);
    }
}
