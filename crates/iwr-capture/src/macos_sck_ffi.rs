use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use block2::RcBlock;
use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{declare_class, msg_send, msg_send_id, mutability, sel, ClassType, DeclaredClass};
use objc2_foundation::{NSArray, NSError, NSObject, NSString};

use crate::bgra::copy_bgra_strided_to_rgba;
use crate::RawRgbaFrame;

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferIsValid(sbuf: *const c_void) -> u8;
    fn CMSampleBufferGetSampleAttachmentsArray(
        sbuf: *const c_void,
        create_if_necessary: u8,
    ) -> *const c_void;
    fn CMSampleBufferGetImageBuffer(sbuf: *const c_void) -> *mut c_void;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferLockBaseAddress(pixel_buffer: *mut c_void, lock_flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(pixel_buffer: *mut c_void, unlock_flags: u64) -> i32;
    fn CVPixelBufferGetWidth(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetBytesPerRow(pixel_buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetBaseAddress(pixel_buffer: *mut c_void) -> *mut c_void;
}

#[link(name = "System", kind = "framework")]
extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

const K_CV_PIXEL_BUFFER_LOCK_READ_ONLY: u64 = 1;
const K_CV_PIXEL_FORMAT_BGRA: u32 = 0x4247_5241;
pub(super) const SC_FRAME_STATUS_STOPPED: isize = 5;
pub(super) const SC_INTERNAL_FRAME_STATUS_STOPPED: isize = 7;

struct SyncNsString(Retained<NSString>);

// SAFETY: [Category 9 — Send/Sync] `NSString` constant keys are immutable and thread-safe.
unsafe impl Send for SyncNsString {}
// SAFETY: [Category 9 — Send/Sync] `NSString` constant keys are immutable and thread-safe.
unsafe impl Sync for SyncNsString {}

pub(super) fn sc_stream_frame_info_status_key() -> Retained<NSString> {
    static KEY: OnceLock<SyncNsString> = OnceLock::new();
    KEY.get_or_init(|| {
        // SAFETY: [Category 8 — FFI] `SCStreamFrameInfoStatus` is an exported `NSString *` symbol in `ScreenCaptureKit`.
        let sym = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"SCStreamFrameInfoStatus".as_ptr()) };
        if !sym.is_null() {
            // SAFETY: [Category 8 — FFI] `dlsym` returns the address of the `SCStreamFrameInfoStatus` pointer.
            let key_ptr = unsafe { *sym.cast::<*mut NSString>() };
            if !key_ptr.is_null() {
                // SAFETY: [Category 8 — FFI] `key_ptr` points to a valid static `NSString` constant.
                if let Some(key) = unsafe { Retained::retain(key_ptr) } {
                    return SyncNsString(key);
                }
            }
        }
        SyncNsString(NSString::from_str("SCStreamUpdateFrameStatus"))
    })
    .0
    .clone()
}

pub(super) fn dict_has_stopped_frame_status(dict: &AnyObject) -> bool {
    // SAFETY: [Category 8 — FFI] Guard against non-dictionary attachment entries before calling `objectForKey:`.
    let dict_responds: bool = unsafe { msg_send![dict, respondsToSelector: sel!(objectForKey:)] };
    if !dict_responds {
        return false;
    }
    let key = sc_stream_frame_info_status_key();
    // SAFETY: [Category 8 — FFI] `dict` responds to `objectForKey:` and `key` is a valid `NSString`.
    let val: *mut AnyObject = unsafe { msg_send![dict, objectForKey: &*key] };
    if val.is_null() {
        return false;
    }
    // SAFETY: [Category 8 — FFI] `val` is non-null; verify `integerValue` selector before invoking it.
    let responds: bool = unsafe { msg_send![&*val, respondsToSelector: sel!(integerValue)] };
    if !responds {
        return false;
    }
    // SAFETY: [Category 8 — FFI] `val` responds to `integerValue` (returning `NSInteger` / `isize`).
    let status: isize = unsafe { msg_send![&*val, integerValue] };
    status == SC_FRAME_STATUS_STOPPED || status == SC_INTERNAL_FRAME_STATUS_STOPPED
}

