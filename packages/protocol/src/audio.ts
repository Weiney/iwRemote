import {
  AUDIO_CODEC_IMA_ADPCM,
  AUDIO_CODEC_PCM_S16LE,
  AUDIO_HEADER_BYTES,
} from "./constants.js";

export interface AudioFrameHeader {
  codec: number;
  channels: number;
  sampleRate: number;
  frameCount: number;
  seq: number;
}

export interface DecodedAudioFrame {
  sampleRate: number;
  channels: 1 | 2;
  frameCount: number;
  seq: number;
  left: Float32Array;
  right: Float32Array;
}

export const IMA_INDEX_TABLE = [
  -1, -1, -1, -1, 2, 4, 6, 8,
  -1, -1, -1, -1, 2, 4, 6, 8,
] as const;

export const IMA_STEP_TABLE = [
  7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45,
  50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307,
  337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
  2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899,
  15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
] as const;

const MAX_AUDIO_FRAMES = 4096;

export function encodeAudioFrameHeader(hdr: AudioFrameHeader): Uint8Array {
  if (hdr.codec !== AUDIO_CODEC_IMA_ADPCM && hdr.codec !== AUDIO_CODEC_PCM_S16LE) {
    throw new Error(`Unsupported audio codec: ${hdr.codec}`);
  }
  if (hdr.channels !== 1 && hdr.channels !== 2) {
    throw new Error(`Unsupported audio channels: ${hdr.channels}`);
  }
  if (!Number.isInteger(hdr.frameCount) || hdr.frameCount < 1 || hdr.frameCount > MAX_AUDIO_FRAMES) {
    throw new Error(`Audio frameCount must be 1..=${MAX_AUDIO_FRAMES}`);
  }
  if (!Number.isInteger(hdr.sampleRate) || hdr.sampleRate <= 0) {
    throw new Error(`Invalid audio sampleRate: ${hdr.sampleRate}`);
  }
  const out = new Uint8Array(AUDIO_HEADER_BYTES);
  const dv = new DataView(out.buffer);
  out[0] = hdr.codec & 0xff;
  out[1] = hdr.channels & 0xff;
  dv.setUint32(2, hdr.sampleRate >>> 0, true);
  dv.setUint16(6, hdr.frameCount & 0xffff, true);
  dv.setUint16(8, hdr.seq & 0xffff, true);
  return out;
}

export function decodeAudioFrameHeader(buf: Uint8Array): AudioFrameHeader | null {
  if (buf.byteLength < AUDIO_HEADER_BYTES) return null;
  const codec = buf[0]!;
  const channels = buf[1]!;
  if (codec !== AUDIO_CODEC_IMA_ADPCM && codec !== AUDIO_CODEC_PCM_S16LE) {
    return null;
  }
  if (channels !== 1 && channels !== 2) {
    return null;
  }
  const dv = new DataView(buf.buffer, buf.byteOffset, AUDIO_HEADER_BYTES);
  const sampleRate = dv.getUint32(2, true);
  const frameCount = dv.getUint16(6, true);
  const seq = dv.getUint16(8, true);
  if (sampleRate < 8_000 || sampleRate > 192_000) {
    return null;
  }
  if (frameCount < 1 || frameCount > MAX_AUDIO_FRAMES) {
    return null;
  }
  return { codec, channels, sampleRate, frameCount, seq };
}

interface ImaState {
  pred: number;
  index: number;
}

function pickInitialImaIndex(s0: number, s1: number | undefined): number {
  if (s1 === undefined) return 0;
  const diff = Math.abs(s1 - s0);
  let best = 0;
  for (let i = 0; i < IMA_STEP_TABLE.length; i++) {
    if (IMA_STEP_TABLE[i]! >= diff) break;
    best = i;
  }
  return Math.min(88, best);
}

function encodeImaNibble(sample: number, state: ImaState): number {
  const step = IMA_STEP_TABLE[state.index]!;
  let diff = sample - state.pred;
  let nib = 0;
  if (diff < 0) {
    nib = 8;
    diff = -diff;
  }
  let vpdiff = step >> 3;
  if (diff >= step) {
    nib |= 4;
    diff -= step;
    vpdiff += step;
  }
  if (diff >= step >> 1) {
    nib |= 2;
    diff -= step >> 1;
    vpdiff += step >> 1;
  }
  if (diff >= step >> 2) {
    nib |= 1;
    vpdiff += step >> 2;
  }
  if (nib & 8) {
    state.pred = Math.max(-32768, state.pred - vpdiff);
  } else {
    state.pred = Math.min(32767, state.pred + vpdiff);
  }
  state.index = Math.max(0, Math.min(88, state.index + IMA_INDEX_TABLE[nib]!));
  return nib;
}

