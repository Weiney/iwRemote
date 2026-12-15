use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::RawRgbaFrame;

pub const MAX_WAYLAND_PPM_BYTES: usize = 96 * 1024 * 1024;
const MAX_WAYLAND_RGBA_BYTES: usize = 128 * 1024 * 1024;
const GRIM_CAPTURE_TIMEOUT: Duration = Duration::from_millis(1500);

pub fn is_pure_wayland_session(wayland_display: Option<&str>, x11_available: bool) -> bool {
    !x11_available && wayland_display.is_some_and(|v| !v.trim().is_empty())
}

fn next_ppm_token(bytes: &[u8], cursor: &mut usize) -> Result<u32, String> {
    while *cursor < bytes.len() {
        let b = bytes[*cursor];
        if b.is_ascii_whitespace() {
            *cursor += 1;
        } else if b == b'#' {
            while *cursor < bytes.len() && bytes[*cursor] != b'\n' {
                *cursor += 1;
            }
        } else {
            break;
        }
    }
    let start = *cursor;
    while *cursor < bytes.len() && bytes[*cursor].is_ascii_digit() {
        *cursor += 1;
    }
    if *cursor == start {
        return Err("invalid or truncated PPM P6 header token".to_string());
    }
    let token = core::str::from_utf8(&bytes[start..*cursor])
        .map_err(|_| "invalid UTF-8 in PPM P6 header".to_string())?;
    token
        .parse::<u32>()
        .map_err(|_| "PPM P6 numeric header overflow".to_string())
}

pub fn parse_ppm_p6_to_rgba_into(ppm: &[u8], out: &mut RawRgbaFrame) -> Result<(), String> {
    if ppm.len() < 7 || &ppm[..2] != b"P6" || !ppm[2].is_ascii_whitespace() {
        return Err("expected binary PPM P6 magic header".to_string());
    }
    let mut cursor = 2usize;
    let width = next_ppm_token(ppm, &mut cursor)?;
    let height = next_ppm_token(ppm, &mut cursor)?;
    let maxval = next_ppm_token(ppm, &mut cursor)?;

    if width == 0 || height == 0 {
        return Err("PPM P6 dimensions must be non-zero".to_string());
    }
    if !(1..=255).contains(&maxval) {
        return Err(format!("unsupported PPM P6 maxval: {maxval}"));
    }
    if cursor >= ppm.len() || !ppm[cursor].is_ascii_whitespace() {
        return Err("missing single whitespace delimiter after PPM P6 maxval".to_string());
    }
    cursor += 1;

    let w_usize = usize::try_from(width).map_err(|_| "PPM width overflow".to_string())?;
    let h_usize = usize::try_from(height).map_err(|_| "PPM height overflow".to_string())?;
    let pixels = w_usize
        .checked_mul(h_usize)
        .ok_or_else(|| "PPM pixel count overflow".to_string())?;
    let rgb_bytes = pixels
        .checked_mul(3)
        .ok_or_else(|| "PPM RGB byte count overflow".to_string())?;
    let rgba_bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| "PPM RGBA byte count overflow".to_string())?;
    if rgba_bytes > MAX_WAYLAND_RGBA_BYTES {
        return Err("PPM RGBA frame exceeds size cap".to_string());
    }
    let payload = ppm
        .get(cursor..)
        .ok_or_else(|| "missing PPM P6 raster payload".to_string())?;
    if payload.len() < rgb_bytes {
        return Err(format!(
            "truncated PPM P6 payload: expected {rgb_bytes} bytes, got {}",
            payload.len()
        ));
    }

    out.width = width;
    out.height = height;
    out.rgba.resize(rgba_bytes, 0);
    let src_rgb = &payload[..rgb_bytes];
    if maxval == 255 {
        for (&rgb, dst) in src_rgb
            .as_chunks::<3>()
            .0
            .iter()
            .zip(out.rgba.as_chunks_mut::<4>().0.iter_mut())
        {
            dst[0] = rgb[0];
            dst[1] = rgb[1];
            dst[2] = rgb[2];
            dst[3] = 255;
        }
    } else {
        for (&rgb, dst) in src_rgb
            .as_chunks::<3>()
            .0
            .iter()
            .zip(out.rgba.as_chunks_mut::<4>().0.iter_mut())
        {
            dst[0] = u8::try_from(((u32::from(rgb[0]).min(maxval) * 255) + (maxval / 2)) / maxval)
                .unwrap_or(255);
            dst[1] = u8::try_from(((u32::from(rgb[1]).min(maxval) * 255) + (maxval / 2)) / maxval)
                .unwrap_or(255);
            dst[2] = u8::try_from(((u32::from(rgb[2]).min(maxval) * 255) + (maxval / 2)) / maxval)
                .unwrap_or(255);
            dst[3] = 255;
        }
    }
    Ok(())
}

