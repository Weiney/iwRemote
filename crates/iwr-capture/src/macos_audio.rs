use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{declare_class, msg_send, msg_send_id, mutability, ClassType, DeclaredClass};
use objc2_foundation::{NSArray, NSError, NSObject};

use super::macos_sck_ffi::{
    is_sck_screen_sample_stopped, sck_class, DispatchQueueGuard, SendRetained, CM_TIME_1_FPS,
};
use super::{screen_capture_permitted, CGMainDisplayID};
use crate::audio::{
    decode_i24_in_i32_to_f32_into, decode_i24_le_packed_to_f32_into, decode_i32_le_to_f32_into,
    AudioCaptureHandle, AudioChunkCallback, StereoChunker, AUDIO_SAMPLE_RATE,
};

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferIsValid(sbuf: *const c_void) -> u8;
    fn CMSampleBufferDataIsReady(sbuf: *const c_void) -> u8;
    fn CMSampleBufferGetNumSamples(sbuf: *const c_void) -> isize;
    fn CMSampleBufferGetFormatDescription(sbuf: *const c_void) -> *const c_void;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(
        desc: *const c_void,
    ) -> *const AudioStreamBasicDescription;
    fn CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sbuf: *const c_void,
        buffer_list_size_needed_out: *mut usize,
        buffer_list_out: *mut AudioBufferList,
        buffer_list_size: usize,
        block_buffer_structure_allocator: *const c_void,
        block_buffer_memory_allocator: *const c_void,
        flags: u32,
        block_buffer_out: *mut *mut c_void,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGDisplayVendorNumber(display: u32) -> u32;
    fn CGDisplayModelNumber(display: u32) -> u32;
}

#[link(name = "ScreenCaptureKit", kind = "framework")]
extern "C" {}

const SNUG_FOURCC: u32 = 0x534E_5547; // 'SNUG'

const K_AUDIO_FORMAT_LINEAR_PCM: u32 = 0x6C70_636D; // 'lpcm'
const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
const K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER: u32 = 1 << 2;
const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
const K_AUDIO_FORMAT_FLAG_IS_ALIGNED_HIGH: u32 = 1 << 4;
const K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED: u32 = 1 << 5;
const K_CM_SAMPLE_BUFFER_FLAG_ABL_ASSURE_16B_ALIGN: u32 = 1;
const SC_STREAM_OUTPUT_TYPE_SCREEN: isize = 0;
const SC_STREAM_OUTPUT_TYPE_AUDIO: isize = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct AudioStreamBasicDescription {
    m_sample_rate: f64,
    m_format_id: u32,
    m_format_flags: u32,
    m_bytes_per_packet: u32,
    m_frames_per_packet: u32,
    m_bytes_per_frame: u32,
    m_channels_per_frame: u32,
    m_bits_per_channel: u32,
    m_reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct AudioBuffer {
    m_number_channels: u32,
    m_data_byte_size: u32,
    m_data: *mut c_void,
}

#[repr(C)]
struct AudioBufferList {
    m_number_buffers: u32,
    m_buffers: [AudioBuffer; 1],
}

struct CfReleaseGuard(*mut c_void);
impl Drop for CfReleaseGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: [Category 8 — FFI] Releases retained `CMBlockBufferRef` from CoreMedia.
            unsafe { CFRelease(self.0) };
            self.0 = null_mut();
        }
    }
}

#[inline]
unsafe fn read_f32_slice(ptr: *const c_void, byte_len: usize, scratch: &mut Vec<f32>) -> &[f32] {
    let count = byte_len / size_of::<f32>();
    scratch.clear();
    if ptr.is_null() || count == 0 {
        return &[];
    }
    scratch.reserve(count);
    let byte_ptr = ptr.cast::<u8>();
    for i in 0..count {
        // SAFETY: [Category 10 — Bounds] `i * 4 + 4 <= byte_len` within `AudioBuffer.mData`.
        let val = unsafe { std::ptr::read_unaligned(byte_ptr.add(i * 4).cast::<f32>()) };
        scratch.push(val);
    }
    scratch.as_slice()
}

#[inline]
unsafe fn read_i16_slice(ptr: *const c_void, byte_len: usize, scratch: &mut Vec<i16>) -> &[i16] {
    let count = byte_len / size_of::<i16>();
    scratch.clear();
    if ptr.is_null() || count == 0 {
        return &[];
    }
    scratch.reserve(count);
    let byte_ptr = ptr.cast::<u8>();
    for i in 0..count {
        // SAFETY: [Category 10 — Bounds] `i * 2 + 2 <= byte_len` within `AudioBuffer.mData`.
        let val = unsafe { std::ptr::read_unaligned(byte_ptr.add(i * 2).cast::<i16>()) };
        scratch.push(val);
    }
    scratch.as_slice()
}

#[inline]
unsafe fn read_i32_as_f32_slice(
    ptr: *const c_void,
    byte_len: usize,
    scratch: &mut Vec<f32>,
) -> &[f32] {
    if ptr.is_null() || byte_len == 0 {
        scratch.clear();
        return &[];
    }
    // SAFETY: [Category 10 — Bounds] `ptr` points to `byte_len` bytes within `AudioBuffer.mData`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), byte_len) };
    decode_i32_le_to_f32_into(bytes, scratch);
    scratch.as_slice()
}

#[inline]
unsafe fn read_i24_as_f32_slice(
    ptr: *const c_void,
    byte_len: usize,
    bytes_per_sample: usize,
    aligned_high: bool,
    scratch: &mut Vec<f32>,
) -> &[f32] {
    if ptr.is_null() || byte_len == 0 {
        scratch.clear();
        return &[];
    }
    // SAFETY: [Category 10 — Bounds] `ptr` points to `byte_len` bytes within `AudioBuffer.mData`.
    let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), byte_len) };
    if bytes_per_sample == 3 {
        decode_i24_le_packed_to_f32_into(bytes, scratch);
    } else {
        decode_i24_in_i32_to_f32_into(bytes, aligned_high, scratch);
    }
    scratch.as_slice()
}

