use std::time::{Duration, Instant};

use iwr_capture::{
    h264_bitrate_kbps_for_settings, h264_level52_capped_fps, render_synthetic_rgba,
    H264StreamEncoder,
};
use iwr_protocol::{
    decode_h264_video_payload, scan_annex_b_nal_types, CodecPreference, QualityPreset,
    QualitySettings, H264_FLAG_KEYFRAME, VIDEO_CODEC_H264,
};

fn h264_quality(preset: QualityPreset, bitrate_kbps: Option<u32>, fps: Option<u32>) -> QualitySettings {
    QualitySettings {
        preset,
        bitrate_kbps,
        fps,
        codec: CodecPreference::H264,
    }
}

#[test]
fn software_ipcm_h264_encodes_valid_annex_b_idr_deltas_unchanged_skips_and_resizes() {
    let mut enc = H264StreamEncoder::new(true).expect("fake_capture H264 encoder");
    assert!(!enc.is_hardware());
    let q = h264_quality(QualityPreset::Balanced, None, None);
    assert_eq!(h264_bitrate_kbps_for_settings(&q, 1000), 8_000);
    assert_eq!(h264_bitrate_kbps_for_settings(&q, 500), 4_000);

    let t0 = Instant::now();
    let f0 = render_synthetic_rgba(320, 180, 0);
    let e0 = enc
        .encode_next(&f0, &q, 1000, 60, false, true, t0)
        .expect("encode IDR")
        .expect("must emit first frame");
    assert_eq!(e0.codec, VIDEO_CODEC_H264);
    assert_eq!((e0.width, e0.height), (320, 180));
    assert!(enc.has_pending_lossless_settle());
    assert!(!enc.should_emit_lossless_settle(t0 + Duration::from_millis(50)));
    assert!(enc.should_emit_lossless_settle(t0 + Duration::from_millis(200)));

    let (flags0, annex_b0) = decode_h264_video_payload(&e0.bytes).expect("valid keyframe payload");
    assert_eq!(flags0, H264_FLAG_KEYFRAME);
    assert_eq!(scan_annex_b_nal_types(annex_b0), vec![7, 8, 5]);

    // Identical frame is skipped cleanly.
    let dup = enc
        .encode_next(&f0, &q, 1000, 60, false, true, t0 + Duration::from_millis(16))
        .expect("encode duplicate");
    assert!(dup.is_none());

    // Delta frame with bottom moving bar emits compact P-slice (NAL type 1).
    let f1 = render_synthetic_rgba(320, 180, 3);
    let e1 = enc
        .encode_next(&f1, &q, 1000, 60, false, true, t0 + Duration::from_millis(32))
        .expect("encode delta")
        .expect("must emit delta");
    let (flags1, annex_b1) = decode_h264_video_payload(&e1.bytes).expect("valid delta payload");
    assert_eq!(flags1, 0);
    assert_eq!(scan_annex_b_nal_types(annex_b1), vec![1]);
    assert!(
        e1.bytes.len() < e0.bytes.len() / 2,
        "P_Skip delta ({}) should be much smaller than full IDR ({})",
        e1.bytes.len(),
        e0.bytes.len()
    );

    // Odd portrait resolution change (393x852) forces a fresh IDR keyframe with SPS+PPS+IDR.
    let portrait = render_synthetic_rgba(393, 852, 1);
    let ep = enc
        .encode_next(&portrait, &q, 1000, 60, false, false, t0 + Duration::from_millis(48))
        .expect("encode odd portrait")
        .expect("must emit resized keyframe");
    assert_eq!((ep.width, ep.height), (393, 852));
    let (flagsp, annex_bp) = decode_h264_video_payload(&ep.bytes).expect("valid portrait payload");
    assert_eq!(flagsp, H264_FLAG_KEYFRAME);
    assert_eq!(scan_annex_b_nal_types(annex_bp), vec![7, 8, 5]);
}

