use crate::crypto::ProtocolError;
use crate::{AUDIO_CODEC_IMA_ADPCM, AUDIO_CODEC_PCM_S16LE, AUDIO_HEADER_BYTES};

pub const AUDIO_MAX_FRAME_COUNT: u16 = 4096;

#[rustfmt::skip]
const IMA_INDEX_TABLE: [i32; 16] = [
    -1, -1, -1, -1, 2, 4, 6, 8,
    -1, -1, -1, -1, 2, 4, 6, 8,
];

#[rustfmt::skip]
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17,
    19, 21, 23, 25, 28, 31, 34, 37, 41, 45,
    50, 55, 60, 66, 73, 80, 88, 97, 107, 118,
    130, 143, 157, 173, 190, 209, 230, 253, 279, 307,
    337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
    876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
    2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358,
    5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899,
    15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFrameHeader {
    pub codec: u8,
    pub channels: u8,
    pub sample_rate: u32,
    pub frame_count: u16,
    pub seq: u16,
}

impl AudioFrameHeader {
    pub const LEN: usize = AUDIO_HEADER_BYTES;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0] = self.codec;
        out[1] = self.channels;
        out[2..6].copy_from_slice(&self.sample_rate.to_le_bytes());
        out[6..8].copy_from_slice(&self.frame_count.to_le_bytes());
        out[8..10].copy_from_slice(&self.seq.to_le_bytes());
        out
    }

    pub fn encode_frame(&self, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN + payload.len());
        out.extend_from_slice(&self.encode());
        out.extend_from_slice(payload);
        out
    }

    pub fn decode(buf: &[u8]) -> Result<(Self, &[u8]), ProtocolError> {
        if buf.len() < Self::LEN {
            return Err(ProtocolError::InvalidWireHeader(
                "audio frame shorter than 10-byte header",
            ));
        }
        let codec = buf[0];
        if codec != AUDIO_CODEC_IMA_ADPCM && codec != AUDIO_CODEC_PCM_S16LE {
            return Err(ProtocolError::InvalidWireHeader("unsupported audio codec"));
        }
        let channels = buf[1];
        if channels != 1 && channels != 2 {
            return Err(ProtocolError::InvalidWireHeader(
                "unsupported audio channel count",
            ));
        }
        let sample_rate = u32::from_le_bytes(buf[2..6].try_into().unwrap());
        if sample_rate == 0 {
            return Err(ProtocolError::InvalidWireHeader("invalid audio sample rate"));
        }
        let frame_count = u16::from_le_bytes(buf[6..8].try_into().unwrap());
        if frame_count == 0 || frame_count > AUDIO_MAX_FRAME_COUNT {
            return Err(ProtocolError::InvalidWireHeader("invalid audio frame count"));
        }
        let seq = u16::from_le_bytes(buf[8..10].try_into().unwrap());
        Ok((
            Self {
                codec,
                channels,
                sample_rate,
                frame_count,
                seq,
            },
            &buf[Self::LEN..],
        ))
    }
}

#[inline]
fn encode_ima_nibble(sample: i32, pred: i32, index: usize) -> (u8, i32, usize) {
    let step = IMA_STEP_TABLE[index];
    let mut delta = sample - pred;
    let mut nib: u8 = 0;
    if delta < 0 {
        nib = 8;
        delta = -delta;
    }
    let mut diff = step >> 3;
    if delta >= step {
        nib |= 4;
        delta -= step;
        diff += step;
    }
    if delta >= (step >> 1) {
        nib |= 2;
        delta -= step >> 1;
        diff += step >> 1;
    }
    if delta >= (step >> 2) {
        nib |= 1;
        diff += step >> 2;
    }
    let next_pred = if (nib & 8) != 0 {
        (pred - diff).clamp(-32768, 32767)
    } else {
        (pred + diff).clamp(-32768, 32767)
    };
    let next_index = (index as i32 + IMA_INDEX_TABLE[(nib & 0x0F) as usize]).clamp(0, 88) as usize;
    (nib, next_pred, next_index)
}

#[inline]
fn decode_ima_nibble(nib: u8, pred: i32, index: usize) -> (i32, usize) {
    let step = IMA_STEP_TABLE[index];
    let mut diff = step >> 3;
    if (nib & 4) != 0 {
        diff += step;
    }
    if (nib & 2) != 0 {
        diff += step >> 1;
    }
    if (nib & 1) != 0 {
        diff += step >> 2;
    }
    let next_pred = if (nib & 8) != 0 {
        (pred - diff).clamp(-32768, 32767)
    } else {
        (pred + diff).clamp(-32768, 32767)
    };
    let next_index = (index as i32 + IMA_INDEX_TABLE[(nib & 0x0F) as usize]).clamp(0, 88) as usize;
    (next_pred, next_index)
}