struct AudioOutputState {
    chunker: StereoChunker,
    scratch_l_f32: Vec<f32>,
    scratch_r_f32: Vec<f32>,
    scratch_l_i16: Vec<i16>,
    scratch_r_i16: Vec<i16>,
}

fn handle_audio_sample_buffer(state_mutex: &Mutex<AudioOutputState>, sbuf: *mut c_void) {
    // SAFETY: [Category 8 — FFI] `sbuf` is a non-null `CMSampleBufferRef` from SCStream audio callback.
    let (valid, ready, num_samples_raw) = unsafe {
        (
            CMSampleBufferIsValid(sbuf) != 0,
            CMSampleBufferDataIsReady(sbuf) != 0,
            CMSampleBufferGetNumSamples(sbuf),
        )
    };
    if !valid || !ready || num_samples_raw <= 0 {
        return;
    }
    let num_samples = num_samples_raw as usize;

    // SAFETY: [Category 8 — FFI] `sbuf` is valid; returns unretained format description.
    let fmt_desc = unsafe { CMSampleBufferGetFormatDescription(sbuf) };
    if fmt_desc.is_null() {
        return;
    }
    // SAFETY: [Category 8 — FFI] `fmt_desc` is a valid audio `CMFormatDescriptionRef`.
    let asbd_ptr = unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(fmt_desc) };
    if asbd_ptr.is_null() {
        return;
    }
    // SAFETY: [Category 8 — FFI] `asbd_ptr` points to a valid `AudioStreamBasicDescription`.
    let asbd = unsafe { *asbd_ptr };
    if asbd.m_format_id != K_AUDIO_FORMAT_LINEAR_PCM
        || asbd.m_sample_rate <= 0.0
        || !asbd.m_sample_rate.is_finite()
        || asbd.m_channels_per_frame == 0
    {
        return;
    }

    let mut needed_size = 0usize;
    let mut probe_block_buf: *mut c_void = null_mut();
    // SAFETY: [Category 8 — FFI] First call queries required `AudioBufferList` byte size.
    let probe_status = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sbuf,
            &mut needed_size,
            null_mut(),
            0,
            null(),
            null(),
            K_CM_SAMPLE_BUFFER_FLAG_ABL_ASSURE_16B_ALIGN,
            &mut probe_block_buf,
        )
    };
    let _probe_guard = CfReleaseGuard(probe_block_buf);
    if probe_status != 0 || needed_size < size_of::<AudioBufferList>() {
        return;
    }

    let words = needed_size.div_ceil(size_of::<u128>());
    let mut abl_storage = vec![0u128; words];
    let abl_ptr = abl_storage.as_mut_ptr().cast::<AudioBufferList>();
    let mut block_buf: *mut c_void = null_mut();
    // SAFETY: [Category 8 — FFI] `abl_storage` is 16-byte aligned and sized to `needed_size`.
    let status = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sbuf,
            &mut needed_size,
            abl_ptr,
            needed_size,
            null(),
            null(),
            K_CM_SAMPLE_BUFFER_FLAG_ABL_ASSURE_16B_ALIGN,
            &mut block_buf,
        )
    };
    let _block_guard = CfReleaseGuard(block_buf);
    if status != 0 || block_buf.is_null() {
        return;
    }

    // SAFETY: [Category 8 — FFI] `abl_ptr` was populated by CoreMedia within `needed_size`.
    let num_buffers = unsafe { (*abl_ptr).m_number_buffers as usize };
    if num_buffers == 0 {
        return;
    }
    let required_list_bytes = size_of::<AudioBufferList>()
        + num_buffers.saturating_sub(1) * size_of::<AudioBuffer>();
    if required_list_bytes > needed_size {
        return;
    }
    // SAFETY: [Category 10 — Bounds] `required_list_bytes <= needed_size`.
    let buffers = unsafe { std::slice::from_raw_parts((*abl_ptr).m_buffers.as_ptr(), num_buffers) };

    let is_non_interleaved = (asbd.m_format_flags & K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED) != 0;
    let is_float = (asbd.m_format_flags & K_AUDIO_FORMAT_FLAG_IS_FLOAT) != 0;
    let is_signed_int = (asbd.m_format_flags & K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER) != 0;

    let mut state = state_mutex.lock().unwrap_or_else(|e| e.into_inner());
    let AudioOutputState {
        chunker,
        scratch_l_f32,
        scratch_r_f32,
        scratch_l_i16,
        scratch_r_i16,
    } = &mut *state;

    if is_float && asbd.m_bits_per_channel == 32 {
        if is_non_interleaved {
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let left = unsafe {
                read_f32_slice(buffers[0].m_data, buffers[0].m_data_byte_size as usize, scratch_l_f32)
            };
            let frames = num_samples.min(left.len());
            if buffers.len() >= 2 {
                // SAFETY: [Category 8 — FFI] `buffers[1]` data is retained by `_block_guard`.
                let right = unsafe {
                    read_f32_slice(
                        buffers[1].m_data,
                        buffers[1].m_data_byte_size as usize,
                        scratch_r_f32,
                    )
                };
                let frames = frames.min(right.len());
                chunker.push_planar_f32(asbd.m_sample_rate, &left[..frames], Some(&right[..frames]));
            } else {
                chunker.push_planar_f32(asbd.m_sample_rate, &left[..frames], None);
            }
        } else {
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let interleaved = unsafe {
                read_f32_slice(buffers[0].m_data, buffers[0].m_data_byte_size as usize, scratch_l_f32)
            };
            let ch = asbd.m_channels_per_frame as usize;
            let max_samples = (num_samples.saturating_mul(ch)).min(interleaved.len());
            chunker.push_interleaved_f32(asbd.m_sample_rate, &interleaved[..max_samples], ch);
        }
    } else if is_signed_int && asbd.m_bits_per_channel == 32 {
        if is_non_interleaved {
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let left = unsafe {
                read_i32_as_f32_slice(
                    buffers[0].m_data,
                    buffers[0].m_data_byte_size as usize,
                    scratch_l_f32,
                )
            };
            let frames = num_samples.min(left.len());
            if buffers.len() >= 2 {
                // SAFETY: [Category 8 — FFI] `buffers[1]` data is retained by `_block_guard`.
                let right = unsafe {
                    read_i32_as_f32_slice(
                        buffers[1].m_data,
                        buffers[1].m_data_byte_size as usize,
                        scratch_r_f32,
                    )
                };
                let frames = frames.min(right.len());
                chunker.push_planar_f32(asbd.m_sample_rate, &left[..frames], Some(&right[..frames]));
            } else {
                chunker.push_planar_f32(asbd.m_sample_rate, &left[..frames], None);
            }
        } else {
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let interleaved = unsafe {
                read_i32_as_f32_slice(
                    buffers[0].m_data,
                    buffers[0].m_data_byte_size as usize,
                    scratch_l_f32,
                )
            };
            let ch = asbd.m_channels_per_frame as usize;
            let max_samples = (num_samples.saturating_mul(ch)).min(interleaved.len());
            chunker.push_interleaved_f32(asbd.m_sample_rate, &interleaved[..max_samples], ch);
        }
    } else if is_signed_int && asbd.m_bits_per_channel == 24 {
        let aligned_high = (asbd.m_format_flags & K_AUDIO_FORMAT_FLAG_IS_ALIGNED_HIGH) != 0;
        let packed_flag = (asbd.m_format_flags & K_AUDIO_FORMAT_FLAG_IS_PACKED) != 0;
        if is_non_interleaved {
            let bytes_per_sample = match asbd.m_bytes_per_frame {
                3 | 4 => asbd.m_bytes_per_frame as usize,
                _ => {
                    let len = buffers[0].m_data_byte_size as usize;
                    if len >= num_samples.saturating_mul(4) {
                        4
                    } else if packed_flag || len >= num_samples.saturating_mul(3) {
                        3
                    } else {
                        4
                    }
                }
            };
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let left = unsafe {
                read_i24_as_f32_slice(
                    buffers[0].m_data,
                    buffers[0].m_data_byte_size as usize,
                    bytes_per_sample,
                    aligned_high,
                    scratch_l_f32,
                )
            };
            let frames = num_samples.min(left.len());
            if buffers.len() >= 2 {
                // SAFETY: [Category 8 — FFI] `buffers[1]` data is retained by `_block_guard`.
                let right = unsafe {
                    read_i24_as_f32_slice(
                        buffers[1].m_data,
                        buffers[1].m_data_byte_size as usize,
                        bytes_per_sample,
                        aligned_high,
                        scratch_r_f32,
                    )
                };
                let frames = frames.min(right.len());
                chunker.push_planar_f32(asbd.m_sample_rate, &left[..frames], Some(&right[..frames]));
            } else {
                chunker.push_planar_f32(asbd.m_sample_rate, &left[..frames], None);
            }
        } else {
            let ch = asbd.m_channels_per_frame as usize;
            let bytes_per_sample = if asbd.m_bytes_per_frame > 0
                && ch > 0
                && (asbd.m_bytes_per_frame as usize).is_multiple_of(ch)
            {
                let per_ch = (asbd.m_bytes_per_frame as usize) / ch;
                if per_ch == 3 || per_ch == 4 {
                    per_ch
                } else if packed_flag {
                    3
                } else {
                    4
                }
            } else {
                let total_samples = num_samples.saturating_mul(ch);
                let len = buffers[0].m_data_byte_size as usize;
                if total_samples > 0 && len >= total_samples.saturating_mul(4) {
                    4
                } else if packed_flag || (total_samples > 0 && len >= total_samples.saturating_mul(3))
                {
                    3
                } else {
                    4
                }
            };
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let interleaved = unsafe {
                read_i24_as_f32_slice(
                    buffers[0].m_data,
                    buffers[0].m_data_byte_size as usize,
                    bytes_per_sample,
                    aligned_high,
                    scratch_l_f32,
                )
            };
            let max_samples = (num_samples.saturating_mul(ch)).min(interleaved.len());
            chunker.push_interleaved_f32(asbd.m_sample_rate, &interleaved[..max_samples], ch);
        }
    } else if is_signed_int && asbd.m_bits_per_channel == 16 {
        if is_non_interleaved {
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let left = unsafe {
                read_i16_slice(buffers[0].m_data, buffers[0].m_data_byte_size as usize, scratch_l_i16)
            };
            let frames = num_samples.min(left.len());
            if buffers.len() >= 2 {
                // SAFETY: [Category 8 — FFI] `buffers[1]` data is retained by `_block_guard`.
                let right = unsafe {
                    read_i16_slice(
                        buffers[1].m_data,
                        buffers[1].m_data_byte_size as usize,
                        scratch_r_i16,
                    )
                };
                let frames = frames.min(right.len());
                chunker.push_planar_i16(asbd.m_sample_rate, &left[..frames], Some(&right[..frames]));
            } else {
                chunker.push_planar_i16(asbd.m_sample_rate, &left[..frames], None);
            }
        } else {
            // SAFETY: [Category 8 — FFI] `buffers[0]` data is retained by `_block_guard`.
            let interleaved = unsafe {
                read_i16_slice(buffers[0].m_data, buffers[0].m_data_byte_size as usize, scratch_l_i16)
            };
            let ch = asbd.m_channels_per_frame as usize;
            let max_samples = (num_samples.saturating_mul(ch)).min(interleaved.len());
            chunker.push_interleaved_i16(asbd.m_sample_rate, &interleaved[..max_samples], ch);
        }
    }
}

