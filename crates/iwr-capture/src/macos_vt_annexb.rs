use std::ffi::c_void;
use std::ptr::{null, null_mut};

use crate::macos_vt_ffi::{
    kCFBooleanTrue, kCMSampleAttachmentKey_NotSync, CFArrayGetCount, CFArrayGetValueAtIndex,
    CFDictionaryGetValueIfPresent, CMBlockBufferCopyDataBytes, CMBlockBufferGetDataLength,
    CMSampleBufferDataIsReady, CMSampleBufferGetDataBuffer, CMSampleBufferGetFormatDescription,
    CMSampleBufferGetSampleAttachmentsArray, CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
};

fn is_sample_buffer_sync(sbuf: *const c_void) -> bool {
    // SAFETY: [Category 8 — FFI] `sbuf` is a validated ready `CMSampleBufferRef`; returns unretained `CFArrayRef` or NULL.
    let arr = unsafe { CMSampleBufferGetSampleAttachmentsArray(sbuf, 0) };
    if arr.is_null() {
        return true;
    }
    // SAFETY: [Category 8 — FFI] `arr` is a valid non-null `CFArrayRef`.
    if unsafe { CFArrayGetCount(arr) } <= 0 {
        return true;
    }
    // SAFETY: [Category 8 — FFI] Index 0 is in bounds because `CFArrayGetCount(arr) > 0`.
    let dict = unsafe { CFArrayGetValueAtIndex(arr, 0) };
    if dict.is_null() {
        return true;
    }
    let mut val: *const c_void = null();
    // SAFETY: [Category 8 — FFI] `dict` is a valid `CFDictionaryRef` and `kCMSampleAttachmentKey_NotSync` is a static CFString.
    let present = unsafe { CFDictionaryGetValueIfPresent(dict, kCMSampleAttachmentKey_NotSync, &mut val) };
    // SAFETY: [Category 8 — FFI] Pointer equality comparison against static `kCFBooleanTrue` constant.
    present == 0 || val != unsafe { kCFBooleanTrue }
}

fn read_avcc_len(buf: &[u8], off: usize, hdr_len: usize) -> usize {
    match hdr_len {
        1 => usize::from(buf[off]),
        2 => usize::from(u16::from_be_bytes([buf[off], buf[off + 1]])),
        _ => u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]) as usize,
    }
}

pub(crate) fn extract_annex_b_from_sample_buffer(
    sbuf: *const c_void,
) -> Result<(bool, Vec<u8>), String> {
    if sbuf.is_null() {
        return Err("VideoToolbox sample buffer is null".to_string());
    }
    // SAFETY: [Category 8 — FFI] `sbuf` is non-null inside VideoToolbox output callback.
    if unsafe { CMSampleBufferDataIsReady(sbuf) } == 0 {
        return Err("VideoToolbox sample buffer data not ready".to_string());
    }
    // SAFETY: [Category 8 — FFI] `sbuf` is ready; returns unretained `CMFormatDescriptionRef`.
    let fmt = unsafe { CMSampleBufferGetFormatDescription(sbuf) };
    // SAFETY: [Category 8 — FFI] `sbuf` is ready; returns unretained `CMBlockBufferRef`.
    let block = unsafe { CMSampleBufferGetDataBuffer(sbuf) };
    if fmt.is_null() || block.is_null() {
        return Err("VideoToolbox sample buffer missing format or data block".to_string());
    }

    let mut param_count = 0usize;
    let mut nal_len_bytes = 4i32;
    // SAFETY: [Category 8 — FFI] Queries parameter-set count and AVCC NAL header byte length from `fmt`.
    let hdr_rc = unsafe {
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            fmt, 0, null_mut(), null_mut(), &mut param_count, &mut nal_len_bytes,
        )
    };
    if hdr_rc != 0 || !matches!(nal_len_bytes, 1 | 2 | 4) {
        return Err(format!("VideoToolbox H.264 format query failed: {hdr_rc}"));
    }
    let hdr_len = nal_len_bytes as usize;

    // SAFETY: [Category 8 — FFI] `block` is a valid `CMBlockBufferRef`.
    let data_len = unsafe { CMBlockBufferGetDataLength(block) };
    if data_len == 0 {
        return Err("VideoToolbox produced empty CMBlockBuffer".to_string());
    }
    let mut avcc = vec![0u8; data_len];
    // SAFETY: [Category 10 — Bounds] `avcc` has exact length `data_len` bytes allocated above.
    let copy_rc = unsafe { CMBlockBufferCopyDataBytes(block, 0, data_len, avcc.as_mut_ptr().cast()) };
    if copy_rc != 0 {
        return Err(format!("CMBlockBufferCopyDataBytes failed: {copy_rc}"));
    }

    let mut saw_idr = false;
    let mut off = 0usize;
    while off + hdr_len <= avcc.len() {
        let nalu_len = read_avcc_len(&avcc, off, hdr_len);
        off += hdr_len;
        if nalu_len == 0 || off + nalu_len > avcc.len() {
            return Err("VideoToolbox AVCC NALU length out of bounds".to_string());
        }
        if (avcc[off] & 0x1f) == 5 {
            saw_idr = true;
        }
        off += nalu_len;
    }

    let is_keyframe = is_sample_buffer_sync(sbuf) || saw_idr;
    let mut annex_b = Vec::with_capacity(data_len + 128);
    if is_keyframe {
        for idx in 0..param_count {
            let (mut ps_ptr, mut ps_len) = (null::<u8>(), 0usize);
            // SAFETY: [Category 8 — FFI] `idx < param_count`; returns pointer valid for lifetime of `fmt`.
            let rc = unsafe {
                CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    fmt, idx, &mut ps_ptr, &mut ps_len, null_mut(), null_mut(),
                )
            };
            if rc != 0 || ps_ptr.is_null() || ps_len == 0 {
                return Err(format!("Failed reading H.264 parameter set {idx}: {rc}"));
            }
            // SAFETY: [Category 10 — Bounds] `ps_ptr` is non-null and valid for `ps_len` bytes from `fmt`.
            let ps_slice = unsafe { std::slice::from_raw_parts(ps_ptr, ps_len) };
            annex_b.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            annex_b.extend_from_slice(ps_slice);
        }
    }

    let mut pos = 0usize;
    while pos + hdr_len <= avcc.len() {
        let nalu_len = read_avcc_len(&avcc, pos, hdr_len);
        pos += hdr_len;
        let nalu = &avcc[pos..pos + nalu_len];
        if !(is_keyframe && matches!(nalu[0] & 0x1f, 7 | 8)) {
            annex_b.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            annex_b.extend_from_slice(nalu);
        }
        pos += nalu_len;
    }

    Ok((is_keyframe, annex_b))
}
