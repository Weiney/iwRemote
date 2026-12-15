use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use iwr_protocol::RemoteCursorShape;
use objc2::rc::{autoreleasepool, Retained};
use objc2::{msg_send, msg_send_id, sel, ClassType};
use objc2_app_kit::NSCursor;

const CURSOR_POLL_THROTTLE: Duration = Duration::from_millis(25);

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGCursorIsVisible() -> u32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CursorMetrics(i32, i32, i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CursorSignature {
    shape: RemoteCursorShape,
    metrics: CursorMetrics,
    tiff_len: usize,
    tiff_fnv64: u64,
}

pub(super) struct MacosCursorTracker {
    state: Mutex<(Option<Instant>, RemoteCursorShape)>,
}

impl MacosCursorTracker {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new((None, RemoteCursorShape::Default)),
        }
    }

    pub(super) fn query(&self) -> RemoteCursorShape {
        let now = Instant::now();
        {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .0
                .is_some_and(|t| now.saturating_duration_since(t) < CURSOR_POLL_THROTTLE)
            {
                return guard.1;
            }
        }
        let shape = query_live_cursor_shape();
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = (Some(now), shape);
        shape
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn cursor_metrics(cursor: &NSCursor) -> CursorMetrics {
    // SAFETY: [Category 8 — FFI] `cursor` is a valid `NSCursor` inside an autoreleasepool.
    unsafe {
        let (s, h) = (cursor.image().size(), cursor.hotSpot());
        let q = |v: f64| (v * 10.0).round() as i32;
        CursorMetrics(q(s.width), q(s.height), q(h.x), q(h.y))
    }
}

fn cursor_tiff_sig(cursor: &NSCursor) -> Option<(usize, u64)> {
    // SAFETY: [Category 8 — FFI] `TIFFRepresentation` returns `Option<Retained<NSData>>` in pool.
    unsafe {
        let data = cursor.image().TIFFRepresentation()?;
        let bytes = data.bytes();
        Some((bytes.len(), fnv1a64(bytes)))
    }
}

fn build_standard_cursor_signatures() -> Option<Vec<CursorSignature>> {
    let cls = NSCursor::class();
    let specs = [
        (RemoteCursorShape::Default, sel!(arrowCursor)),
        (RemoteCursorShape::Text, sel!(IBeamCursor)),
        (RemoteCursorShape::Pointer, sel!(pointingHandCursor)),
        (RemoteCursorShape::Crosshair, sel!(crosshairCursor)),
        (RemoteCursorShape::Grab, sel!(openHandCursor)),
        (RemoteCursorShape::Grabbing, sel!(closedHandCursor)),
        (RemoteCursorShape::EwResize, sel!(resizeLeftRightCursor)),
        (RemoteCursorShape::NsResize, sel!(resizeUpDownCursor)),
        (
            RemoteCursorShape::NotAllowed,
            sel!(operationNotAllowedCursor),
        ),
    ];
    let mut out = Vec::with_capacity(specs.len());
    for (shape, selector) in specs {
        // SAFETY: [Category 8 — FFI] Zero-arg `NSCursor` class method; may return `nil` before NSApp init.
        let cursor: Option<Retained<NSCursor>> =
            unsafe { msg_send_id![cls, performSelector: selector] };
        let cursor = cursor?;
        let (tiff_len, tiff_fnv64) = cursor_tiff_sig(&cursor).unwrap_or((0, 0));
        out.push(CursorSignature {
            shape,
            metrics: cursor_metrics(&cursor),
            tiff_len,
            tiff_fnv64,
        });
    }
    Some(out)
}

fn standard_cursor_signatures() -> Option<&'static [CursorSignature]> {
    static SIGNATURES: OnceLock<Vec<CursorSignature>> = OnceLock::new();
    if let Some(sigs) = SIGNATURES.get() {
        return Some(sigs.as_slice());
    }
    let built = autoreleasepool(|_| build_standard_cursor_signatures())?;
    let _ = SIGNATURES.set(built);
    SIGNATURES.get().map(Vec::as_slice)
}

fn match_cursor_signature<F>(
    signatures: &[CursorSignature],
    metrics: CursorMetrics,
    lazy_tiff: F,
) -> RemoteCursorShape
where
    F: FnOnce() -> Option<(usize, u64)>,
{
    let mut matches = signatures.iter().filter(|s| s.metrics == metrics);
    let Some(first) = matches.next() else {
        return RemoteCursorShape::Default;
    };
    if matches.next().is_none() {
        return first.shape;
    }
    let Some((len, hash)) = lazy_tiff() else {
        return RemoteCursorShape::Default;
    };
    signatures
        .iter()
        .find(|s| s.metrics == metrics && s.tiff_len == len && s.tiff_fnv64 == hash)
        .map_or(RemoteCursorShape::Default, |s| s.shape)
}

fn query_live_cursor_shape() -> RemoteCursorShape {
    autoreleasepool(|_| {
        // SAFETY: [Category 8 — FFI] `CGCursorIsVisible` takes no arguments.
        if unsafe { CGCursorIsVisible() } == 0 {
            return RemoteCursorShape::Default;
        }
        let Some(sigs) = standard_cursor_signatures() else {
            return RemoteCursorShape::Default;
        };
        let cls = NSCursor::class();
        // SAFETY: [Category 8 — FFI] Guards `currentSystemCursor` with `+respondsToSelector:`.
        let current: Option<Retained<NSCursor>> = unsafe {
            if msg_send![cls, respondsToSelector: sel!(currentSystemCursor)] {
                NSCursor::currentSystemCursor().or_else(|| msg_send_id![cls, currentCursor])
            } else {
                msg_send_id![cls, currentCursor]
            }
        };
        let Some(current) = current else {
            return RemoteCursorShape::Default;
        };
        match_cursor_signature(sigs, cursor_metrics(&current), || cursor_tiff_sig(&current))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn mk(shape: RemoteCursorShape, w: i32, hx: i32, len: usize, hash: u64) -> CursorSignature {
        CursorSignature {
            shape,
            metrics: CursorMetrics(w, w, hx, hx),
            tiff_len: len,
            tiff_fnv64: hash,
        }
    }

    #[test]
    fn match_cursor_signature_matches_unique_breaks_ties_and_falls_back_to_default() {
        let sigs = vec![
            mk(RemoteCursorShape::Default, 240, 40, 100, 0x1111),
            mk(RemoteCursorShape::Grab, 240, 120, 200, 0x2222),
            mk(RemoteCursorShape::Grabbing, 240, 120, 204, 0x3333),
            mk(RemoteCursorShape::Text, 160, 80, 150, 0x4444),
        ];
        let tiff_called = Cell::new(false);
        assert_eq!(
            match_cursor_signature(&sigs, sigs[3].metrics, || {
                tiff_called.set(true);
                None
            }),
            RemoteCursorShape::Text
        );
        assert!(!tiff_called.get());
        assert_eq!(
            match_cursor_signature(&sigs, sigs[1].metrics, || Some((204, 0x3333))),
            RemoteCursorShape::Grabbing
        );
        assert_eq!(
            match_cursor_signature(&sigs, CursorMetrics(999, 999, 0, 0), || None),
            RemoteCursorShape::Default
        );
    }

    #[test]
    fn macos_cursor_tracker_builds_standard_signatures_and_queries_cleanly() {
        autoreleasepool(|_| {
            if let Some(sigs) = standard_cursor_signatures() {
                assert_eq!(sigs.len(), 9);
            }
            let _ = MacosCursorTracker::new().query();
        });
    }
}