#[test]
fn h264_skips_full_frame_png_settle_above_megapixel_budget() {
    let mut enc = H264StreamEncoder::new_software();
    let q = h264_quality(QualityPreset::Hd, None, None);
    let t0 = Instant::now();

    // 1920x1080 = 2.07 MP > H264_MAX_LOSSLESS_SETTLE_PIXELS (1 MP) -> must not schedule full-frame PNG settle
    let hd = render_synthetic_rgba(1920, 1080, 0);
    let encoded = enc
        .encode_next(&hd, &q, 1000, 60, false, true, t0)
        .expect("encode 1080p")
        .expect("emit 1080p IDR");
    assert_eq!(encoded.codec, VIDEO_CODEC_H264);
    assert!(
        !enc.has_pending_lossless_settle(),
        "high-res H.264 frames (>1 MP) must skip full-screen PNG settle"
    );
    assert!(enc
        .encode_lossless_settle_if_due(&hd, true, true, t0 + Duration::from_secs(1))
        .expect("settle check")
        .is_none());
}

#[test]
fn h264_level52_fps_cap_keeps_4k_within_level_5_2_while_preserving_120fps_on_tablet_and_1080p() {
    assert_eq!(h264_level52_capped_fps(3840, 2160, 120), 60);
    assert_eq!(h264_level52_capped_fps(3840, 2160, 60), 60);
    assert_eq!(h264_level52_capped_fps(3840, 2160, 30), 30);
    assert_eq!(h264_level52_capped_fps(2420, 1668, 120), 120);
    assert_eq!(h264_level52_capped_fps(1320, 2322, 120), 120);
    assert_eq!(h264_level52_capped_fps(1920, 1080, 120), 120);
    assert_eq!(h264_level52_capped_fps(0, 0, 120), 120);
}