pub(super) fn is_sck_screen_sample_stopped(sbuf: *const c_void) -> bool {
    if sbuf.is_null() {
        return false;
    }
    // SAFETY: [Category 8 — FFI] `sbuf` is a non-null `CMSampleBufferRef` from `SCStream` callback.
    if unsafe { CMSampleBufferIsValid(sbuf) } == 0 {
        return false;
    }
    // SAFETY: [Category 8 — FFI] `sbuf` is valid; returns unretained `CFArrayRef` or NULL.
    let arr_ptr = unsafe { CMSampleBufferGetSampleAttachmentsArray(sbuf, 0) };
    if arr_ptr.is_null() {
        return false;
    }
    // SAFETY: [Category 8 — FFI] `CMSampleBufferGetSampleAttachmentsArray` returns a `CFArrayRef` (`NSArray`).
    let arr = unsafe { &*arr_ptr.cast::<NSArray<AnyObject>>() };
    arr.first().is_some_and(dict_has_stopped_frame_status)
}

pub(super) struct SendRetained(pub(super) Retained<AnyObject>);

// SAFETY: [Category 9 — Send/Sync] SCK objects stored here are immutable configs/filters or
// thread-safe `SCStream` instances guarded by `MacosSckManager`.
unsafe impl Send for SendRetained {}
// SAFETY: [Category 9 — Send/Sync] Same thread-safe SCK object invariant as `Send`.
unsafe impl Sync for SendRetained {}

pub(super) struct DispatchQueueGuard(*mut c_void);

// SAFETY: [Category 9 — Send/Sync] GCD queues are reference-counted and thread-safe.
unsafe impl Send for DispatchQueueGuard {}
// SAFETY: [Category 9 — Send/Sync] GCD queues are thread-safe across threads.
unsafe impl Sync for DispatchQueueGuard {}

impl DispatchQueueGuard {
    pub(super) fn create_serial(label: &CStr) -> Option<Self> {
        // SAFETY: [Category 8 — FFI] `label` is NUL-terminated and `attr = NULL` creates +1 queue.
        let raw = unsafe { dispatch_queue_create(label.as_ptr(), null()) };
        (!raw.is_null()).then_some(Self(raw))
    }

    pub(super) fn as_objc_ref(&self) -> &AnyObject {
        // SAFETY: [Category 8 — FFI] `dispatch_queue_t` is an ObjC object (`@` encoding).
        unsafe { &*self.0.cast::<AnyObject>() }
    }
}

impl Drop for DispatchQueueGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: [Category 8 — FFI] Releases +1 retain count from `dispatch_queue_create`.
            unsafe { dispatch_release(self.0) };
            self.0 = null_mut();
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct SckCaptureTarget {
    pub(super) cg_id: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) include_cursor: bool,
    pub(super) max_fps: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RawCMTime(u32, u32, i32, u32, u32, u32);

pub(super) const CM_TIME_1_FPS: RawCMTime = RawCMTime(1, 0, 1, 1, 0, 0);

fn cm_time_for_fps(fps: u32) -> RawCMTime {
    let timescale = i32::try_from(fps.clamp(15, 144)).unwrap_or(60);
    RawCMTime(1, 0, timescale, 1, 0, 0)
}

// SAFETY: [Category 8 — FFI] `RawCMTime` matches `CMTime` (24B, align 4) and `{?=qiIq}` encoding.
unsafe impl Encode for RawCMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

#[derive(Default)]
pub(super) struct SckFrameState {
    pub(super) frame: RawRgbaFrame,
    pub(super) has_frame: bool,
    pub(super) frame_seq: u64,
    pub(super) stream_failed: bool,
}

#[derive(Default)]
pub(super) struct SckFrameSlot {
    pub(super) state: Mutex<SckFrameState>,
    pub(super) cv: Condvar,
    pub(super) global_frame_seq: Arc<AtomicU64>,
}

impl SckFrameSlot {
    pub(super) fn with_global_seq(global_frame_seq: Arc<AtomicU64>) -> Self {
        Self {
            state: Mutex::new(SckFrameState::default()),
            cv: Condvar::new(),
            global_frame_seq,
        }
    }
}