fn is_snug_cg_display(did: u32) -> bool {
    // SAFETY: [Category 8 — FFI] `CGDisplayVendorNumber`/`CGDisplayModelNumber` accept any `CGDirectDisplayID`.
    unsafe {
        let vendor = CGDisplayVendorNumber(did);
        let model = CGDisplayModelNumber(did);
        vendor == SNUG_FOURCC
            || model == SNUG_FOURCC
            || vendor == crate::MACOS_SNUG_VENDOR_ID
            || vendor == crate::MACOS_SNUG_REAL_VENDOR_ID
    }
}

#[derive(Default)]
struct AudioSupervisorSignal {
    state: Mutex<SupervisorState>,
    cv: Condvar,
}

#[derive(Default)]
struct SupervisorState {
    user_stop: bool,
    stream_stopped: bool,
    active_stream_epoch: u64,
}

fn signal_stream_stopped(signal: &AudioSupervisorSignal, epoch: u64) {
    let mut state = signal.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.active_stream_epoch == epoch {
        state.stream_stopped = true;
        signal.cv.notify_all();
    }
}

declare_class!(
    struct IwrSckAudioDelegate;

    // SAFETY: [Category 8 — FFI] `NSObject` has no special subclassing preconditions.
    unsafe impl ClassType for IwrSckAudioDelegate {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "IwrSckAudioDelegate";
    }

    impl DeclaredClass for IwrSckAudioDelegate {
        type Ivars = (Arc<AudioSupervisorSignal>, u64);
    }

    unsafe impl IwrSckAudioDelegate {
        #[method(stream:didStopWithError:)]
        fn did_stop(&self, _stream: &AnyObject, _error: *mut NSError) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let (signal, epoch) = self.ivars();
                signal_stream_stopped(signal, *epoch);
            }));
        }
    }
);