pub fn capture_ppm_command_into(
    program: &str,
    args: &[&str],
    out: &mut RawRgbaFrame,
) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn {program}: {e}"))?;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{program} stdout unavailable"))?;

    let reader = thread::spawn(move || -> Result<Vec<u8>, String> {
        let mut buf = Vec::new();
        let mut capped = (&mut stdout).take((MAX_WAYLAND_PPM_BYTES + 1) as u64);
        capped
            .read_to_end(&mut buf)
            .map_err(|e| format!("stdout read failed: {e}"))?;
        if buf.len() > MAX_WAYLAND_PPM_BYTES {
            return Err("Wayland PPM output exceeded size cap".to_string());
        }
        Ok(buf)
    });

    let deadline = Instant::now() + GRIM_CAPTURE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return Err(format!("{program} capture timed out"));
                }
                thread::sleep(Duration::from_millis(8));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(format!("{program} wait failed: {e}"));
            }
        }
    };

    let raw_ppm = reader
        .join()
        .map_err(|_| format!("{program} stdout reader panicked"))??;
    if !status.success() {
        return Err(format!("{program} exited with status {status}"));
    }
    parse_ppm_p6_to_rgba_into(&raw_ppm, out)
}

pub fn capture_wayland_grim_into(out: &mut RawRgbaFrame) -> Result<(), String> {
    capture_ppm_command_into("grim", &["-t", "ppm", "-"], out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_wayland_detection_requires_wayland_env_and_absent_x11() {
        assert!(is_pure_wayland_session(Some("wayland-0"), false));
        assert!(!is_pure_wayland_session(Some("wayland-0"), true));
        assert!(!is_pure_wayland_session(Some("   "), false));
        assert!(!is_pure_wayland_session(None, false));
    }

    #[test]
    fn parse_ppm_p6_converts_rgb24_preserves_leading_whitespace_pixels_and_comments() {
        // First pixel starts with 0x0A ('\n') and 0x20 (' ') to ensure parser consumes only ONE delimiter byte!
        let mut ppm = b"P6\n# grim screenshot\n2 2\n255\n".to_vec();
        ppm.extend_from_slice(&[
            0x0A, 0x20, 0x7F, // (10, 32, 127)
            0xFF, 0x00, 0x80, // (255, 0, 128)
            0x01, 0x02, 0x03, // (1, 2, 3)
            0xAA, 0xBB, 0xCC, // (170, 187, 204)
        ]);
        let mut frame = RawRgbaFrame::default();
        parse_ppm_p6_to_rgba_into(&ppm, &mut frame).expect("valid P6 frame");
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(
            frame.rgba,
            vec![
                10, 32, 127, 255, 255, 0, 128, 255, 1, 2, 3, 255, 170, 187, 204, 255,
            ]
        );

        // Maxval < 255 scales linearly to 0..=255.
        let scaled_ppm = b"P6 2 1 15\n\x00\x0F\x08\x0F\x00\x00";
        parse_ppm_p6_to_rgba_into(scaled_ppm, &mut frame).expect("maxval 15 P6");
        assert_eq!(frame.rgba, vec![0, 255, 136, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn parse_ppm_p6_rejects_ascii_p3_zero_dims_bad_maxval_and_truncated_data() {
        let mut out = RawRgbaFrame::default();
        assert!(parse_ppm_p6_to_rgba_into(b"P3\n1 1\n255\n255 0 0\n", &mut out).is_err());
        assert!(parse_ppm_p6_to_rgba_into(b"P6\n0 1\n255\n\x00\x00\x00", &mut out).is_err());
        assert!(parse_ppm_p6_to_rgba_into(b"P6\n1 1\n0\n\x00\x00\x00", &mut out).is_err());
        assert!(parse_ppm_p6_to_rgba_into(b"P6\n1 1\n65535\n\x00\x00\x00", &mut out).is_err());
        assert!(parse_ppm_p6_to_rgba_into(b"P6\n2 2\n255\n\x01\x02\x03", &mut out).is_err());
    }
}