struct PixelBufferLockGuard(*mut c_void);
impl PixelBufferLockGuard {
    fn lock_readonly(pb: *mut c_void) -> Option<Self> {
        // SAFETY: [Category 8 — FFI] `pb` is a valid non-null `CVPixelBufferRef`.
        (unsafe { CVPixelBufferLockBaseAddress(pb, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) } == 0)
            .then_some(Self(pb))
    }
}
impl Drop for PixelBufferLockGuard {
    fn drop(&mut self) {
        // SAFETY: [Category 8 — FFI] Unlocks the read-only lock acquired in `lock_readonly`.
        let _ = unsafe { CVPixelBufferUnlockBaseAddress(self.0, K_CV_PIXEL_BUFFER_LOCK_READ_ONLY) };
    }
}

fn handle_screen_sample_buffer(slot: &SckFrameSlot, sample_buffer: *mut c_void) {
    if is_sck_screen_sample_stopped(sample_buffer) {
        let mut guard = slot.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.stream_failed = true;
        slot.cv.notify_all();
        return;
    }
    // SAFETY: [Category 8 — FFI] `sample_buffer` is a valid non-null `CMSampleBufferRef`.
    let pb = unsafe { CMSampleBufferGetImageBuffer(sample_buffer) };
    if pb.is_null() {
        return;
    }
    let Some(_lock) = PixelBufferLockGuard::lock_readonly(pb) else {
        return;
    };
    // SAFETY: [Category 8 — FFI] `pb` is non-null and read-only locked via `_lock`.
    let w = unsafe { CVPixelBufferGetWidth(pb) };
    // SAFETY: [Category 8 — FFI] `pb` is valid and locked read-only.
    let h = unsafe { CVPixelBufferGetHeight(pb) };
    // SAFETY: [Category 8 — FFI] `pb` is valid and locked read-only.
    let bpr = unsafe { CVPixelBufferGetBytesPerRow(pb) };
    // SAFETY: [Category 8 — FFI] `pb` is valid and locked read-only.
    let base = unsafe { CVPixelBufferGetBaseAddress(pb) };
    let (Ok(w32), Ok(h32)) = (u32::try_from(w), u32::try_from(h)) else {
        return;
    };
    let Some(total_bytes) = bpr.checked_mul(h) else {
        return;
    };
    if w32 == 0 || h32 == 0 || bpr == 0 || base.is_null() {
        return;
    }
    // SAFETY: [Category 10 — Bounds] `base` is locked read-only for `bpr * h` bytes.
    let src = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), total_bytes) };
    let mut guard = slot.state.lock().unwrap_or_else(|e| e.into_inner());
    if copy_bgra_strided_to_rgba(src, bpr, w32, h32, &mut guard.frame).is_ok() {
        guard.has_frame = true;
        guard.frame_seq = slot
            .global_frame_seq
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        slot.cv.notify_all();
    }
}

declare_class!(
    pub(super) struct IwrSckStreamOutput;

    // SAFETY: [Category 8 — FFI] `NSObject` has no special subclassing preconditions.
    unsafe impl ClassType for IwrSckStreamOutput {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "IwrSckStreamOutput";
    }

    impl DeclaredClass for IwrSckStreamOutput {
        type Ivars = Arc<SckFrameSlot>;
    }

    unsafe impl IwrSckStreamOutput {
        #[method(stream:didOutputSampleBuffer:ofType:)]
        fn did_output(&self, _stream: &AnyObject, sample_buffer: *mut c_void, output_type: isize) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if output_type == 0 && !sample_buffer.is_null() {
                    handle_screen_sample_buffer(self.ivars(), sample_buffer);
                }
            }));
        }
    }
);

impl IwrSckStreamOutput {
    pub(super) fn new(slot: Arc<SckFrameSlot>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(slot);
        // SAFETY: [Category 8 — FFI] `this` has initialized ivars and calls `[NSObject init]`.
        unsafe { msg_send_id![super(this), init] }
    }
}

// SAFETY: [Category 9 — Send/Sync] `IwrSckStreamOutput` holds only `Arc<SckFrameSlot>`.
unsafe impl Send for IwrSckStreamOutput {}
// SAFETY: [Category 9 — Send/Sync] Same `Arc<SckFrameSlot>` thread-safety invariant.
unsafe impl Sync for IwrSckStreamOutput {}

pub(super) fn sck_class(name: &str) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("missing ScreenCaptureKit class {name}"))
}

