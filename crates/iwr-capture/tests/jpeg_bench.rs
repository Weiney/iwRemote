use std::time::Instant;

use image::codecs::jpeg::JpegEncoder as OldImageJpegEncoder;
use image::{ExtendedColorType, ImageEncoder};
use iwr_capture::{encode_subrect_jpeg, RawRgbaFrame};

fn make_desktop_like_buffers(w: u32, h: u32) -> (RawRgbaFrame, Vec<u8>) {
    let px_count = (w as usize) * (h as usize);
    let mut rgba = Vec::with_capacity(px_count * 4);
    let mut rgb = Vec::with_capacity(px_count * 3);
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = if y < 32 {
                (32u8, 36u8, 44u8)
            } else if (x > 120 && x < w / 2) && (y > 90 && y < h - 90) {
                if (y % 20) < 2 && (x % 9) < 5 {
                    (24u8, 28u8, 34u8)
                } else if (y % 20) == 10 && (x % 12) < 6 {
                    (220u8, 48u8, 48u8)
                } else {
                    (248u8, 249u8, 251u8)
                }
            } else {
                (
                    ((x * 255) / w) as u8,
                    ((y * 255) / h) as u8,
                    (((x ^ y) * 3) % 256) as u8,
                )
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
            rgb.extend_from_slice(&[r, g, b]);
        }
    }
    (
        RawRgbaFrame {
            width: w,
            height: h,
            rgba,
        },
        rgb,
    )
}

#[test]
#[ignore = "manual benchmark comparing image JpegEncoder vs jpeg-encoder"]
fn benchmark_old_vs_new_jpeg_encoders() {
    for (w, h) in [(1920u32, 1080u32), (3840u32, 2160u32)] {
        let (frame, rgb) = make_desktop_like_buffers(w, h);
        let mut scratch = Vec::new();
        let iters = if w >= 3840 { 5 } else { 10 };
        for q in [80u8, 92u8] {
            let t0 = Instant::now();
            let mut old_bytes = 0usize;
            for _ in 0..iters {
                let mut out = Vec::with_capacity((w as usize) * (h as usize) / 4);
                OldImageJpegEncoder::new_with_quality(&mut out, q)
                    .write_image(&rgb, w, h, ExtendedColorType::Rgb8)
                    .expect("old encode ok");
                old_bytes = out.len();
            }
            let old_ms = t0.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);

            let t1 = Instant::now();
            let mut new_bytes = 0usize;
            for _ in 0..iters {
                let out = encode_subrect_jpeg(&frame, 0, 0, w, h, q, &mut scratch)
                    .expect("new encode ok");
                new_bytes = out.len();
            }
            let new_ms = t1.elapsed().as_secs_f64() * 1000.0 / f64::from(iters);
            eprintln!(
                "{w}x{h} q={q}: old={old_ms:.2} ms ({old_bytes} B) | new={new_ms:.2} ms ({new_bytes} B)"
            );
        }
    }
}
