use jpeg_encoder::{ColorType, Encoder, ImageBuffer, JpegColorType, SamplingFactor};

use crate::encode::validate_rgba_frame;
use crate::RawRgbaFrame;

/// Quality threshold at or above which JPEG encoding disables chroma subsampling (4:4:4).
pub const CHROMA_444_QUALITY_THRESHOLD: u8 = 85;

pub(crate) fn sampling_factor_for_quality(quality: u8) -> SamplingFactor {
    if quality.clamp(1, 100) >= CHROMA_444_QUALITY_THRESHOLD {
        SamplingFactor::F_1_1
    } else {
        SamplingFactor::F_2_2
    }
}

struct RgbaSubrect<'a> {
    rgba: &'a [u8],
    stride: usize,
    x_off: usize,
    y: u32,
    w: u16,
    h: u16,
}

impl ImageBuffer for RgbaSubrect<'_> {
    fn get_jpeg_color_type(&self) -> JpegColorType {
        JpegColorType::Ycbcr
    }

    fn width(&self) -> u16 {
        self.w
    }

    fn height(&self) -> u16 {
        self.h
    }

    #[inline]
    fn fill_buffers(&self, row: u16, buffers: &mut [Vec<u8>; 4]) {
        const CHUNK_PIXELS: usize = 16;
        let start = (self.y as usize + usize::from(row)) * self.stride + self.x_off;
        let line = &self.rgba[start..start + usize::from(self.w) * 4];
        let (chunks, remainder) = line.as_chunks::<{ CHUNK_PIXELS * 4 }>();
        for chunk in chunks {
            let mut y_buf = [0u8; CHUNK_PIXELS];
            let mut cb_buf = [0u8; CHUNK_PIXELS];
            let mut cr_buf = [0u8; CHUNK_PIXELS];
            for (i, px) in chunk.as_chunks::<4>().0.iter().enumerate() {
                let (y, cb, cr) = jpeg_encoder::rgb_to_ycbcr(px[0], px[1], px[2]);
                y_buf[i] = y;
                cb_buf[i] = cb;
                cr_buf[i] = cr;
            }
            buffers[0].extend_from_slice(&y_buf);
            buffers[1].extend_from_slice(&cb_buf);
            buffers[2].extend_from_slice(&cr_buf);
        }
        for px in remainder.as_chunks::<4>().0 {
            let (y, cb, cr) = jpeg_encoder::rgb_to_ycbcr(px[0], px[1], px[2]);
            buffers[0].push(y);
            buffers[1].push(cb);
            buffers[2].push(cr);
        }
    }
}