function decodeImaNibble(nib: number, state: ImaState): void {
  const step = IMA_STEP_TABLE[state.index]!;
  let diff = step >> 3;
  if (nib & 4) diff += step;
  if (nib & 2) diff += step >> 1;
  if (nib & 1) diff += step >> 2;
  state.pred = nib & 8
    ? Math.max(-32768, state.pred - diff)
    : Math.min(32767, state.pred + diff);
  state.index = Math.max(0, Math.min(88, state.index + IMA_INDEX_TABLE[nib & 0x0f]!));
}

export function encodeImaAdpcmStereo(left: Int16Array, right: Int16Array): Uint8Array {
  const frameCount = Math.min(left.length, right.length);
  if (frameCount < 1 || frameCount > MAX_AUDIO_FRAMES) {
    throw new Error(`Stereo IMA ADPCM frameCount must be 1..=${MAX_AUDIO_FRAMES}`);
  }
  const out = new Uint8Array(8 + (frameCount - 1));
  const dv = new DataView(out.buffer);
  const leftState: ImaState = {
    pred: left[0]!,
    index: pickInitialImaIndex(left[0]!, left[1]),
  };
  const rightState: ImaState = {
    pred: right[0]!,
    index: pickInitialImaIndex(right[0]!, right[1]),
  };
  dv.setInt16(0, leftState.pred, true);
  out[2] = leftState.index;
  out[3] = 0;
  dv.setInt16(4, rightState.pred, true);
  out[6] = rightState.index;
  out[7] = 0;

  for (let i = 1; i < frameCount; i++) {
    const ln = encodeImaNibble(left[i]!, leftState);
    const rn = encodeImaNibble(right[i]!, rightState);
    out[8 + (i - 1)] = (ln & 0x0f) | ((rn & 0x0f) << 4);
  }
  return out;
}

export function decodeImaAdpcmStereo(
  payload: Uint8Array,
  frameCount: number,
): { left: Float32Array; right: Float32Array } | null {
  if (!Number.isInteger(frameCount) || frameCount < 1 || frameCount > MAX_AUDIO_FRAMES) {
    return null;
  }
  const required = 8 + (frameCount - 1);
  if (payload.byteLength < required) {
    return null;
  }
  const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const leftState: ImaState = { pred: dv.getInt16(0, true), index: payload[2]! };
  const rightState: ImaState = { pred: dv.getInt16(4, true), index: payload[6]! };
  if (leftState.index > 88 || rightState.index > 88) {
    return null;
  }

  const left = new Float32Array(frameCount);
  const right = new Float32Array(frameCount);
  left[0] = leftState.pred / 32768;
  right[0] = rightState.pred / 32768;

  for (let i = 1; i < frameCount; i++) {
    const byte = payload[8 + (i - 1)]!;
    decodeImaNibble(byte & 0x0f, leftState);
    decodeImaNibble((byte >> 4) & 0x0f, rightState);
    left[i] = leftState.pred / 32768;
    right[i] = rightState.pred / 32768;
  }
  return { left, right };
}

export function decodeAudioPacket(packet: Uint8Array): DecodedAudioFrame | null {
  const hdr = decodeAudioFrameHeader(packet);
  if (!hdr) return null;
  const payload = packet.subarray(AUDIO_HEADER_BYTES);

  if (hdr.codec === AUDIO_CODEC_IMA_ADPCM) {
    if (hdr.channels !== 2) return null;
    const decoded = decodeImaAdpcmStereo(payload, hdr.frameCount);
    if (!decoded) return null;
    return {
      sampleRate: hdr.sampleRate,
      channels: 2,
      frameCount: hdr.frameCount,
      seq: hdr.seq,
      left: decoded.left,
      right: decoded.right,
    };
  }

  if (hdr.codec === AUDIO_CODEC_PCM_S16LE) {
    const needed = hdr.frameCount * hdr.channels * 2;
    if (payload.byteLength < needed) return null;
    const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
    const left = new Float32Array(hdr.frameCount);
    const right = new Float32Array(hdr.frameCount);
    if (hdr.channels === 1) {
      for (let i = 0; i < hdr.frameCount; i++) {
        const s = dv.getInt16(i * 2, true) / 32768;
        left[i] = s;
        right[i] = s;
      }
    } else {
      for (let i = 0; i < hdr.frameCount; i++) {
        left[i] = dv.getInt16(i * 4, true) / 32768;
        right[i] = dv.getInt16(i * 4 + 2, true) / 32768;
      }
    }
    return {
      sampleRate: hdr.sampleRate,
      channels: hdr.channels as 1 | 2,
      frameCount: hdr.frameCount,
      seq: hdr.seq,
      left,
      right,
    };
  }

  return null;
}
