use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use iwr_protocol::{VideoTileRect, VIDEO_CODEC_PNG};

use crate::encode::encode_subrect_png;
use crate::jpeg::encode_subrect_jpeg;
use crate::RawRgbaFrame;

const PARALLEL_STRIP_PIXEL_THRESHOLD: u32 = 262_144;
const MAX_TILE_WORKERS: usize = 16;
const MIN_STRIP_ROWS: u32 = 64;

#[derive(Clone, Copy)]
pub(crate) struct TileEncodeTask {
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
    pub(crate) codec: u8,
}

fn max_workers_cap() -> usize {
    static CAP: OnceLock<usize> = OnceLock::new();
    *CAP.get_or_init(|| {
        std::thread::available_parallelism()
            .map(NonZeroUsize::get)
            .unwrap_or(4)
            .clamp(1, MAX_TILE_WORKERS)
    })
}

#[cfg(test)]
pub(crate) fn push_rect_with_strips(
    out: &mut Vec<TileEncodeTask>,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    codec: u8,
) {
    push_rect_with_strips_capped(out, x, y, w, h, codec, None);
}

pub(crate) fn push_rect_with_strips_capped(
    out: &mut Vec<TileEncodeTask>,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    codec: u8,
    max_strips: Option<usize>,
) {
    if w.saturating_mul(h) >= PARALLEL_STRIP_PIXEL_THRESHOLD && h >= MIN_STRIP_ROWS {
        let worker_cap = max_workers_cap();
        let effective_cap = max_strips.map_or(worker_cap, |limit| limit.clamp(1, worker_cap));
        let target_strips = u32::try_from(effective_cap).unwrap_or(4).max(1);
        let step = ((h.div_ceil(target_strips) + 15) & !15).max(MIN_STRIP_ROWS);
        let mut cur_y = 0u32;
        while cur_y < h {
            let remaining = h - cur_y;
            let sh = if remaining <= step || remaining - step < MIN_STRIP_ROWS {
                remaining
            } else {
                step
            };
            out.push(TileEncodeTask {
                x,
                y: y + cur_y,
                w,
                h: sh,
                codec,
            });
            cur_y += sh;
        }
    } else {
        out.push(TileEncodeTask { x, y, w, h, codec });
    }
}

pub(crate) fn tile_worker_count(task_count: usize) -> usize {
    task_count.min(max_workers_cap()).max(1)
}

fn encode_single_task(
    frame: &RawRgbaFrame,
    task: TileEncodeTask,
    jpeg_quality: u8,
    scratch: &mut Vec<u8>,
) -> Result<VideoTileRect, String> {
    let bytes = if task.codec == VIDEO_CODEC_PNG {
        encode_subrect_png(frame, task.x, task.y, task.w, task.h, scratch)?
    } else {
        encode_subrect_jpeg(frame, task.x, task.y, task.w, task.h, jpeg_quality, scratch)?
    };
    let x = u16::try_from(task.x).map_err(|_| format!("tile x {} exceeds u16::MAX", task.x))?;
    let y = u16::try_from(task.y).map_err(|_| format!("tile y {} exceeds u16::MAX", task.y))?;
    let w = u16::try_from(task.w).map_err(|_| format!("tile w {} exceeds u16::MAX", task.w))?;
    let h = u16::try_from(task.h).map_err(|_| format!("tile h {} exceeds u16::MAX", task.h))?;
    Ok(VideoTileRect {
        x,
        y,
        w,
        h,
        codec: task.codec,
        bytes,
    })
}

struct BatchContext<'a> {
    frame: &'a RawRgbaFrame,
    tasks: &'a [TileEncodeTask],
    order: &'a [usize],
    jpeg_quality: u8,
    next_order_idx: AtomicUsize,
    slots: Vec<Mutex<Option<Result<VideoTileRect, String>>>>,
}

#[derive(Clone, Copy)]
struct BatchRef {
    ptr: *const (),
    gen: u64,
    workers_limit: usize,
}

// SAFETY: `BatchRef` points to a stack-allocated `BatchContext` whose lifetime is extended across
// worker threads via `BatchGuard::drop`, which blocks until `active_workers == 0`.
unsafe impl Send for BatchRef {}
// SAFETY: `BatchContext` only exposes `Sync` primitives (`&RawRgbaFrame`, `&[TileEncodeTask]`,
// `&[usize]`, `AtomicUsize`, and `Vec<Mutex<_>>`).
unsafe impl Sync for BatchRef {}

