use std::time::Duration;

use iwr_capture::{encode_subrect_jpeg, CaptureBackend, RawRgbaFrame};
use iwr_input::DisplayBounds;
use iwr_protocol::{DisplayInfo, Platform, HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN};

use super::encoding::{encode_base64_standard, fnv1a_hash64};
use super::DetectedAuthDialog;

const MAX_COLD_CAPTURE_ATTEMPTS: usize = 4;
const COLD_CAPTURE_RETRY_DELAY: Duration = Duration::from_millis(75);

pub struct CaptureDialogOpts<'a> {
    pub capturer: &'a dyn CaptureBackend,
    pub screen_recording_permitted: bool,
    pub skip_retry_sleep: bool,
}

fn intersect_rect(dialog: &DetectedAuthDialog, bounds: DisplayBounds) -> Option<(i32, i32, u32, u32)> {
    if bounds.width <= 0 || bounds.height <= 0 || dialog.width == 0 || dialog.height == 0 {
        return None;
    }
    let ix0 = i64::from(dialog.x).max(i64::from(bounds.x));
    let iy0 = i64::from(dialog.y).max(i64::from(bounds.y));
    let ix1 = (i64::from(dialog.x) + i64::from(dialog.width))
        .min(i64::from(bounds.x) + i64::from(bounds.width));
    let iy1 = (i64::from(dialog.y) + i64::from(dialog.height))
        .min(i64::from(bounds.y) + i64::from(bounds.height));
    if ix1 <= ix0 || iy1 <= iy0 {
        return None;
    }
    Some((
        ix0.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        iy0.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        u32::try_from(ix1 - ix0).ok()?,
        u32::try_from(iy1 - iy0).ok()?,
    ))
}

pub fn display_intersects_dialog(dialog: &DetectedAuthDialog, display: &DisplayInfo) -> bool {
    let bounds = DisplayBounds::from_display_info_for_platform(display, Platform::current());
    intersect_rect(dialog, bounds).is_some()
}

struct TargetDisplay<'a> {
    info: &'a DisplayInfo,
    bounds: DisplayBounds,
    inter: (i32, i32, u32, u32),
}

fn find_target_display<'a>(
    dialog: &DetectedAuthDialog,
    displays: &'a [DisplayInfo],
) -> Option<TargetDisplay<'a>> {
    let platform = Platform::current();
    let cx = i64::from(dialog.x) + i64::from(dialog.width) / 2;
    let cy = i64::from(dialog.y) + i64::from(dialog.height) / 2;
    let mut best: Option<(TargetDisplay<'a>, u64)> = None;

    for d in displays {
        let b = DisplayBounds::from_display_info_for_platform(d, platform);
        let Some(inter) = intersect_rect(dialog, b) else {
            continue;
        };
        let target = TargetDisplay {
            info: d,
            bounds: b,
            inter,
        };
        let contains_center = cx >= i64::from(b.x)
            && cx < i64::from(b.x) + i64::from(b.width)
            && cy >= i64::from(b.y)
            && cy < i64::from(b.y) + i64::from(b.height);
        if contains_center {
            return Some(target);
        }
        let area = u64::from(inter.2) * u64::from(inter.3);
        if best.as_ref().is_none_or(|prev| area > prev.1) {
            best = Some((target, area));
        }
    }
    best.map(|(target, _)| target)
}