impl IwrSckAudioDelegate {
    fn new(signal: Arc<AudioSupervisorSignal>, epoch: u64) -> Retained<Self> {
        let this = Self::alloc().set_ivars((signal, epoch));
        // SAFETY: [Category 8 — FFI] `this` has initialized ivars and calls `[NSObject init]`.
        unsafe { msg_send_id![super(this), init] }
    }
}

// SAFETY: [Category 9 — Send/Sync] `IwrSckAudioDelegate` holds only `Arc<AudioSupervisorSignal>` and `u64`.
unsafe impl Send for IwrSckAudioDelegate {}
// SAFETY: [Category 9 — Send/Sync] Same `Arc<AudioSupervisorSignal>` and `u64` invariant as `Send`.
unsafe impl Sync for IwrSckAudioDelegate {}

declare_class!(
    struct IwrSckAudioOutput;

    // SAFETY: [Category 8 — FFI] `NSObject` has no special subclassing preconditions.
    unsafe impl ClassType for IwrSckAudioOutput {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "IwrSckAudioOutput";
    }

    impl DeclaredClass for IwrSckAudioOutput {
        type Ivars = (Arc<Mutex<AudioOutputState>>, Arc<AudioSupervisorSignal>, u64);
    }

    unsafe impl IwrSckAudioOutput {
        #[method(stream:didOutputSampleBuffer:ofType:)]
        fn did_output(&self, _stream: &AnyObject, sample_buffer: *mut c_void, output_type: isize) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let (audio_state, signal, epoch) = self.ivars();
                if output_type == SC_STREAM_OUTPUT_TYPE_SCREEN {
                    if !sample_buffer.is_null() && is_sck_screen_sample_stopped(sample_buffer) {
                        signal_stream_stopped(signal, *epoch);
                    }
                    // Drain 1 FPS 2x2 screen frames without retaining so replayd's buffer pool never stalls audio.
                    return;
                }
                if output_type == SC_STREAM_OUTPUT_TYPE_AUDIO && !sample_buffer.is_null() {
                    handle_audio_sample_buffer(audio_state, sample_buffer);
                }
            }));
        }
    }
);

impl IwrSckAudioOutput {
    fn new(
        state: Arc<Mutex<AudioOutputState>>,
        signal: Arc<AudioSupervisorSignal>,
        epoch: u64,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars((state, signal, epoch));
        // SAFETY: [Category 8 — FFI] `this` has initialized ivars and calls `[NSObject init]`.
        unsafe { msg_send_id![super(this), init] }
    }
}

// SAFETY: [Category 9 — Send/Sync] `IwrSckAudioOutput` holds only `Arc<Mutex<AudioOutputState>>`, `Arc<AudioSupervisorSignal>`, and `u64`.
unsafe impl Send for IwrSckAudioOutput {}
// SAFETY: [Category 9 — Send/Sync] Same `Arc`/`u64` thread-safety invariant as `Send`.
unsafe impl Sync for IwrSckAudioOutput {}

fn build_audio_stream_config() -> Result<Retained<AnyObject>, String> {
    let cls = sck_class("SCStreamConfiguration")?;
    // SAFETY: [Category 8 — FFI] `SCStreamConfiguration` setters match verified ObjC encodings.
    unsafe {
        let cfg: Retained<AnyObject> = msg_send_id![cls, new];
        let _: () = msg_send![&*cfg, setWidth: 2usize];
        let _: () = msg_send![&*cfg, setHeight: 2usize];
        let _: () = msg_send![&*cfg, setMinimumFrameInterval: CM_TIME_1_FPS];
        let _: () = msg_send![&*cfg, setCapturesAudio: true];
        let _: () = msg_send![&*cfg, setExcludesCurrentProcessAudio: true];
        let _: () = msg_send![&*cfg, setSampleRate: AUDIO_SAMPLE_RATE as isize];
        let _: () = msg_send![&*cfg, setChannelCount: 2isize];
        Ok(cfg)
    }
}

type AudioFilterSlot = Arc<(Mutex<Option<Result<SendRetained, String>>>, Condvar)>;

