use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use iwr_protocol::CLIPBOARD_IMAGE_MAX_BYTES;

use super::image_codec::MAX_CLIPBOARD_IMAGE_PIXELS;

fn extract_bitfield_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let shifted = (pixel & mask) >> shift;
    let max_val = mask >> shift;
    if max_val == 255 {
        u8::try_from(shifted & 0xff).unwrap_or(0)
    } else if max_val == 0 {
        0
    } else {
        let scaled = (u64::from(shifted) * 255 + u64::from(max_val) / 2) / u64::from(max_val);
        u8::try_from(scaled.min(255)).unwrap_or(255)
    }
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

pub fn decode_win32_cf_dib_to_png(dib: &[u8]) -> Result<Vec<u8>, String> {
    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;

    if dib.len() < 40 {
        return Err("dib_header_too_short".to_string());
    }
    let bi_size = usize::try_from(read_u32_le(dib, 0).unwrap_or(0))
        .map_err(|_| "dib_header_size_invalid".to_string())?;
    if bi_size < 40 || bi_size > dib.len() {
        return Err("dib_header_size_out_of_bounds".to_string());
    }
    let raw_w = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
    let raw_h = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
    if raw_w <= 0 || raw_h == 0 || raw_h == i32::MIN {
        return Err("dib_dimensions_invalid".to_string());
    }
    let width = u32::try_from(raw_w).map_err(|_| "dib_width_invalid".to_string())?;
    let height = raw_h.unsigned_abs();
    let bottom_up = raw_h > 0;
    let pixels_total = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| "dib_dimensions_overflow".to_string())?;
    if pixels_total == 0 || pixels_total > MAX_CLIPBOARD_IMAGE_PIXELS {
        return Err("dib_dimensions_exceed_limit".to_string());
    }

    let planes = u16::from_le_bytes([dib[12], dib[13]]);
    let bpp = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = read_u32_le(dib, 16).unwrap_or(u32::MAX);
    let clr_used = read_u32_le(dib, 32).unwrap_or(0);
    if planes != 1 {
        return Err("dib_planes_unsupported".to_string());
    }

    let mut pixel_offset = bi_size;
    let (r_mask, g_mask, b_mask, a_mask) = if compression == BI_BITFIELDS {
        if bpp != 32 && bpp != 16 {
            return Err("dib_bitfields_bpp_unsupported".to_string());
        }
        if bi_size == 40 {
            pixel_offset = pixel_offset
                .checked_add(12)
                .ok_or_else(|| "dib_offset_overflow".to_string())?;
        } else if bi_size < 52 {
            return Err("dib_bitfields_truncated".to_string());
        }
        let rm = read_u32_le(dib, 40).ok_or_else(|| "dib_bitfields_truncated".to_string())?;
        let gm = read_u32_le(dib, 44).ok_or_else(|| "dib_bitfields_truncated".to_string())?;
        let bm = read_u32_le(dib, 48).ok_or_else(|| "dib_bitfields_truncated".to_string())?;
        let am = if bi_size >= 56 {
            read_u32_le(dib, 52).unwrap_or(0)
        } else {
            0
        };
        (rm, gm, bm, am)
    } else if compression == BI_RGB {
        (0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000)
    } else {
        return Err("dib_compression_unsupported".to_string());
    };

    let palette_entries = if bpp <= 8 && clr_used == 0 {
        1usize << usize::from(bpp)
    } else {
        usize::try_from(clr_used).map_err(|_| "dib_palette_invalid".to_string())?
    };
    let palette_bytes = palette_entries
        .checked_mul(4)
        .ok_or_else(|| "dib_palette_overflow".to_string())?;
    let palette_start = pixel_offset;
    pixel_offset = pixel_offset
        .checked_add(palette_bytes)
        .ok_or_else(|| "dib_offset_overflow".to_string())?;
    if pixel_offset > dib.len() {
        return Err("dib_data_truncated".to_string());
    }

    let w_usize = usize::try_from(width).map_err(|_| "dib_width_invalid".to_string())?;
    let h_usize = usize::try_from(height).map_err(|_| "dib_height_invalid".to_string())?;
    let stride = w_usize
        .checked_mul(usize::from(bpp))
        .and_then(|bits| bits.checked_add(31))
        .map(|bits| (bits / 32) * 4)
        .ok_or_else(|| "dib_stride_overflow".to_string())?;
    let required_bytes = stride
        .checked_mul(h_usize)
        .ok_or_else(|| "dib_pixel_bytes_overflow".to_string())?;
    if dib.len().saturating_sub(pixel_offset) < required_bytes {
        return Err("dib_pixels_truncated".to_string());
    }

    let mut rgba = vec![0u8; w_usize * h_usize * 4];
    let mut any_nonzero_alpha = false;

    for out_y in 0..h_usize {
        let src_y = if bottom_up { h_usize - 1 - out_y } else { out_y };
        let src_row = &dib[pixel_offset + src_y * stride..pixel_offset + (src_y + 1) * stride];
        let dst_row = &mut rgba[out_y * w_usize * 4..(out_y + 1) * w_usize * 4];
        match (bpp, compression) {
            (32, BI_RGB) => {
                for x in 0..w_usize {
                    let a = src_row[x * 4 + 3];
                    any_nonzero_alpha |= a != 0;
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[
                        src_row[x * 4 + 2],
                        src_row[x * 4 + 1],
                        src_row[x * 4],
                        a,
                    ]);
                }
            }
            (32, BI_BITFIELDS) => {
                for x in 0..w_usize {
                    let px = read_u32_le(src_row, x * 4).unwrap_or(0);
                    let a = if a_mask != 0 {
                        extract_bitfield_channel(px, a_mask)
                    } else {
                        255
                    };
                    any_nonzero_alpha |= a != 0;
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[
                        extract_bitfield_channel(px, r_mask),
                        extract_bitfield_channel(px, g_mask),
                        extract_bitfield_channel(px, b_mask),
                        a,
                    ]);
                }
            }
            (16, BI_BITFIELDS) => {
                any_nonzero_alpha = true;
                for x in 0..w_usize {
                    let px = u32::from(u16::from_le_bytes([src_row[x * 2], src_row[x * 2 + 1]]));
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[
                        extract_bitfield_channel(px, r_mask),
                        extract_bitfield_channel(px, g_mask),
                        extract_bitfield_channel(px, b_mask),
                        if a_mask != 0 {
                            extract_bitfield_channel(px, a_mask)
                        } else {
                            255
                        },
                    ]);
                }
            }
            (24, BI_RGB) => {
                any_nonzero_alpha = true;
                for x in 0..w_usize {
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[
                        src_row[x * 3 + 2],
                        src_row[x * 3 + 1],
                        src_row[x * 3],
                        255,
                    ]);
                }
            }
            (8, BI_RGB) => {
                any_nonzero_alpha = true;
                let palette = &dib[palette_start..palette_start + palette_bytes];
                for x in 0..w_usize {
                    let idx = usize::from(src_row[x]);
                    if idx >= palette_entries {
                        return Err("dib_palette_index_out_of_bounds".to_string());
                    }
                    dst_row[x * 4..x * 4 + 4].copy_from_slice(&[
                        palette[idx * 4 + 2],
                        palette[idx * 4 + 1],
                        palette[idx * 4],
                        255,
                    ]);
                }
            }
            _ => return Err("dib_bpp_unsupported".to_string()),
        }
    }

    if !any_nonzero_alpha {
        for alpha in rgba.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
    }

    let mut encoded = Vec::new();
    PngEncoder::new(&mut encoded)
        .write_image(&rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|e| format!("dib_png_encode_failed: {e}"))?;
    if encoded.is_empty() || encoded.len() > CLIPBOARD_IMAGE_MAX_BYTES {
        return Err("encoded_png_exceeds_limit".to_string());
    }
    Ok(encoded)
}