struct PoolState {
    gen: u64,
    current: Option<BatchRef>,
    active_workers: usize,
}

struct PoolInner {
    state: Mutex<PoolState>,
    work_cv: Condvar,
    done_cv: Condvar,
}

struct TileWorkerPool {
    submit_lock: Mutex<()>,
    inner: &'static PoolInner,
}

struct WorkerActiveGuard<'a>(&'a PoolInner);

impl Drop for WorkerActiveGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.active_workers = guard.active_workers.saturating_sub(1);
        if guard.active_workers == 0 {
            self.0.done_cv.notify_all();
        }
    }
}

struct BatchGuard<'a>(&'a PoolInner);

impl Drop for BatchGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.current = None;
        while guard.active_workers > 0 {
            guard = self
                .0
                .done_cv
                .wait(guard)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn run_batch_tasks(batch: &BatchContext<'_>, scratch: &mut Vec<u8>) {
    loop {
        let order_idx = batch.next_order_idx.fetch_add(1, Ordering::Relaxed);
        if order_idx >= batch.order.len() {
            break;
        }
        let task_idx = batch.order[order_idx];
        let res = encode_single_task(
            batch.frame,
            batch.tasks[task_idx],
            batch.jpeg_quality,
            scratch,
        );
        let mut slot = batch.slots[task_idx]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = Some(res);
    }
}

fn global_tile_pool() -> &'static TileWorkerPool {
    static POOL: OnceLock<TileWorkerPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let inner: &'static PoolInner = Box::leak(Box::new(PoolInner {
            state: Mutex::new(PoolState {
                gen: 0,
                current: None,
                active_workers: 0,
            }),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
        }));
        let bg_workers = max_workers_cap().saturating_sub(1);
        for worker_id in 0..bg_workers {
            let _ = std::thread::Builder::new()
                .name(format!("iwr-tile-enc-{worker_id}"))
                .spawn(move || {
                    let mut scratch = Vec::new();
                    let mut last_gen = 0u64;
                    loop {
                        let batch_ref = {
                            let mut guard = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                            loop {
                                if let Some(b) = guard.current {
                                    if b.gen != last_gen && worker_id < b.workers_limit {
                                        guard.active_workers =
                                            guard.active_workers.saturating_add(1);
                                        last_gen = b.gen;
                                        break b;
                                    }
                                }
                                guard = inner
                                    .work_cv
                                    .wait(guard)
                                    .unwrap_or_else(|e| e.into_inner());
                            }
                        };
                        let _active = WorkerActiveGuard(inner);
                        // SAFETY: `BatchGuard` on the submitting thread keeps `BatchContext` alive
                        // until `active_workers` returns to 0 inside `_active` drop.
                        let batch = unsafe { &*batch_ref.ptr.cast::<BatchContext<'_>>() };
                        run_batch_tasks(batch, &mut scratch);
                    }
                });
        }
        TileWorkerPool {
            submit_lock: Mutex::new(()),
            inner,
        }
    })
}