#[cfg(target_os = "macos")]
mod macos_vt_tests {
    use super::*;
    use iwr_capture::RawRgbaFrame;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, Mutex};

    #[repr(C, packed(4))]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreMedia", kind = "framework")]
    extern "C" {
        fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
            allocator: *const c_void,
            parameter_set_count: usize,
            parameter_set_pointers: *const *const u8,
            parameter_set_sizes: *const usize,
            nal_unit_header_length: i32,
            format_description_out: *mut *const c_void,
        ) -> i32;
        fn CMBlockBufferCreateWithMemoryBlock(
            structure_allocator: *const c_void,
            memory_block: *mut c_void,
            block_length: usize,
            block_allocator: *const c_void,
            custom_block_source: *const c_void,
            offset_to_data: usize,
            data_length: usize,
            flags: u32,
            block_buffer_out: *mut *mut c_void,
        ) -> i32;
        fn CMSampleBufferCreateReady(
            allocator: *const c_void,
            data_buffer: *mut c_void,
            format_description: *const c_void,
            num_samples: isize,
            num_sample_timing_entries: isize,
            sample_timing_array: *const c_void,
            num_sample_size_entries: isize,
            sample_size_array: *const usize,
            sample_buffer_out: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        fn CVPixelBufferGetWidth(pixel_buffer: *mut c_void) -> usize;
        fn CVPixelBufferGetHeight(pixel_buffer: *mut c_void) -> usize;
    }

    #[repr(C)]
    struct VTDecompressionOutputCallbackRecord {
        decompression_output_callback: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            i32,
            u32,
            *mut c_void,
            CMTime,
            CMTime,
        ),
        decompression_output_ref_con: *mut c_void,
    }

    #[link(name = "VideoToolbox", kind = "framework")]
    extern "C" {
        fn VTDecompressionSessionCreate(
            allocator: *const c_void,
            video_format_description: *const c_void,
            video_decoder_specification: *const c_void,
            destination_image_buffer_attributes: *const c_void,
            output_callback: *const VTDecompressionOutputCallbackRecord,
            decompression_session_out: *mut *mut c_void,
        ) -> i32;
        fn VTDecompressionSessionDecodeFrame(
            session: *mut c_void,
            sample_buffer: *mut c_void,
            decode_flags: u32,
            source_frame_ref_con: *mut c_void,
            info_flags_out: *mut u32,
        ) -> i32;
        fn VTDecompressionSessionWaitForAsynchronousFrames(session: *mut c_void) -> i32;
        fn VTDecompressionSessionInvalidate(session: *mut c_void);
    }

    fn split_annex_b_nalus(annex_b: &[u8]) -> Vec<&[u8]> {
        let mut starts = Vec::new();
        let mut i = 0usize;
        while i + 3 < annex_b.len() {
            if annex_b[i] == 0 && annex_b[i + 1] == 0 && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                starts.push((i, i + 4));
                i += 4;
            } else if annex_b[i] == 0 && annex_b[i + 1] == 0 && annex_b[i + 2] == 1 {
                starts.push((i, i + 3));
                i += 3;
            } else {
                i += 1;
            }
        }
        let mut out = Vec::with_capacity(starts.len());
        for idx in 0..starts.len() {
            let data_start = starts[idx].1;
            let data_end = starts.get(idx + 1).map_or(annex_b.len(), |s| s.0);
            out.push(&annex_b[data_start..data_end]);
        }
        out
    }

    unsafe extern "C" fn on_decoded_frame(
        ref_con: *mut c_void,
        _source_ref: *mut c_void,
        status: i32,
        _info_flags: u32,
        image_buffer: *mut c_void,
        _pts: CMTime,
        _dur: CMTime,
    ) {
        let out = unsafe { &*ref_con.cast::<Mutex<Vec<Result<(usize, usize), i32>>>>() };
        let mut guard = out.lock().unwrap();
        if status != 0 || image_buffer.is_null() {
            guard.push(Err(status));
        } else {
            let w = unsafe { CVPixelBufferGetWidth(image_buffer) };
            let h = unsafe { CVPixelBufferGetHeight(image_buffer) };
            guard.push(Ok((w, h)));
        }
    }

    fn verify_annex_b_sequence_decodes_via_videotoolbox(packets: &[&[u8]]) -> Vec<(usize, usize)> {
        let first_nalus = split_annex_b_nalus(packets[0]);
        let sps = *first_nalus.iter().find(|n| (n[0] & 0x1f) == 7).expect("SPS");
        let pps = *first_nalus.iter().find(|n| (n[0] & 0x1f) == 8).expect("PPS");
        let ptrs = [sps.as_ptr(), pps.as_ptr()];
        let sizes = [sps.len(), pps.len()];
        let mut fmt_desc: *const c_void = null();
        let rc = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                null(), 2, ptrs.as_ptr(), sizes.as_ptr(), 4, &mut fmt_desc,
            )
        };
        assert_eq!(rc, 0, "CMVideoFormatDescriptionCreateFromH264ParameterSets must accept SPS/PPS");

        let decoded = Arc::new(Mutex::new(Vec::<Result<(usize, usize), i32>>::new()));
        let cb_rec = VTDecompressionOutputCallbackRecord {
            decompression_output_callback: on_decoded_frame,
            decompression_output_ref_con: Arc::as_ptr(&decoded).cast_mut().cast(),
        };
        let mut dec_sess: *mut c_void = null_mut();
        let drc = unsafe {
            VTDecompressionSessionCreate(null(), fmt_desc, null(), null(), &cb_rec, &mut dec_sess)
        };
        assert_eq!(drc, 0, "VTDecompressionSessionCreate failed: {drc}");

        for pkt in packets {
            let nalus = split_annex_b_nalus(pkt);
            let mut avcc = Vec::new();
            for nalu in nalus {
                let ntype = nalu[0] & 0x1f;
                if ntype != 7 && ntype != 8 {
                    avcc.extend_from_slice(&(nalu.len() as u32).to_be_bytes());
                    avcc.extend_from_slice(nalu);
                }
            }
            let sample_size = avcc.len();
            let mut block_buf: *mut c_void = null_mut();
            // kCFAllocatorNull = externally owned avcc slice alive until WaitForAsynchronousFrames
            extern "C" {
                static kCFAllocatorNull: *const c_void;
            }
            let brc = unsafe {
                CMBlockBufferCreateWithMemoryBlock(
                    null(),
                    avcc.as_mut_ptr().cast(),
                    sample_size,
                    kCFAllocatorNull,
                    null(),
                    0,
                    sample_size,
                    0,
                    &mut block_buf,
                )
            };
            assert_eq!(brc, 0);
            let mut sample_buf: *mut c_void = null_mut();
            let src = unsafe {
                CMSampleBufferCreateReady(
                    null(), block_buf, fmt_desc, 1, 0, null(), 1, &sample_size, &mut sample_buf,
                )
            };
            assert_eq!(src, 0);
            let mut info_flags = 0u32;
            let frc = unsafe {
                VTDecompressionSessionDecodeFrame(dec_sess, sample_buf, 0, null_mut(), &mut info_flags)
            };
            assert_eq!(frc, 0, "VTDecompressionSessionDecodeFrame failed: {frc}");
            let wrc = unsafe { VTDecompressionSessionWaitForAsynchronousFrames(dec_sess) };
            assert_eq!(wrc, 0);
            unsafe {
                CFRelease(sample_buf);
                CFRelease(block_buf);
            }
        }

        unsafe {
            VTDecompressionSessionInvalidate(dec_sess);
            CFRelease(dec_sess);
            CFRelease(fmt_desc);
        }
        let guard = decoded.lock().unwrap();
        guard
            .iter()
            .map(|r| r.expect("VideoToolbox decoder must decode frame cleanly"))
            .collect()
    }

    #[test]
    fn pure_rust_ipcm_idr_and_pskip_delta_decode_cleanly_in_apple_videotoolbox() {
        let mut enc = H264StreamEncoder::new_software();
        let q = h264_quality(QualityPreset::Hd, None, None);
        let t0 = Instant::now();

        let f0 = render_synthetic_rgba(320, 180, 0);
        let e0 = enc.encode_next(&f0, &q, 1000, 60, false, false, t0).unwrap().unwrap();
        let (_, ab0) = decode_h264_video_payload(&e0.bytes).unwrap();

        // Frame 1: middle macroblocks dirty, trailing macroblocks skipped.
        let mut f1 = f0.clone();
        let mid_off = (80 * 320 + 80) * 4;
        f1.rgba[mid_off..mid_off + 4].copy_from_slice(&[250, 20, 20, 255]);
        let e1 = enc
            .encode_next(&f1, &q, 1000, 60, false, false, t0 + Duration::from_millis(16))
            .unwrap()
            .unwrap();
        let (_, ab1) = decode_h264_video_payload(&e1.bytes).unwrap();

        // Frame 2: very last bottom-right pixel dirty (skip_run == 0 at end of frame).
        let mut f2 = f1.clone();
        let last_off = f2.rgba.len() - 4;
        f2.rgba[last_off..last_off + 4].copy_from_slice(&[20, 250, 40, 255]);
        let e2 = enc
            .encode_next(&f2, &q, 1000, 60, false, false, t0 + Duration::from_millis(32))
            .unwrap()
            .unwrap();
        let (_, ab2) = decode_h264_video_payload(&e2.bytes).unwrap();

        let dims = verify_annex_b_sequence_decodes_via_videotoolbox(&[ab0, ab1, ab2]);
        assert_eq!(dims, vec![(320, 180), (320, 180), (320, 180)]);
    }

    #[test]
    fn macos_videotoolbox_hardware_h264_encodes_idr_deltas_bitrate_changes_and_decodes() {
        let mut enc = H264StreamEncoder::new_hardware().expect("macOS VideoToolbox H264 encoder");
        assert!(enc.is_hardware());
        let q = h264_quality(QualityPreset::Custom, Some(12_000), Some(120));
        let t0 = Instant::now();

        let f0: RawRgbaFrame = render_synthetic_rgba(640, 360, 0);
        let e0 = enc
            .encode_next(&f0, &q, 1000, 120, false, false, t0)
            .expect("VT encode IDR")
            .expect("must emit VT IDR");
        assert_eq!(e0.codec, VIDEO_CODEC_H264);
        let (flags0, ab0) = decode_h264_video_payload(&e0.bytes).expect("valid VT keyframe");
        assert_eq!(flags0, H264_FLAG_KEYFRAME);
        let types0 = scan_annex_b_nal_types(ab0);
        assert!(types0.contains(&7) && types0.contains(&8) && types0.contains(&5));

        let f1 = render_synthetic_rgba(640, 360, 4);
        let e1 = enc
            .encode_next(&f1, &q, 500, 60, false, false, t0 + Duration::from_millis(16))
            .expect("VT encode delta")
            .expect("must emit VT delta");
        let (flags1, ab1) = decode_h264_video_payload(&e1.bytes).expect("valid VT delta");
        assert_eq!(flags1, 0);

        let f2 = render_synthetic_rgba(640, 360, 8);
        let e2 = enc
            .encode_next(&f2, &q, 1000, 120, true, false, t0 + Duration::from_millis(32))
            .expect("VT encode forced keyframe")
            .expect("must emit forced keyframe");
        let (flags2, ab2) = decode_h264_video_payload(&e2.bytes).expect("valid forced keyframe");
        assert_eq!(flags2, H264_FLAG_KEYFRAME);

        let dims = verify_annex_b_sequence_decodes_via_videotoolbox(&[ab0, ab1, ab2]);
        assert_eq!(dims, vec![(640, 360), (640, 360), (640, 360)]);
    }

    #[test]
    fn macos_videotoolbox_zero_copy_native_cvpixelbuffer_encodes_async_and_decodes() {
        use iwr_capture::macos_vt_h264::MacosVtH264Encoder;
        use iwr_capture::MacosPixelBuffer;

        #[link(name = "CoreVideo", kind = "framework")]
        extern "C" {
            fn CVPixelBufferCreate(
                allocator: *const c_void,
                width: usize,
                height: usize,
                pixel_format_type: u32,
                pixel_buffer_attributes: *const c_void,
                pixel_buffer_out: *mut *mut c_void,
            ) -> i32;
            fn CVPixelBufferLockBaseAddress(pb: *mut c_void, flags: u64) -> i32;
            fn CVPixelBufferUnlockBaseAddress(pb: *mut c_void, flags: u64) -> i32;
            fn CVPixelBufferGetBaseAddress(pb: *mut c_void) -> *mut c_void;
            fn CVPixelBufferGetBytesPerRow(pb: *mut c_void) -> usize;
        }

        const K_BGRA: u32 = 0x4247_5241;
        let make_pb = |seed: u8| -> MacosPixelBuffer {
            let mut raw: *mut c_void = null_mut();
            let rc = unsafe { CVPixelBufferCreate(null(), 640, 360, K_BGRA, null(), &mut raw) };
            assert_eq!(rc, 0);
            assert!(!raw.is_null());
            assert_eq!(unsafe { CVPixelBufferLockBaseAddress(raw, 0) }, 0);
            let base = unsafe { CVPixelBufferGetBaseAddress(raw) }.cast::<u8>();
            let bpr = unsafe { CVPixelBufferGetBytesPerRow(raw) };
            for y in 0..360usize {
                let row = unsafe { std::slice::from_raw_parts_mut(base.add(y * bpr), 640 * 4) };
                for x in 0..640usize {
                    let off = x * 4;
                    row[off] = (x as u8).wrapping_add(seed);
                    row[off + 1] = (y as u8).wrapping_add(seed);
                    row[off + 2] = seed.wrapping_mul(17);
                    row[off + 3] = 255;
                }
            }
            assert_eq!(unsafe { CVPixelBufferUnlockBaseAddress(raw, 0) }, 0);
            // Retain via public-facing FFI helper and release our original Create ref.
            let mut enc_buf = RawRgbaFrame::default();
            let wrapped = unsafe {
                // SAFETY: `raw` is a newly created +1 CVPixelBuffer; clone via MacosPixelBuffer then release `raw`.
                let ptr = raw;
                let res = MacosPixelBuffer::retain_raw(ptr)
                    .expect("retain CVPixelBuffer");
                CFRelease(ptr);
                res
            };
            wrapped.copy_to_rgba(&mut enc_buf).expect("copy_to_rgba ok");
            assert_eq!((enc_buf.width, enc_buf.height), (640, 360));
            wrapped
        };

        let pb0 = make_pb(1);
        let pb1 = make_pb(5);
        let pb2 = make_pb(9);

        let mut vt = MacosVtH264Encoder::new().expect("VT encoder");
        let (f0, ab0) = vt
            .encode_pixel_buffer(&pb0, 12_000, 60, true)
            .expect("zero-copy IDR")
            .expect("must emit IDR");
        assert_ne!(f0 & H264_FLAG_KEYFRAME, 0);
        let (f1, ab1) = vt
            .encode_pixel_buffer(&pb1, 12_000, 60, false)
            .expect("zero-copy delta 1")
            .expect("must emit delta 1");
        assert_eq!(f1, 0);
        let (f2, ab2) = vt
            .encode_pixel_buffer(&pb2, 12_000, 60, false)
            .expect("zero-copy delta 2")
            .expect("must emit delta 2");
        assert_eq!(f2, 0);
        vt.flush();

        let dims = verify_annex_b_sequence_decodes_via_videotoolbox(&[&ab0, &ab1, &ab2]);
        assert_eq!(dims, vec![(640, 360), (640, 360), (640, 360)]);
    }

    #[test]
    fn macos_videotoolbox_h264_caps_4k_120fps_to_level_5_2_and_decodes_tablet_resolution() {
        let mut enc = H264StreamEncoder::new_hardware().expect("macOS VideoToolbox H264 encoder");
        let q = h264_quality(QualityPreset::Custom, Some(100_000), Some(120));
        let t0 = Instant::now();

        let uhd = render_synthetic_rgba(3840, 2160, 0);
        let e_uhd = enc
            .encode_next(&uhd, &q, 1000, 120, true, false, t0)
            .expect("VT encode 4K@120")
            .expect("must emit 4K IDR");
        let (flags_uhd, ab_uhd) = decode_h264_video_payload(&e_uhd.bytes).expect("valid 4K payload");
        assert_eq!(flags_uhd, H264_FLAG_KEYFRAME);
        let sps_uhd = split_annex_b_nalus(ab_uhd)
            .into_iter()
            .find(|n| (n[0] & 0x1f) == 7)
            .expect("4K SPS");
        assert!(sps_uhd.len() >= 4, "SPS must carry profile/constraints/level");
        assert!(
            sps_uhd[3] <= 0x34,
            "4K@120fps H.264 level_idc must stay <= Level 5.2 (0x34), got 0x{:02x}",
            sps_uhd[3]
        );

        // Tablet resolution (2420x1668, non-multiple of 16) encodes and decodes cleanly.
        let tablet0 = render_synthetic_rgba(2420, 1668, 1);
        let tablet1 = render_synthetic_rgba(2420, 1668, 2);
        let e_t0 = enc
            .encode_next(&tablet0, &q, 1000, 120, false, false, t0 + Duration::from_millis(16))
            .expect("VT encode tablet IDR")
            .expect("must emit tablet IDR");
        let e_t1 = enc
            .encode_next(&tablet1, &q, 1000, 120, false, false, t0 + Duration::from_millis(32))
            .expect("VT encode tablet delta")
            .expect("must emit tablet delta");
        let (ft0, ab_t0) = decode_h264_video_payload(&e_t0.bytes).expect("valid tablet IDR");
        let (ft1, ab_t1) = decode_h264_video_payload(&e_t1.bytes).expect("valid tablet delta");
        assert_eq!(ft0, H264_FLAG_KEYFRAME);
        assert_eq!(ft1, 0);
        let sps_tablet = split_annex_b_nalus(ab_t0)
            .into_iter()
            .find(|n| (n[0] & 0x1f) == 7)
            .expect("tablet SPS");
        assert!(
            sps_tablet[3] <= 0x34,
            "tablet H.264 level_idc must stay <= Level 5.2 (0x34), got 0x{:02x}",
            sps_tablet[3]
        );
        let dims = verify_annex_b_sequence_decodes_via_videotoolbox(&[ab_t0, ab_t1]);
        assert_eq!(dims, vec![(2420, 1668), (2420, 1668)]);
    }
}