pub(super) fn build_stream_config(target: SckCaptureTarget) -> Result<Retained<AnyObject>, String> {
    let cls = sck_class("SCStreamConfiguration")?;
    // SAFETY: [Category 8 — FFI] `SCStreamConfiguration` setters match verified ObjC encodings.
    unsafe {
        let cfg: Retained<AnyObject> = msg_send_id![cls, new];
        let _: () = msg_send![&*cfg, setWidth: usize::try_from(target.width).unwrap_or(1)];
        let _: () = msg_send![&*cfg, setHeight: usize::try_from(target.height).unwrap_or(1)];
        let _: () = msg_send![&*cfg, setMinimumFrameInterval: cm_time_for_fps(target.max_fps)];
        let _: () = msg_send![&*cfg, setQueueDepth: 3isize];
        let _: () = msg_send![&*cfg, setPixelFormat: K_CV_PIXEL_FORMAT_BGRA];
        let _: () = msg_send![&*cfg, setShowsCursor: target.include_cursor];
        Ok(cfg)
    }
}

pub(super) fn build_content_filter_from_shareable(
    content: &AnyObject,
    target_cg_id: u32,
    curtain_ids: &[u32],
) -> Result<(Retained<AnyObject>, bool), String> {
    // SAFETY: [Category 8 — FFI] `content` is valid during `SCShareableContent` completion block.
    unsafe {
        let displays: Retained<NSArray<NSObject>> = msg_send_id![content, displays];
        let sc_disp = displays
            .iter()
            .find(|d| {
                let did: u32 = msg_send![*d, displayID];
                did == target_cg_id
            })
            .ok_or_else(|| format!("sck display {target_cg_id} not found"))?;
        let windows: Retained<NSArray<AnyObject>> = msg_send_id![content, windows];
        let (mut excluded, mut matched_ids) = (Vec::new(), Vec::new());
        for win in windows.iter().filter(|_| !curtain_ids.is_empty()) {
            let wid: u32 = msg_send![win, windowID];
            if curtain_ids.contains(&wid) {
                if let Some(retained) = Retained::retain((win as *const AnyObject).cast_mut()) {
                    excluded.push(retained);
                    matched_ids.push(wid);
                }
            }
        }
        let all_matched = curtain_ids.iter().all(|id| matched_ids.contains(id));
        let excluded_ns = NSArray::from_vec(excluded);
        let filter_cls = sck_class("SCContentFilter")?;
        let alloc = msg_send_id![filter_cls, alloc];
        let filter: Option<Retained<AnyObject>> =
            msg_send_id![alloc, initWithDisplay: sc_disp, excludingWindows: &*excluded_ns];
        let filter = filter.ok_or_else(|| "sck_filter_init_nil".to_string())?;
        Ok((filter, all_matched))
    }
}

pub(super) type FilterResult = Result<(SendRetained, bool), String>;