fn fetch_audio_content_filter() -> Result<SendRetained, String> {
    let cls = sck_class("SCShareableContent")?;
    let slot: AudioFilterSlot = Arc::new((Mutex::new(None), Condvar::new()));
    let cb_slot = Arc::clone(&slot);
    // SAFETY: [Category 8 — FFI] `CGMainDisplayID` returns the active primary display ID.
    let main_id = unsafe { CGMainDisplayID() };

    let block = RcBlock::new(move |content_ptr: *mut AnyObject, err_ptr: *mut NSError| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let outcome = if !err_ptr.is_null() {
                // SAFETY: [Category 8 — FFI] `err_ptr` is non-null inside completion callback.
                Err(format!("sck_audio_shareable_error: {}", unsafe {
                    (&*err_ptr).localizedDescription()
                }))
            } else if content_ptr.is_null() {
                Err("sck_audio_shareable_null".to_string())
            } else {
                // SAFETY: [Category 8 — FFI] `content_ptr` is valid during this completion block.
                unsafe {
                    let content = &*content_ptr;
                    let displays: Retained<NSArray<NSObject>> = msg_send_id![content, displays];
                    let chosen = displays
                        .iter()
                        .find(|d| {
                            let did: u32 = msg_send![*d, displayID];
                            did == main_id && !is_snug_cg_display(did)
                        })
                        .or_else(|| {
                            displays.iter().find(|d| {
                                let did: u32 = msg_send![*d, displayID];
                                !is_snug_cg_display(did)
                            })
                        })
                        .or_else(|| {
                            displays.iter().find(|d| {
                                let did: u32 = msg_send![*d, displayID];
                                did == main_id
                            })
                        })
                        .or_else(|| displays.first());
                    match chosen {
                        None => Err("sck_audio_no_displays".to_string()),
                        Some(sc_disp) => match sck_class("SCContentFilter") {
                            Err(e) => Err(e),
                            Ok(filter_cls) => {
                                let empty_wins: Retained<NSArray<AnyObject>> = NSArray::new();
                                let alloc = msg_send_id![filter_cls, alloc];
                                let filter: Option<Retained<AnyObject>> = msg_send_id![
                                    alloc,
                                    initWithDisplay: sc_disp,
                                    excludingWindows: &*empty_wins
                                ];
                                filter
                                    .map(SendRetained)
                                    .ok_or_else(|| "sck_audio_filter_init_nil".to_string())
                            }
                        },
                    }
                }
            };
            *cb_slot.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            cb_slot.1.notify_all();
        }));
    });

    // SAFETY: [Category 8 — FFI] Matches `+getShareableContentExcludingDesktopWindows:...`.
    unsafe {
        let _: () = msg_send![
            cls,
            getShareableContentExcludingDesktopWindows: false,
            onScreenWindowsOnly: false,
            completionHandler: &*block
        ];
    }

    let (mut guard, _) = slot
        .1
        .wait_timeout_while(
            slot.0.lock().unwrap_or_else(|e| e.into_inner()),
            Duration::from_millis(1500),
            |r| r.is_none(),
        )
        .unwrap_or_else(|e| e.into_inner());
    guard
        .take()
        .unwrap_or_else(|| Err("sck_audio_shareable_timeout".to_string()))
}

fn stop_sc_stream(stream: &AnyObject) {
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let done_cb = Arc::clone(&done);
    let block = RcBlock::new(move |_err: *mut NSError| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            *done_cb.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            done_cb.1.notify_all();
        }));
    });
    // SAFETY: [Category 8 — FFI] `stream` is a valid `SCStream`.
    unsafe {
        let _: () = msg_send![stream, stopCaptureWithCompletionHandler: &*block];
    }
    let _ = done.1.wait_timeout_while(
        done.0.lock().unwrap_or_else(|e| e.into_inner()),
        Duration::from_millis(500),
        |fin| !*fin,
    );
}

struct RunningSckAudioStream {
    stream: SendRetained,
    _output: Retained<IwrSckAudioOutput>,
    _delegate: Retained<IwrSckAudioDelegate>,
    _queue: DispatchQueueGuard,
    _screen_drain_queue: DispatchQueueGuard,
}

impl Drop for RunningSckAudioStream {
    fn drop(&mut self) {
        stop_sc_stream(&self.stream.0);
    }
}

