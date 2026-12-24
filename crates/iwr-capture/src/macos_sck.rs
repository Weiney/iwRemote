use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{declare_class, msg_send, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_foundation::{NSError, NSObject};

pub(super) use super::macos_sck_ffi::SckCaptureTarget;
use super::macos_sck_ffi::{
    build_stream_config, request_content_filter, sck_class, DispatchQueueGuard, FilterResult,
    IwrSckStreamOutput, SckFrameSlot, SendRetained,
};
use super::{current_curtain_snapshot_for_display, screen_capture_permitted};
use crate::{CaptureFrameStatus, NativeCaptureOutcome, NativePixelFrame, RawRgbaFrame};

#[link(name = "ScreenCaptureKit", kind = "framework")]
extern "C" {}

const CURTAIN_SYNC_TIMEOUT: Duration = Duration::from_secs(2);
const CURTAIN_SYNC_MAX_UNMATCHED_RETRIES: u32 = 3;
const CURTAIN_SYNC_RETRY_BACKOFF: Duration = Duration::from_millis(120);

#[derive(Default)]
struct CurtainSyncState {
    in_flight_since: Option<Instant>,
    completed: Option<(u64, bool, bool)>,
    retry_epoch: u64,
    unmatched_attempts: u32,
    next_retry_at: Option<Instant>,
}

type CurtainSync = Mutex<CurtainSyncState>;

declare_class!(
    struct IwrSckStreamDelegate;

    // SAFETY: [Category 8 — FFI] `NSObject` has no special subclassing preconditions.
    unsafe impl ClassType for IwrSckStreamDelegate {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "IwrSckStreamDelegate";
    }

    impl DeclaredClass for IwrSckStreamDelegate {
        type Ivars = Arc<SckFrameSlot>;
    }

    unsafe impl IwrSckStreamDelegate {
        #[method(stream:didStopWithError:)]
        fn did_stop(&self, _stream: &AnyObject, _error: *mut NSError) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let slot = self.ivars();
                lock(&slot.state).stream_failed = true;
                slot.cv.notify_all();
            }));
        }
    }
);

impl IwrSckStreamDelegate {
    fn new(slot: Arc<SckFrameSlot>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(slot);
        // SAFETY: [Category 8 — FFI] `this` has initialized ivars and calls `[NSObject init]`.
        unsafe { msg_send_id![super(this), init] }
    }
}

// SAFETY: [Category 9 — Send/Sync] `IwrSckStreamDelegate` holds only `Arc<SckFrameSlot>`.
unsafe impl Send for IwrSckStreamDelegate {}
// SAFETY: [Category 9 — Send/Sync] Same `Arc<SckFrameSlot>` thread-safety invariant.
unsafe impl Sync for IwrSckStreamDelegate {}

struct ActiveSckStream {
    target: SckCaptureTarget,
    stream: SendRetained,
    _output: Retained<IwrSckStreamOutput>,
    _delegate: Retained<IwrSckStreamDelegate>,
    _queue: DispatchQueueGuard,
    slot: Arc<SckFrameSlot>,
    applied_curtain_epoch: u64,
    applied_curtain_ids: Vec<u32>,
    curtain_sync: Arc<CurtainSync>,
}

impl Drop for ActiveSckStream {
    fn drop(&mut self) {
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let done_cb = Arc::clone(&done);
        let block = RcBlock::new(move |_err: *mut NSError| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                *lock(&done_cb.0) = true;
                done_cb.1.notify_all();
            }));
        });
        // SAFETY: [Category 8 — FFI] `self.stream.0` is an active `SCStream`.
        unsafe {
            let _: () = msg_send![&*self.stream.0, stopCaptureWithCompletionHandler: &*block];
        }
        let _ = done
            .1
            .wait_timeout_while(lock(&done.0), Duration::from_millis(500), |fin| !*fin);
    }
}

