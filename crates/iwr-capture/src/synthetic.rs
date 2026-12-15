use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use iwr_protocol::DisplayInfo;

use crate::{CaptureBackend, RawRgbaFrame};

pub struct SyntheticCaptureBackend {
    displays: RwLock<Vec<DisplayInfo>>,
    animated: AtomicBool,
    frame_counter: AtomicU64,
    started_at: Instant,
    freeze_after: Option<Duration>,
    base_cache: Mutex<Option<(u32, u32, Vec<u8>)>>,
}

impl Default for SyntheticCaptureBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticCaptureBackend {
    pub fn new() -> Self {
        Self::with_primary(1280, 720)
    }

    pub fn with_primary(width: u32, height: u32) -> Self {
        let primary = DisplayInfo {
            id: "synthetic-0".to_string(),
            name: "Primary Synthetic Display".to_string(),
            x: 0,
            y: 0,
            width: width.max(1),
            height: height.max(1),
            scale_factor: 1.0,
            primary: true,
            is_virtual: Some(false),
            preset: None,
        };
        let freeze_after = std::env::var("IWR_SYNTHETIC_FREEZE_AFTER_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis);
        Self {
            displays: RwLock::new(vec![primary]),
            animated: AtomicBool::new(true),
            frame_counter: AtomicU64::new(0),
            started_at: Instant::now(),
            freeze_after,
            base_cache: Mutex::new(None),
        }
    }

    pub fn set_animated(&self, animated: bool) {
        self.animated.store(animated, Ordering::Release);
    }

    pub fn is_animated(&self) -> bool {
        self.animated.load(Ordering::Acquire)
    }

    pub fn upsert_virtual_display(&self, mut info: DisplayInfo) {
        info.width = info.width.max(1);
        info.height = info.height.max(1);
        info.is_virtual = Some(true);
        let mut guard = self.displays.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.iter_mut().find(|d| d.id == info.id) {
            *existing = info;
        } else {
            guard.push(info);
        }
    }

    pub fn remove_virtual_display(&self, id: &str) -> bool {
        let mut guard = self.displays.write().unwrap_or_else(|e| e.into_inner());
        let before = guard.len();
        guard.retain(|d| !(d.id == id && d.is_virtual == Some(true)));
        guard.len() != before
    }

    pub fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
        let guard = self.displays.read().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .filter(|d| d.is_virtual == Some(true))
            .cloned()
            .collect()
    }

    fn next_tick(&self) -> u64 {
        if !self.animated.load(Ordering::Acquire) {
            return self.frame_counter.load(Ordering::Relaxed);
        }
        if let Some(freeze_after) = self.freeze_after {
            if self.started_at.elapsed() >= freeze_after {
                return self.frame_counter.load(Ordering::Relaxed);
            }
        }
        self.frame_counter.fetch_add(1, Ordering::Relaxed)
    }

    fn resolve_target(&self, display_id: &str) -> Result<DisplayInfo, String> {
        let guard = self.displays.read().unwrap_or_else(|e| e.into_inner());
        if display_id.is_empty() || display_id == "primary" {
            guard
                .iter()
                .find(|d| d.primary)
                .or_else(|| guard.first())
                .cloned()
        } else {
            guard.iter().find(|d| d.id == display_id).cloned()
        }
        .ok_or_else(|| format!("unknown display id: {display_id}"))
    }

    fn render_cached_into(&self, width: u32, height: u32, tick: u64, out: &mut RawRgbaFrame) {
        let w = width.max(1);
        let h = height.max(1);
        let total_bytes = (w as usize) * (h as usize) * 4;
        out.width = w;
        out.height = h;
        out.rgba.resize(total_bytes, 0);

        let bar_y_top = (h * 7) / 8;
        let static_bytes = (bar_y_top as usize) * (w as usize) * 4;
        if static_bytes > 0 {
            let mut cache = self.base_cache.lock().unwrap_or_else(|e| e.into_inner());
            let hit = matches!(&*cache, Some((cw, ch, _)) if *cw == w && *ch == h);
            if !hit {
                let mut base = vec![0u8; static_bytes];
                render_synthetic_rows(w, h, 0, bar_y_top, 0, &mut base);
                *cache = Some((w, h, base));
            }
            if let Some((_, _, ref base)) = *cache {
                out.rgba[..static_bytes].copy_from_slice(base);
            }
        }
        render_synthetic_rows(w, h, bar_y_top, h, tick, &mut out.rgba);
    }
}