fn open_sck_audio_stream(
    shared_state: Arc<Mutex<AudioOutputState>>,
    signal: Arc<AudioSupervisorSignal>,
    epoch: u64,
) -> Result<RunningSckAudioStream, String> {
    let filter = fetch_audio_content_filter()?;
    let cfg = build_audio_stream_config()?;
    let stream_cls = sck_class("SCStream")?;
    let output = IwrSckAudioOutput::new(shared_state, Arc::clone(&signal), epoch);
    let delegate = IwrSckAudioDelegate::new(signal, epoch);
    let queue = DispatchQueueGuard::create_serial(c"com.iwremote.sck.audio")
        .ok_or_else(|| "sck_audio_dispatch_queue_failed".to_string())?;
    let screen_drain_queue =
        DispatchQueueGuard::create_serial(c"com.iwremote.sck.audio.screen_drain")
            .ok_or_else(|| "sck_audio_screen_drain_queue_failed".to_string())?;

    // SAFETY: [Category 8 — FFI] `IwrSckAudioDelegate` inherits `NSObject` and is valid for the stream's lifetime.
    let delegate_any_obj: &AnyObject =
        unsafe { &*Retained::as_ptr(&delegate).cast::<AnyObject>() };

    // SAFETY: [Category 8 — FFI] `SCStream` init matches verified SDK selectors and encodings.
    let stream: Option<Retained<AnyObject>> = unsafe {
        let alloc = msg_send_id![stream_cls, alloc];
        msg_send_id![
            alloc,
            initWithFilter: &*filter.0,
            configuration: &*cfg,
            delegate: Some(delegate_any_obj)
        ]
    };
    let stream = stream.ok_or_else(|| "sck_audio_stream_init_nil".to_string())?;
    let mut ns_err: Option<Retained<NSError>> = None;
    // SAFETY: [Category 8 — FFI] `output` implements `stream:didOutputSampleBuffer:ofType:`.
    let added: bool = unsafe {
        msg_send![
            &*stream,
            addStreamOutput: &*output,
            type: SC_STREAM_OUTPUT_TYPE_AUDIO,
            sampleHandlerQueue: queue.as_objc_ref(),
            error: &mut ns_err
        ]
    };
    if !added {
        let msg = ns_err.map_or_else(
            || "addStreamOutput failed".to_string(),
            |e| e.localizedDescription().to_string(),
        );
        return Err(format!("sck_audio_add_output_failed: {msg}"));
    }

    let mut ns_err_screen: Option<Retained<NSError>> = None;
    // SAFETY: [Category 8 — FFI] Registers screen-type drain handler so `SCStream` does not backpressure.
    let added_screen: bool = unsafe {
        msg_send![
            &*stream,
            addStreamOutput: &*output,
            type: SC_STREAM_OUTPUT_TYPE_SCREEN,
            sampleHandlerQueue: screen_drain_queue.as_objc_ref(),
            error: &mut ns_err_screen
        ]
    };
    if !added_screen {
        let msg = ns_err_screen.map_or_else(
            || "addStreamOutput(screen drain) failed".to_string(),
            |e| e.localizedDescription().to_string(),
        );
        return Err(format!("sck_audio_add_screen_output_failed: {msg}"));
    }

    let start_done: Arc<(Mutex<Option<Option<String>>>, Condvar)> =
        Arc::new((Mutex::new(None), Condvar::new()));
    let start_cb = Arc::clone(&start_done);
    let start_block = RcBlock::new(move |err_ptr: *mut NSError| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let err_msg = if err_ptr.is_null() {
                None
            } else {
                // SAFETY: [Category 8 — FFI] `err_ptr` is non-null inside completion callback.
                Some(unsafe { (&*err_ptr).localizedDescription().to_string() })
            };
            *start_cb.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(err_msg);
            start_cb.1.notify_all();
        }));
    });
    // SAFETY: [Category 8 — FFI] `start_block` matches `startCaptureWithCompletionHandler:` (`@?`).
    unsafe {
        let _: () = msg_send![&*stream, startCaptureWithCompletionHandler: &*start_block];
    }

    let (mut start_guard, _) = start_done
        .1
        .wait_timeout_while(
            start_done.0.lock().unwrap_or_else(|e| e.into_inner()),
            Duration::from_millis(2500),
            |r| r.is_none(),
        )
        .unwrap_or_else(|e| e.into_inner());
    match start_guard.take() {
        Some(None) => Ok(RunningSckAudioStream {
            stream: SendRetained(stream),
            _output: output,
            _delegate: delegate,
            _queue: queue,
            _screen_drain_queue: screen_drain_queue,
        }),
        Some(Some(err)) => {
            stop_sc_stream(&stream);
            Err(format!("sck_audio_start_failed: {err}"))
        }
        None => {
            stop_sc_stream(&stream);
            Err("sck_audio_start_timeout".to_string())
        }
    }
}

fn wait_interruptible(signal: &AudioSupervisorSignal, dur: Duration) -> bool {
    let (guard, _) = signal
        .cv
        .wait_timeout_while(
            signal.state.lock().unwrap_or_else(|e| e.into_inner()),
            dur,
            |s| !s.user_stop,
        )
        .unwrap_or_else(|e| e.into_inner());
    guard.user_stop
}

fn prepare_epoch(signal: &AudioSupervisorSignal, epoch: u64) {
    let mut state = signal.state.lock().unwrap_or_else(|e| e.into_inner());
    state.stream_stopped = false;
    state.active_stream_epoch = epoch;
}

pub(crate) fn start_macos_audio_capture(
    on_chunk: AudioChunkCallback,
) -> Result<AudioCaptureHandle, String> {
    if !screen_capture_permitted() {
        return Err("macos_screen_permission_denied".to_string());
    }

    let shared_state = Arc::new(Mutex::new(AudioOutputState {
        chunker: StereoChunker::new(on_chunk),
        scratch_l_f32: Vec::new(),
        scratch_r_f32: Vec::new(),
        scratch_l_i16: Vec::new(),
        scratch_r_i16: Vec::new(),
    }));
    let signal = Arc::new(AudioSupervisorSignal {
        state: Mutex::new(SupervisorState {
            user_stop: false,
            stream_stopped: false,
            active_stream_epoch: 1,
        }),
        cv: Condvar::new(),
    });

    let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let sup_state = Arc::clone(&shared_state);
    let sup_signal = Arc::clone(&signal);

    let handle = std::thread::Builder::new()
        .name("iwr-sck-audio-supervisor".to_string())
        .spawn(move || {
            let mut epoch: u64 = 1;
            let mut active_stream = match open_sck_audio_stream(
                Arc::clone(&sup_state),
                Arc::clone(&sup_signal),
                epoch,
            ) {
                Ok(stream) => {
                    let _ = init_tx.send(Ok(()));
                    Some(stream)
                }
                Err(first_err) => {
                    eprintln!("[iwr-capture] macos sck audio open error: {first_err}");
                    if wait_interruptible(&sup_signal, Duration::from_millis(200)) {
                        let _ = init_tx.send(Err(first_err));
                        return;
                    }
                    epoch += 1;
                    prepare_epoch(&sup_signal, epoch);
                    match open_sck_audio_stream(
                        Arc::clone(&sup_state),
                        Arc::clone(&sup_signal),
                        epoch,
                    ) {
                        Ok(stream) => {
                            let _ = init_tx.send(Ok(()));
                            Some(stream)
                        }
                        Err(second_err) => {
                            eprintln!("[iwr-capture] macos sck audio open error: {second_err}");
                            let _ = init_tx.send(Err(second_err));
                            return;
                        }
                    }
                }
            };

            let mut backoff_ms: u64 = 250;
            loop {
                let was_restart = if active_stream.is_some() {
                    let guard = sup_signal.state.lock().unwrap_or_else(|e| e.into_inner());
                    let guard = sup_signal
                        .cv
                        .wait_while(guard, |s| !s.user_stop && !s.stream_stopped)
                        .unwrap_or_else(|e| e.into_inner());
                    if guard.user_stop {
                        drop(guard);
                        drop(active_stream.take());
                        break;
                    }
                    drop(guard);
                    drop(active_stream.take());
                    if wait_interruptible(&sup_signal, Duration::from_millis(200)) {
                        break;
                    }
                    true
                } else {
                    if wait_interruptible(&sup_signal, Duration::from_millis(backoff_ms)) {
                        break;
                    }
                    false
                };

                epoch += 1;
                prepare_epoch(&sup_signal, epoch);
                match open_sck_audio_stream(
                    Arc::clone(&sup_state),
                    Arc::clone(&sup_signal),
                    epoch,
                ) {
                    Ok(stream) => {
                        active_stream = Some(stream);
                        backoff_ms = 250;
                    }
                    Err(e) => {
                        eprintln!("[iwr-capture] macos sck audio reopen error: {e}");
                        backoff_ms = if was_restart {
                            250
                        } else {
                            (backoff_ms * 2).min(1000)
                        };
                    }
                }
            }
        })
        .map_err(|e| format!("sck_audio_supervisor_spawn_failed: {e}"))?;

    match init_rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            let _ = handle.join();
            return Err(e);
        }
        Err(_) => {
            let _ = handle.join();
            return Err("sck_audio_supervisor_init_failed".to_string());
        }
    }

    let stop_signal = Arc::clone(&signal);
    Ok(AudioCaptureHandle::from_stop(move || {
        {
            let mut state = stop_signal.state.lock().unwrap_or_else(|e| e.into_inner());
            state.user_stop = true;
            stop_signal.cv.notify_all();
        }
        let _ = handle.join();
    }))
}

