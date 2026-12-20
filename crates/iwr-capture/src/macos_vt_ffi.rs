use std::ffi::{c_char, c_void, CStr};
use std::ptr::null;
use std::sync::{Arc, OnceLock};

pub(crate) type CFTypeRef = *const c_void;
pub(crate) type CFStringRef = *const c_void;
pub(crate) type CFDictionaryRef = *const c_void;
pub(crate) type CFIndex = isize;
pub(crate) type OSStatus = i32;

pub(crate) const K_CM_VIDEO_CODEC_TYPE_H264: u32 = 0x6176_6331; // 'avc1'
pub(crate) const K_CV_PIXEL_FORMAT_TYPE_32_BGRA: u32 = 0x4247_5241; // 'BGRA'
const K_CF_NUMBER_SINT32_TYPE: CFIndex = 3;
const K_CF_NUMBER_FLOAT64_TYPE: CFIndex = 6;

#[repr(C, packed(4))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct CMTime {
    pub(crate) value: i64,
    pub(crate) timescale: i32,
    pub(crate) flags: u32,
    pub(crate) epoch: i64,
}

pub(crate) const CM_TIME_INVALID: CMTime = CMTime { value: 0, timescale: 0, flags: 0, epoch: 0 };

impl CMTime {
    pub(crate) const fn valid(value: i64, timescale: i32) -> Self {
        Self { value, timescale, flags: 1, epoch: 0 }
    }
}

pub(crate) type VTCompressionOutputCallback = Option<
    unsafe extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void),
>;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub(crate) static kCFBooleanTrue: CFTypeRef;
    pub(crate) static kCFBooleanFalse: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;

    pub(crate) fn CFRelease(cf: CFTypeRef);
    fn CFNumberCreate(allocator: CFTypeRef, the_type: CFIndex, value_ptr: *const c_void) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: CFIndex,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    pub(crate) fn CFArrayGetCount(the_array: *const c_void) -> CFIndex;
    pub(crate) fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: CFIndex) -> *const c_void;
    pub(crate) fn CFDictionaryGetValueIfPresent(
        the_dict: *const c_void,
        key: *const c_void,
        value: *mut *const c_void,
    ) -> u8;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    pub(crate) static kCMSampleAttachmentKey_NotSync: CFStringRef;

    pub(crate) fn CMSampleBufferDataIsReady(sbuf: *const c_void) -> u8;
    pub(crate) fn CMSampleBufferGetSampleAttachmentsArray(
        sbuf: *const c_void,
        create_if_necessary: u8,
    ) -> *const c_void;
    pub(crate) fn CMSampleBufferGetFormatDescription(sbuf: *const c_void) -> *const c_void;
    pub(crate) fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        video_desc: *const c_void,
        parameter_set_index: usize,
        parameter_set_pointer_out: *mut *const u8,
        parameter_set_size_out: *mut usize,
        parameter_set_count_out: *mut usize,
        nal_unit_header_length_out: *mut i32,
    ) -> OSStatus;
    pub(crate) fn CMSampleBufferGetDataBuffer(sbuf: *const c_void) -> *const c_void;
    pub(crate) fn CMBlockBufferGetDataLength(the_buffer: *const c_void) -> usize;
    pub(crate) fn CMBlockBufferCopyDataBytes(
        the_source_buffer: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        destination: *mut c_void,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    pub(crate) fn CVPixelBufferCreateWithBytes(
        allocator: CFTypeRef,
        width: usize,
        height: usize,
        pixel_format_type: u32,
        base_address: *mut c_void,
        bytes_per_row: usize,
        release_callback: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
        release_ref_con: *mut c_void,
        pixel_buffer_attributes: CFDictionaryRef,
        pixel_buffer_out: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    pub(crate) static kVTCompressionPropertyKey_RealTime: CFStringRef;
    pub(crate) static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
    pub(crate) static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
    pub(crate) static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
    pub(crate) static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
    pub(crate) static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
    pub(crate) static kVTCompressionPropertyKey_MaxFrameDelayCount: CFStringRef;
    pub(crate) static kVTProfileLevel_H264_Baseline_AutoLevel: CFStringRef;
    pub(crate) static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;

    pub(crate) fn VTCompressionSessionCreate(
        allocator: CFTypeRef,
        width: i32,
        height: i32,
        codec_type: u32,
        encoder_specification: CFDictionaryRef,
        source_image_buffer_attributes: CFDictionaryRef,
        compressed_data_allocator: CFTypeRef,
        output_callback: VTCompressionOutputCallback,
        output_callback_ref_con: *mut c_void,
        compression_session_out: *mut *mut c_void,
    ) -> OSStatus;
    pub(crate) fn VTSessionSetProperty(
        session: *mut c_void,
        property_key: CFStringRef,
        property_value: CFTypeRef,
    ) -> OSStatus;
    pub(crate) fn VTCompressionSessionPrepareToEncodeFrames(session: *mut c_void) -> OSStatus;
    pub(crate) fn VTCompressionSessionEncodeFrame(
        session: *mut c_void,
        image_buffer: *mut c_void,
        presentation_time_stamp: CMTime,
        duration: CMTime,
        frame_properties: CFDictionaryRef,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut u32,
    ) -> OSStatus;
    pub(crate) fn VTCompressionSessionCompleteFrames(
        session: *mut c_void,
        complete_until_presentation_time_stamp: CMTime,
    ) -> OSStatus;
    pub(crate) fn VTCompressionSessionInvalidate(session: *mut c_void);
}

pub(crate) struct CfGuard(pub(crate) CFTypeRef);

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: [Category 12 — Resource Ownership] `CfGuard` owns a +1 CoreFoundation reference.
            unsafe { CFRelease(self.0) };
            self.0 = null();
        }
    }
}

