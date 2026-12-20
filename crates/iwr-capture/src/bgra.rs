use crate::RawRgbaFrame;

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PixelRotation {
    Identity,
    Rotate90,
    Rotate180,
    Rotate270,
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourcePixelFormat {
    Bgra8,
    R10G10B10A2Unorm,
    R16G16B16A16Float,
}

impl SourcePixelFormat {
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Bgra8 | Self::R10G10B10A2Unorm => 4,
            Self::R16G16B16A16Float => 8,
        }
    }
}

fn convert_bgra_row_to_rgba_scalar(src_row: &[u8], dst_row: &mut [u8]) {
    let (src_pixels, _) = src_row.as_chunks::<4>();
    let (dst_pixels, _) = dst_row.as_chunks_mut::<4>();
    for (s, d) in src_pixels.iter().zip(dst_pixels.iter_mut()) {
        let px = u32::from_le_bytes(*s);
        let rgba = ((px & 0x00FF_0000) >> 16)
            | (px & 0x0000_FF00)
            | ((px & 0x0000_00FF) << 16)
            | 0xFF00_0000;
        *d = rgba.to_le_bytes();
    }
}

#[cfg(target_arch = "aarch64")]
fn convert_bgra_row_to_rgba(src_row: &[u8], dst_row: &mut [u8]) {
    use core::arch::aarch64::{uint8x16x4_t, vdupq_n_u8, vld4q_u8, vst4q_u8};

    let total_bytes = src_row.len().min(dst_row.len()) & !3;
    let simd_bytes = total_bytes & !63; // 16 pixels (64 bytes) per NEON iteration
    if simd_bytes > 0 {
        let mut off = 0usize;
        // SAFETY: [Category 10 — Bounds] `aarch64` guarantees NEON (`asimd`), and `off + 64 <= simd_bytes <= src_row.len().min(dst_row.len())`.
        unsafe {
            let opaque_alpha = vdupq_n_u8(255);
            let src_ptr = src_row.as_ptr();
            let dst_ptr = dst_row.as_mut_ptr();
            while off < simd_bytes {
                let bgra = vld4q_u8(src_ptr.add(off));
                let rgba = uint8x16x4_t(bgra.2, bgra.1, bgra.0, opaque_alpha);
                vst4q_u8(dst_ptr.add(off), rgba);
                off += 64;
            }
        }
    }
    if simd_bytes < total_bytes {
        convert_bgra_row_to_rgba_scalar(
            &src_row[simd_bytes..total_bytes],
            &mut dst_row[simd_bytes..total_bytes],
        );
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn convert_bgra_row_to_rgba(src_row: &[u8], dst_row: &mut [u8]) {
    convert_bgra_row_to_rgba_scalar(src_row, dst_row);
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[inline]
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    let f32_bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal IEEE 754 binary16 -> normalized binary32
            let mut m = mant;
            let mut e = 127u32 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (mant << 13)
    };
    f32::from_bits(f32_bits)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[inline]
pub(crate) fn linear_scrgb_to_srgb_u8(linear: f32) -> u8 {
    if !linear.is_finite() || linear <= 0.0 {
        return 0;
    }
    if linear >= 1.0 {
        return 255;
    }
    let srgb = if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[inline]
fn decode_pixel_rgba(pixel: &[u8], format: SourcePixelFormat) -> [u8; 4] {
    match format {
        SourcePixelFormat::Bgra8 => [pixel[2], pixel[1], pixel[0], 255],
        SourcePixelFormat::R10G10B10A2Unorm => {
            let v = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
            let r10 = v & 0x3ff;
            let g10 = (v >> 10) & 0x3ff;
            let b10 = (v >> 20) & 0x3ff;
            [
                ((r10 * 255 + 511) / 1023) as u8,
                ((g10 * 255 + 511) / 1023) as u8,
                ((b10 * 255 + 511) / 1023) as u8,
                255,
            ]
        }
        SourcePixelFormat::R16G16B16A16Float => {
            let r = linear_scrgb_to_srgb_u8(f16_to_f32(u16::from_le_bytes([pixel[0], pixel[1]])));
            let g = linear_scrgb_to_srgb_u8(f16_to_f32(u16::from_le_bytes([pixel[2], pixel[3]])));
            let b = linear_scrgb_to_srgb_u8(f16_to_f32(u16::from_le_bytes([pixel[4], pixel[5]])));
            [r, g, b, 255]
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub(crate) fn copy_bgra_strided_to_rgba(
    src: &[u8],
    src_stride: usize,
    width: u32,
    height: u32,
    out: &mut RawRgbaFrame,
) -> Result<(), String> {
    copy_dxgi_strided_to_rgba(
        src,
        src_stride,
        width,
        height,
        SourcePixelFormat::Bgra8,
        PixelRotation::Identity,
        out,
    )
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn copy_dxgi_strided_to_rgba(
    src: &[u8],
    src_stride: usize,
    src_width: u32,
    src_height: u32,
    format: SourcePixelFormat,
    rotation: PixelRotation,
    out: &mut RawRgbaFrame,
) -> Result<(), String> {
    if src_width == 0 || src_height == 0 {
        return Err("BGRA frame dimensions must be non-zero".to_string());
    }
    let sw = usize::try_from(src_width).map_err(|_| "BGRA width overflow".to_string())?;
    let sh = usize::try_from(src_height).map_err(|_| "BGRA height overflow".to_string())?;
    let bpp = format.bytes_per_pixel();
    let src_row_bytes = sw
        .checked_mul(bpp)
        .ok_or_else(|| "BGRA row byte length overflow".to_string())?;
    if src_stride < src_row_bytes {
        return Err(format!(
            "BGRA stride {src_stride} smaller than row bytes {src_row_bytes}"
        ));
    }
    let required = (sh - 1)
        .checked_mul(src_stride)
        .and_then(|off| off.checked_add(src_row_bytes))
        .ok_or_else(|| "BGRA source buffer size overflow".to_string())?;
    if src.len() < required {
        return Err(format!(
            "BGRA buffer too small: need {required} bytes, got {}",
            src.len()
        ));
    }

    let (dst_w_u32, dst_h_u32) = match rotation {
        PixelRotation::Identity | PixelRotation::Rotate180 => (src_width, src_height),
        PixelRotation::Rotate90 | PixelRotation::Rotate270 => (src_height, src_width),
    };
    let dw = usize::try_from(dst_w_u32).map_err(|_| "RGBA width overflow".to_string())?;
    let dh = usize::try_from(dst_h_u32).map_err(|_| "RGBA height overflow".to_string())?;
    let dst_row_bytes = dw
        .checked_mul(4)
        .ok_or_else(|| "RGBA row byte length overflow".to_string())?;
    let dst_len = dst_row_bytes
        .checked_mul(dh)
        .ok_or_else(|| "RGBA destination buffer size overflow".to_string())?;

    out.width = dst_w_u32;
    out.height = dst_h_u32;
    out.rgba.resize(dst_len, 0);

    if format == SourcePixelFormat::Bgra8 && rotation == PixelRotation::Identity {
        if src_stride == dst_row_bytes {
            convert_bgra_row_to_rgba(&src[..dst_len], &mut out.rgba[..dst_len]);
        } else {
            for row in 0..sh {
                let s0 = row * src_stride;
                let d0 = row * dst_row_bytes;
                convert_bgra_row_to_rgba(
                    &src[s0..s0 + src_row_bytes],
                    &mut out.rgba[d0..d0 + dst_row_bytes],
                );
            }
        }
        return Ok(());
    }

    for dy in 0..dh {
        let d_row = dy * dst_row_bytes;
        for dx in 0..dw {
            let (sx, sy) = match rotation {
                PixelRotation::Identity => (dx, dy),
                PixelRotation::Rotate90 => (sw - 1 - dy, dx),
                PixelRotation::Rotate180 => (sw - 1 - dx, sh - 1 - dy),
                PixelRotation::Rotate270 => (dy, sh - 1 - dx),
            };
            let s_off = sy * src_stride + sx * bpp;
            let d_off = d_row + dx * 4;
            let rgba = decode_pixel_rgba(&src[s_off..s_off + bpp], format);
            out.rgba[d_off..d_off + 4].copy_from_slice(&rgba);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_bgra_tight_stride_swaps_channels_and_forces_opaque_alpha() {
        let mut src = Vec::with_capacity(80);
        for idx in 0..20u8 {
            src.extend_from_slice(&[idx * 3, idx * 5, idx * 7, 0]);
        }
        let mut out = RawRgbaFrame::default();
        copy_bgra_strided_to_rgba(&src, 40, 10, 2, &mut out).expect("tight stride copy ok");
        assert_eq!((out.width, out.height, out.rgba.len()), (10, 2, 80));
        for (idx, px) in out.rgba.as_chunks::<4>().0.iter().enumerate() {
            let i = idx as u8;
            assert_eq!(*px, [i * 7, i * 5, i * 3, 255]);
        }
    }

    #[test]
    fn copy_bgra_padded_stride_ignores_row_padding_bytes() {
        let mut src = vec![0xAAu8; 48];
        src[0..12].copy_from_slice(&[10, 20, 30, 0, 40, 50, 60, 128, 70, 80, 90, 255]);
        src[24..36].copy_from_slice(&[1, 2, 3, 0, 4, 5, 6, 64, 7, 8, 9, 200]);

        let mut out = RawRgbaFrame::default();
        copy_bgra_strided_to_rgba(&src, 24, 3, 2, &mut out).expect("padded stride copy ok");
        assert_eq!(
            out.rgba,
            [
                30, 20, 10, 255, 60, 50, 40, 255, 90, 80, 70, 255, 3, 2, 1, 255, 6, 5, 4, 255, 9,
                8, 7, 255,
            ]
        );
    }

    #[test]
    fn copy_bgra_rejects_zero_dims_small_stride_and_short_buffer() {
        let mut out = RawRgbaFrame::default();
        assert!(copy_bgra_strided_to_rgba(&[0; 16], 8, 0, 2, &mut out).is_err());
        assert!(copy_bgra_strided_to_rgba(&[0; 16], 8, 2, 0, &mut out).is_err());
        assert!(copy_bgra_strided_to_rgba(&[0; 32], 12, 4, 2, &mut out).is_err());
        assert!(copy_bgra_strided_to_rgba(&[0; 27], 20, 2, 2, &mut out).is_err());
    }

    #[test]
    fn copy_dxgi_rotations_map_all_four_orientations_accurately() {
        // 3x2 unrotated source texture with distinct R channel per pixel:
        // row 0: [1, 2, 3]
        // row 1: [4, 5, 6]
        let mut src = Vec::with_capacity(24);
        for id in 1..=6u8 {
            src.extend_from_slice(&[id * 10, 0, id, 0]);
        }
        let mut out = RawRgbaFrame::default();
        let r_at = |frame: &RawRgbaFrame, x: u32, y: u32| -> u8 {
            frame.rgba[((y * frame.width + x) * 4) as usize]
        };

        copy_dxgi_strided_to_rgba(
            &src,
            12,
            3,
            2,
            SourcePixelFormat::Bgra8,
            PixelRotation::Identity,
            &mut out,
        )
        .unwrap();
        assert_eq!((out.width, out.height), (3, 2));
        assert_eq!(
            (
                r_at(&out, 0, 0),
                r_at(&out, 2, 0),
                r_at(&out, 0, 1),
                r_at(&out, 2, 1)
            ),
            (1, 3, 4, 6)
        );

        // DXGI_MODE_ROTATION_ROTATE90 -> 2x3 portrait:
        // top-left (0,0) reads scanout top-right (3), top-right (1,0) reads scanout bottom-right (6),
        // bottom-left (0,2) reads scanout top-left (1).
        copy_dxgi_strided_to_rgba(
            &src,
            12,
            3,
            2,
            SourcePixelFormat::Bgra8,
            PixelRotation::Rotate90,
            &mut out,
        )
        .unwrap();
        assert_eq!((out.width, out.height), (2, 3));
        assert_eq!(
            (
                r_at(&out, 0, 0),
                r_at(&out, 1, 0),
                r_at(&out, 0, 1),
                r_at(&out, 1, 1),
                r_at(&out, 0, 2),
                r_at(&out, 1, 2),
            ),
            (3, 6, 2, 5, 1, 4)
        );

        copy_dxgi_strided_to_rgba(
            &src,
            12,
            3,
            2,
            SourcePixelFormat::Bgra8,
            PixelRotation::Rotate180,
            &mut out,
        )
        .unwrap();
        assert_eq!((out.width, out.height), (3, 2));
        assert_eq!(
            (
                r_at(&out, 0, 0),
                r_at(&out, 2, 0),
                r_at(&out, 0, 1),
                r_at(&out, 2, 1)
            ),
            (6, 4, 3, 1)
        );

        // DXGI_MODE_ROTATION_ROTATE270 -> 2x3 portrait:
        // top-left (0,0) reads scanout bottom-left (4), top-right (1,0) reads scanout top-left (1),
        // bottom-right (1,2) reads scanout top-right (3).
        copy_dxgi_strided_to_rgba(
            &src,
            12,
            3,
            2,
            SourcePixelFormat::Bgra8,
            PixelRotation::Rotate270,
            &mut out,
        )
        .unwrap();
        assert_eq!((out.width, out.height), (2, 3));
        assert_eq!(
            (
                r_at(&out, 0, 0),
                r_at(&out, 1, 0),
                r_at(&out, 0, 1),
                r_at(&out, 1, 1),
                r_at(&out, 0, 2),
                r_at(&out, 1, 2),
            ),
            (4, 1, 5, 2, 6, 3)
        );
    }

    #[test]
    fn copy_dxgi_supports_r10g10b10a2_and_fp16_scrgb_formats() {
        // 10-bit: R=1023, G=512, B=0, A=3 -> RGBA [255, 128, 0, 255]
        let (r10, g10, b10, a2) = (1023u32, 512u32, 0u32, 3u32);
        let px_10bit: u32 = r10 | (g10 << 10) | (b10 << 20) | (a2 << 30);
        let mut out = RawRgbaFrame::default();
        copy_dxgi_strided_to_rgba(
            &px_10bit.to_le_bytes(),
            4,
            1,
            1,
            SourcePixelFormat::R10G10B10A2Unorm,
            PixelRotation::Identity,
            &mut out,
        )
        .unwrap();
        assert_eq!(out.rgba, [255, 128, 0, 255]);

        // FP16 scRGB: R=1.0 (0x3c00), G=0.25 (0x3400), B=-0.5 (0xb800 -> 0), A=1.0 (0x3c00)
        // Plus HDR highlight pixel R=2.5 (0x4100 -> clamped 255)
        let mut fp16_buf = Vec::with_capacity(16);
        for bits in [0x3c00u16, 0x3400, 0xb800, 0x3c00, 0x4100, 0x0000, 0x7e00, 0x3c00] {
            fp16_buf.extend_from_slice(&bits.to_le_bytes());
        }
        copy_dxgi_strided_to_rgba(
            &fp16_buf,
            16,
            2,
            1,
            SourcePixelFormat::R16G16B16A16Float,
            PixelRotation::Identity,
            &mut out,
        )
        .unwrap();
        // sRGB(0.25) = round((1.055 * 0.25^(1/2.4) - 0.055) * 255) = 137
        assert_eq!(&out.rgba[0..4], &[255, 137, 0, 255]);
        assert_eq!(&out.rgba[4..8], &[255, 0, 0, 255]);
    }

    #[test]
    fn bgra_row_conversion_matches_scalar_reference_across_widths_and_padded_strides() {
        for width in [1u32, 3, 7, 15, 16, 17, 31, 32, 33, 63, 64, 127, 192] {
            let height = 3u32;
            let tight_stride = (width as usize) * 4;
            for pad in [0usize, 12, 64] {
                let stride = tight_stride + pad;
                let mut src = vec![0x5Au8; stride * (height as usize)];
                for y in 0..(height as usize) {
                    for x in 0..(width as usize) {
                        let off = y * stride + x * 4;
                        src[off] = ((x * 7 + y * 13) & 0xff) as u8; // B
                        src[off + 1] = ((x * 11 + y * 5) & 0xff) as u8; // G
                        src[off + 2] = ((x * 3 + y * 19) & 0xff) as u8; // R
                        src[off + 3] = ((x + y) & 0xff) as u8; // A (must become 255)
                    }
                }
                let mut actual = RawRgbaFrame::default();
                copy_bgra_strided_to_rgba(&src, stride, width, height, &mut actual)
                    .expect("strided BGRA copy ok");

                let mut expected = vec![0u8; tight_stride * (height as usize)];
                for y in 0..(height as usize) {
                    convert_bgra_row_to_rgba_scalar(
                        &src[y * stride..y * stride + tight_stride],
                        &mut expected[y * tight_stride..(y + 1) * tight_stride],
                    );
                }
                assert_eq!(
                    actual.rgba, expected,
                    "byte-exact mismatch at width={width}, pad={pad}"
                );
            }
        }
    }
}