#[cfg(test)]
mod tests {
    use super::super::macos_sck_ffi::{
        dict_has_stopped_frame_status, sc_stream_frame_info_status_key, SC_FRAME_STATUS_STOPPED,
        SC_INTERNAL_FRAME_STATUS_STOPPED,
    };
    use super::*;
    use objc2_foundation::NSString;
    use objc2::runtime::AnyClass;

    #[test]
    fn audio_stream_configuration_objc_selectors_match_sck() {
        let cfg = build_audio_stream_config().expect("build audio SCStreamConfiguration");
        // SAFETY: Verifies ObjC type encodings for audio capture config properties.
        unsafe {
            let captures_audio: bool = msg_send![&*cfg, capturesAudio];
            let excludes_cur: bool = msg_send![&*cfg, excludesCurrentProcessAudio];
            let sample_rate: isize = msg_send![&*cfg, sampleRate];
            let channel_count: isize = msg_send![&*cfg, channelCount];
            let width: usize = msg_send![&*cfg, width];
            let height: usize = msg_send![&*cfg, height];
            assert!(captures_audio);
            assert!(excludes_cur);
            assert_eq!(sample_rate, 48_000);
            assert_eq!(channel_count, 2);
            assert_eq!(width, 2);
            assert_eq!(height, 2);
        }
    }

    #[test]
    fn audio_delegate_did_stop_signals_matching_epoch_only() {
        let signal = Arc::new(AudioSupervisorSignal::default());
        signal.state.lock().unwrap().active_stream_epoch = 2;

        let stale_delegate = IwrSckAudioDelegate::new(Arc::clone(&signal), 1);
        let active_delegate = IwrSckAudioDelegate::new(Arc::clone(&signal), 2);
        let dummy_obj = NSObject::new();

        // SAFETY: `dummy_obj` is a valid `NSObject` and `didStopWithError:` accepts nullable `NSError *`.
        unsafe {
            let _: () = msg_send![
                &*stale_delegate,
                stream: &*dummy_obj,
                didStopWithError: null::<NSError>()
            ];
        }
        assert!(
            !signal.state.lock().unwrap().stream_stopped,
            "stale stream epoch delegate must not mark active stream as stopped"
        );

        // SAFETY: `dummy_obj` is a valid `NSObject` and `didStopWithError:` accepts nullable `NSError *`.
        unsafe {
            let _: () = msg_send![
                &*active_delegate,
                stream: &*dummy_obj,
                didStopWithError: null::<NSError>()
            ];
        }
        assert!(
            signal.state.lock().unwrap().stream_stopped,
            "active stream epoch delegate must mark stream as stopped"
        );
    }

    fn make_status_dict(status: Option<isize>) -> Retained<AnyObject> {
        let dict_cls = AnyClass::get("NSDictionary").expect("NSDictionary class");
        match status {
            None => {
                // SAFETY: `NSDictionary +dictionary` returns an empty dictionary.
                unsafe { msg_send_id![dict_cls, dictionary] }
            }
            Some(value) => {
                let num_cls = AnyClass::get("NSNumber").expect("NSNumber class");
                // SAFETY: `NSNumber +numberWithInteger:` accepts `isize`.
                let num: Retained<AnyObject> =
                    unsafe { msg_send_id![num_cls, numberWithInteger: value] };
                let key = sc_stream_frame_info_status_key();
                // SAFETY: `NSDictionary +dictionaryWithObject:forKey:` accepts `NSNumber` and `NSString`.
                unsafe { msg_send_id![dict_cls, dictionaryWithObject: &*num, forKey: &*key] }
            }
        }
    }

