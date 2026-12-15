use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use iwr_protocol::CLIPBOARD_IMAGE_MAX_BYTES;
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};

use super::image_codec::{
    decode_win32_cf_dib_to_png, encode_win32_cf_dib_bgra32, validate_png_bytes,
    DecodedClipboardImage,
};
use super::ClipboardBackend;

const CF_DIB_FMT: u32 = 8;
const CF_UNICODETEXT_FMT: u32 = 13;
const MAX_WIN32_DIB_BYTES: usize = 128 * 1024 * 1024;

pub struct Win32ClipboardBackend {
    last_seq: AtomicU32,
    cached: Mutex<Option<String>>,
    last_img_seq: AtomicU32,
    cached_img: Mutex<Option<Option<Vec<u8>>>>,
}

impl Win32ClipboardBackend {
    pub fn new() -> Self {
        Self {
            last_seq: AtomicU32::new(0),
            cached: Mutex::new(None),
            last_img_seq: AtomicU32::new(0),
            cached_img: Mutex::new(None),
        }
    }
}

impl ClipboardBackend for Win32ClipboardBackend {
    fn try_read_text(&self) -> Option<String> {
        // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments and has no preconditions.
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq != 0 && self.last_seq.load(Ordering::Acquire) == seq {
            let guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cached) = *guard {
                return Some(cached.clone());
            }
        }

        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments.
        let seq_now = unsafe { GetClipboardSequenceNumber() };
        if seq_now != 0 && self.last_seq.load(Ordering::Acquire) == seq_now {
            if let Some(ref cached) = *guard {
                return Some(cached.clone());
            }
        }