fn render_synthetic_rows(w: u32, h: u32, y_start: u32, y_end: u32, tick: u64, rgba: &mut [u8]) {
    let bar_x = ((tick.wrapping_mul(12)) % u64::from(w)) as u32;
    let bar_w = (w / 10).clamp(8, 96);
    let bar_y_top = (h * 7) / 8;
    let row_bytes = (w as usize) * 4;

    for y in y_start..y_end {
        let r_base = ((y * 180) / h.max(1)) as u8;
        let b_base = (80u32.saturating_add((y * 140) / h.max(1))).min(255) as u8;
        let is_grid_y = y.is_multiple_of(64);
        let in_bar_band = y >= bar_y_top;
        let row_offset = (y as usize) * row_bytes;
        let row_slice = &mut rgba[row_offset..row_offset + row_bytes];

        for (x_usize, px) in row_slice.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = x_usize as u32;
            let g_base = ((x * 200) / w.max(1)) as u8;
            let dist = if x >= bar_x {
                x - bar_x
            } else {
                w - (bar_x - x)
            };
            let in_moving_bar = in_bar_band && dist < bar_w;
            let is_grid = is_grid_y || x.is_multiple_of(64);

            let (r, g, b) = if in_moving_bar {
                (56u8, 224u8, 255u8)
            } else if is_grid {
                (
                    r_base.saturating_add(36),
                    g_base.saturating_add(36),
                    b_base.saturating_add(36),
                )
            } else {
                (r_base, g_base, b_base)
            };

            px[0] = r;
            px[1] = g;
            px[2] = b;
            px[3] = 255;
        }
    }
}

pub fn render_standby_rgba_into(width: u32, height: u32, out: &mut RawRgbaFrame) {
    let w = width.max(1);
    let h = height.max(1);
    let total_bytes = (w as usize) * (h as usize) * 4;
    out.width = w;
    out.height = h;
    out.rgba.resize(total_bytes, 0);
    for px in out.rgba.as_chunks_mut::<4>().0 {
        *px = [12, 13, 18, 255];
    }
}

pub fn render_synthetic_rgba_into(width: u32, height: u32, tick: u64, out: &mut RawRgbaFrame) {
    let w = width.max(1);
    let h = height.max(1);
    let total_bytes = (w as usize) * (h as usize) * 4;
    out.width = w;
    out.height = h;
    out.rgba.resize(total_bytes, 0);
    render_synthetic_rows(w, h, 0, h, tick, &mut out.rgba);
}

pub fn render_synthetic_rgba(width: u32, height: u32, tick: u64) -> RawRgbaFrame {
    let mut frame = RawRgbaFrame::default();
    render_synthetic_rgba_into(width, height, tick, &mut frame);
    frame
}

impl CaptureBackend for SyntheticCaptureBackend {
    fn list_displays(&self) -> Vec<DisplayInfo> {
        let guard = self.displays.read().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    }

    fn capture_rgba(&self, display_id: &str) -> Result<RawRgbaFrame, String> {
        let mut frame = RawRgbaFrame::default();
        self.capture_rgba_into(display_id, true, &mut frame)?;
        Ok(frame)
    }

    fn capture_rgba_into(
        &self,
        display_id: &str,
        _include_cursor: bool,
        out: &mut RawRgbaFrame,
    ) -> Result<(), String> {
        let target = self.resolve_target(display_id)?;
        let tick = self.next_tick();
        self.render_cached_into(target.width, target.height, tick, out);
        Ok(())
    }

    fn upsert_virtual_display(&self, info: DisplayInfo) {
        SyntheticCaptureBackend::upsert_virtual_display(self, info);
    }

    fn remove_virtual_display(&self, id: &str) -> bool {
        SyntheticCaptureBackend::remove_virtual_display(self, id)
    }

    fn list_virtual_displays(&self) -> Vec<DisplayInfo> {
        SyntheticCaptureBackend::list_virtual_displays(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_capture_rgba_into_matches_render_synthetic_rgba_and_reuses_buffer() {
        let backend = SyntheticCaptureBackend::with_primary(640, 480);
        let mut buf = RawRgbaFrame {
            width: 0,
            height: 0,
            rgba: Vec::with_capacity(640 * 480 * 4),
        };
        let ptr = buf.rgba.as_ptr();
        let cap = buf.rgba.capacity();

        for tick in 0..4u64 {
            backend
                .capture_rgba_into("primary", false, &mut buf)
                .expect("capture_rgba_into ok");
            assert_eq!(buf.rgba.as_ptr(), ptr, "rgba buffer must not reallocate");
            assert_eq!(buf.rgba.capacity(), cap);
            let reference = render_synthetic_rgba(640, 480, tick);
            assert_eq!(
                buf, reference,
                "cached render must match tick {tick} byte-for-byte"
            );
        }
    }

    #[test]
    fn freeze_after_stops_advancing_frame_counter() {
        let mut backend = SyntheticCaptureBackend::with_primary(160, 120);
        backend.freeze_after = Some(Duration::from_millis(15));
        backend.started_at = Instant::now() - Duration::from_millis(20);

        let f1 = backend.capture_rgba("primary").unwrap();
        let f2 = backend.capture_rgba("primary").unwrap();
        assert_eq!(f1, f2, "frozen backend must stop advancing tick");
    }

    #[test]
    fn standby_frame_fills_static_dark_charcoal_rgba() {
        let mut frame = RawRgbaFrame::default();
        render_standby_rgba_into(16, 12, &mut frame);
        assert_eq!((frame.width, frame.height), (16, 12));
        assert_eq!(frame.rgba.len(), 16 * 12 * 4);
        assert!(frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [12, 13, 18, 255]));
    }
}