pub(super) struct MacosSckManager {
    active: Mutex<(Option<ActiveSckStream>, Option<Instant>)>,
    global_frame_seq: Arc<AtomicU64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_curtain_done(sync: &CurtainSync, epoch: u64, matched: bool, ok: bool) {
    let mut state = lock(sync);
    state.in_flight_since = None;
    state.completed = Some((epoch, matched, ok));
}

fn check_or_begin_curtain_sync(
    sync: &mut CurtainSyncState,
    applied_curtain_epoch: &mut u64,
    applied_curtain_ids: &mut Vec<u32>,
    curtain_epoch: u64,
    curtain_ids: &[u32],
    now: Instant,
) -> Result<bool, String> {
    if sync.retry_epoch != curtain_epoch {
        sync.retry_epoch = curtain_epoch;
        sync.unmatched_attempts = 0;
        sync.next_retry_at = None;
    }
    if let Some(started_at) = sync.in_flight_since {
        if now.saturating_duration_since(started_at) <= CURTAIN_SYNC_TIMEOUT {
            return Err("sck_filter_updating".to_string());
        }
        // ScreenCaptureKit dropped the completion callback (e.g. during display teardown);
        // clear the stale flag and apply bounded retry/backoff so capture proceeds normally.
        sync.in_flight_since = None;
        sync.unmatched_attempts = sync.unmatched_attempts.saturating_add(1);
        if sync.unmatched_attempts >= CURTAIN_SYNC_MAX_UNMATCHED_RETRIES {
            *applied_curtain_epoch = curtain_epoch;
            *applied_curtain_ids = curtain_ids.to_vec();
            sync.next_retry_at = None;
        } else {
            sync.next_retry_at = Some(now + CURTAIN_SYNC_RETRY_BACKOFF * sync.unmatched_attempts);
        }
        return Ok(false);
    }
    if let Some((done_epoch, all_matched, ok)) = sync.completed.take() {
        if done_epoch == curtain_epoch {
            if ok && (curtain_ids.is_empty() || all_matched) {
                *applied_curtain_epoch = done_epoch;
                *applied_curtain_ids = curtain_ids.to_vec();
                sync.unmatched_attempts = 0;
                sync.next_retry_at = None;
                return Ok(false);
            }
            sync.unmatched_attempts = sync.unmatched_attempts.saturating_add(1);
            if sync.unmatched_attempts >= CURTAIN_SYNC_MAX_UNMATCHED_RETRIES {
                // Bounded retry cap reached (e.g. `NSWindowSharingNone` window omitted by
                // `SCShareableContent`): accept this epoch so SCK never spins in
                // `sck_filter_updating` or downgrades zero-copy H.264.
                *applied_curtain_epoch = done_epoch;
                *applied_curtain_ids = curtain_ids.to_vec();
                sync.next_retry_at = None;
            } else {
                sync.next_retry_at =
                    Some(now + CURTAIN_SYNC_RETRY_BACKOFF * sync.unmatched_attempts);
            }
            return Ok(false);
        }
    }
    if *applied_curtain_ids == curtain_ids {
        // Curtain changes on OTHER displays (e.g. physical monitor while streaming a virtual
        // display) do not affect this display's SCContentFilter.
        *applied_curtain_epoch = curtain_epoch;
        sync.unmatched_attempts = 0;
        sync.next_retry_at = None;
        return Ok(false);
    }
    if sync.next_retry_at.is_some_and(|until| now < until) {
        return Ok(false);
    }
    sync.in_flight_since = Some(now);
    sync.next_retry_at = None;
    Ok(true)
}

impl MacosSckManager {
    pub(super) fn new() -> Self {
        Self {
            active: Mutex::new((None, None)),
            global_frame_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(super) fn capture_native_into(
        &self,
        target: SckCaptureTarget,
        last_seq: Option<&mut u64>,
    ) -> Result<NativeCaptureOutcome, String> {
        if !screen_capture_permitted() {
            return Err("macos_screen_permission_denied".to_string());
        }
        if target.width == 0 || target.height == 0 {
            return Err("sck_zero_dimensions".to_string());
        }

        let cooldown = Duration::from_secs(2);
        let mut mgr = lock(&self.active);
        let matches_target = matches!(
            mgr.0,
            Some(ref s) if s.target.cg_id == target.cg_id
        );
        if !matches_target {
            mgr.0 = None;
            if mgr.1.is_some_and(|until| Instant::now() < until) {
                return Err("sck_start_cooldown".to_string());
            }
            match start_sck_stream(target, Arc::clone(&self.global_frame_seq)) {
                Ok(stream) => *mgr = (Some(stream), None),
                Err(err) => {
                    mgr.1 = Some(Instant::now() + cooldown);
                    return Err(err);
                }
            }
        }

        let Some(ref mut stream) = mgr.0 else {
            return Err("sck_stream_missing".to_string());
        };
        sync_mid_session_updates(stream, target)?;

        let mut slot = lock(&stream.slot.state);
        if !slot.has_frame && !slot.stream_failed {
            slot = stream
                .slot
                .cv
                .wait_timeout_while(slot, Duration::from_millis(4), |s| {
                    !s.has_frame && !s.stream_failed
                })
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if slot.stream_failed {
            drop(slot);
            *mgr = (None, Some(Instant::now() + cooldown));
            return Err("sck_stream_failed".to_string());
        }
        if !slot.has_frame {
            return Err("sck_no_frame_yet".to_string());
        }
        let seq = slot.frame_seq;
        if let Some(seq_ref) = last_seq {
            if *seq_ref != 0 && seq == *seq_ref {
                return Ok(NativeCaptureOutcome::Unchanged);
            }
            let Some(pixel_buffer) = slot.latest_pb.clone() else {
                return Err("sck_no_frame_yet".to_string());
            };
            *seq_ref = seq;
            let width = pixel_buffer.width();
            let height = pixel_buffer.height();
            return Ok(NativeCaptureOutcome::Captured(NativePixelFrame {
                width,
                height,
                seq,
                pixel_buffer,
            }));
        }
        let Some(pixel_buffer) = slot.latest_pb.clone() else {
            return Err("sck_no_frame_yet".to_string());
        };
        let width = pixel_buffer.width();
        let height = pixel_buffer.height();
        Ok(NativeCaptureOutcome::Captured(NativePixelFrame {
            width,
            height,
            seq,
            pixel_buffer,
        }))
    }

    pub(super) fn capture_into(
        &self,
        target: SckCaptureTarget,
        last_seq: Option<&mut u64>,
        out: &mut RawRgbaFrame,
    ) -> Result<CaptureFrameStatus, String> {
        // Clone the retained CVPixelBuffer under lock (~50ns) and release all SCK locks
        // before running the SIMD BGRA->RGBA readback into `out`.
        match self.capture_native_into(target, last_seq)? {
            NativeCaptureOutcome::Unchanged => Ok(CaptureFrameStatus::Unchanged),
            NativeCaptureOutcome::Captured(native) => {
                native.copy_to_rgba(out)?;
                Ok(CaptureFrameStatus::Captured)
            }
            NativeCaptureOutcome::Unsupported => Err("sck_unsupported".to_string()),
        }
    }
}

fn fetch_initial_filter(cg_id: u32, curtain_ids: &[u32]) -> FilterResult {
    let slot: Arc<(Mutex<Option<FilterResult>>, Condvar)> =
        Arc::new((Mutex::new(None), Condvar::new()));
    let cb_slot = Arc::clone(&slot);
    request_content_filter(cg_id, curtain_ids.to_vec(), move |outcome| {
        *lock(&cb_slot.0) = Some(outcome);
        cb_slot.1.notify_all();
    })?;
    let (mut guard, _) = slot
        .1
        .wait_timeout_while(lock(&slot.0), Duration::from_millis(1500), |r| r.is_none())
        .unwrap_or_else(|e| e.into_inner());
    guard
        .take()
        .unwrap_or_else(|| Err("sck_shareable_timeout".to_string()))
}

fn start_sck_stream(
    target: SckCaptureTarget,
    global_frame_seq: Arc<AtomicU64>,
) -> Result<ActiveSckStream, String> {
    let (curtain_epoch, curtain_ids) = current_curtain_snapshot_for_display(target.cg_id);
    let (filter, all_curtain_matched) = fetch_initial_filter(target.cg_id, &curtain_ids)?;
    let cfg = build_stream_config(target)?;
    let stream_cls = sck_class("SCStream")?;
    let slot = Arc::new(SckFrameSlot::with_global_seq(global_frame_seq));
    let output = IwrSckStreamOutput::new(Arc::clone(&slot));
    let delegate = IwrSckStreamDelegate::new(Arc::clone(&slot));
    let queue = DispatchQueueGuard::create_serial(c"com.iwremote.sck")
        .ok_or_else(|| "sck_dispatch_queue_failed".to_string())?;

    // SAFETY: [Category 8 — FFI] `IwrSckStreamDelegate` inherits `NSObject` and stays retained on `ActiveSckStream`.
    let delegate_any_obj: &AnyObject =
        unsafe { &*Retained::as_ptr(&delegate).cast::<AnyObject>() };

    // SAFETY: [Category 8 — FFI] `SCStream` init matches verified SDK selectors and encodings.
    let stream: Option<Retained<AnyObject>> = unsafe {
        let alloc = msg_send_id![stream_cls, alloc];
        msg_send_id![alloc, initWithFilter: &*filter.0, configuration: &*cfg, delegate: Some(delegate_any_obj)]
    };
    let stream = stream.ok_or_else(|| "sck_stream_init_nil".to_string())?;
    let mut ns_err: Option<Retained<NSError>> = None;
    // SAFETY: [Category 8 — FFI] `output` implements `stream:didOutputSampleBuffer:ofType:`.
    let added: bool = unsafe {
        msg_send![&*stream, addStreamOutput: &*output, type: 0isize, sampleHandlerQueue: queue.as_objc_ref(), error: &mut ns_err]
    };
    if !added {
        let msg = ns_err.map_or_else(
            || "addStreamOutput failed".to_string(),
            |e| e.localizedDescription().to_string(),
        );
        return Err(format!("sck_add_output_failed: {msg}"));
    }

    let start_slot = Arc::clone(&slot);
    let start_block = RcBlock::new(move |err_ptr: *mut NSError| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if !err_ptr.is_null() {
                lock(&start_slot.state).stream_failed = true;
                start_slot.cv.notify_all();
            }
        }));
    });
    // SAFETY: [Category 8 — FFI] `start_block` matches `startCaptureWithCompletionHandler:` (`@?`).
    unsafe {
        let _: () = msg_send![&*stream, startCaptureWithCompletionHandler: &*start_block];
    }