        let result = read_win32_clipboard();
        if let Some(ref text) = result {
            // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments.
            let seq_after = unsafe { GetClipboardSequenceNumber() };
            *guard = Some(text.clone());
            if seq_after != 0 && seq_after == seq_now {
                self.last_seq.store(seq_after, Ordering::Release);
            } else {
                self.last_seq.store(0, Ordering::Release);
            }
        }
        result
    }

    fn write_text(&self, text: &str) -> bool {
        let capped = super::truncate_utf8(text, super::MAX_CLIPBOARD_TEXT_BYTES);
        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        let mut img_guard = self.cached_img.lock().unwrap_or_else(|e| e.into_inner());
        if write_win32_clipboard(capped) {
            // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments.
            let seq = unsafe { GetClipboardSequenceNumber() };
            *guard = Some(capped.to_string());
            self.last_seq.store(seq, Ordering::Release);
            *img_guard = Some(None);
            self.last_img_seq.store(seq, Ordering::Release);
            true
        } else {
            false
        }
    }

    fn write_image(&self, img: &DecodedClipboardImage) -> bool {
        let dib = encode_win32_cf_dib_bgra32(img.width, img.height, &img.rgba);
        if dib.is_empty() {
            return false;
        }
        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        let mut img_guard = self.cached_img.lock().unwrap_or_else(|e| e.into_inner());
        if write_win32_image(&img.png_bytes, &dib) {
            // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments.
            let seq = unsafe { GetClipboardSequenceNumber() };
            *guard = Some(String::new());
            self.last_seq.store(seq, Ordering::Release);
            *img_guard = Some(Some(img.png_bytes.clone()));
            self.last_img_seq.store(seq, Ordering::Release);
            true
        } else {
            false
        }
    }

    fn try_read_image_png(&self) -> Option<Vec<u8>> {
        // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments.
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq != 0 && self.last_img_seq.load(Ordering::Acquire) == seq {
            let guard = self.cached_img.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref cached) = *guard {
                return cached.clone();
            }
        }

        let mut guard = self.cached_img.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments.
        let seq_now = unsafe { GetClipboardSequenceNumber() };
        if seq_now != 0 && self.last_img_seq.load(Ordering::Acquire) == seq_now {
            if let Some(ref cached) = *guard {
                return cached.clone();
            }
        }

        let outcome = read_win32_image_png()?;
        // SAFETY: [Category 8 — FFI] `GetClipboardSequenceNumber` takes no arguments.
        let seq_after = unsafe { GetClipboardSequenceNumber() };
        if seq_after != 0 && seq_after == seq_now {
            *guard = Some(outcome.clone());
            self.last_img_seq.store(seq_after, Ordering::Release);
        } else {
            *guard = None;
            self.last_img_seq.store(0, Ordering::Release);
        }
        outcome
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open() -> Option<Self> {
        for _ in 0..3 {
            // SAFETY: [Category 8 — FFI] `OpenClipboard(null)` associates the clipboard with the current task.
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                return Some(Self);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: [Category 8 — FFI] Only constructed after a successful `OpenClipboard` call.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct GlobalLockGuard {
    hmem: HGLOBAL,
    ptr: *const core::ffi::c_void,
}

impl GlobalLockGuard {
    fn lock(hmem: HGLOBAL) -> Option<Self> {
        // SAFETY: [Category 8 — FFI] `hmem` is a valid clipboard `HGLOBAL` owned by the open clipboard.
        let ptr = unsafe { GlobalLock(hmem) }.cast_const();
        if ptr.is_null() {
            return None;
        }
        Some(Self { hmem, ptr })
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        // SAFETY: [Category 8 — FFI] Paired 1-to-1 with `GlobalLock` in `Self::lock`.
        unsafe {
            let _ = GlobalUnlock(self.hmem);
        }
    }
}

fn register_format_utf16(wide_nul_terminated: &[u16]) -> u32 {
    debug_assert_eq!(wide_nul_terminated.last().copied(), Some(0));
    // SAFETY: [Category 8 — FFI] Caller supplies a NUL-terminated UTF-16 slice.
    unsafe { RegisterClipboardFormatW(wide_nul_terminated.as_ptr()) }
}

fn register_png_format() -> u32 {
    const PNG_WIDE: [u16; 4] = [b'P' as u16, b'N' as u16, b'G' as u16, 0];
    register_format_utf16(&PNG_WIDE)
}

fn register_mime_png_format() -> u32 {
    const MIME_PNG_WIDE: [u16; 10] = [
        b'i' as u16,
        b'm' as u16,
        b'a' as u16,
        b'g' as u16,
        b'e' as u16,
        b'/' as u16,
        b'p' as u16,
        b'n' as u16,
        b'g' as u16,
        0,
    ];
    register_format_utf16(&MIME_PNG_WIDE)
}

fn read_open_clipboard_bytes(format: u32, max_bytes: usize, truncate: bool) -> Option<Vec<u8>> {
    // SAFETY: [Category 8 — FFI] Caller holds an open `ClipboardGuard`; checking format availability.
    if format == 0 || unsafe { IsClipboardFormatAvailable(format) } == 0 {
        return None;
    }
    // SAFETY: [Category 8 — FFI] Clipboard is open and `format` is available.
    let hmem: HGLOBAL = unsafe { GetClipboardData(format) };
    if hmem.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `hmem` is a valid non-null handle from `GetClipboardData`.
    let byte_size = unsafe { GlobalSize(hmem) };
    if byte_size == 0 || (!truncate && byte_size > max_bytes) {
        return None;
    }
    let copy_len = byte_size.min(max_bytes);
    let lock = GlobalLockGuard::lock(hmem)?;
    // SAFETY: [Category 10 — Bounds] `lock.ptr` is locked for at least `copy_len <= byte_size` bytes.
    let slice = unsafe { core::slice::from_raw_parts(lock.ptr.cast::<u8>(), copy_len) };
    Some(slice.to_vec())
}

fn set_hglobal_clipboard_data(format: u32, data: &[u8]) -> bool {
    if data.is_empty() {
        return false;
    }
    // SAFETY: [Category 8 — FFI] Allocates a `GMEM_MOVEABLE` global block of `data.len()` bytes.
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) };
    if hmem.is_null() {
        return false;
    }
    // SAFETY: [Category 8 — FFI] `hmem` was just returned non-null from `GlobalAlloc`.
    let dst = unsafe { GlobalLock(hmem) }.cast::<u8>();
    if dst.is_null() {
        // SAFETY: [Category 12 — Resource Ownership] `hmem` has not been transferred to the OS yet.
        unsafe {
            let _ = GlobalFree(hmem);
        }
        return false;
    }
    // SAFETY: [Category 10 — Bounds] `dst` is locked for `data.len()` bytes and cannot alias `data`.
    unsafe {
        core::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
    }
    // SAFETY: [Category 8 — FFI] Unlocks `hmem` prior to `SetClipboardData` as required by Win32.
    unsafe {
        let _ = GlobalUnlock(hmem);
    }
    // SAFETY: [Category 8 — FFI] Clipboard is open and emptied by caller; `hmem` is unlocked `GMEM_MOVEABLE`.
    if unsafe { SetClipboardData(format, hmem) }.is_null() {
        // SAFETY: [Category 12 — Resource Ownership] `SetClipboardData` failed, so we still own `hmem`.
        unsafe {
            let _ = GlobalFree(hmem);
        }
        return false;
    }
    true
}

