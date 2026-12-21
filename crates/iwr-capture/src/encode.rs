use std::time::{Duration, Instant};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use iwr_protocol::{
    CodecPreference, QualityPreset, QualitySettings, TiledVideoPayload, MAX_TILED_VIDEO_RECTS,
    TILE_FLAG_KEYFRAME, TILE_FLAG_LOSSLESS_SETTLE, VIDEO_CODEC_JPEG, VIDEO_CODEC_PNG,
    VIDEO_CODEC_TILED,
};

use crate::tile_pool::{encode_tile_tasks, push_rect_with_strips_capped, TileEncodeTask};
use crate::RawRgbaFrame;

pub use crate::jpeg::encode_subrect_jpeg;
pub use crate::quality::{
    jpeg_quality_for_settings, streaming_jpeg_quality, target_fps_for_settings,
};

pub const TILE_SIZE: u32 = 64;
const SMALL_LOSSLESS_PIXEL_THRESHOLD: u64 = 180_000;
const LOSSLESS_SETTLE_DELAY: Duration = Duration::from_millis(120);
const MAX_SETTLE_TILES_PER_PASS: usize = 600;
const MAX_SETTLE_PIXELS_PER_PASS: u64 = 600_000;
const MAX_BG_SETTLE_TILES_PER_MOTION_FRAME: usize = 180;
const HIGH_MEGAPIXEL_THRESHOLD: u64 = 3_200_000;
const HIGH_MEGAPIXEL_LARGE_MOTION_PIXELS: u64 = 500_000;
// Stay below jpeg.rs's CHROMA_444_QUALITY_THRESHOLD (85) on large Retina
// keyframes / heavy motion so Tiled fallback stays on fast 4:2:0 subsampling.
const HIGH_MEGAPIXEL_FAST_JPEG_QUALITY: u8 = 84;

#[derive(Clone, Copy)]
struct SettleBudget {
    small_lossless_px: u64,
    settle_delay: Duration,
    max_settle_per_pass: usize,
    max_bg_settle_per_motion: usize,
}

const fn settle_budget_for_frame(total_pixels: u64) -> SettleBudget {
    if total_pixels > HIGH_MEGAPIXEL_THRESHOLD {
        SettleBudget {
            small_lossless_px: 49_152,
            settle_delay: Duration::from_millis(220),
            max_settle_per_pass: 120,
            max_bg_settle_per_motion: 0,
        }
    } else {
        SettleBudget {
            small_lossless_px: SMALL_LOSSLESS_PIXEL_THRESHOLD,
            settle_delay: LOSSLESS_SETTLE_DELAY,
            max_settle_per_pass: MAX_SETTLE_TILES_PER_PASS,
            max_bg_settle_per_motion: MAX_BG_SETTLE_TILES_PER_MOTION_FRAME,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub codec: u8,
    pub width: u16,
    pub height: u16,
    pub bytes: Vec<u8>,
    pub hash64: u64,
    pub is_lossless_settle: bool,
}

pub(crate) fn validate_rgba_frame(frame: &RawRgbaFrame) -> Result<(u16, u16), String> {
    if frame.width == 0 || frame.height == 0 {
        return Err("frame dimensions must be non-zero".to_string());
    }
    let w16 = u16::try_from(frame.width)
        .map_err(|_| format!("frame width {} exceeds u16::MAX", frame.width))?;
    let h16 = u16::try_from(frame.height)
        .map_err(|_| format!("frame height {} exceeds u16::MAX", frame.height))?;
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "frame buffer size overflow".to_string())?;
    if frame.rgba.len() != expected {
        return Err(format!(
            "frame rgba length mismatch: expected {expected} bytes, got {}",
            frame.rgba.len()
        ));
    }
    Ok((w16, h16))
}

fn extract_subrect_rgb(
    frame: &RawRgbaFrame,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgb_scratch: &mut Vec<u8>,
) -> Result<(), String> {
    let _ = validate_rgba_frame(frame)?;
    if w == 0 || h == 0 || x.saturating_add(w) > frame.width || y.saturating_add(h) > frame.height {
        return Err(format!(
            "subrect ({x}, {y}, {w}x{h}) out of bounds for {}x{}",
            frame.width, frame.height
        ));
    }

    let rgb_len = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| "subrect RGB buffer size overflow".to_string())?;
    rgb_scratch.resize(rgb_len, 0);

    let frame_stride = (frame.width as usize) * 4;
    let row_bytes_src = (w as usize) * 4;
    let row_bytes_dst = (w as usize) * 3;
    let x_off = (x as usize) * 4;

    if x == 0 && w == frame.width {
        let src_start = (y as usize) * frame_stride;
        let src_slice = &frame.rgba[src_start..src_start + (h as usize) * row_bytes_src];
        for (s, d) in src_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgb_scratch.as_chunks_mut::<3>().0.iter_mut())
        {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
        }
    } else {
        for row in 0..(h as usize) {
            let src_start = ((y as usize) + row) * frame_stride + x_off;
            let src_row = &frame.rgba[src_start..src_start + row_bytes_src];
            let dst_start = row * row_bytes_dst;
            let dst_row = &mut rgb_scratch[dst_start..dst_start + row_bytes_dst];
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
            {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
            }
        }
    }
    Ok(())
}

pub fn encode_subrect_png(
    frame: &RawRgbaFrame,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    rgb_scratch: &mut Vec<u8>,
) -> Result<Vec<u8>, String> {
    extract_subrect_rgb(frame, x, y, w, h, rgb_scratch)?;
    let pixel_count = (w as usize) * (h as usize);
    let mut out = Vec::with_capacity((pixel_count / 2).max(1024));
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    encoder
        .write_image(rgb_scratch, w, h, ExtendedColorType::Rgb8)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(out)
}

pub fn compute_frame_hash64(frame: &RawRgbaFrame) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    hash = (hash ^ u64::from(frame.width)).wrapping_mul(FNV_PRIME);
    hash = (hash ^ u64::from(frame.height)).wrapping_mul(FNV_PRIME);

    let (chunks, remainder) = frame.rgba.as_chunks::<8>();
    for &chunk in chunks {
        let word = u64::from_le_bytes(chunk);
        hash = (hash ^ word).wrapping_mul(FNV_PRIME);
    }
    for &rem in remainder {
        hash = (hash ^ u64::from(rem)).wrapping_mul(FNV_PRIME);
    }
    hash ^ (hash >> 32)
}

pub fn encode_jpeg_frame_with_hash(
    frame: &RawRgbaFrame,
    quality: u8,
    hash64: u64,
) -> Result<EncodedFrame, String> {
    let (width, height) = validate_rgba_frame(frame)?;
    let mut rgb = Vec::new();
    let out = encode_subrect_jpeg(frame, 0, 0, frame.width, frame.height, quality, &mut rgb)?;

    Ok(EncodedFrame {
        codec: VIDEO_CODEC_JPEG,
        width,
        height,
        bytes: out,
        hash64,
        is_lossless_settle: false,
    })
}