pub(crate) fn create_single_cf_dict(key: CFStringRef, value: CFTypeRef) -> Option<CfGuard> {
    let keys = [key];
    let vals = [value];
    // SAFETY: [Category 8 — FFI] `keys` and `vals` are valid 1-element CFTypeRef arrays.
    let dict = unsafe {
        CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast(),
        )
    };
    (!dict.is_null()).then_some(CfGuard(dict))
}

fn lookup_cf_string_symbol(symbol: &CStr) -> Option<CFStringRef> {
    // SAFETY: [Category 8 — FFI] `symbol` is a NUL-terminated exported `CFStringRef` symbol name in loaded Apple frameworks.
    let addr = unsafe { libc::dlsym(libc::RTLD_DEFAULT, symbol.as_ptr().cast::<c_char>()) };
    if addr.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] Exported CoreFoundation string constants are `CFStringRef` globals stored at `addr`.
    let cf_ref = unsafe { *addr.cast::<CFStringRef>() };
    (!cf_ref.is_null()).then_some(cf_ref)
}

/// Runtime lookup for `kVTVideoEncoderSpecification_EnableLowLatencyRateControl` (macOS 11.3+).
/// Enabling low-latency rate control causes Apple VideoToolbox to emit SPS VUI
/// `bitstream_restriction_flag=1` with `max_num_reorder_frames=0`, which Apple WebKit's
/// WebCodecs `VideoDecoder` requires to output frame #1 immediately instead of buffering 16 frames.
pub(crate) fn vt_low_latency_rate_control_key() -> Option<CFStringRef> {
    static KEY: OnceLock<usize> = OnceLock::new();
    let raw = *KEY.get_or_init(|| {
        lookup_cf_string_symbol(c"kVTVideoEncoderSpecification_EnableLowLatencyRateControl")
            .map_or(0, |p| p as usize)
    });
    (raw != 0).then_some(raw as CFStringRef)
}

/// Runtime lookup for `kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel`, falling back to
/// `kVTProfileLevel_H264_Baseline_AutoLevel` when unavailable.
pub(crate) fn vt_h264_constrained_baseline_profile_level() -> CFStringRef {
    static PROFILE: OnceLock<usize> = OnceLock::new();
    let raw = *PROFILE.get_or_init(|| {
        // SAFETY: [Category 8 — FFI] Static VideoToolbox `CFStringRef` fallback constant.
        let fallback = unsafe { kVTProfileLevel_H264_Baseline_AutoLevel };
        lookup_cf_string_symbol(c"kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel")
            .unwrap_or(fallback) as usize
    });
    raw as CFStringRef
}

pub(crate) fn set_vt_i32_property(session: *mut c_void, key: CFStringRef, val: i32) -> OSStatus {
    // SAFETY: [Category 8 — FFI] `&val` points to a valid `i32` matching `kCFNumberSInt32Type`.
    let num = unsafe { CFNumberCreate(null(), K_CF_NUMBER_SINT32_TYPE, (&raw const val).cast()) };
    if num.is_null() {
        return -1;
    }
    let _guard = CfGuard(num);
    // SAFETY: [Category 8 — FFI] `session`, `key`, and `num` are valid non-null CF references.
    unsafe { VTSessionSetProperty(session, key, num) }
}

pub(crate) fn set_vt_f64_property(session: *mut c_void, key: CFStringRef, val: f64) -> OSStatus {
    // SAFETY: [Category 8 — FFI] `&val` points to a valid `f64` matching `kCFNumberFloat64Type`.
    let num = unsafe { CFNumberCreate(null(), K_CF_NUMBER_FLOAT64_TYPE, (&raw const val).cast()) };
    if num.is_null() {
        return -1;
    }
    let _guard = CfGuard(num);
    // SAFETY: [Category 8 — FFI] `session`, `key`, and `num` are valid non-null CF references.
    unsafe { VTSessionSetProperty(session, key, num) }
}

pub(crate) unsafe extern "C" fn release_arc_bgra_bytes(ref_con: *mut c_void, _base: *const c_void) {
    let _ = std::panic::catch_unwind(|| {
        if !ref_con.is_null() {
            // SAFETY: [Category 12 — Single Free] `ref_con` was created once via `Arc::into_raw` for this `CVPixelBuffer`.
            let _ = unsafe { Arc::from_raw(ref_con.cast::<Vec<u8>>()) };
        }
    });
}