    fn make_sample_buffer_with_status(status: Option<isize>) -> CfReleaseGuard {
        extern "C" {
            fn CMSampleBufferGetSampleAttachmentsArray(
                sbuf: *const c_void,
                create_if_necessary: u8,
            ) -> *const c_void;
            fn CMSampleBufferCreate(
                allocator: *const c_void,
                data_buffer: *const c_void,
                data_ready: u8,
                make_data_ready_callback: *const c_void,
                make_data_ready_refcon: *const c_void,
                format_description: *const c_void,
                num_samples: isize,
                num_sample_timing_entries: isize,
                sample_timing_array: *const c_void,
                num_sample_size_entries: isize,
                sample_size_array: *const usize,
                sample_buffer_out: *mut *mut c_void,
            ) -> i32;
        }
        let mut sbuf: *mut c_void = null_mut();
        // SAFETY: Creates a valid metadata-only `CMSampleBuffer` with 1 sample and no backing data.
        let rc = unsafe {
            CMSampleBufferCreate(
                null(),
                null(),
                0,
                null(),
                null(),
                null(),
                1,
                0,
                null(),
                0,
                null(),
                &mut sbuf,
            )
        };
        assert_eq!(rc, 0, "CMSampleBufferCreate should succeed");
        assert!(!sbuf.is_null());
        let guard = CfReleaseGuard(sbuf);
        if let Some(value) = status {
            // SAFETY: `sbuf` is valid; `create_if_necessary = 1` allocates one mutable attachment dictionary.
            let arr_ptr = unsafe { CMSampleBufferGetSampleAttachmentsArray(sbuf, 1) };
            assert!(!arr_ptr.is_null());
            // SAFETY: `arr_ptr` is a `CFArrayRef` containing `NSMutableDictionary` items.
            let arr = unsafe { &*arr_ptr.cast::<NSArray<AnyObject>>() };
            let dict = arr.first().expect("attachment dict");
            let num_cls = AnyClass::get("NSNumber").expect("NSNumber class");
            // SAFETY: `NSNumber +numberWithInteger:` accepts `isize`.
            let num: Retained<AnyObject> =
                unsafe { msg_send_id![num_cls, numberWithInteger: value] };
            let key = sc_stream_frame_info_status_key();
            // SAFETY: Attachment dictionary is a `CFMutableDictionary` / `NSMutableDictionary`.
            unsafe {
                let _: () = msg_send![dict, setObject: &*num, forKey: &*key];
            }
        }
        guard
    }

    #[test]
    fn sc_stream_frame_info_status_key_resolves_expected_string() {
        let key = sc_stream_frame_info_status_key();
        assert_eq!(key.to_string(), "SCStreamUpdateFrameStatus");
        // SAFETY: `dlsym(RTLD_DEFAULT, ...)` probes the linked ScreenCaptureKit symbol.
        let sym = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"SCStreamFrameInfoStatus".as_ptr()) };
        assert!(
            !sym.is_null(),
            "SCStreamFrameInfoStatus symbol should resolve when ScreenCaptureKit is linked"
        );
        // SAFETY: `sym` is the address of the exported `NSString *` constant.
        let sym_str = unsafe { &**sym.cast::<*const NSString>() };
        assert_eq!(sym_str.to_string(), "SCStreamUpdateFrameStatus");
    }

    #[test]
    fn dict_has_stopped_frame_status_matches_only_stopped_statuses() {
        let missing = make_status_dict(None);
        assert!(!dict_has_stopped_frame_status(&missing));

        for non_stopped in [0isize, 1, 2, 3, 4] {
            let dict = make_status_dict(Some(non_stopped));
            assert!(
                !dict_has_stopped_frame_status(&dict),
                "status {non_stopped} must not be treated as stopped"
            );
        }

        for stopped in [SC_FRAME_STATUS_STOPPED, SC_INTERNAL_FRAME_STATUS_STOPPED] {
            let dict = make_status_dict(Some(stopped));
            assert!(
                dict_has_stopped_frame_status(&dict),
                "status {stopped} must be treated as stopped"
            );
        }
    }

    #[test]
    fn audio_output_screen_stopped_status_signals_matching_epoch_only() {
        let audio_state = Arc::new(Mutex::new(AudioOutputState {
            chunker: StereoChunker::new(Box::new(|_| {})),
            scratch_l_f32: Vec::new(),
            scratch_r_f32: Vec::new(),
            scratch_l_i16: Vec::new(),
            scratch_r_i16: Vec::new(),
        }));
        let signal = Arc::new(AudioSupervisorSignal::default());
        signal.state.lock().unwrap().active_stream_epoch = 2;

        let stale_output =
            IwrSckAudioOutput::new(Arc::clone(&audio_state), Arc::clone(&signal), 1);
        let active_output = IwrSckAudioOutput::new(audio_state, Arc::clone(&signal), 2);
        let dummy_obj = NSObject::new();

        assert!(!is_sck_screen_sample_stopped(null()));

        let complete_sbuf = make_sample_buffer_with_status(Some(0));
        // SAFETY: `complete_sbuf.0` is a valid `CMSampleBufferRef`.
        unsafe {
            let _: () = msg_send![
                &*active_output,
                stream: &*dummy_obj,
                didOutputSampleBuffer: complete_sbuf.0,
                ofType: SC_STREAM_OUTPUT_TYPE_SCREEN
            ];
        }
        assert!(!signal.state.lock().unwrap().stream_stopped);

        for stopped_status in [SC_FRAME_STATUS_STOPPED, SC_INTERNAL_FRAME_STATUS_STOPPED] {
            signal.state.lock().unwrap().stream_stopped = false;
            let stopped_sbuf = make_sample_buffer_with_status(Some(stopped_status));

            // SAFETY: `stopped_sbuf.0` is a valid `CMSampleBufferRef`.
            unsafe {
                let _: () = msg_send![
                    &*stale_output,
                    stream: &*dummy_obj,
                    didOutputSampleBuffer: stopped_sbuf.0,
                    ofType: SC_STREAM_OUTPUT_TYPE_SCREEN
                ];
            }
            assert!(
                !signal.state.lock().unwrap().stream_stopped,
                "stale output epoch must not signal stopped for status {stopped_status}"
            );

            // SAFETY: `stopped_sbuf.0` is a valid `CMSampleBufferRef`.
            unsafe {
                let _: () = msg_send![
                    &*active_output,
                    stream: &*dummy_obj,
                    didOutputSampleBuffer: stopped_sbuf.0,
                    ofType: SC_STREAM_OUTPUT_TYPE_SCREEN
                ];
            }
            assert!(
                signal.state.lock().unwrap().stream_stopped,
                "active output epoch must signal stopped for status {stopped_status}"
            );
        }
    }
}
