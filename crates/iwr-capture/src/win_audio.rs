use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::audio::{AudioCaptureHandle, AudioChunkCallback, StereoChunker};

#[derive(Clone, Copy, PartialEq, Eq)]
enum WinSampleFormat {
    F32,
    I16,
    I24,
    I32,
}

#[derive(Clone, Copy)]
struct ParsedWaveFormat {
    sample_rate: f64,
    channels: usize,
    format: WinSampleFormat,
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_mta() -> Result<Self, String> {
        // SAFETY: [Category 8 — FFI] Initializes COM MTA on the dedicated audio capture thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(format!("wasapi_com_init_failed: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: [Category 8 — FFI] Balances successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct EventGuard(HANDLE);
impl Drop for EventGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: [Category 8 — FFI] Closes valid event `HANDLE`.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

struct MixFormatGuard(*mut WAVEFORMATEX);
impl Drop for MixFormatGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: [Category 8 — FFI] Frees `WAVEFORMATEX` allocated by `GetMixFormat`.
            unsafe { CoTaskMemFree(Some(self.0.cast())) };
            self.0 = std::ptr::null_mut();
        }
    }
}

struct CoTaskMemPwstrGuard(PWSTR);
impl Drop for CoTaskMemPwstrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: [Category 8 — FFI] Frees UTF-16 string allocated by COM (`IMMDevice::GetId`).
            unsafe { CoTaskMemFree(Some(self.0.as_ptr().cast())) };
            self.0 = PWSTR::null();
        }
    }
}

fn read_device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: [Category 8 — FFI] Queries endpoint device ID string allocated via CoTaskMemAlloc.
    let raw = unsafe { device.GetId() }.ok()?;
    let _guard = CoTaskMemPwstrGuard(raw);
    if raw.is_null() {
        return None;
    }
    // SAFETY: [Category 8 — FFI] `raw` points to a valid NUL-terminated UTF-16 string until `_guard` drops.
    unsafe { raw.to_string() }.ok()
}

struct CaptureReleaseGuard<'a> {
    client: &'a IAudioCaptureClient,
    frames: u32,
    released: bool,
}
impl<'a> CaptureReleaseGuard<'a> {
    fn release_now(mut self) -> windows::core::Result<()> {
        self.released = true;
        // SAFETY: [Category 8 — FFI] `frames` was obtained from `GetBuffer` on `self.client`.
        unsafe { self.client.ReleaseBuffer(self.frames) }
    }
}
impl Drop for CaptureReleaseGuard<'_> {
    fn drop(&mut self) {
        if !self.released {
            // SAFETY: [Category 8 — FFI] Releases `GetBuffer` lock if early-return occurred.
            let _ = unsafe { self.client.ReleaseBuffer(self.frames) };
        }
    }
}

