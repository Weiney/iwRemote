use std::ffi::c_void;
use std::ptr::addr_of;
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use iwr_protocol::CLIPBOARD_IMAGE_MAX_BYTES;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, Bool};
use objc2::{msg_send, msg_send_id, ClassType};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{MainThreadMarker, NSData, NSDictionary, NSString};

use super::image_codec::{
    validate_png_bytes, DecodedClipboardImage, MAX_CLIPBOARD_IMAGE_PIXELS,
};
use super::ClipboardBackend;

const PASTEBOARD_DISPATCH_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_CLIPBOARD_TIFF_BYTES: usize = 128 * 1024 * 1024;

#[repr(C)]
struct DispatchQueueS {
    _private: [u8; 0],
}

extern "C" {
    static _dispatch_main_q: DispatchQueueS;
    fn dispatch_async_f(
        queue: *const DispatchQueueS,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {
    static NSApp: *const AnyObject;
}

struct PasteboardState {
    last_change_count: isize,
    cached: Option<String>,
    last_img_change_count: isize,
    img_cached_known: bool,
    cached_png: Option<Vec<u8>>,
}

static PASTEBOARD_STATE: Mutex<PasteboardState> = Mutex::new(PasteboardState {
    last_change_count: 0,
    cached: None,
    last_img_change_count: 0,
    img_cached_known: false,
    cached_png: None,
});

struct PasteboardTask<F, T> {
    work: F,
    tx: mpsc::SyncSender<Option<T>>,
}

extern "C" fn pasteboard_trampoline<F, T>(ctx: *mut c_void)
where
    F: FnOnce(&mut PasteboardState) -> T + Send + 'static,
    T: Send + 'static,
{
    // SAFETY: [Category 3/12 — Ownership] `ctx` was allocated via `Box::into_raw` for
    // `PasteboardTask<F, T>` in `run_on_pasteboard` and is reclaimed exactly once here.
    let PasteboardTask { work, tx } = *unsafe { Box::from_raw(ctx.cast::<PasteboardTask<F, T>>()) };
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut guard = PASTEBOARD_STATE.lock().unwrap_or_else(|e| e.into_inner());
        autoreleasepool(|_| work(&mut guard))
    }))
    .ok();
    let _ = tx.send(res);
}

fn is_nsapp_running() -> bool {
    // SAFETY: [Category 8 — FFI] Reading AppKit `NSApp` global; null until `NSApplication` initializes.
    let app = unsafe { NSApp };
    if app.is_null() {
        return false;
    }
    // SAFETY: [Category 8 — FFI] `app` is a non-null `NSApplication`; `isRunning` returns `BOOL`.
    let running: Bool = unsafe { msg_send![app, isRunning] };
    running.as_bool()
}