pub fn encode_jpeg_frame(frame: &RawRgbaFrame, quality: u8) -> Result<EncodedFrame, String> {
    let _ = validate_rgba_frame(frame)?;
    encode_jpeg_frame_with_hash(frame, quality, compute_frame_hash64(frame))
}

pub fn encode_lossless_png(frame: &RawRgbaFrame) -> Result<Vec<u8>, String> {
    let _ = validate_rgba_frame(frame)?;
    let mut rgb = Vec::new();
    encode_subrect_png(frame, 0, 0, frame.width, frame.height, &mut rgb)
}

pub fn encode_png_frame_with_hash(
    frame: &RawRgbaFrame,
    hash64: u64,
) -> Result<EncodedFrame, String> {
    let (width, height) = validate_rgba_frame(frame)?;
    let bytes = encode_lossless_png(frame)?;
    Ok(EncodedFrame {
        codec: VIDEO_CODEC_PNG,
        width,
        height,
        bytes,
        hash64,
        is_lossless_settle: false,
    })
}

pub fn encode_png_frame(frame: &RawRgbaFrame) -> Result<EncodedFrame, String> {
    let _ = validate_rgba_frame(frame)?;
    encode_png_frame_with_hash(frame, compute_frame_hash64(frame))
}

fn compute_tile_hash64(frame: &RawRgbaFrame, tx: u32, ty: u32, tw: u32, th: u32) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    let frame_stride = (frame.width as usize) * 4;
    let x_off = (tx as usize) * 4;
    let row_bytes = (tw as usize) * 4;
    for row in 0..(th as usize) {
        let start = ((ty as usize) + row) * frame_stride + x_off;
        let row_slice = &frame.rgba[start..start + row_bytes];
        let (chunks, remainder) = row_slice.as_chunks::<8>();
        for &chunk in chunks {
            hash = (hash ^ u64::from_le_bytes(chunk)).wrapping_mul(FNV_PRIME);
        }
        for &rem in remainder {
            hash = (hash ^ u64::from(rem)).wrapping_mul(FNV_PRIME);
        }
    }
    hash ^ (hash >> 32)
}

fn combine_tile_hashes(width: u32, height: u32, tile_hashes: &[u64]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    hash = (hash ^ u64::from(width)).wrapping_mul(FNV_PRIME);
    hash = (hash ^ u64::from(height)).wrapping_mul(FNV_PRIME);
    for &th in tile_hashes {
        hash = (hash ^ th).wrapping_mul(FNV_PRIME);
    }
    hash ^ (hash >> 32)
}

#[derive(Clone, Copy)]
struct TileGridRect {
    col_start: usize,
    col_end: usize,
    row_start: usize,
    row_end: usize,
}

fn merge_tile_mask_to_rects(mask: &[bool], cols: usize, rows: usize) -> Vec<TileGridRect> {
    let mut active: Vec<TileGridRect> = Vec::new();
    let mut finished: Vec<TileGridRect> = Vec::new();

    for row in 0..rows {
        let row_base = row * cols;
        let mut row_runs: Vec<(usize, usize)> = Vec::new();
        let mut col = 0;
        while col < cols {
            if mask[row_base + col] {
                let start = col;
                while col < cols && mask[row_base + col] {
                    col += 1;
                }
                row_runs.push((start, col));
            } else {
                col += 1;
            }
        }

        let mut next_active: Vec<TileGridRect> = Vec::with_capacity(row_runs.len());
        let mut active_idx = 0usize;
        for (c_start, c_end) in row_runs {
            while active_idx < active.len() && active[active_idx].col_start < c_start {
                finished.push(active[active_idx]);
                active_idx += 1;
            }
            if active_idx < active.len()
                && active[active_idx].col_start == c_start
                && active[active_idx].col_end == c_end
            {
                let mut extended = active[active_idx];
                extended.row_end = row + 1;
                next_active.push(extended);
                active_idx += 1;
            } else {
                next_active.push(TileGridRect {
                    col_start: c_start,
                    col_end: c_end,
                    row_start: row,
                    row_end: row + 1,
                });
            }
        }
        while active_idx < active.len() {
            finished.push(active[active_idx]);
            active_idx += 1;
        }
        active = next_active;
    }

    finished.extend(active);
    finished
}

fn grid_rect_to_pixels(rect: TileGridRect, frame_w: u32, frame_h: u32) -> (u32, u32, u32, u32) {
    let x = (rect.col_start as u32) * TILE_SIZE;
    let y = (rect.row_start as u32) * TILE_SIZE;
    let x2 = ((rect.col_end as u32) * TILE_SIZE).min(frame_w);
    let y2 = ((rect.row_end as u32) * TILE_SIZE).min(frame_h);
    (x, y, x2 - x, y2 - y)
}

pub struct TiledStreamEncoder {
    width: u32,
    height: u32,
    cols: usize,
    rows: usize,
    tile_hashes: Vec<u64>,
    tile_lossy_since: Vec<Option<Instant>>,
    tile_mask: Vec<bool>,
    settle_mask: Vec<bool>,
    worker_scratches: Vec<Vec<u8>>,
    tasks_scratch: Vec<TileEncodeTask>,
    pixel_rects_scratch: Vec<(u32, u32, u32, u32)>,
    rect_tasks_scratch: Vec<TileEncodeTask>,
    last_task_count: usize,
    max_strips_per_rect: Option<usize>,
}