unsafe fn parse_wave_format(fmt_ptr: *const WAVEFORMATEX) -> Result<ParsedWaveFormat, String> {
    if fmt_ptr.is_null() {
        return Err("wasapi_null_mix_format".to_string());
    }
    // SAFETY: [Category 8 — FFI] `WAVEFORMATEX` is `packed(1)`; copy fields by value.
    let fmt = unsafe { std::ptr::read_unaligned(fmt_ptr) };
    let tag = u32::from(fmt.wFormatTag);
    let channels = usize::from(fmt.nChannels);
    let sample_rate = f64::from(fmt.nSamplesPerSec);
    let bits = fmt.wBitsPerSample;
    let cb_size = fmt.cbSize;

    if channels == 0 || sample_rate <= 0.0 {
        return Err("wasapi_invalid_mix_format".to_string());
    }

    let format = if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
        WinSampleFormat::F32
    } else if tag == WAVE_FORMAT_PCM && bits == 16 {
        WinSampleFormat::I16
    } else if tag == WAVE_FORMAT_PCM && bits == 24 {
        WinSampleFormat::I24
    } else if tag == WAVE_FORMAT_PCM && bits == 32 {
        WinSampleFormat::I32
    } else if tag == WAVE_FORMAT_EXTENSIBLE && usize::from(cb_size) >= 22 {
        // SAFETY: [Category 8 — FFI] `cb_size >= 22` guarantees full `WAVEFORMATEXTENSIBLE`.
        let ext = unsafe { std::ptr::read_unaligned(fmt_ptr.cast::<WAVEFORMATEXTENSIBLE>()) };
        let sub = ext.SubFormat;
        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
            WinSampleFormat::F32
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 {
            WinSampleFormat::I16
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 24 {
            WinSampleFormat::I24
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 32 {
            WinSampleFormat::I32
        } else {
            return Err(format!("wasapi_unsupported_extensible_format: bits={bits}"));
        }
    } else {
        return Err(format!(
            "wasapi_unsupported_format: tag={tag}, bits={bits}"
        ));
    };

    Ok(ParsedWaveFormat {
        sample_rate,
        channels,
        format,
    })
}

struct ActiveWasapiLoopback {
    enumerator: IMMDeviceEnumerator,
    endpoint_id: Option<String>,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: EventGuard,
    wave: ParsedWaveFormat,
}

fn open_default_loopback() -> Result<ActiveWasapiLoopback, String> {
    // SAFETY: [Category 8 — FFI] COM MTA is initialized on this thread.
    let enumerator: IMMDeviceEnumerator = unsafe {
        CoCreateInstance(&MMDeviceEnumerator, None::<&windows::core::IUnknown>, CLSCTX_ALL)
    }
    .map_err(|e| format!("wasapi_create_enumerator: {e}"))?;

    // SAFETY: [Category 8 — FFI] Obtains default console render endpoint.
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(|e| format!("wasapi_default_endpoint: {e}"))?;
    let endpoint_id = read_device_id(&device);

    // SAFETY: [Category 8 — FFI] Activates `IAudioClient` on render endpoint.
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|e| format!("wasapi_activate_client: {e}"))?;

    // SAFETY: [Category 8 — FFI] Retrieves shared-mode mix format allocated by COM task allocator.
    let mix_fmt_raw = unsafe { client.GetMixFormat() }
        .map_err(|e| format!("wasapi_get_mix_format: {e}"))?;
    let _mix_guard = MixFormatGuard(mix_fmt_raw);

    // SAFETY: [Category 8 — FFI] `mix_fmt_raw` is valid for `_mix_guard` lifetime.
    let wave = unsafe { parse_wave_format(mix_fmt_raw) }?;

    // SAFETY: [Category 8 — FFI] Initializes 20ms shared-mode loopback stream with event callback.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            200_000,
            0,
            mix_fmt_raw,
            None,
        )
    }
    .map_err(|e| format!("wasapi_initialize_loopback: {e}"))?;

    // SAFETY: [Category 8 — FFI] Creates auto-reset event for `SetEventHandle`.
    let event_handle = unsafe { CreateEventW(None, false, false, windows::core::PCWSTR::null()) }
        .map_err(|e| format!("wasapi_create_event: {e}"))?;
    let event = EventGuard(event_handle);

    // SAFETY: [Category 8 — FFI] Registers event handle with `IAudioClient`.
    unsafe { client.SetEventHandle(event.0) }
        .map_err(|e| format!("wasapi_set_event_handle: {e}"))?;

    // SAFETY: [Category 8 — FFI] Obtains `IAudioCaptureClient` service.
    let capture: IAudioCaptureClient = unsafe { client.GetService() }
        .map_err(|e| format!("wasapi_get_capture_service: {e}"))?;

    // SAFETY: [Category 8 — FFI] Starts audio loopback capture stream.
    unsafe { client.Start() }.map_err(|e| format!("wasapi_start: {e}"))?;

    Ok(ActiveWasapiLoopback {
        enumerator,
        endpoint_id,
        client,
        capture,
        event,
        wave,
    })
}

fn push_wasapi_buffer(
    data_ptr: *const u8,
    num_frames: usize,
    wave: ParsedWaveFormat,
    chunker: &mut StereoChunker,
    scratch_f32: &mut Vec<f32>,
    scratch_i16: &mut Vec<i16>,
    scratch_i32: &mut Vec<i32>,
) {
    let total_samples = num_frames.saturating_mul(wave.channels);
    if data_ptr.is_null() || total_samples == 0 {
        return;
    }
    match wave.format {
        WinSampleFormat::F32 => {
            scratch_f32.clear();
            scratch_f32.reserve(total_samples);
            for i in 0..total_samples {
                // SAFETY: [Category 10 — Bounds] `GetBuffer` returned `num_frames` of `channels` f32s.
                let v = unsafe {
                    std::ptr::read_unaligned(data_ptr.add(i * size_of::<f32>()).cast::<f32>())
                };
                scratch_f32.push(v);
            }
            chunker.push_interleaved_f32(wave.sample_rate, scratch_f32, wave.channels);
        }
        WinSampleFormat::I16 => {
            scratch_i16.clear();
            scratch_i16.reserve(total_samples);
            for i in 0..total_samples {
                // SAFETY: [Category 10 — Bounds] `GetBuffer` returned `num_frames` of `channels` i16s.
                let v = unsafe {
                    std::ptr::read_unaligned(data_ptr.add(i * size_of::<i16>()).cast::<i16>())
                };
                scratch_i16.push(v);
            }
            chunker.push_interleaved_i16(wave.sample_rate, scratch_i16, wave.channels);
        }
        WinSampleFormat::I24 => {
            let Some(byte_len) = total_samples.checked_mul(3) else {
                return;
            };
            // SAFETY: [Category 10 — Bounds] `GetBuffer` returned `num_frames` of `channels` 24-bit PCM samples.
            let raw = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
            crate::audio::decode_i24_le_packed_to_f32_into(raw, scratch_f32);
            chunker.push_interleaved_f32(wave.sample_rate, scratch_f32, wave.channels);
        }
        WinSampleFormat::I32 => {
            scratch_i32.clear();
            scratch_i32.reserve(total_samples);
            for i in 0..total_samples {
                // SAFETY: [Category 10 — Bounds] `GetBuffer` returned `num_frames` of `channels` i32s.
                let v = unsafe {
                    std::ptr::read_unaligned(data_ptr.add(i * size_of::<i32>()).cast::<i32>())
                };
                scratch_i32.push(v);
            }
            chunker.push_interleaved_i32(wave.sample_rate, scratch_i32, wave.channels);
        }
    }
}