fn run_on_pasteboard<F, T>(f: F) -> Option<T>
where
    F: FnOnce(&mut PasteboardState) -> T + Send + 'static,
    T: Send + 'static,
{
    if MainThreadMarker::new().is_some() || !is_nsapp_running() {
        let mut guard = PASTEBOARD_STATE.lock().unwrap_or_else(|e| e.into_inner());
        return Some(autoreleasepool(|_| f(&mut guard)));
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let ctx = Box::into_raw(Box::new(PasteboardTask { work: f, tx })).cast::<c_void>();
    // SAFETY: [Category 8 — FFI] Dispatches heap-owned `PasteboardTask<F, T>` onto GCD
    // `_dispatch_main_q`; `pasteboard_trampoline` reclaims `ctx` exactly once on the main thread.
    unsafe {
        dispatch_async_f(addr_of!(_dispatch_main_q), ctx, pasteboard_trampoline::<F, T>);
    }
    rx.recv_timeout(PASTEBOARD_DISPATCH_TIMEOUT).ok().flatten()
}

pub(super) fn convert_macos_tiff_to_png(tiff_data: &NSData) -> Option<Vec<u8>> {
    let tiff_len = tiff_data.len();
    if tiff_len == 0 || tiff_len > MAX_CLIPBOARD_TIFF_BYTES {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `+[NSBitmapImageRep imageRepWithData:]` parses `tiff_data`
    // within AppKit and returns a retained `NSBitmapImageRep` or `nil` on invalid TIFF bytes.
    let rep: Option<Retained<NSBitmapImageRep>> =
        unsafe { msg_send_id![NSBitmapImageRep::class(), imageRepWithData: tiff_data] };
    let rep = rep?;

    // SAFETY: [Category 8 — FFI] `rep` is a valid `NSBitmapImageRep`; `pixelsWide` and
    // `pixelsHigh` return `NSInteger` (`isize`) pixel dimensions.
    let width_raw: isize = unsafe { msg_send![&rep, pixelsWide] };
    // SAFETY: [Category 8 — FFI] `rep` is a valid `NSBitmapImageRep`; querying pixel height.
    let height_raw: isize = unsafe { msg_send![&rep, pixelsHigh] };
    let width = u64::try_from(width_raw).ok()?;
    let height = u64::try_from(height_raw).ok()?;
    let pixels = width.checked_mul(height)?;
    if width == 0 || height == 0 || pixels > MAX_CLIPBOARD_IMAGE_PIXELS {
        return None;
    }

    let props: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
    // SAFETY: [Category 8 — FFI] `representationUsingType:properties:` encodes `rep` as PNG
    // (`NSBitmapImageFileType::PNG`) using an empty `NSDictionary` and returns `NSData` or `nil`.
    let png_data: Option<Retained<NSData>> = unsafe {
        msg_send_id![
            &rep,
            representationUsingType: NSBitmapImageFileType::PNG,
            properties: &*props
        ]
    };
    let png_data = png_data?;
    let bytes = png_data.bytes();
    validate_png_bytes(bytes)?;
    Some(bytes.to_vec())
}

pub struct MacosClipboardBackend;

impl MacosClipboardBackend {
    pub fn new() -> Self {
        Self
    }

    fn general_pasteboard() -> Option<Retained<NSPasteboard>> {
        // SAFETY: [Category 8 — FFI] `+[NSPasteboard generalPasteboard]` returns the shared
        // `NSPasteboard` or `nil` if the pasteboard server is unavailable.
        unsafe { msg_send_id![NSPasteboard::class(), generalPasteboard] }
    }

    fn read_pasteboard_image_png(pb: &NSPasteboard) -> Option<Vec<u8>> {
        // SAFETY: [Category 8 — FFI] `NSPasteboardTypePNG` is a static AppKit `NSPasteboardType`.
        if let Some(png_data) = unsafe { pb.dataForType(NSPasteboardTypePNG) } {
            let bytes = png_data.bytes();
            if !bytes.is_empty()
                && bytes.len() <= CLIPBOARD_IMAGE_MAX_BYTES
                && validate_png_bytes(bytes).is_some()
            {
                return Some(bytes.to_vec());
            }
        }
        // SAFETY: [Category 8 — FFI] `NSPasteboardTypeTIFF` is a static AppKit `NSPasteboardType`.
        let tiff_data = unsafe { pb.dataForType(NSPasteboardTypeTIFF) }?;
        convert_macos_tiff_to_png(&tiff_data)
    }
}

impl ClipboardBackend for MacosClipboardBackend {
    fn try_read_text(&self) -> Option<String> {
        run_on_pasteboard(|state| {
            let pb = Self::general_pasteboard()?;
            // SAFETY: [Category 8 — FFI] `pb` is a valid `NSPasteboard`; `changeCount` returns its counter.
            let count = unsafe { pb.changeCount() };
            if state.cached.is_some() && state.last_change_count == count {
                return state.cached.clone();
            }

            // SAFETY: [Category 8 — FFI] `NSPasteboardTypeString` is a static AppKit `NSString`;
            // `stringForType:` returns `Option<Retained<NSString>>`.
            let text = unsafe { pb.stringForType(NSPasteboardTypeString) }
                .map(|ns| {
                    let raw = ns.to_string();
                    super::truncate_utf8(&raw, super::MAX_CLIPBOARD_TEXT_BYTES).to_string()
                })
                .unwrap_or_default();

            // SAFETY: [Category 8 — FFI] Re-reading `changeCount` verifies no concurrent write occurred.
            let count_after = unsafe { pb.changeCount() };
            if count_after == count {
                state.last_change_count = count_after;
                state.cached = Some(text.clone());
            } else {
                state.last_change_count = 0;
                state.cached = None;
            }
            Some(text)
        })
        .flatten()
    }

    fn write_text(&self, text: &str) -> bool {
        let capped = super::truncate_utf8(text, super::MAX_CLIPBOARD_TEXT_BYTES).to_string();
        run_on_pasteboard(move |state| {
            let Some(pb) = Self::general_pasteboard() else {
                return false;
            };
            // SAFETY: [Category 8 — FFI] Serialized by `PASTEBOARD_STATE`/main queue; `clearContents` prepares pasteboard.
            let _ = unsafe { pb.clearContents() };
            let ns_str = NSString::from_str(&capped);
            // SAFETY: [Category 8 — FFI] `ns_str` and `NSPasteboardTypeString` are valid AppKit objects.
            let ok = unsafe { pb.setString_forType(&ns_str, NSPasteboardTypeString) };
            if ok {
                // SAFETY: [Category 8 — FFI] `pb` is a valid `NSPasteboard`; reading updated `changeCount`.
                let count = unsafe { pb.changeCount() };
                state.last_change_count = count;
                state.cached = Some(capped);
                state.last_img_change_count = count;
                state.img_cached_known = true;
                state.cached_png = None;
            }
            ok
        })
        .unwrap_or(false)
    }

    fn write_image(&self, img: &DecodedClipboardImage) -> bool {
        let png_bytes = img.png_bytes.clone();
        run_on_pasteboard(move |state| {
            let Some(pb) = Self::general_pasteboard() else {
                return false;
            };
            // SAFETY: [Category 8 — FFI] Serialized by `PASTEBOARD_STATE`/main queue; `clearContents` clears prior items.
            let _ = unsafe { pb.clearContents() };
            let data = NSData::with_bytes(&png_bytes);
            // SAFETY: [Category 8 — FFI] `data` and static `NSPasteboardTypePNG` are valid AppKit objects.
            let ok = unsafe { pb.setData_forType(Some(&data), NSPasteboardTypePNG) };
            if ok {
                // SAFETY: [Category 8 — FFI] `pb` is a valid `NSPasteboard`; reading updated `changeCount`.
                let count = unsafe { pb.changeCount() };
                state.last_change_count = count;
                state.cached = Some(String::new());
                state.last_img_change_count = count;
                state.img_cached_known = true;
                state.cached_png = Some(png_bytes);
            }
            ok
        })
        .unwrap_or(false)
    }

    fn try_read_image_png(&self) -> Option<Vec<u8>> {
        run_on_pasteboard(|state| {
            let pb = Self::general_pasteboard()?;
            // SAFETY: [Category 8 — FFI] `pb` is a valid `NSPasteboard`; reading current `changeCount`.
            let count = unsafe { pb.changeCount() };
            if state.img_cached_known && state.last_img_change_count == count {
                return state.cached_png.clone();
            }

            let png = Self::read_pasteboard_image_png(&pb);
            // SAFETY: [Category 8 — FFI] Re-reading `changeCount` verifies pasteboard stability across read.
            let count_after = unsafe { pb.changeCount() };
            if count_after == count {
                state.last_img_change_count = count_after;
                state.img_cached_known = true;
                state.cached_png = png.clone();
            } else {
                state.img_cached_known = false;
                state.cached_png = None;
            }
            png
        })
        .flatten()
    }
}