impl Default for TiledStreamEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl TiledStreamEncoder {
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            cols: 0,
            rows: 0,
            tile_hashes: Vec::new(),
            tile_lossy_since: Vec::new(),
            tile_mask: Vec::new(),
            settle_mask: Vec::new(),
            worker_scratches: Vec::new(),
            tasks_scratch: Vec::new(),
            pixel_rects_scratch: Vec::new(),
            rect_tasks_scratch: Vec::new(),
            last_task_count: 0,
            max_strips_per_rect: None,
        }
    }

    pub fn set_max_strips_per_rect(&mut self, max_strips: Option<usize>) {
        self.max_strips_per_rect = max_strips.map(|n| n.max(1));
    }

    pub fn last_task_count(&self) -> usize {
        self.last_task_count
    }

    pub fn reset(&mut self) {
        self.width = 0;
        self.height = 0;
        self.cols = 0;
        self.rows = 0;
        self.tile_hashes.clear();
        self.tile_lossy_since.clear();
        self.tile_mask.clear();
        self.settle_mask.clear();
        self.tasks_scratch.clear();
        self.pixel_rects_scratch.clear();
        self.rect_tasks_scratch.clear();
        self.last_task_count = 0;
    }

    pub fn has_pending_lossless_settle(&self) -> bool {
        self.tile_lossy_since.iter().any(Option::is_some)
    }

    pub fn encode_next(
        &mut self,
        frame: &RawRgbaFrame,
        settings: &QualitySettings,
        force_keyframe: bool,
        allow_lossless_settle: bool,
        now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        self.encode_next_with_max_quality(
            frame,
            settings,
            force_keyframe,
            allow_lossless_settle,
            None,
            now,
        )
    }

    pub fn encode_next_with_max_quality(
        &mut self,
        frame: &RawRgbaFrame,
        settings: &QualitySettings,
        force_keyframe: bool,
        allow_lossless_settle: bool,
        max_jpeg_quality: Option<u8>,
        now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        self.encode_next_with_options(
            frame,
            settings,
            force_keyframe,
            allow_lossless_settle,
            allow_lossless_settle,
            max_jpeg_quality,
            now,
        )
    }

    pub fn encode_settle_pass(
        &mut self,
        frame: &RawRgbaFrame,
        settings: &QualitySettings,
        allow_lossless_settle: bool,
        now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        self.last_task_count = 0;
        if !allow_lossless_settle || !self.has_pending_lossless_settle() {
            return Ok(None);
        }
        let (w16, h16) = validate_rgba_frame(frame)?;
        if frame.width != self.width || frame.height != self.height {
            return Ok(None);
        }
        let total_pixels = u64::from(frame.width) * u64::from(frame.height);
        let budget = settle_budget_for_frame(total_pixels);
        let jpeg_quality = streaming_jpeg_quality(settings);
        self.encode_idle_settle_pass(frame, w16, h16, budget, jpeg_quality, now)
    }

    fn encode_idle_settle_pass(
        &mut self,
        frame: &RawRgbaFrame,
        w16: u16,
        h16: u16,
        budget: SettleBudget,
        jpeg_quality: u8,
        now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        let total_tiles = self.cols * self.rows;
        self.tile_mask.resize(total_tiles, false);
        self.tile_mask.fill(false);
        let mut settle_count = 0usize;
        let mut settle_px = 0u64;
        for row in 0..self.rows {
            let ty = (row as u32) * TILE_SIZE;
            let th = TILE_SIZE.min(frame.height - ty);
            let row_base = row * self.cols;
            for col in 0..self.cols {
                let idx = row_base + col;
                let Some(t) = self.tile_lossy_since[idx] else {
                    continue;
                };
                if now.saturating_duration_since(t) < budget.settle_delay {
                    continue;
                }
                let tx = (col as u32) * TILE_SIZE;
                let tw = TILE_SIZE.min(frame.width - tx);
                let tile_px = u64::from(tw) * u64::from(th);
                if settle_count > 0
                    && (settle_px.saturating_add(tile_px) > MAX_SETTLE_PIXELS_PER_PASS
                        || settle_count >= budget.max_settle_per_pass)
                {
                    break;
                }
                self.tile_lossy_since[idx] = None;
                self.tile_mask[idx] = true;
                settle_count += 1;
                settle_px = settle_px.saturating_add(tile_px);
                if settle_count >= budget.max_settle_per_pass
                    || settle_px >= MAX_SETTLE_PIXELS_PER_PASS
                {
                    break;
                }
            }
            if settle_count >= budget.max_settle_per_pass
                || settle_px >= MAX_SETTLE_PIXELS_PER_PASS
            {
                break;
            }
        }

        if settle_count == 0 {
            return Ok(None);
        }

        let grid_rects = merge_tile_mask_to_rects(&self.tile_mask, self.cols, self.rows);
        self.tasks_scratch.clear();
        for gr in grid_rects {
            let (rx, ry, rw, rh) = grid_rect_to_pixels(gr, frame.width, frame.height);
            push_rect_with_strips_capped(
                &mut self.tasks_scratch,
                rx,
                ry,
                rw,
                rh,
                VIDEO_CODEC_PNG,
                self.max_strips_per_rect,
            );
        }
        if self.tasks_scratch.len() > MAX_TILED_VIDEO_RECTS {
            self.tasks_scratch.truncate(MAX_TILED_VIDEO_RECTS);
        }
        self.last_task_count = self.tasks_scratch.len();
        let tiles = encode_tile_tasks(
            frame,
            &self.tasks_scratch,
            jpeg_quality,
            &mut self.worker_scratches,
        )?;
        let payload = TiledVideoPayload {
            flags: TILE_FLAG_LOSSLESS_SETTLE,
            tiles,
        };
        let hash64 = combine_tile_hashes(frame.width, frame.height, &self.tile_hashes);
        Ok(Some(EncodedFrame {
            codec: VIDEO_CODEC_TILED,
            width: w16,
            height: h16,
            bytes: payload.encode(),
            hash64,
            is_lossless_settle: true,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode_next_with_options(
        &mut self,
        frame: &RawRgbaFrame,
        settings: &QualitySettings,
        force_keyframe: bool,
        allow_lossless_settle: bool,
        allow_settle_pass: bool,
        max_jpeg_quality: Option<u8>,
        now: Instant,
    ) -> Result<Option<EncodedFrame>, String> {
        self.last_task_count = 0;
        let (w16, h16) = validate_rgba_frame(frame)?;
        let total_pixels = u64::from(frame.width) * u64::from(frame.height);
        let budget = settle_budget_for_frame(total_pixels);
        let base_quality = streaming_jpeg_quality(settings);
        let jpeg_quality = match max_jpeg_quality {
            Some(cap) => base_quality.min(cap.clamp(1, 100)),
            None => base_quality,
        };

        if force_keyframe || frame.width != self.width || frame.height != self.height {
            self.width = frame.width;
            self.height = frame.height;
            self.cols = (frame.width as usize).div_ceil(TILE_SIZE as usize);
            self.rows = (frame.height as usize).div_ceil(TILE_SIZE as usize);
            let total_tiles = self.cols * self.rows;

            self.tile_hashes.resize(total_tiles, 0);
            for row in 0..self.rows {
                let ty = (row as u32) * TILE_SIZE;
                let th = TILE_SIZE.min(frame.height - ty);
                for col in 0..self.cols {
                    let tx = (col as u32) * TILE_SIZE;
                    let tw = TILE_SIZE.min(frame.width - tx);
                    self.tile_hashes[row * self.cols + col] =
                        compute_tile_hash64(frame, tx, ty, tw, th);
                }
            }

            let codec = if settings.codec == CodecPreference::Png {
                VIDEO_CODEC_PNG
            } else {
                VIDEO_CODEC_JPEG
            };
            let lossy_ts = if codec == VIDEO_CODEC_JPEG && allow_lossless_settle {
                Some(now)
            } else {
                None
            };
            self.tile_lossy_since.clear();
            self.tile_lossy_since.resize(total_tiles, lossy_ts);
            self.tile_mask.resize(total_tiles, false);
            self.settle_mask.resize(total_tiles, false);

            self.tasks_scratch.clear();
            push_rect_with_strips_capped(
                &mut self.tasks_scratch,
                0,
                0,
                frame.width,
                frame.height,
                codec,
                self.max_strips_per_rect,
            );
            self.last_task_count = self.tasks_scratch.len();
            let keyframe_jpeg_quality = if total_pixels > HIGH_MEGAPIXEL_THRESHOLD {
                jpeg_quality.min(HIGH_MEGAPIXEL_FAST_JPEG_QUALITY)
            } else {
                jpeg_quality
            };
            let tiles = encode_tile_tasks(
                frame,
                &self.tasks_scratch,
                keyframe_jpeg_quality,
                &mut self.worker_scratches,
            )?;
            let payload = TiledVideoPayload {
                flags: TILE_FLAG_KEYFRAME,
                tiles,
            };
            let hash64 = combine_tile_hashes(frame.width, frame.height, &self.tile_hashes);
            return Ok(Some(EncodedFrame {
                codec: VIDEO_CODEC_TILED,
                width: w16,
                height: h16,
                bytes: payload.encode(),
                hash64,
                is_lossless_settle: false,
            }));
        }

        let total_tiles = self.cols * self.rows;
        self.tile_mask.resize(total_tiles, false);
        let mut dirty_count = 0usize;

        for row in 0..self.rows {
            let ty = (row as u32) * TILE_SIZE;
            let th = TILE_SIZE.min(frame.height - ty);
            let row_base = row * self.cols;
            for col in 0..self.cols {
                let tx = (col as u32) * TILE_SIZE;
                let tw = TILE_SIZE.min(frame.width - tx);
                let idx = row_base + col;
                let new_hash = compute_tile_hash64(frame, tx, ty, tw, th);
                if new_hash != self.tile_hashes[idx] {
                    self.tile_hashes[idx] = new_hash;
                    self.tile_mask[idx] = true;
                    dirty_count += 1;
                } else {
                    self.tile_mask[idx] = false;
                }
            }
        }

        if dirty_count > 0 {
            let full_screen_fallback = dirty_count * 100 > total_tiles * 65;
            let grid_rects = if full_screen_fallback {
                vec![TileGridRect {
                    col_start: 0,
                    col_end: self.cols,
                    row_start: 0,
                    row_end: self.rows,
                }]
            } else {
                merge_tile_mask_to_rects(&self.tile_mask, self.cols, self.rows)
            };

            self.pixel_rects_scratch.clear();
            let mut dirty_pixels = 0u64;
            for &gr in &grid_rects {
                let pr = grid_rect_to_pixels(gr, frame.width, frame.height);
                dirty_pixels += u64::from(pr.2) * u64::from(pr.3);
                self.pixel_rects_scratch.push(pr);
            }

            self.tasks_scratch.clear();
            for &(rx, ry, rw, rh) in &self.pixel_rects_scratch {
                push_rect_with_strips_capped(
                    &mut self.tasks_scratch,
                    rx,
                    ry,
                    rw,
                    rh,
                    VIDEO_CODEC_JPEG,
                    self.max_strips_per_rect,
                );
            }
            if self.tasks_scratch.len() > MAX_TILED_VIDEO_RECTS {
                self.tasks_scratch.clear();
                push_rect_with_strips_capped(
                    &mut self.tasks_scratch,
                    0,
                    0,
                    frame.width,
                    frame.height,
                    VIDEO_CODEC_JPEG,
                    self.max_strips_per_rect,
                );
                dirty_pixels = u64::from(frame.width) * u64::from(frame.height);
            }

            let use_png = settings.codec == CodecPreference::Png
                || (allow_lossless_settle
                    && settings.preset != QualityPreset::Smooth
                    && dirty_pixels <= budget.small_lossless_px);
            let dirty_codec = if use_png {
                VIDEO_CODEC_PNG
            } else {
                VIDEO_CODEC_JPEG
            };
            for task in &mut self.tasks_scratch {
                task.codec = dirty_codec;
            }
            let lossy_ts = if !use_png && allow_lossless_settle {
                Some(now)
            } else {
                None
            };

            if full_screen_fallback
                || (self.tasks_scratch.len() <= 4 && dirty_pixels == total_pixels)
            {
                self.tile_lossy_since.fill(lossy_ts);
            } else {
                for &gr in &grid_rects {
                    for r in gr.row_start..gr.row_end {
                        let row_base = r * self.cols;
                        for c in gr.col_start..gr.col_end {
                            self.tile_lossy_since[row_base + c] = lossy_ts;
                        }
                    }
                }
            }

            // Mixed-mode progressive background lossless settle: while part of the screen
            // is continuously animating, still settle stationary tiles that have aged >= settle_delay.
            if allow_lossless_settle
                && budget.max_bg_settle_per_motion > 0
                && !full_screen_fallback
                && dirty_pixels <= total_pixels / 2
            {
                self.settle_mask.resize(total_tiles, false);
                self.settle_mask.fill(false);
                let mut bg_settle_count = 0usize;
                for idx in 0..total_tiles {
                    if self.tile_mask[idx] {
                        continue;
                    }
                    if let Some(t) = self.tile_lossy_since[idx] {
                        if now.saturating_duration_since(t) >= budget.settle_delay {
                            self.settle_mask[idx] = true;
                            bg_settle_count += 1;
                            if bg_settle_count >= budget.max_bg_settle_per_motion {
                                break;
                            }
                        }
                    }
                }

                if bg_settle_count > 0 {
                    let settle_rects =
                        merge_tile_mask_to_rects(&self.settle_mask, self.cols, self.rows);
                    for gr in settle_rects {
                        let (rx, ry, rw, rh) = grid_rect_to_pixels(gr, frame.width, frame.height);
                        self.rect_tasks_scratch.clear();
                        push_rect_with_strips_capped(
                            &mut self.rect_tasks_scratch,
                            rx,
                            ry,
                            rw,
                            rh,
                            VIDEO_CODEC_PNG,
                            self.max_strips_per_rect,
                        );
                        if self.tasks_scratch.len() + self.rect_tasks_scratch.len()
                            > MAX_TILED_VIDEO_RECTS
                        {
                            break;
                        }
                        self.tasks_scratch
                            .extend_from_slice(&self.rect_tasks_scratch);
                        for r in gr.row_start..gr.row_end {
                            let row_base = r * self.cols;
                            for c in gr.col_start..gr.col_end {
                                self.tile_lossy_since[row_base + c] = None;
                            }
                        }
                    }
                }
            }

            self.last_task_count = self.tasks_scratch.len();
            let motion_jpeg_quality = if total_pixels > HIGH_MEGAPIXEL_THRESHOLD
                && (full_screen_fallback || dirty_pixels > HIGH_MEGAPIXEL_LARGE_MOTION_PIXELS)
            {
                jpeg_quality.min(HIGH_MEGAPIXEL_FAST_JPEG_QUALITY)
            } else {
                jpeg_quality
            };
            let tiles = encode_tile_tasks(
                frame,
                &self.tasks_scratch,
                motion_jpeg_quality,
                &mut self.worker_scratches,
            )?;
            let payload = TiledVideoPayload { flags: 0, tiles };
            let hash64 = combine_tile_hashes(frame.width, frame.height, &self.tile_hashes);
            return Ok(Some(EncodedFrame {
                codec: VIDEO_CODEC_TILED,
                width: w16,
                height: h16,
                bytes: payload.encode(),
                hash64,
                is_lossless_settle: false,
            }));
        }

        if allow_lossless_settle && allow_settle_pass {
            return self.encode_idle_settle_pass(frame, w16, h16, budget, jpeg_quality, now);
        }

        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic::render_synthetic_rgba;

    #[test]
    fn encode_png_frame_sets_png_codec_dimensions_header_and_hash() {
        let mut rgba = vec![0u8; 4 * 3 * 4];
        for (idx, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = (idx * 20) as u8;
            px[1] = (idx * 10) as u8;
            px[2] = 0x80;
            px[3] = 0xff;
        }
        let frame = RawRgbaFrame {
            width: 4,
            height: 3,
            rgba,
        };
        let encoded = encode_png_frame(&frame).expect("encode_png_frame succeeds");
        assert_eq!(encoded.codec, VIDEO_CODEC_PNG);
        assert_eq!(encoded.width, 4);
        assert_eq!(encoded.height, 3);
        assert_eq!(encoded.hash64, compute_frame_hash64(&frame));
        assert!(encoded.bytes.len() > 33);
        assert_eq!(
            &encoded.bytes[0..8],
            &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]
        );
        assert_eq!(&encoded.bytes[12..16], b"IHDR");
        assert_eq!(
            u32::from_be_bytes(encoded.bytes[16..20].try_into().unwrap()),
            4
        );
        assert_eq!(
            u32::from_be_bytes(encoded.bytes[20..24].try_into().unwrap()),
            3
        );
    }

    #[test]
    fn validate_rgba_frame_rejects_invalid_dimensions_and_mismatched_buffers() {
        let zero_w = RawRgbaFrame {
            width: 0,
            height: 16,
            rgba: Vec::new(),
        };
        assert!(validate_rgba_frame(&zero_w)
            .unwrap_err()
            .contains("non-zero"));

        let zero_h = RawRgbaFrame {
            width: 16,
            height: 0,
            rgba: Vec::new(),
        };
        assert!(validate_rgba_frame(&zero_h)
            .unwrap_err()
            .contains("non-zero"));

        let wide = RawRgbaFrame {
            width: u32::from(u16::MAX) + 1,
            height: 1,
            rgba: Vec::new(),
        };
        assert!(validate_rgba_frame(&wide)
            .unwrap_err()
            .contains("exceeds u16::MAX"));

        let tall = RawRgbaFrame {
            width: 1,
            height: u32::from(u16::MAX) + 1,
            rgba: Vec::new(),
        };
        assert!(validate_rgba_frame(&tall)
            .unwrap_err()
            .contains("exceeds u16::MAX"));

        let short_buf = RawRgbaFrame {
            width: 4,
            height: 4,
            rgba: vec![0u8; 4 * 4 * 4 - 1],
        };
        assert!(validate_rgba_frame(&short_buf)
            .unwrap_err()
            .contains("length mismatch"));
        assert!(encode_jpeg_frame(&short_buf, 75).is_err());
        assert!(encode_lossless_png(&short_buf).is_err());
        assert!(encode_png_frame(&short_buf).is_err());

        let long_buf = RawRgbaFrame {
            width: 2,
            height: 2,
            rgba: vec![0u8; 2 * 2 * 4 + 4],
        };
        assert!(validate_rgba_frame(&long_buf)
            .unwrap_err()
            .contains("length mismatch"));

        let valid = RawRgbaFrame {
            width: 2,
            height: 3,
            rgba: vec![255u8; 2 * 3 * 4],
        };
        assert_eq!(validate_rgba_frame(&valid), Ok((2, 3)));
    }

    fn apply_tiled_payload_to_canvas(
        canvas: &mut [u8],
        canvas_w: u32,
        payload: &TiledVideoPayload,
    ) {
        for tile in &payload.tiles {
            let decoded = image::load_from_memory(&tile.bytes)
                .expect("decode tile image")
                .to_rgba8();
            assert_eq!(decoded.width(), u32::from(tile.w));
            assert_eq!(decoded.height(), u32::from(tile.h));
            let raw = decoded.into_raw();
            for row in 0..usize::from(tile.h) {
                let src_start = row * usize::from(tile.w) * 4;
                let dst_start =
                    ((usize::from(tile.y) + row) * (canvas_w as usize) + usize::from(tile.x)) * 4;
                canvas[dst_start..dst_start + usize::from(tile.w) * 4]
                    .copy_from_slice(&raw[src_start..src_start + usize::from(tile.w) * 4]);
            }
        }
    }

    #[test]
    fn tiled_stream_encoder_keyframe_small_lossless_delta_and_lossless_settle_are_bit_exact() {
        let mut encoder = TiledStreamEncoder::new();
        let settings = QualitySettings {
            preset: QualityPreset::Balanced,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };
        assert_eq!(streaming_jpeg_quality(&settings), 80);
        assert_eq!(target_fps_for_settings(&settings), 60);

        let w = 1280u32;
        let h = 720u32;
        let mut frame = render_synthetic_rgba(w, h, 0);
        let mut canvas = vec![0u8; (w as usize) * (h as usize) * 4];
        let t0 = Instant::now();

        // 1. Keyframe on 1280x720 (>= 262,144 px) splits into parallel JPEG strips.
        let kf = encoder
            .encode_next(&frame, &settings, false, true, t0)
            .expect("keyframe ok")
            .expect("keyframe emitted");
        assert_eq!(kf.codec, VIDEO_CODEC_TILED);
        assert_eq!((kf.width, kf.height), (w as u16, h as u16));
        let kf_payload =
            TiledVideoPayload::decode(&kf.bytes, kf.width, kf.height).expect("decode kf payload");
        assert_eq!(kf_payload.flags, TILE_FLAG_KEYFRAME);
        assert!((1..=16).contains(&kf_payload.tiles.len()));
        assert!(kf_payload.tiles.iter().all(|t| t.codec == VIDEO_CODEC_JPEG));
        apply_tiled_payload_to_canvas(&mut canvas, w, &kf_payload);

        // 2. Small dirty region (within 1 tile) uses direct lossless PNG fast-path.
        let t1 = t0 + Duration::from_millis(20);
        for y in 130..150 {
            for x in 200..240 {
                let idx = ((y * w + x) * 4) as usize;
                frame.rgba[idx] = 250;
                frame.rgba[idx + 1] = 12;
                frame.rgba[idx + 2] = 99;
                frame.rgba[idx + 3] = 255;
            }
        }
        let delta = encoder
            .encode_next(&frame, &settings, false, true, t1)
            .expect("delta ok")
            .expect("delta emitted");
        let delta_payload = TiledVideoPayload::decode(&delta.bytes, delta.width, delta.height)
            .expect("decode delta");
        assert_eq!(delta_payload.flags, 0);
        assert_eq!(delta_payload.tiles.len(), 1);
        assert_eq!(delta_payload.tiles[0].codec, VIDEO_CODEC_PNG);
        assert_eq!(
            (delta_payload.tiles[0].x, delta_payload.tiles[0].y),
            (192, 128)
        );
        assert_eq!(
            (delta_payload.tiles[0].w, delta_payload.tiles[0].h),
            (64, 64)
        );
        apply_tiled_payload_to_canvas(&mut canvas, w, &delta_payload);

        // 3. Unchanged frame before 120ms returns None.
        let before_settle = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(100),
            )
            .expect("before settle ok");
        assert!(before_settle.is_none());

        // 4. Unchanged frame at +130ms emits TILE_FLAG_LOSSLESS_SETTLE lossless passes (<= 600k px each).
        while let Some(settle) = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(130),
            )
            .expect("settle ok")
        {
            let settle_payload =
                TiledVideoPayload::decode(&settle.bytes, settle.width, settle.height)
                    .expect("decode settle");
            assert_eq!(settle_payload.flags, TILE_FLAG_LOSSLESS_SETTLE);
            assert!(!settle_payload.tiles.is_empty());
            assert!(settle_payload
                .tiles
                .iter()
                .all(|t| t.codec == VIDEO_CODEC_PNG));
            let px: u64 = settle_payload
                .tiles
                .iter()
                .map(|t| u64::from(t.w) * u64::from(t.h))
                .sum();
            assert!(px <= MAX_SETTLE_PIXELS_PER_PASS);
            apply_tiled_payload_to_canvas(&mut canvas, w, &settle_payload);
        }

        // 5. After settle, subsequent unchanged frame returns None.
        let after_settle = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(200),
            )
            .expect("after settle ok");
        assert!(after_settle.is_none());

        // 6. Reconstructed RGBA canvas must be 100.0% bit-exact with source frame.
        assert_eq!(
            canvas, frame.rgba,
            "reconstructed tiled canvas must have 0 byte diff after lossless settle"
        );
    }

    #[test]
    fn tiled_stream_encoder_curves_large_motion_resolution_change_and_png_mode() {
        let smooth = QualitySettings {
            preset: QualityPreset::Smooth,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };
        let balanced = QualitySettings {
            preset: QualityPreset::Balanced,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };
        let hd = QualitySettings {
            preset: QualityPreset::Hd,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };
        let custom = QualitySettings {
            preset: QualityPreset::Custom,
            bitrate_kbps: Some(20_000),
            fps: Some(120),
            codec: CodecPreference::Auto,
        };
        assert_eq!(streaming_jpeg_quality(&smooth), 58);
        assert_eq!(streaming_jpeg_quality(&balanced), 80);
        assert_eq!(streaming_jpeg_quality(&hd), 92);
        assert_eq!(streaming_jpeg_quality(&custom), 88);
        assert_eq!(target_fps_for_settings(&smooth), 30);
        assert_eq!(target_fps_for_settings(&balanced), 60);
        assert_eq!(target_fps_for_settings(&hd), 60);
        assert_eq!(target_fps_for_settings(&custom), 120);
        assert_eq!(
            target_fps_for_settings(&QualitySettings {
                fps: Some(240),
                ..custom
            }),
            144
        );
        assert_eq!(
            target_fps_for_settings(&QualitySettings {
                fps: Some(10),
                ..custom
            }),
            15
        );

        let mut encoder = TiledStreamEncoder::new();
        let t0 = Instant::now();
        let f0 = render_synthetic_rgba(1280, 720, 0);
        let kf = encoder
            .encode_next(&f0, &balanced, false, true, t0)
            .unwrap()
            .unwrap();
        let kf_dec = TiledVideoPayload::decode(&kf.bytes, kf.width, kf.height).unwrap();
        assert_eq!(kf_dec.flags, TILE_FLAG_KEYFRAME);

        // Large motion (>65% dirty tiles) collapses into full-screen parallel JPEG strips.
        let mut f_big = f0.clone();
        for px in f_big.rgba.as_chunks_mut::<4>().0 {
            px[0] = px[0].wrapping_add(50);
            px[1] = px[1].wrapping_add(30);
        }
        let mut canvas = vec![0u8; 1280 * 720 * 4];
        let big = encoder
            .encode_next(
                &f_big,
                &balanced,
                false,
                true,
                t0 + Duration::from_millis(16),
            )
            .unwrap()
            .unwrap();
        let big_dec = TiledVideoPayload::decode(&big.bytes, big.width, big.height).unwrap();
        assert_eq!(big_dec.flags, 0);
        assert!((1..=16).contains(&big_dec.tiles.len()));
        assert!(big_dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_JPEG));
        apply_tiled_payload_to_canvas(&mut canvas, 1280, &big_dec);

        // Settle at +150ms paints all tiles lossless PNG across bounded <=600k px passes -> 0 byte diff.
        while let Some(settle) = encoder
            .encode_next(
                &f_big,
                &balanced,
                false,
                true,
                t0 + Duration::from_millis(150),
            )
            .unwrap()
        {
            let settle_dec =
                TiledVideoPayload::decode(&settle.bytes, settle.width, settle.height).unwrap();
            assert_eq!(settle_dec.flags, TILE_FLAG_LOSSLESS_SETTLE);
            assert!(settle_dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_PNG));
            apply_tiled_payload_to_canvas(&mut canvas, 1280, &settle_dec);
        }
        assert_eq!(canvas, f_big.rgba);

        // Resolution change triggers a new keyframe; CodecPreference::Png uses PNG directly.
        let png_settings = QualitySettings {
            codec: CodecPreference::Png,
            ..balanced
        };
        let f_resized = render_synthetic_rgba(640, 480, 1);
        let kf2 = encoder
            .encode_next(
                &f_resized,
                &png_settings,
                false,
                true,
                t0 + Duration::from_millis(200),
            )
            .unwrap()
            .unwrap();
        let kf2_dec = TiledVideoPayload::decode(&kf2.bytes, kf2.width, kf2.height).unwrap();
        assert_eq!(kf2_dec.flags, TILE_FLAG_KEYFRAME);
        assert!(kf2_dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_PNG));
        assert!(encoder
            .encode_next(
                &f_resized,
                &png_settings,
                false,
                true,
                t0 + Duration::from_millis(400)
            )
            .unwrap()
            .is_none());
    }

    #[test]
    fn tiled_stream_encoder_settles_static_upper_tiles_during_continuous_bottom_motion() {
        let mut encoder = TiledStreamEncoder::new();
        let settings = QualitySettings {
            preset: QualityPreset::Balanced,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };

        // 1920x1080 => 30 cols x 17 rows = 510 tiles.
        // Bottom 2 tile rows (rows 15..17, y = 960..1080, h = 120) = 1920 * 120 = 230,400 px
        // (> SMALL_LOSSLESS_PIXEL_THRESHOLD = 180,000, <= 50% of 2,073,600), 60 dirty tiles.
        // Upper 15 rows = 450 tiles -> progressively settled at <= 180 tiles/frame across 3 motion frames.
        let w = 1920u32;
        let h = 1080u32;
        let motion_y_start = 15 * TILE_SIZE; // 960
        let upper_tile_count = 15 * 30; // 450
        let mut frame = render_synthetic_rgba(w, h, 0);
        let mut canvas = vec![0u8; (w as usize) * (h as usize) * 4];
        let t0 = Instant::now();

        let kf = encoder
            .encode_next(&frame, &settings, false, true, t0)
            .unwrap()
            .unwrap();
        let kf_dec = TiledVideoPayload::decode(&kf.bytes, kf.width, kf.height).unwrap();
        assert_eq!(kf_dec.flags, TILE_FLAG_KEYFRAME);
        assert!(encoder.has_pending_lossless_settle());
        apply_tiled_payload_to_canvas(&mut canvas, w, &kf_dec);

        // Animate bottom rows every 20ms from +20ms to +100ms: no background settle yet (< 120ms).
        for step in 1..=5u64 {
            for y in motion_y_start..h {
                for x in 0..w {
                    let idx = ((y * w + x) * 4) as usize;
                    frame.rgba[idx] = ((x + step as u32 * 37) % 256) as u8;
                    frame.rgba[idx + 1] = ((y + step as u32 * 53) % 256) as u8;
                    frame.rgba[idx + 2] = ((step as u32 * 97) % 256) as u8;
                    frame.rgba[idx + 3] = 255;
                }
            }
            let enc = encoder
                .encode_next(
                    &frame,
                    &settings,
                    false,
                    true,
                    t0 + Duration::from_millis(step * 20),
                )
                .unwrap()
                .unwrap();
            let dec = TiledVideoPayload::decode(&enc.bytes, enc.width, enc.height).unwrap();
            assert_eq!(dec.flags, 0);
            assert!(
                dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_JPEG),
                "step {step} before 120ms should only contain JPEG motion rects"
            );
            apply_tiled_payload_to_canvas(&mut canvas, w, &dec);
        }

        // Continue animating bottom rows every 20ms at +120ms, +140ms, +160ms:
        // upper 450 static tiles must progressively settle to PNG alongside JPEG bottom motion!
        let mut total_bg_png_rects = 0usize;
        for step in 6..=8u64 {
            for y in motion_y_start..h {
                for x in 0..w {
                    let idx = ((y * w + x) * 4) as usize;
                    frame.rgba[idx] = ((x + step as u32 * 41) % 256) as u8;
                    frame.rgba[idx + 1] = ((y + step as u32 * 61) % 256) as u8;
                    frame.rgba[idx + 2] = ((step as u32 * 101) % 256) as u8;
                    frame.rgba[idx + 3] = 255;
                }
            }
            let enc = encoder
                .encode_next(
                    &frame,
                    &settings,
                    false,
                    true,
                    t0 + Duration::from_millis(step * 20),
                )
                .unwrap()
                .unwrap();
            let dec = TiledVideoPayload::decode(&enc.bytes, enc.width, enc.height).unwrap();
            assert_eq!(dec.flags, 0);
            let jpeg_cnt = dec
                .tiles
                .iter()
                .filter(|t| t.codec == VIDEO_CODEC_JPEG)
                .count();
            let png_cnt = dec
                .tiles
                .iter()
                .filter(|t| t.codec == VIDEO_CODEC_PNG)
                .count();
            assert!(jpeg_cnt > 0, "step {step} must contain JPEG motion rects");
            assert!(
                png_cnt > 0,
                "step {step} >= 120ms must contain PNG background settle rects alongside motion"
            );
            total_bg_png_rects += png_cnt;
            apply_tiled_payload_to_canvas(&mut canvas, w, &dec);
        }
        assert!(total_bg_png_rects >= 3);

        // All upper static tiles must now have no pending lossless settle and be 100% bit-exact!
        assert!(
            encoder.tile_lossy_since[..upper_tile_count]
                .iter()
                .all(Option::is_none),
            "all upper static tiles must finish lossless settle despite continuous bottom motion"
        );
        let upper_bytes = (motion_y_start as usize) * (w as usize) * 4;
        assert_eq!(
            &canvas[..upper_bytes],
            &frame.rgba[..upper_bytes],
            "upper static region must be 100% bit-exact while bottom keeps animating"
        );

        // Once bottom motion pauses for >= 120ms, remaining bottom tiles settle too and
        // has_pending_lossless_settle() becomes false.
        let final_settle = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(300),
            )
            .unwrap()
            .unwrap();
        let final_dec =
            TiledVideoPayload::decode(&final_settle.bytes, final_settle.width, final_settle.height)
                .unwrap();
        assert_eq!(final_dec.flags, TILE_FLAG_LOSSLESS_SETTLE);
        apply_tiled_payload_to_canvas(&mut canvas, w, &final_dec);
        assert!(!encoder.has_pending_lossless_settle());
        assert_eq!(canvas, frame.rgba);

        // reset() clears encoder state cleanly.
        let kf_again = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(320),
            )
            .unwrap();
        assert!(kf_again.is_none());
        encoder.reset();
        assert!(!encoder.has_pending_lossless_settle());
    }

    #[test]
    fn encode_next_with_max_quality_caps_jpeg_tile_payload_size() {
        let w = 640u32;
        let h = 480u32;
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut state = 0x1234_5678_9abc_def0u64;
        for px in rgba.as_chunks_mut::<4>().0.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            px[0] = (state & 0xff) as u8;
            px[1] = ((state >> 8) & 0xff) as u8;
            px[2] = ((state >> 16) & 0xff) as u8;
            px[3] = 255;
        }
        let noisy = RawRgbaFrame {
            width: w,
            height: h,
            rgba,
        };
        let hd = QualitySettings {
            preset: QualityPreset::Hd,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };
        let now = Instant::now();

        let mut uncapped_enc = TiledStreamEncoder::new();
        let uncapped = uncapped_enc
            .encode_next_with_max_quality(&noisy, &hd, true, false, None, now)
            .expect("uncapped encode ok")
            .expect("uncapped frame emitted");

        let mut capped_enc = TiledStreamEncoder::new();
        let capped = capped_enc
            .encode_next_with_max_quality(&noisy, &hd, true, false, Some(45), now)
            .expect("capped encode ok")
            .expect("capped frame emitted");

        let uncapped_dec =
            TiledVideoPayload::decode(&uncapped.bytes, uncapped.width, uncapped.height)
                .expect("decode uncapped");
        let capped_dec = TiledVideoPayload::decode(&capped.bytes, capped.width, capped.height)
            .expect("decode capped");
        assert!(uncapped_dec
            .tiles
            .iter()
            .all(|t| t.codec == VIDEO_CODEC_JPEG));
        assert!(capped_dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_JPEG));
        assert!(
            capped.bytes.len() < uncapped.bytes.len(),
            "max_jpeg_quality=Some(45) ({} bytes) must be smaller than HD q=92 ({} bytes)",
            capped.bytes.len(),
            uncapped.bytes.len()
        );
    }

    #[test]
    fn tiled_stream_encoder_uses_high_megapixel_settle_budgets() {
        let mut encoder = TiledStreamEncoder::new();
        let settings = QualitySettings {
            preset: QualityPreset::Balanced,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };
        let (w, h) = (2400u32, 1600u32); // 3,840,000 px > 3,200,000 px
        let mut frame = render_synthetic_rgba(w, h, 0);
        let t0 = Instant::now();

        let kf = encoder
            .encode_next(&frame, &settings, false, true, t0)
            .expect("keyframe ok")
            .expect("keyframe emitted");
        assert!(!kf.is_lossless_settle);

        // Dirty region of 16 tiles (1024x64 = 65,536 px): > 49,152 high-MP threshold, < 180,000 std threshold.
        for y in 0..64 {
            for x in 0..1024 {
                let idx = ((y * w + x) * 4) as usize;
                frame.rgba[idx] = frame.rgba[idx].wrapping_add(31);
                frame.rgba[idx + 1] = frame.rgba[idx + 1].wrapping_add(17);
            }
        }
        let motion = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(20),
            )
            .expect("motion ok")
            .expect("motion emitted");
        assert!(!motion.is_lossless_settle);
        let motion_dec =
            TiledVideoPayload::decode(&motion.bytes, motion.width, motion.height).unwrap();
        assert_eq!(motion_dec.flags, 0);
        assert!(motion_dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_JPEG));

        // Before 220ms settle delay (at +170ms, well past standard 120ms): no settle pass yet.
        assert!(encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(170),
            )
            .expect("before 220ms settle ok")
            .is_none());

        // At +240ms (>= 220ms): emits lossless settle pass capped at <= 320 tiles (<= 1,310,720 px).
        let settle = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(240),
            )
            .expect("settle ok")
            .expect("settle emitted");
        assert!(settle.is_lossless_settle);
        let settle_dec =
            TiledVideoPayload::decode(&settle.bytes, settle.width, settle.height).unwrap();
        assert_eq!(settle_dec.flags, TILE_FLAG_LOSSLESS_SETTLE);
        let settled_px: usize = settle_dec
            .tiles
            .iter()
            .map(|t| usize::from(t.w) * usize::from(t.h))
            .sum();
        assert!(settled_px > 0 && settled_px <= MAX_SETTLE_PIXELS_PER_PASS as usize);
        assert!(settled_px <= 120 * (TILE_SIZE as usize) * (TILE_SIZE as usize));
        assert!(encoder.has_pending_lossless_settle());

        // High-MP motion frames do not piggyback background PNG settle tiles, even after settle_delay.
        for y in 0..64 {
            for x in 0..1024 {
                let idx = ((y * w + x) * 4) as usize;
                frame.rgba[idx] = frame.rgba[idx].wrapping_add(11);
            }
        }
        let late_motion = encoder
            .encode_next(
                &frame,
                &settings,
                false,
                true,
                t0 + Duration::from_millis(500),
            )
            .expect("late motion ok")
            .expect("late motion emitted");
        let late_dec =
            TiledVideoPayload::decode(&late_motion.bytes, late_motion.width, late_motion.height)
                .unwrap();
        assert!(
            late_dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_JPEG),
            "high-MP motion frames must not piggyback PNG settle tiles"
        );
    }

    #[test]
    fn high_megapixel_keyframe_caps_jpeg_to_fast_420_under_high_custom_bitrate() {
        let mut encoder = TiledStreamEncoder::new();
        let ultra_custom = QualitySettings {
            preset: QualityPreset::Custom,
            bitrate_kbps: Some(40_000),
            fps: Some(60),
            codec: CodecPreference::Jpeg,
        };
        // streaming_jpeg_quality is >= 85 (4:4:4 territory), so high-MP keyframe cap must shrink payload.
        assert!(streaming_jpeg_quality(&ultra_custom) >= 85);

        let frame = render_synthetic_rgba(2400, 1600, 3);
        let kf = encoder
            .encode_next(&frame, &ultra_custom, true, false, Instant::now())
            .expect("high-MP keyframe ok")
            .expect("high-MP keyframe emitted");
        let dec = TiledVideoPayload::decode(&kf.bytes, kf.width, kf.height).unwrap();
        assert!(dec.tiles.iter().all(|t| t.codec == VIDEO_CODEC_JPEG));

        // Compare against explicit Q95 4:4:4 encoding of the same frame — fast 4:2:0 cap should be strictly smaller.
        let mut scratch = Vec::new();
        let full_444 =
            encode_subrect_jpeg(&frame, 0, 0, frame.width, frame.height, 95, &mut scratch)
                .unwrap();
        let tiled_jpeg_bytes: usize = dec.tiles.iter().map(|t| t.bytes.len()).sum();
        assert!(
            tiled_jpeg_bytes < full_444.len(),
            "expected fast 4:2:0 capped high-MP keyframe ({tiled_jpeg_bytes} B) < Q95 4:4:4 ({} B)",
            full_444.len()
        );
    }

    #[test]
    fn encode_settle_pass_settles_without_motion_and_allow_settle_pass_false_preserves_pending() {
        let mut encoder = TiledStreamEncoder::new();
        let settings = QualitySettings {
            preset: QualityPreset::Balanced,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        };
        let (w, h) = (1280u32, 720u32);
        let frame = render_synthetic_rgba(w, h, 0);
        let mut canvas = vec![0u8; (w as usize) * (h as usize) * 4];
        let t0 = Instant::now();

        let kf = encoder
            .encode_next_with_options(&frame, &settings, true, true, false, None, t0)
            .unwrap()
            .unwrap();
        let kf_dec = TiledVideoPayload::decode(&kf.bytes, kf.width, kf.height).unwrap();
        apply_tiled_payload_to_canvas(&mut canvas, w, &kf_dec);
        assert!(encoder.has_pending_lossless_settle());

        // When allow_settle_pass == false, idle tick does not emit settle, and pending tiles stay queued.
        assert!(encoder
            .encode_next_with_options(
                &frame,
                &settings,
                false,
                true,
                false,
                None,
                t0 + Duration::from_millis(150),
            )
            .unwrap()
            .is_none());
        assert!(encoder.has_pending_lossless_settle());

        // encode_settle_pass drains all pending tiles across <= 600k px passes.
        let mut passes = 0usize;
        while let Some(settle) = encoder
            .encode_settle_pass(&frame, &settings, true, t0 + Duration::from_millis(160))
            .unwrap()
        {
            passes += 1;
            let dec = TiledVideoPayload::decode(&settle.bytes, settle.width, settle.height).unwrap();
            let px: u64 = dec
                .tiles
                .iter()
                .map(|t| u64::from(t.w) * u64::from(t.h))
                .sum();
            assert!(px <= MAX_SETTLE_PIXELS_PER_PASS);
            apply_tiled_payload_to_canvas(&mut canvas, w, &dec);
        }
        assert!(passes >= 2);
        assert!(!encoder.has_pending_lossless_settle());
        assert_eq!(canvas, frame.rgba);
    }
}