pub fn read_win32_clipboard() -> Option<String> {
    // SAFETY: [Category 8 — FFI] Fast pre-check without opening clipboard when no text is present.
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT_FMT) } == 0 {
        return Some(String::new());
    }
    let _guard = ClipboardGuard::open()?;
    let Some(bytes) =
        read_open_clipboard_bytes(CF_UNICODETEXT_FMT, super::MAX_CLIPBOARD_TEXT_BYTES * 2, true)
    else {
        return Some(String::new());
    };
    if bytes.len() < 2 {
        return Some(String::new());
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    let wide: Vec<u16> = pairs
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .take_while(|&c| c != 0)
        .collect();
    let decoded = String::from_utf16_lossy(&wide);
    Some(super::truncate_utf8(&decoded, super::MAX_CLIPBOARD_TEXT_BYTES).to_string())
}

/// Returns `None` on transient `OpenClipboard` lock contention, `Some(None)` when no valid image
/// within size limits is on the clipboard, or `Some(Some(png_bytes))` on success.
fn read_win32_image_png() -> Option<Option<Vec<u8>>> {
    let cf_png = register_png_format();
    let cf_mime_png = register_mime_png_format();
    // SAFETY: [Category 8 — FFI] Fast availability probe before acquiring `OpenClipboard`.
    let any_img = (cf_png != 0 && unsafe { IsClipboardFormatAvailable(cf_png) } != 0)
        || (cf_mime_png != 0 && unsafe { IsClipboardFormatAvailable(cf_mime_png) } != 0)
        || unsafe { IsClipboardFormatAvailable(CF_DIB_FMT) } != 0;
    if !any_img {
        return Some(None);
    }

    let _guard = ClipboardGuard::open()?;
    for fmt in [cf_png, cf_mime_png] {
        if let Some(bytes) = read_open_clipboard_bytes(fmt, CLIPBOARD_IMAGE_MAX_BYTES, false) {
            if validate_png_bytes(&bytes).is_some() {
                return Some(Some(bytes));
            }
        }
    }

    let Some(dib_bytes) = read_open_clipboard_bytes(CF_DIB_FMT, MAX_WIN32_DIB_BYTES, false) else {
        return Some(None);
    };
    Some(decode_win32_cf_dib_to_png(&dib_bytes).ok())
}

pub fn write_win32_clipboard(text: &str) -> bool {
    let utf16_bytes: Vec<u8> = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let Some(_guard) = ClipboardGuard::open() else {
        return false;
    };
    // SAFETY: [Category 8 — FFI] Clipboard is open via `_guard`.
    if unsafe { EmptyClipboard() } == 0 {
        return false;
    }
    set_hglobal_clipboard_data(CF_UNICODETEXT_FMT, &utf16_bytes)
}

fn write_win32_image(png_bytes: &[u8], dib_bytes: &[u8]) -> bool {
    let Some(_guard) = ClipboardGuard::open() else {
        return false;
    };
    // SAFETY: [Category 8 — FFI] Clipboard is open via `_guard`.
    if unsafe { EmptyClipboard() } == 0 {
        return false;
    }
    let cf_png = register_png_format();
    if cf_png != 0 {
        let _ = set_hglobal_clipboard_data(cf_png, png_bytes);
    }
    set_hglobal_clipboard_data(CF_DIB_FMT, dib_bytes)
}