pub(super) fn request_content_filter<F>(
    cg_id: u32,
    curtain_ids: Vec<u32>,
    on_done: F,
) -> Result<(), String>
where
    F: Fn(FilterResult) + 'static,
{
    let cls = sck_class("SCShareableContent")?;
    let block = RcBlock::new(move |content_ptr: *mut AnyObject, err_ptr: *mut NSError| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let outcome = if !err_ptr.is_null() {
                // SAFETY: [Category 8 — FFI] `err_ptr` is non-null inside completion callback.
                Err(format!("sck_shareable_error: {}", unsafe {
                    (&*err_ptr).localizedDescription()
                }))
            } else if content_ptr.is_null() {
                Err("sck_shareable_null".to_string())
            } else {
                // SAFETY: [Category 8 — FFI] `content_ptr` is valid during this completion block.
                build_content_filter_from_shareable(unsafe { &*content_ptr }, cg_id, &curtain_ids)
                    .map(|(f, matched)| (SendRetained(f), matched))
            };
            on_done(outcome);
        }));
    });
    // SAFETY: [Category 8 — FFI] Matches `+getShareableContentExcludingDesktopWindows:...`.
    unsafe {
        let _: () = msg_send![cls, getShareableContentExcludingDesktopWindows: false, onScreenWindowsOnly: false, completionHandler: &*block];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_cm_time_matches_sc_stream_configuration_objc_encoding() {
        assert_eq!(std::mem::size_of::<RawCMTime>(), 24);
        assert_eq!(std::mem::align_of::<RawCMTime>(), 4);
        let t = SckCaptureTarget {
            cg_id: 1,
            width: 1920,
            height: 1080,
            include_cursor: false,
            max_fps: 60,
        };
        let cfg = build_stream_config(t).expect("SCStreamConfiguration built");
        // SAFETY: Verifies `objc2` type-encoding check on `setMinimumFrameInterval:`.
        let got: RawCMTime = unsafe { msg_send![&*cfg, minimumFrameInterval] };
        assert_eq!(got, cm_time_for_fps(60));

        let t144 = SckCaptureTarget { max_fps: 144, ..t };
        let cfg144 = build_stream_config(t144).expect("SCStreamConfiguration 144fps built");
        // SAFETY: Verifies `objc2` type-encoding check on `setMinimumFrameInterval:` at 144fps.
        let got144: RawCMTime = unsafe { msg_send![&*cfg144, minimumFrameInterval] };
        assert_eq!(got144, RawCMTime(1, 0, 144, 1, 0, 0));
    }

    #[test]
    fn screen_sample_stopped_status_marks_slot_failed_without_false_positives() {
        #[link(name = "CoreMedia", kind = "framework")]
        extern "C" {
            fn CMSampleBufferCreate(
                allocator: *const c_void,
                data_buffer: *const c_void,
                data_ready: u8,
                make_data_ready_callback: *const c_void,
                make_data_ready_refcon: *const c_void,
                format_description: *const c_void,
                num_samples: isize,
                num_sample_timing_entries: isize,
                sample_timing_array: *const c_void,
                num_sample_size_entries: isize,
                sample_size_array: *const usize,
                sample_buffer_out: *mut *mut c_void,
            ) -> i32;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFRelease(cf: *const c_void);
        }

        let make_sbuf = |status: Option<isize>| -> *mut c_void {
            let mut sbuf: *mut c_void = null_mut();
            let rc = unsafe {
                CMSampleBufferCreate(
                    null(),
                    null(),
                    0,
                    null(),
                    null(),
                    null(),
                    1,
                    0,
                    null(),
                    0,
                    null(),
                    &mut sbuf,
                )
            };
            assert_eq!(rc, 0);
            if let Some(val) = status {
                let arr_ptr = unsafe { CMSampleBufferGetSampleAttachmentsArray(sbuf, 1) };
                assert!(!arr_ptr.is_null());
                let arr = unsafe { &*arr_ptr.cast::<NSArray<AnyObject>>() };
                let dict = arr.first().expect("attachment dict");
                let num_cls = AnyClass::get("NSNumber").expect("NSNumber class");
                let num: Retained<AnyObject> =
                    unsafe { msg_send_id![num_cls, numberWithInteger: val] };
                let key = sc_stream_frame_info_status_key();
                unsafe {
                    let _: () = msg_send![dict, setObject: &*num, forKey: &*key];
                }
            }
            sbuf
        };

        let slot = Arc::new(SckFrameSlot::default());
        let output = IwrSckStreamOutput::new(Arc::clone(&slot));
        let dummy_stream: Retained<AnyObject> = unsafe { msg_send_id![NSObject::class(), new] };

        for ok_status in [0isize, 1, 2, 3, 4] {
            let sbuf = make_sbuf(Some(ok_status));
            unsafe {
                let _: () = msg_send![&*output, stream: &*dummy_stream, didOutputSampleBuffer: sbuf, ofType: 0isize];
                CFRelease(sbuf);
            }
            assert!(
                !slot.state.lock().unwrap().stream_failed,
                "status {ok_status} must not mark video slot failed"
            );
        }

        for stopped_status in [SC_FRAME_STATUS_STOPPED, SC_INTERNAL_FRAME_STATUS_STOPPED] {
            slot.state.lock().unwrap().stream_failed = false;
            let sbuf = make_sbuf(Some(stopped_status));
            unsafe {
                let _: () = msg_send![&*output, stream: &*dummy_stream, didOutputSampleBuffer: sbuf, ofType: 0isize];
                CFRelease(sbuf);
            }
            assert!(
                slot.state.lock().unwrap().stream_failed,
                "status {stopped_status} must mark video slot failed"
            );
        }
    }
}
