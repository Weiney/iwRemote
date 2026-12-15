pub mod dib_codec;
pub mod image_codec;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod win32;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex};

use iwr_protocol::{ClipboardImageMime, CLIPBOARD_IMAGE_MAX_BYTES};

pub use image_codec::{
    decode_and_prepare_clipboard_image, decode_win32_cf_dib_to_png, encode_win32_cf_dib_bgra32,
    validate_png_bytes, DecodedClipboardImage, MAX_CLIPBOARD_IMAGE_PIXELS,
};

pub(crate) const MAX_CLIPBOARD_TEXT_BYTES: usize = 1024 * 1024; // 1 MiB

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDigest {
    len: usize,
    fnv64: u64,
    mix64: u64,
}

pub fn compute_image_digest(bytes: &[u8]) -> ImageDigest {
    let mut fnv: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix: u64 = 0x9e37_79b9_7f4a_7c15 ^ (bytes.len() as u64);
    for &b in bytes {
        fnv ^= u64::from(b);
        fnv = fnv.wrapping_mul(0x0000_0100_0000_01b3);
        mix = mix.rotate_left(7) ^ u64::from(b).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    }
    ImageDigest {
        len: bytes.len(),
        fnv64: fnv,
        mix64: mix,
    }
}

pub trait ClipboardBackend: Send + Sync {
    /// Returns `Some(text)` on success (`Some("")` when clipboard is empty or non-text),
    /// or `None` on transient OS lock contention (e.g. `OpenClipboard` failure).
    fn try_read_text(&self) -> Option<String>;
    fn write_text(&self, text: &str) -> bool;
    fn write_image(&self, _img: &DecodedClipboardImage) -> bool {
        false
    }
    fn try_read_image_png(&self) -> Option<Vec<u8>> {
        None
    }
}

#[derive(Default)]
struct MemoryClipboardBackend {
    buf: Mutex<String>,
    image_meta: Mutex<Option<(u32, u32, Vec<u8>)>>,
}

impl ClipboardBackend for MemoryClipboardBackend {
    fn try_read_text(&self) -> Option<String> {
        Some(self.buf.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn write_text(&self, text: &str) -> bool {
        let mut guard = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let mut img_guard = self.image_meta.lock().unwrap_or_else(|e| e.into_inner());
        *img_guard = None;
        *guard = text.to_string();
        true
    }

    fn write_image(&self, img: &DecodedClipboardImage) -> bool {
        let mut guard = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let mut img_guard = self.image_meta.lock().unwrap_or_else(|e| e.into_inner());
        *guard = String::new();
        *img_guard = Some((img.width, img.height, img.png_bytes.clone()));
        true
    }

    fn try_read_image_png(&self) -> Option<Vec<u8>> {
        self.image_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, _, bytes)| bytes.clone())
    }
}

pub struct ClipboardManager {
    backend: Arc<dyn ClipboardBackend>,
    last_observed: Mutex<String>,
    last_observed_image_hash: Mutex<Option<ImageDigest>>,
    last_image_dims: Mutex<Option<(u32, u32, usize)>>,
    sync_lock: Mutex<()>,
}