/// Encodes interleaved stereo `[L0, R0, L1, R1, ...]` PCM `i16` samples into a
/// self-contained IMA ADPCM block of `8 + (frame_count - 1)` bytes.
pub fn encode_ima_adpcm_stereo(interleaved_lr: &[i16], step_hint: &mut (u8, u8)) -> Vec<u8> {
    let frame_count = interleaved_lr.len() / 2;
    if frame_count == 0 {
        return Vec::new();
    }
    let mut left_pred = i32::from(interleaved_lr[0]);
    let mut left_index = usize::from(step_hint.0.min(88));
    let mut right_pred = i32::from(interleaved_lr[1]);
    let mut right_index = usize::from(step_hint.1.min(88));

    let mut out = Vec::with_capacity(8 + (frame_count - 1));
    out.extend_from_slice(&interleaved_lr[0].to_le_bytes());
    out.push(left_index as u8);
    out.push(0);
    out.extend_from_slice(&interleaved_lr[1].to_le_bytes());
    out.push(right_index as u8);
    out.push(0);

    for i in 1..frame_count {
        let l_sample = i32::from(interleaved_lr[i * 2]);
        let r_sample = i32::from(interleaved_lr[i * 2 + 1]);
        let (l_nib, next_lp, next_li) = encode_ima_nibble(l_sample, left_pred, left_index);
        let (r_nib, next_rp, next_ri) = encode_ima_nibble(r_sample, right_pred, right_index);
        left_pred = next_lp;
        left_index = next_li;
        right_pred = next_rp;
        right_index = next_ri;
        out.push((l_nib & 0x0F) | ((r_nib & 0x0F) << 4));
    }

    *step_hint = (left_index as u8, right_index as u8);
    out
}

/// Decodes a self-contained stereo IMA ADPCM payload into `frame_count * 2`
/// interleaved `[L, R]` `i16` samples.
pub fn decode_ima_adpcm_stereo(payload: &[u8], frame_count: usize) -> Result<Vec<i16>, ProtocolError> {
    if frame_count == 0 || frame_count > usize::from(AUDIO_MAX_FRAME_COUNT) {
        return Err(ProtocolError::InvalidWireHeader("invalid audio frame count"));
    }
    let expected_len = 8 + (frame_count - 1);
    if payload.len() < expected_len {
        return Err(ProtocolError::InvalidWireHeader(
            "truncated stereo IMA ADPCM payload",
        ));
    }
    let mut left_pred = i32::from(i16::from_le_bytes([payload[0], payload[1]]));
    let mut left_index = usize::from(payload[2].min(88));
    let mut right_pred = i32::from(i16::from_le_bytes([payload[4], payload[5]]));
    let mut right_index = usize::from(payload[6].min(88));

    let mut out = Vec::with_capacity(frame_count * 2);
    out.push(left_pred as i16);
    out.push(right_pred as i16);

    for i in 1..frame_count {
        let packed = payload[8 + (i - 1)];
        let l_nib = packed & 0x0F;
        let r_nib = (packed >> 4) & 0x0F;
        let (next_lp, next_li) = decode_ima_nibble(l_nib, left_pred, left_index);
        let (next_rp, next_ri) = decode_ima_nibble(r_nib, right_pred, right_index);
        left_pred = next_lp;
        left_index = next_li;
        right_pred = next_rp;
        right_index = next_ri;
        out.push(left_pred as i16);
        out.push(right_pred as i16);
    }

    Ok(out)
}

/// Encodes a complete `CHAN_AUDIO` wire packet (`10`-byte `AudioFrameHeader` +
/// self-contained stereo IMA ADPCM payload).
pub fn encode_audio_packet(
    sample_rate: u32,
    seq: u16,
    interleaved_lr: &[i16],
    step_hint: &mut (u8, u8),
) -> Vec<u8> {
    let frame_count = (interleaved_lr.len() / 2).min(usize::from(AUDIO_MAX_FRAME_COUNT));
    let payload = encode_ima_adpcm_stereo(&interleaved_lr[..frame_count * 2], step_hint);
    let header = AudioFrameHeader {
        codec: AUDIO_CODEC_IMA_ADPCM,
        channels: 2,
        sample_rate,
        frame_count: frame_count as u16,
        seq,
    };
    header.encode_frame(&payload)
}