pub(crate) fn encode_tile_tasks(
    frame: &RawRgbaFrame,
    tasks: &[TileEncodeTask],
    jpeg_quality: u8,
    worker_scratches: &mut Vec<Vec<u8>>,
) -> Result<Vec<VideoTileRect>, String> {
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    if worker_scratches.is_empty() {
        worker_scratches.push(Vec::new());
    }
    let worker_count = tile_worker_count(tasks.len());
    if tasks.len() == 1 || worker_count <= 1 {
        let mut out = Vec::with_capacity(tasks.len());
        for &task in tasks {
            out.push(encode_single_task(
                frame,
                task,
                jpeg_quality,
                &mut worker_scratches[0],
            )?);
        }
        return Ok(out);
    }

    // Balance work by pixels (largest rects scheduled first, stolen dynamically).
    let mut order: Vec<usize> = (0..tasks.len()).collect();
    order.sort_by(|&a, &b| {
        let pa = u64::from(tasks[a].w) * u64::from(tasks[a].h);
        let pb = u64::from(tasks[b].w) * u64::from(tasks[b].h);
        pb.cmp(&pa).then_with(|| a.cmp(&b))
    });

    let mut slots = Vec::with_capacity(tasks.len());
    slots.resize_with(tasks.len(), || Mutex::new(None));

    let batch = BatchContext {
        frame,
        tasks,
        order: &order,
        jpeg_quality,
        next_order_idx: AtomicUsize::new(0),
        slots,
    };

    let pool = global_tile_pool();
    let _submit_guard = pool.submit_lock.lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut state = pool.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        state.gen = state.gen.wrapping_add(1).max(1);
        state.current = Some(BatchRef {
            ptr: (&raw const batch).cast(),
            gen: state.gen,
            workers_limit: worker_count.saturating_sub(1),
        });
    }
    {
        let _batch_guard = BatchGuard(pool.inner);
        pool.inner.work_cv.notify_all();
        run_batch_tasks(&batch, &mut worker_scratches[0]);
    }

    batch
        .slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .unwrap_or_else(|| Err("parallel tile worker dropped slot".to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::render_synthetic_rgba;

    #[test]
    fn tile_worker_count_respects_parallelism_bounds() {
        let host_cap = std::thread::available_parallelism()
            .map(NonZeroUsize::get)
            .unwrap_or(4)
            .clamp(1, MAX_TILE_WORKERS);
        assert_eq!(tile_worker_count(0), 1);
        assert_eq!(tile_worker_count(1), 1);
        assert_eq!(tile_worker_count(32), host_cap);
        assert!((1..=MAX_TILE_WORKERS).contains(&tile_worker_count(32)));
    }

    #[test]
    fn push_rect_with_strips_splits_large_frames_into_mcu_aligned_strips() {
        let mut tasks = Vec::new();
        push_rect_with_strips(&mut tasks, 0, 0, 2420, 1668, iwr_protocol::VIDEO_CODEC_JPEG);
        let expected_cap = max_workers_cap();
        if expected_cap >= 2 {
            assert!(
                tasks.len() >= 2 && tasks.len() <= expected_cap + 1,
                "expected ~{} strips, got {}",
                expected_cap,
                tasks.len()
            );
        }
        let mut covered_y = 0u32;
        for (idx, t) in tasks.iter().enumerate() {
            assert_eq!(t.x, 0);
            assert_eq!(t.w, 2420);
            assert_eq!(t.y, covered_y);
            assert!(t.h >= MIN_STRIP_ROWS, "strip {idx} height {} < 64", t.h);
            if idx + 1 < tasks.len() {
                assert_eq!(t.h % 16, 0, "strip {idx} height {} not MCU-aligned", t.h);
            }
            covered_y += t.h;
        }
        assert_eq!(covered_y, 1668);
    }

    #[test]
    fn persistent_pool_produces_deterministic_output_in_task_order() {
        let frame = render_synthetic_rgba(1280, 720, 3);
        let mut tasks = Vec::new();
        push_rect_with_strips(&mut tasks, 0, 0, 1280, 720, iwr_protocol::VIDEO_CODEC_JPEG);
        let mut scratches = Vec::new();
        let first = encode_tile_tasks(&frame, &tasks, 80, &mut scratches).expect("first pass");
        let second = encode_tile_tasks(&frame, &tasks, 80, &mut scratches).expect("second pass");
        assert_eq!(first.len(), tasks.len());
        assert_eq!(first, second);
        for (rect, task) in first.iter().zip(tasks.iter()) {
            assert_eq!(
                (u32::from(rect.x), u32::from(rect.y), u32::from(rect.w), u32::from(rect.h)),
                (task.x, task.y, task.w, task.h)
            );
        }
    }

    #[test]
    fn push_rect_with_strips_capped_bounds_strip_count_and_covers_full_height() {
        let mut tasks = Vec::new();
        push_rect_with_strips_capped(
            &mut tasks,
            0,
            0,
            2420,
            1668,
            iwr_protocol::VIDEO_CODEC_JPEG,
            Some(4),
        );
        assert!(!tasks.is_empty());
        assert!(
            tasks.len() <= 4,
            "capped strips must not exceed 4, got {}",
            tasks.len()
        );
        let mut covered_y = 0u32;
        for t in &tasks {
            assert_eq!(t.x, 0);
            assert_eq!(t.w, 2420);
            assert_eq!(t.y, covered_y);
            covered_y += t.h;
        }
        assert_eq!(covered_y, 1668);
    }
}