pub(crate) fn start_win_audio_capture(
    on_chunk: AudioChunkCallback,
) -> Result<AudioCaptureHandle, String> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    let join = std::thread::Builder::new()
        .name("iwr-wasapi-audio".to_string())
        .spawn(move || {
            let _com = match ComGuard::init_mta() {
                Ok(g) => g,
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };

            let mut active = match open_default_loopback() {
                Ok(a) => {
                    let _ = init_tx.send(Ok(()));
                    Some(a)
                }
                Err(e) => {
                    let _ = init_tx.send(Err(e));
                    return;
                }
            };

            let mut chunker = StereoChunker::new(on_chunk);
            let mut scratch_f32 = Vec::new();
            let mut scratch_i16 = Vec::new();
            let mut scratch_i32 = Vec::new();
            let mut last_device_check = Instant::now();

            while !thread_stop.load(Ordering::Acquire) {
                if active.is_none() {
                    match open_default_loopback() {
                        Ok(reopened) => {
                            active = Some(reopened);
                            last_device_check = Instant::now();
                        }
                        Err(_) => {
                            std::thread::sleep(Duration::from_millis(200));
                            continue;
                        }
                    }
                }

                let mut need_reopen = false;
                {
                    let Some(cur) = active.as_ref() else {
                        continue;
                    };
                    // SAFETY: [Category 8 — FFI] Waits up to 20ms for WASAPI event notification.
                    unsafe { WaitForSingleObject(cur.event.0, 20) };
                    if thread_stop.load(Ordering::Acquire) {
                        break;
                    }

                    loop {
                        if thread_stop.load(Ordering::Acquire) {
                            break;
                        }
                        // SAFETY: [Category 8 — FFI] Queries next available packet frame count.
                        let pkt_frames = match unsafe { cur.capture.GetNextPacketSize() } {
                            Ok(n) => n,
                            Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                                need_reopen = true;
                                break;
                            }
                            Err(_) => break,
                        };
                        if pkt_frames == 0 {
                            break;
                        }

                        let mut data_ptr = std::ptr::null_mut();
                        let mut num_frames = 0u32;
                        let mut flags = 0u32;
                        // SAFETY: [Category 8 — FFI] Locks next WASAPI capture packet.
                        match unsafe {
                            cur.capture.GetBuffer(
                                &mut data_ptr,
                                &mut num_frames,
                                &mut flags,
                                None,
                                None,
                            )
                        } {
                            Ok(()) => {
                                let release_guard = CaptureReleaseGuard {
                                    client: &cur.capture,
                                    frames: num_frames,
                                    released: false,
                                };
                                if num_frames > 0 {
                                    if (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 {
                                        chunker.push_silence(
                                            cur.wave.sample_rate,
                                            num_frames as usize,
                                        );
                                    } else {
                                        push_wasapi_buffer(
                                            data_ptr,
                                            num_frames as usize,
                                            cur.wave,
                                            &mut chunker,
                                            &mut scratch_f32,
                                            &mut scratch_i16,
                                            &mut scratch_i32,
                                        );
                                    }
                                }
                                if let Err(e) = release_guard.release_now() {
                                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                                        need_reopen = true;
                                        break;
                                    }
                                }
                            }
                            Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                                need_reopen = true;
                                break;
                            }
                            Err(_) => break,
                        }
                    }

                    if !need_reopen && last_device_check.elapsed() >= Duration::from_secs(2) {
                        last_device_check = Instant::now();
                        if let Some(ref opened_id) = cur.endpoint_id {
                            // SAFETY: [Category 8 — FFI] Queries current default console render endpoint ID.
                            if let Ok(default_dev) =
                                unsafe { cur.enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
                            {
                                if let Some(current_id) = read_device_id(&default_dev) {
                                    if &current_id != opened_id {
                                        need_reopen = true;
                                    }
                                }
                            }
                        }
                    }
                }

                if need_reopen {
                    if let Some(old) = active.take() {
                        // SAFETY: [Category 8 — FFI] Stops invalidated stream before re-opening.
                        let _ = unsafe { old.client.Stop() };
                    }
                    if !thread_stop.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(150));
                    }
                }
            }

            if let Some(old) = active.take() {
                // SAFETY: [Category 8 — FFI] Stops WASAPI loopback stream on shutdown.
                let _ = unsafe { old.client.Stop() };
            }
        })
        .map_err(|e| format!("failed to spawn WASAPI audio thread: {e}"))?;

    match init_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(())) => {
            let mut join_opt = Some(join);
            Ok(AudioCaptureHandle::from_stop(move || {
                stop_flag.store(true, Ordering::Release);
                if let Some(handle) = join_opt.take() {
                    let _ = handle.join();
                }
            }))
        }
        Ok(Err(e)) => {
            stop_flag.store(true, Ordering::Release);
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            stop_flag.store(true, Ordering::Release);
            let _ = join.join();
            Err("wasapi_init_timeout".to_string())
        }
    }
}