    let (state, _) = slot
        .cv
        .wait_timeout_while(lock(&slot.state), Duration::from_millis(80), |s| {
            !s.has_frame && !s.stream_failed
        })
        .unwrap_or_else(|e| e.into_inner());
    if state.stream_failed {
        return Err("sck_start_failed".to_string());
    }
    drop(state);

    let initial_matched = curtain_ids.is_empty() || all_curtain_matched;
    let initial_sync_state = if initial_matched {
        CurtainSyncState::default()
    } else {
        CurtainSyncState {
            in_flight_since: None,
            completed: None,
            retry_epoch: curtain_epoch,
            unmatched_attempts: 1,
            next_retry_at: Some(Instant::now() + CURTAIN_SYNC_RETRY_BACKOFF),
        }
    };

    Ok(ActiveSckStream {
        target,
        stream: SendRetained(stream),
        _output: output,
        _delegate: delegate,
        _queue: queue,
        slot,
        applied_curtain_epoch: if initial_matched {
            curtain_epoch
        } else {
            curtain_epoch.wrapping_sub(1)
        },
        applied_curtain_ids: if initial_matched {
            curtain_ids
        } else {
            Vec::new()
        },
        curtain_sync: Arc::new(Mutex::new(initial_sync_state)),
    })
}

fn sync_mid_session_updates(
    stream: &mut ActiveSckStream,
    target: SckCaptureTarget,
) -> Result<(), String> {
    if target.width != stream.target.width
        || target.height != stream.target.height
        || target.include_cursor != stream.target.include_cursor
        || target.max_fps != stream.target.max_fps
    {
        let cfg = build_stream_config(target)?;
        let upd_slot = Arc::clone(&stream.slot);
        let update_block = RcBlock::new(move |err_ptr: *mut NSError| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if !err_ptr.is_null() {
                    lock(&upd_slot.state).stream_failed = true;
                    upd_slot.cv.notify_all();
                }
            }));
        });
        // SAFETY: [Category 8 — FFI] `stream.stream.0` is an active `SCStream`.
        unsafe {
            let _: () = msg_send![&*stream.stream.0, updateConfiguration: &*cfg, completionHandler: &*update_block];
        }
        stream.target.width = target.width;
        stream.target.height = target.height;
        stream.target.include_cursor = target.include_cursor;
        stream.target.max_fps = target.max_fps;
    }

    let (curtain_epoch, curtain_ids) = current_curtain_snapshot_for_display(stream.target.cg_id);
    if curtain_epoch == stream.applied_curtain_epoch {
        return Ok(());
    }
    let should_start = {
        let mut sync = lock(&stream.curtain_sync);
        check_or_begin_curtain_sync(
            &mut sync,
            &mut stream.applied_curtain_epoch,
            &mut stream.applied_curtain_ids,
            curtain_epoch,
            &curtain_ids,
            Instant::now(),
        )?
    };
    if !should_start {
        return Ok(());
    }
    let stream_ref = SendRetained(stream.stream.0.clone());
    let sync_cb = Arc::clone(&stream.curtain_sync);
    let slot_cb = Arc::clone(&stream.slot);
    if request_content_filter(stream.target.cg_id, curtain_ids, move |res| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Ok((filter, all_matched)) = res else {
                return set_curtain_done(&sync_cb, curtain_epoch, false, false);
            };
            let sync_done = Arc::clone(&sync_cb);
            let slot_done = Arc::clone(&slot_cb);
            let update_block = RcBlock::new(move |upd_err: *mut NSError| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if upd_err.is_null() && all_matched {
                        lock(&slot_done.state).has_frame = false;
                    }
                    set_curtain_done(&sync_done, curtain_epoch, all_matched, upd_err.is_null());
                }));
            });
            // SAFETY: [Category 8 — FFI] `stream_ref.0` and `filter.0` are valid retained SCK objects.
            unsafe {
                let _: () = msg_send![&*stream_ref.0, updateContentFilter: &*filter.0, completionHandler: &*update_block];
            }
        }));
    })
    .is_err()
    {
        set_curtain_done(&stream.curtain_sync, curtain_epoch, false, false);
    }
    Err("sck_filter_updating".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn sck_stream_delegate_did_stop_marks_slot_failed() {
        let slot = Arc::new(SckFrameSlot::default());
        let delegate = IwrSckStreamDelegate::new(Arc::clone(&slot));
        let dummy_stream: Retained<AnyObject> = unsafe { msg_send_id![NSObject::class(), new] };
        assert!(!lock(&slot.state).stream_failed);

        // SAFETY: Invokes `stream:didStopWithError:` directly on `IwrSckStreamDelegate`.
        unsafe {
            let _: () = msg_send![&*delegate, stream: &*dummy_stream, didStopWithError: null_mut::<NSError>()];
        }
        assert!(lock(&slot.state).stream_failed);
    }

    #[test]
    fn curtain_sync_clears_stale_in_flight_flag_after_deadline() {
        let mut state = CurtainSyncState::default();
        let mut applied_epoch = 0u64;
        let mut applied_ids: Vec<u32> = Vec::new();
        let t0 = Instant::now();

        // Initiates in-flight sync
        assert_eq!(
            check_or_begin_curtain_sync(
                &mut state,
                &mut applied_epoch,
                &mut applied_ids,
                1,
                &[42],
                t0,
            ),
            Ok(true)
        );
        assert!(state.in_flight_since.is_some());

        // Within 2s deadline -> still updating
        assert_eq!(
            check_or_begin_curtain_sync(
                &mut state,
                &mut applied_epoch,
                &mut applied_ids,
                1,
                &[42],
                t0 + Duration::from_millis(1500),
            ),
            Err("sck_filter_updating".to_string())
        );

        // Past 2s deadline -> clears stale flag and proceeds normally
        assert_eq!(
            check_or_begin_curtain_sync(
                &mut state,
                &mut applied_epoch,
                &mut applied_ids,
                1,
                &[42],
                t0 + Duration::from_secs(3),
            ),
            Ok(false)
        );
        assert!(state.in_flight_since.is_none());
    }

    #[test]
    fn curtain_sync_skips_filter_update_when_target_display_ids_unchanged() {
        let mut state = CurtainSyncState::default();
        let mut applied_epoch = 0u64;
        let mut applied_ids: Vec<u32> = Vec::new();
        let t0 = Instant::now();

        // Curtain enabled on another display -> this display still has empty curtain_ids.
        assert_eq!(
            check_or_begin_curtain_sync(
                &mut state,
                &mut applied_epoch,
                &mut applied_ids,
                5,
                &[],
                t0,
            ),
            Ok(false)
        );
        assert_eq!(applied_epoch, 5);
        assert!(applied_ids.is_empty());
        assert!(state.in_flight_since.is_none());
    }

    #[test]
    fn curtain_sync_bounds_unmatched_retries_and_resets_on_new_epoch() {
        let mut state = CurtainSyncState::default();
        let mut applied_epoch = 0u64;
        let mut applied_ids: Vec<u32> = Vec::new();
        let mut now = Instant::now();

        for attempt in 1..=CURTAIN_SYNC_MAX_UNMATCHED_RETRIES {
            assert_eq!(
                check_or_begin_curtain_sync(
                    &mut state,
                    &mut applied_epoch,
                    &mut applied_ids,
                    1,
                    &[99],
                    now,
                ),
                Ok(true),
                "attempt {attempt} should dispatch SCK filter query"
            );
            // Simulate SCShareableContent completion with all_matched = false.
            state.in_flight_since = None;
            state.completed = Some((1, false, true));
            assert_eq!(
                check_or_begin_curtain_sync(
                    &mut state,
                    &mut applied_epoch,
                    &mut applied_ids,
                    1,
                    &[99],
                    now + Duration::from_millis(5),
                ),
                Ok(false)
            );
            if attempt < CURTAIN_SYNC_MAX_UNMATCHED_RETRIES {
                assert_ne!(applied_epoch, 1, "should not give up before retry cap");
                // During backoff window, do not dispatch again or return Err.
                assert_eq!(
                    check_or_begin_curtain_sync(
                        &mut state,
                        &mut applied_epoch,
                        &mut applied_ids,
                        1,
                        &[99],
                        now + Duration::from_millis(10),
                    ),
                    Ok(false)
                );
                now += Duration::from_secs(1);
            }
        }

        // After hitting retry cap, epoch is accepted so SCK never spins in `sck_filter_updating`.
        assert_eq!(applied_epoch, 1);
        assert_eq!(applied_ids, vec![99]);

        // A newer epoch with different curtain IDs resets retry state and starts fresh.
        now += Duration::from_secs(1);
        assert_eq!(
            check_or_begin_curtain_sync(
                &mut state,
                &mut applied_epoch,
                &mut applied_ids,
                2,
                &[100],
                now,
            ),
            Ok(true)
        );
        assert_eq!(state.retry_epoch, 2);
        assert_eq!(state.unmatched_attempts, 0);
    }
}
