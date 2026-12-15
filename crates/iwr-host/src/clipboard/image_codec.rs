use std::io::Cursor;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageFormat, ImageReader, Limits};
use iwr_protocol::{ClipboardImageMime, CLIPBOARD_IMAGE_MAX_BYTES};

pub use super::dib_codec::decode_win32_cf_dib_to_png;

pub const MAX_CLIPBOARD_IMAGE_PIXELS: u64 = 64_000_000;
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[derive(Debug, Clone)]
pub struct DecodedClipboardImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub png_bytes: Vec<u8>,
}

pub fn validate_png_bytes(raw_bytes: &[u8]) -> Option<(u32, u32)> {
    if raw_bytes.len() < PNG_SIGNATURE.len()
        || raw_bytes.len() > CLIPBOARD_IMAGE_MAX_BYTES
        || !raw_bytes.starts_with(&PNG_SIGNATURE)
    {
        return None;
    }
    let reader = ImageReader::with_format(Cursor::new(raw_bytes), ImageFormat::Png);
    let (width, height) = reader.into_dimensions().ok()?;
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    if width == 0 || height == 0 || pixels > MAX_CLIPBOARD_IMAGE_PIXELS {
        return None;
    }
    Some((width, height))
}

const fn expected_image_format(mime: ClipboardImageMime) -> ImageFormat {
    match mime {
        ClipboardImageMime::Png => ImageFormat::Png,
        ClipboardImageMime::Jpeg => ImageFormat::Jpeg,
    }
}

pub fn decode_and_prepare_clipboard_image(
    raw_bytes: &[u8],
    mime: ClipboardImageMime,
) -> Result<DecodedClipboardImage, String> {
    if raw_bytes.is_empty() || raw_bytes.len() > CLIPBOARD_IMAGE_MAX_BYTES {
        return Err("image_size_out_of_bounds".to_string());
    }

    let expected_fmt = expected_image_format(mime);
    let guessed = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| format!("image_header_read_failed: {e}"))?;
    if guessed.format() != Some(expected_fmt) {
        return Err("image_format_mismatch".to_string());
    }

    let (width, height) = guessed
        .into_dimensions()
        .map_err(|e| format!("image_dimensions_invalid: {e}"))?;
    let pixel_count = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| "image_dimensions_overflow".to_string())?;
    if width == 0 || height == 0 || pixel_count > MAX_CLIPBOARD_IMAGE_PIXELS {
        return Err("image_dimensions_exceed_limit".to_string());
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    limits.max_alloc = Some(
        pixel_count
            .saturating_mul(4)
            .saturating_add(4 * 1024 * 1024),
    );

    let mut reader = ImageReader::with_format(Cursor::new(raw_bytes), expected_fmt);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| format!("image_decode_failed: {e}"))?;
    let rgba_img = decoded.to_rgba8();
    let (actual_w, actual_h) = rgba_img.dimensions();
    let rgba = rgba_img.into_raw();

    let png_bytes = match mime {
        ClipboardImageMime::Png => raw_bytes.to_vec(),
        ClipboardImageMime::Jpeg => {
            let mut encoded = Vec::new();
            let encoder = PngEncoder::new(&mut encoded);
            encoder
                .write_image(&rgba, actual_w, actual_h, ExtendedColorType::Rgba8)
                .map_err(|e| format!("png_encode_failed: {e}"))?;
            if encoded.len() > CLIPBOARD_IMAGE_MAX_BYTES {
                return Err("encoded_png_exceeds_limit".to_string());
            }
            encoded
        }
    };

    Ok(DecodedClipboardImage {
        width: actual_w,
        height: actual_h,
        rgba,
        png_bytes,
    })
}

pub fn encode_win32_cf_dib_bgra32(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let Ok(w_usize) = usize::try_from(width) else {
        return Vec::new();
    };
    let Ok(h_usize) = usize::try_from(height) else {
        return Vec::new();
    };
    let Some(row_bytes) = w_usize.checked_mul(4) else {
        return Vec::new();
    };
    let Some(pixel_bytes) = row_bytes.checked_mul(h_usize) else {
        return Vec::new();
    };
    if width == 0 || height == 0 || rgba.len() != pixel_bytes {
        return Vec::new();
    }
    let (Ok(bi_w), Ok(bi_h), Ok(bi_sz)) = (
        i32::try_from(width),
        i32::try_from(height),
        u32::try_from(pixel_bytes),
    ) else {
        return Vec::new();
    };
    let Some(total_len) = pixel_bytes.checked_add(40) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&bi_w.to_le_bytes());
    out.extend_from_slice(&bi_h.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&bi_sz.to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    for y in (0..h_usize).rev() {
        let row = &rgba[y * row_bytes..(y + 1) * row_bytes];
        let (pixels, _) = row.as_chunks::<4>();
        for &[r, g, b, a] in pixels {
            out.extend_from_slice(&[b, g, r, a]);
        }
    }
    out
}