impl ClipboardManager {
    pub fn new(fake: bool) -> Self {
        let env_fake = std::env::var("IWR_FAKE_CLIPBOARD")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
            .unwrap_or(false);
        let use_fake = fake
            || env_fake
            || !cfg!(any(
                target_os = "windows",
                target_os = "macos",
                target_os = "linux"
            ));
        let backend: Arc<dyn ClipboardBackend> = if use_fake {
            Arc::new(MemoryClipboardBackend::default())
        } else {
            #[cfg(target_os = "windows")]
            {
                Arc::new(win32::Win32ClipboardBackend::new())
            }
            #[cfg(target_os = "macos")]
            {
                Arc::new(macos::MacosClipboardBackend::new())
            }
            #[cfg(target_os = "linux")]
            {
                Arc::new(linux::LinuxClipboardBackend::new())
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
            {
                Arc::new(MemoryClipboardBackend::default())
            }
        };
        Self::with_backend(backend)
    }

    pub fn with_backend(backend: Arc<dyn ClipboardBackend>) -> Self {
        let initial = backend
            .try_read_text()
            .map(cap_clipboard_text)
            .unwrap_or_default();
        let initial_image_hash = backend
            .try_read_image_png()
            .filter(|bytes| !bytes.is_empty() && bytes.len() <= CLIPBOARD_IMAGE_MAX_BYTES)
            .as_deref()
            .map(compute_image_digest);
        Self {
            backend,
            last_observed: Mutex::new(initial),
            last_observed_image_hash: Mutex::new(initial_image_hash),
            last_image_dims: Mutex::new(None),
            sync_lock: Mutex::new(()),
        }
    }

    pub fn try_read_text(&self) -> Option<String> {
        self.backend.try_read_text().map(cap_clipboard_text)
    }

    pub fn read_text(&self) -> String {
        self.try_read_text().unwrap_or_default()
    }

    pub fn read_current(&self) -> Result<String, String> {
        self.try_read_text()
            .ok_or_else(|| "clipboard_unavailable".to_string())
    }

    pub fn write_text(&self, text: &str) -> bool {
        let capped = truncate_utf8(text, MAX_CLIPBOARD_TEXT_BYTES);
        let ok = self.backend.write_text(capped);
        if ok {
            *self
                .last_image_dims
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
        ok
    }

    /// Writes a PNG image directly to the underlying clipboard without updating
    /// `last_observed_image_hash`, simulating a local OS application copying an image.
    pub fn write_local_image(&self, png_bytes: &[u8]) -> bool {
        let Ok(decoded) = decode_and_prepare_clipboard_image(png_bytes, ClipboardImageMime::Png)
        else {
            return false;
        };
        self.backend.write_image(&decoded)
    }

    pub fn sync_baseline(&self) {
        let _sync = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(current) = self.try_read_text() {
            let mut obs = self.last_observed.lock().unwrap_or_else(|e| e.into_inner());
            *obs = current;
        }
        if let Some(png) = self.read_image_png() {
            *self
                .last_observed_image_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(compute_image_digest(&png));
        } else if self.backend.try_read_text().is_some() {
            *self
                .last_observed_image_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
    }

    pub fn write_from_controller(&self, text: &str) -> bool {
        let _sync = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        let capped = truncate_utf8(text, MAX_CLIPBOARD_TEXT_BYTES);
        let prev = {
            let mut obs = self.last_observed.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *obs, capped.to_string())
        };
        if self.write_text(capped) {
            *self
                .last_observed_image_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            true
        } else {
            let mut obs = self.last_observed.lock().unwrap_or_else(|e| e.into_inner());
            if *obs == capped {
                *obs = prev;
            }
            false
        }
    }

    /// Writes a PNG image with self-echo suppression (`last_observed_image_hash` updated).
    pub fn write_image(&self, png_bytes: &[u8]) -> bool {
        self.write_image_from_controller(png_bytes, ClipboardImageMime::Png)
            .is_ok()
    }

    pub fn write_image_from_controller(
        &self,
        raw_bytes: &[u8],
        mime: ClipboardImageMime,
    ) -> Result<(u32, u32), String> {
        let decoded = decode_and_prepare_clipboard_image(raw_bytes, mime)?;
        let digest = compute_image_digest(&decoded.png_bytes);
        let _sync = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        let prev_text = {
            let mut obs = self.last_observed.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *obs)
        };
        let prev_hash = {
            let mut obs_img = self
                .last_observed_image_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            (*obs_img).replace(digest)
        };
        if self.backend.write_image(&decoded) {
            let dims = (decoded.width, decoded.height);
            *self
                .last_image_dims
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some((dims.0, dims.1, decoded.png_bytes.len()));
            Ok(dims)
        } else {
            let mut obs = self.last_observed.lock().unwrap_or_else(|e| e.into_inner());
            if obs.is_empty() {
                *obs = prev_text;
            }
            let mut obs_img = self
                .last_observed_image_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *obs_img == Some(digest) {
                *obs_img = prev_hash;
            }
            Err("clipboard_write_image_failed".to_string())
        }
    }

    pub fn read_image_png(&self) -> Option<Vec<u8>> {
        self.backend
            .try_read_image_png()
            .filter(|bytes| !bytes.is_empty() && bytes.len() <= CLIPBOARD_IMAGE_MAX_BYTES)
    }

    pub fn last_written_image_dims(&self) -> Option<(u32, u32, usize)> {
        *self
            .last_image_dims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub fn poll_host_change_status(&self) -> (Option<String>, bool) {
        let _sync = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(current) = self.try_read_text() else {
            return (None, false);
        };
        let mut obs = self.last_observed.lock().unwrap_or_else(|e| e.into_inner());
        if *obs == current {
            return (None, true);
        }
        *obs = current.clone();
        if current.is_empty() {
            return (None, true);
        }
        (Some(current), true)
    }

    pub fn poll_host_change(&self) -> Option<String> {
        self.poll_host_change_status().0
    }

    pub fn poll_host_image_change(&self) -> Option<Vec<u8>> {
        let _sync = self.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(png_bytes) = self.read_image_png() {
            let digest = compute_image_digest(&png_bytes);
            let mut obs_img = self
                .last_observed_image_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *obs_img == Some(digest) {
                return None;
            }
            *obs_img = Some(digest);
            return Some(png_bytes);
        }
        // Only clear `last_observed_image_hash` when the clipboard is readable (not transiently locked).
        if self.backend.try_read_text().is_some() {
            *self
                .last_observed_image_hash
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
        }
        None
    }
}

fn cap_clipboard_text(raw: String) -> String {
    if raw.len() <= MAX_CLIPBOARD_TEXT_BYTES {
        raw
    } else {
        truncate_utf8(&raw, MAX_CLIPBOARD_TEXT_BYTES).to_string()
    }
}

pub(crate) fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