pub(super) fn map_logical_to_pixels(
    rect: (i32, i32, u32, u32),
    bounds: DisplayBounds,
    frame_size: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let (rx, ry, rw, rh) = rect;
    let (fw, fh) = frame_size;
    if fw == 0 || fh == 0 || bounds.width <= 0 || bounds.height <= 0 {
        return None;
    }
    let sx = f64::from(fw) / f64::from(bounds.width);
    let sy = f64::from(fh) / f64::from(bounds.height);
    let x1 = ((f64::from(rx - bounds.x) * sx).floor().max(0.0) as u32).min(fw - 1);
    let y1 = ((f64::from(ry - bounds.y) * sy).floor().max(0.0) as u32).min(fh - 1);
    let x2 = ((f64::from(rx - bounds.x + rw as i32) * sx)
        .ceil()
        .max(1.0) as u32)
        .min(fw);
    let y2 = ((f64::from(ry - bounds.y + rh as i32) * sy)
        .ceil()
        .max(1.0) as u32)
        .min(fh);
    let pw = x2.saturating_sub(x1).max(1).min(fw - x1);
    let ph = y2.saturating_sub(y1).max(1).min(fh - y1);
    Some((x1, y1, pw, ph))
}

pub(super) fn downsample_2x_subrect(
    frame: &RawRgbaFrame,
    rect: (u32, u32, u32, u32),
) -> RawRgbaFrame {
    let (sx, sy, sw, sh) = rect;
    let out_w = (sw / 2).max(1);
    let out_h = (sh / 2).max(1);
    let stride = (frame.width as usize) * 4;
    let mut rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    for dy in 0..out_h {
        let y0 = (sy + dy * 2).min(frame.height - 1) as usize;
        let y1 = (sy + dy * 2 + 1).min(frame.height - 1) as usize;
        for dx in 0..out_w {
            let x0 = (sx + dx * 2).min(frame.width - 1) as usize;
            let x1 = (sx + dx * 2 + 1).min(frame.width - 1) as usize;
            let i00 = y0 * stride + x0 * 4;
            let i01 = y0 * stride + x1 * 4;
            let i10 = y1 * stride + x0 * 4;
            let i11 = y1 * stride + x1 * 4;
            let dst = ((dy * out_w + dx) as usize) * 4;
            for c in 0..4 {
                let sum = u16::from(frame.rgba[i00 + c])
                    + u16::from(frame.rgba[i01 + c])
                    + u16::from(frame.rgba[i10 + c])
                    + u16::from(frame.rgba[i11 + c]);
                rgba[dst + c] = (sum / 4) as u8;
            }
        }
    }
    RawRgbaFrame {
        width: out_w,
        height: out_h,
        rgba,
    }
}

pub fn capture_dialog_jpeg_base64(
    dialog: &DetectedAuthDialog,
    displays: &[DisplayInfo],
    opts: &CaptureDialogOpts<'_>,
) -> Option<(Option<String>, Option<u64>)> {
    if !opts.screen_recording_permitted {
        return None;
    }
    let target = find_target_display(dialog, displays)?;
    let mut raw_frame = RawRgbaFrame::default();
    let mut captured = false;
    for attempt in 0..MAX_COLD_CAPTURE_ATTEMPTS {
        if attempt > 0 && !opts.skip_retry_sleep {
            std::thread::sleep(COLD_CAPTURE_RETRY_DELAY);
        }
        if opts
            .capturer
            .capture_rgba_into(&target.info.id, false, &mut raw_frame)
            .is_ok()
        {
            captured = true;
            break;
        }
    }
    if !captured {
        return None;
    }
    let (px_x, px_y, px_w, px_h) = map_logical_to_pixels(
        target.inter,
        target.bounds,
        (raw_frame.width, raw_frame.height),
    )?;

    let mut scratch = Vec::new();
    let jpeg = if px_w > 960 || px_h > 800 {
        let compact = downsample_2x_subrect(&raw_frame, (px_x, px_y, px_w, px_h));
        encode_subrect_jpeg(&compact, 0, 0, compact.width, compact.height, 78, &mut scratch)
    } else {
        encode_subrect_jpeg(&raw_frame, px_x, px_y, px_w, px_h, 78, &mut scratch)
    }
    .ok()?;

    let hash = fnv1a_hash64(&jpeg);
    let b64 = encode_base64_standard(&jpeg);
    if b64.len() > HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN {
        return Some((None, None));
    }
    Some((Some(b64), Some(hash)))
}
