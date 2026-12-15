use std::io::{self, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::audio::{AudioCaptureHandle, AudioChunkCallback, AUDIO_CHUNK_SAMPLES};

pub const PCM16LE_CHUNK_BYTES: usize = AUDIO_CHUNK_SAMPLES * 2;
const STARTUP_PROBE_WAIT: Duration = Duration::from_millis(25);

const _: () = assert!(AUDIO_CHUNK_SAMPLES == 1920);
const _: () = assert!(PCM16LE_CHUNK_BYTES == 3840);

pub const PW_CAT_ARGS: &[&str] = &[
    "--record",
    "--raw",
    "--rate",
    "48000",
    "--channels",
    "2",
    "--format",
    "s16",
    "-",
];

pub const PAREC_ARGS: &[&str] = &[
    "--raw",
    "--rate=48000",
    "--channels=2",
    "--format=s16le",
    "--device=@DEFAULT_MONITOR@",
];

pub fn drain_pcm16le_chunks<F>(pending: &mut Vec<u8>, mut on_chunk: F) -> usize
where
    F: FnMut(&[i16]),
{
    let full_chunks = pending.len() / PCM16LE_CHUNK_BYTES;
    if full_chunks == 0 {
        return 0;
    }
    let mut decoded = [0i16; AUDIO_CHUNK_SAMPLES];
    let consumed = full_chunks * PCM16LE_CHUNK_BYTES;
    for raw_chunk in pending[..consumed].as_chunks::<PCM16LE_CHUNK_BYTES>().0 {
        for (dst, &pair) in decoded.iter_mut().zip(raw_chunk.as_chunks::<2>().0) {
            *dst = i16::from_le_bytes(pair);
        }
        on_chunk(&decoded);
    }
    pending.drain(..consumed);
    full_chunks
}

fn try_spawn_recorder(candidates: &[(&str, &[&str])]) -> Result<(Child, ChildStdout), String> {
    let mut errors = Vec::with_capacity(candidates.len());
    for &(program, args) in candidates {
        let mut child = match Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                errors.push(format!("{program}: {e}"));
                continue;
            }
        };

        thread::sleep(STARTUP_PROBE_WAIT);
        match child.try_wait() {
            Ok(Some(st)) if !st.success() => {
                errors.push(format!("{program} exited with {st}"));
                continue;
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                errors.push(format!("{program} wait failed: {e}"));
                continue;
            }
            Ok(None) | Ok(Some(_)) => {}
        }

        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            errors.push(format!("{program}: missing piped stdout"));
            continue;
        };
        return Ok((child, stdout));
    }

    if errors.is_empty() {
        Err("no Linux audio capture candidates configured".to_string())
    } else {
        Err(format!("Linux audio loopback unavailable ({})", errors.join("; ")))
    }
}

pub fn start_audio_capture_from_candidates(
    candidates: &[(&str, &[&str])],
    on_chunk: AudioChunkCallback,
) -> Result<AudioCaptureHandle, String> {
    let (child, mut stdout) = try_spawn_recorder(candidates)?;
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);
    let child_slot = Arc::new(Mutex::new(Some(child)));
    let thread_child = Arc::clone(&child_slot);

    let join = thread::Builder::new()
        .name("iwr-linux-audio".to_string())
        .spawn(move || {
            let mut read_buf = [0u8; PCM16LE_CHUNK_BYTES];
            let mut pending = Vec::with_capacity(PCM16LE_CHUNK_BYTES * 2);
            while !thread_stop.load(Ordering::Acquire) {
                match stdout.read(&mut read_buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if thread_stop.load(Ordering::Acquire) {
                            break;
                        }
                        pending.extend_from_slice(&read_buf[..n]);
                        drain_pcm16le_chunks(&mut pending, |samples| {
                            if !thread_stop.load(Ordering::Acquire) {
                                on_chunk(samples);
                            }
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if let Some(mut proc_child) = thread_child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = proc_child.kill();
                let _ = proc_child.wait();
            }
        })
        .map_err(|e| format!("failed to spawn Linux audio capture thread: {e}"))?;

    let mut join_opt = Some(join);
    Ok(AudioCaptureHandle::from_stop(move || {
        stop_flag.store(true, Ordering::Release);
        if let Some(mut proc_child) = child_slot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = proc_child.kill();
            let _ = proc_child.wait();
        }
        if let Some(handle) = join_opt.take() {
            let _ = handle.join();
        }
    }))
}

pub fn start_linux_audio_capture(
    on_chunk: AudioChunkCallback,
) -> Result<AudioCaptureHandle, String> {
    let candidates: &[(&str, &[&str])] = &[("pw-cat", PW_CAT_ARGS), ("parec", PAREC_ARGS)];
    start_audio_capture_from_candidates(candidates, on_chunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_pcm16le_chunks_reassembles_odd_reads_and_emits_1920_sample_frames() {
        let mut raw = Vec::with_capacity(PCM16LE_CHUNK_BYTES * 2 + 17);
        for idx in 0..(AUDIO_CHUNK_SAMPLES * 2) {
            let sample: i16 = match idx {
                0 => i16::MIN,
                1 => i16::MAX,
                2 => -1,
                3 => 0,
                _ => i16::try_from((idx % 30_000) as i32 - 15_000).unwrap(),
            };
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        raw.extend_from_slice(&[0xAA; 17]);

        let mut pending = Vec::new();
        let mut emitted: Vec<Vec<i16>> = Vec::new();

        // Feed an odd partial slice (< 1 frame): zero frames emitted, all bytes retained.
        pending.extend_from_slice(&raw[..1001]);
        assert_eq!(
            drain_pcm16le_chunks(&mut pending, |c| emitted.push(c.to_vec())),
            0
        );
        assert!(emitted.is_empty());
        assert_eq!(pending.len(), 1001);

        // Complete the first 3840-byte frame across an unaligned boundary.
        pending.extend_from_slice(&raw[1001..PCM16LE_CHUNK_BYTES]);
        assert_eq!(
            drain_pcm16le_chunks(&mut pending, |c| emitted.push(c.to_vec())),
            1
        );
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].len(), AUDIO_CHUNK_SAMPLES);
        assert_eq!(&emitted[0][..4], &[i16::MIN, i16::MAX, -1, 0]);
        assert!(pending.is_empty());

        // Feed remaining frame + 17 trailing bytes: emits second frame, keeps 17 trailing bytes.
        pending.extend_from_slice(&raw[PCM16LE_CHUNK_BYTES..]);
        assert_eq!(
            drain_pcm16le_chunks(&mut pending, |c| emitted.push(c.to_vec())),
            1
        );
        assert_eq!(emitted.len(), 2);
        assert_eq!(emitted[1].len(), AUDIO_CHUNK_SAMPLES);
        assert_eq!(pending, vec![0xAA; 17]);
    }

    #[test]
    fn absent_linux_audio_binaries_fail_gracefully_without_panicking() {
        let candidates: &[(&str, &[&str])] = &[
            ("iwr-nonexistent-pw-cat-xyz", PW_CAT_ARGS),
            ("iwr-nonexistent-parec-xyz", PAREC_ARGS),
        ];
        let res = start_audio_capture_from_candidates(candidates, Box::new(|_| {}));
        assert!(res.is_err());
    }
}