/// Encodes a sub-rectangle of an RGBA frame as a baseline JPEG (4:4:4 when `quality >= 85`, 4:2:0 below).
pub fn encode_subrect_jpeg(
    frame: &RawRgbaFrame,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    quality: u8,
    _rgb_scratch: &mut Vec<u8>,
) -> Result<Vec<u8>, String> {
    validate_rgba_frame(frame)?;
    if w == 0 || h == 0 || x.saturating_add(w) > frame.width || y.saturating_add(h) > frame.height {
        return Err(format!(
            "subrect ({x}, {y}, {w}x{h}) out of bounds for {}x{}",
            frame.width, frame.height
        ));
    }

    let w16 = u16::try_from(w).map_err(|_| format!("subrect width {w} exceeds u16::MAX"))?;
    let h16 = u16::try_from(h).map_err(|_| format!("subrect height {h} exceeds u16::MAX"))?;

    let q = quality.clamp(1, 100);
    let pixel_count = (w as usize).saturating_mul(h as usize);
    let initial_cap = if q >= CHROMA_444_QUALITY_THRESHOLD {
        (pixel_count / 2).max(2048)
    } else {
        (pixel_count / 4).max(1024)
    };
    let mut out = Vec::with_capacity(initial_cap);

    let mut encoder = Encoder::new(&mut out, q);
    encoder.set_sampling_factor(sampling_factor_for_quality(q));

    let stride = (frame.width as usize) * 4;
    if x == 0 && w == frame.width {
        let start = (y as usize) * stride;
        let len = (h as usize) * stride;
        encoder
            .encode(&frame.rgba[start..start + len], w16, h16, ColorType::Rgba)
            .map_err(|e| format!("JPEG encode failed: {e}"))?;
    } else {
        let subrect = RgbaSubrect {
            rgba: &frame.rgba,
            stride,
            x_off: (x as usize) * 4,
            y,
            w: w16,
            h: h16,
        };
        encoder
            .encode_image(subrect)
            .map_err(|e| format!("JPEG encode failed: {e}"))?;
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_sof0_y_sampling(jpeg: &[u8]) -> Option<u8> {
        let mut i = 2usize;
        while i + 4 < jpeg.len() {
            if jpeg[i] != 0xff {
                i += 1;
                continue;
            }
            while i < jpeg.len() && jpeg[i] == 0xff {
                i += 1;
            }
            if i >= jpeg.len() {
                break;
            }
            let marker = jpeg[i];
            i += 1;
            if marker == 0xd9 || marker == 0xda {
                break;
            }
            if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
                continue;
            }
            if i + 2 > jpeg.len() {
                break;
            }
            let seg_len = usize::from(u16::from_be_bytes([jpeg[i], jpeg[i + 1]]));
            if marker == 0xc0 && i + 9 < jpeg.len() {
                // SOF0 layout: [len:2][precision:1][h:2][w:2][ncomp:1][comp_id:1][sampling:1]
                return Some(jpeg[i + 9]);
            }
            if seg_len < 2 || i + seg_len > jpeg.len() {
                break;
            }
            i += seg_len;
        }
        None
    }

    fn make_red_text_on_white_frame(w: u32, h: u32) -> RawRgbaFrame {
        let mut rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        for y in (8..h - 8).step_by(6) {
            for x in 8..w - 8 {
                if (x % 8) < 2 || (y % 12) == 8 {
                    let idx = ((y * w + x) * 4) as usize;
                    rgba[idx] = 240;
                    rgba[idx + 1] = 10;
                    rgba[idx + 2] = 10;
                }
            }
        }
        RawRgbaFrame {
            width: w,
            height: h,
            rgba,
        }
    }

    #[test]
    fn sampling_factor_switches_at_q85_and_preserves_red_text_chroma_fidelity() {
        let frame = make_red_text_on_white_frame(128, 64);
        let mut scratch = Vec::new();

        let jpg_84 = encode_subrect_jpeg(&frame, 0, 0, 128, 64, 84, &mut scratch).expect("q=84 ok");
        let jpg_85 = encode_subrect_jpeg(&frame, 0, 0, 128, 64, 85, &mut scratch).expect("q=85 ok");
        let jpg_92 =
            encode_subrect_jpeg(&frame, 16, 8, 96, 48, 92, &mut scratch).expect("subrect ok");

        assert_eq!(
            find_sof0_y_sampling(&jpg_84),
            Some(0x22),
            "q=84 must use 4:2:0 baseline SOF0"
        );
        assert_eq!(
            find_sof0_y_sampling(&jpg_85),
            Some(0x11),
            "q=85 must use 4:4:4 baseline SOF0"
        );
        assert_eq!(
            find_sof0_y_sampling(&jpg_92),
            Some(0x11),
            "q=92 subrect must use 4:4:4 baseline SOF0"
        );

        let dec_84 = image::load_from_memory(&jpg_84)
            .expect("decode q=84")
            .to_rgb8();
        let dec_85 = image::load_from_memory(&jpg_85)
            .expect("decode q=85")
            .to_rgb8();
        let dec_92 = image::load_from_memory(&jpg_92)
            .expect("decode q=92 subrect")
            .to_rgb8();
        assert_eq!((dec_92.width(), dec_92.height()), (96, 48));

        let stroke_chroma_err = |img: &image::RgbImage| -> u64 {
            let mut err = 0u64;
            for (src, dst) in frame.rgba.as_chunks::<4>().0.iter().zip(img.pixels()) {
                if src[0] > 200 && src[1] < 30 {
                    let dr = i64::from(src[0]) - i64::from(dst[0]);
                    let dg = i64::from(src[1]) - i64::from(dst[1]);
                    let db = i64::from(src[2]) - i64::from(dst[2]);
                    err += (dr.abs() + dg.abs() + db.abs()) as u64;
                }
            }
            err
        };

        let err_84 = stroke_chroma_err(&dec_84);
        let err_85 = stroke_chroma_err(&dec_85);
        assert!(
            err_85 * 2 < err_84,
            "4:4:4 at q=85 must dramatically beat 4:2:0 at q=84 on 1px red strokes (err_85={err_85}, err_84={err_84})"
        );
    }
}
