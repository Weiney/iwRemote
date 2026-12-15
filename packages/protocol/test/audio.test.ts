import { describe, expect, it } from "vitest";
import {
  AUDIO_CODEC_IMA_ADPCM,
  AUDIO_CODEC_PCM_S16LE,
  AUDIO_HEADER_BYTES,
  CHAN_AUDIO,
  DEFAULT_PERMISSIONS,
  IMA_INDEX_TABLE,
  IMA_STEP_TABLE,
  decodeAudioFrameHeader,
  decodeAudioPacket,
  decodeImaAdpcmStereo,
  defaultSettings,
  encodeAudioFrameHeader,
  encodeImaAdpcmStereo,
} from "../src/index.js";

describe("CHAN_AUDIO wire codec & audio defaults", () => {
  it("exports CHAN_AUDIO = 0x08, codec constants, and audio=true defaults", () => {
    expect(CHAN_AUDIO).toBe(0x08);
    expect(AUDIO_CODEC_IMA_ADPCM).toBe(1);
    expect(AUDIO_CODEC_PCM_S16LE).toBe(2);
    expect(AUDIO_HEADER_BYTES).toBe(10);
    expect(IMA_INDEX_TABLE).toHaveLength(16);
    expect(IMA_STEP_TABLE).toHaveLength(89);
    expect(DEFAULT_PERMISSIONS.audio).toBe(true);
    expect(defaultSettings("Desktop").shareAudio).toBe(true);
    expect(defaultSettings("Desktop").defaultPermissions.audio).toBe(true);
  });

  it("encodes and decodes 10-byte Little-Endian AudioFrameHeader", () => {
    const hdrBytes = encodeAudioFrameHeader({
      codec: AUDIO_CODEC_IMA_ADPCM,
      channels: 2,
      sampleRate: 48_000,
      frameCount: 960,
      seq: 0x1234,
    });
    expect(hdrBytes).toHaveLength(10);
    expect(hdrBytes[0]).toBe(1);
    expect(hdrBytes[1]).toBe(2);
    // 48000 = 0x0000BB80 LE -> [0x80, 0xBB, 0x00, 0x00]
    expect(Array.from(hdrBytes.subarray(2, 6))).toEqual([0x80, 0xbb, 0x00, 0x00]);
    // 960 = 0x03C0 LE -> [0xC0, 0x03]
    expect(Array.from(hdrBytes.subarray(6, 8))).toEqual([0xc0, 0x03]);
    // 0x1234 LE -> [0x34, 0x12]
    expect(Array.from(hdrBytes.subarray(8, 10))).toEqual([0x34, 0x12]);

    expect(decodeAudioFrameHeader(hdrBytes)).toEqual({
      codec: AUDIO_CODEC_IMA_ADPCM,
      channels: 2,
      sampleRate: 48_000,
      frameCount: 960,
      seq: 0x1234,
    });

    // Rejects short/invalid headers
    expect(decodeAudioFrameHeader(new Uint8Array(9))).toBeNull();
    const badCodec = hdrBytes.slice();
    badCodec[0] = 99;
    expect(decodeAudioFrameHeader(badCodec)).toBeNull();
    const badChannels = hdrBytes.slice();
    badChannels[1] = 3;
    expect(decodeAudioFrameHeader(badChannels)).toBeNull();
    const zeroFrames = hdrBytes.slice();
    zeroFrames[6] = 0;
    zeroFrames[7] = 0;
    expect(decodeAudioFrameHeader(zeroFrames)).toBeNull();
  });

  it("round-trips stereo IMA ADPCM packets with exact sample #0, channel separation, and byte size 8 + (frameCount - 1)", () => {
    const frameCount = 480;
    const left = new Int16Array(frameCount);
    const right = new Int16Array(frameCount);
    for (let i = 0; i < frameCount; i++) {
      left[i] = Math.round(Math.sin((2 * Math.PI * 440 * i) / 48_000) * 16_000);
      right[i] = Math.round(Math.cos((2 * Math.PI * 880 * i) / 48_000) * 12_000);
    }

    const payload = encodeImaAdpcmStereo(left, right);
    expect(payload).toHaveLength(8 + (frameCount - 1));

    const header = encodeAudioFrameHeader({
      codec: AUDIO_CODEC_IMA_ADPCM,
      channels: 2,
      sampleRate: 48_000,
      frameCount,
      seq: 7,
    });
    const packet = new Uint8Array(header.length + payload.length);
    packet.set(header, 0);
    packet.set(payload, header.length);

    const decoded = decodeAudioPacket(packet);
    expect(decoded).not.toBeNull();
    expect(decoded?.sampleRate).toBe(48_000);
    expect(decoded?.channels).toBe(2);
    expect(decoded?.frameCount).toBe(frameCount);
    expect(decoded?.seq).toBe(7);
    expect(decoded?.left).toHaveLength(frameCount);
    expect(decoded?.right).toHaveLength(frameCount);

    // Exact sample #0 predictor match
    expect(decoded!.left[0]).toBeCloseTo(left[0]! / 32768, 5);
    expect(decoded!.right[0]).toBeCloseTo(right[0]! / 32768, 5);

    // Signal correlation / error stays tightly bounded for stereo sine/cosine waves
    let maxErrL = 0;
    let maxErrR = 0;
    for (let i = 0; i < frameCount; i++) {
      maxErrL = Math.max(maxErrL, Math.abs(decoded!.left[i]! - left[i]! / 32768));
      maxErrR = Math.max(maxErrR, Math.abs(decoded!.right[i]! - right[i]! / 32768));
    }
    expect(maxErrL).toBeLessThan(0.05);
    expect(maxErrR).toBeLessThan(0.05);

    // Rejects invalid IMA step index (> 88) and truncated payloads
    const badIndexPayload = payload.slice();
    badIndexPayload[2] = 89;
    expect(decodeImaAdpcmStereo(badIndexPayload, frameCount)).toBeNull();
    expect(decodeImaAdpcmStereo(payload.subarray(0, payload.length - 1), frameCount)).toBeNull();
  });

  it("decodes AUDIO_CODEC_PCM_S16LE mono and stereo frames", () => {
    // Stereo PCM S16LE
    const hdr2 = encodeAudioFrameHeader({
      codec: AUDIO_CODEC_PCM_S16LE,
      channels: 2,
      sampleRate: 48_000,
      frameCount: 2,
      seq: 11,
    });
    const pcm2 = new Uint8Array(AUDIO_HEADER_BYTES + 8);
    pcm2.set(hdr2, 0);
    const dv2 = new DataView(pcm2.buffer, AUDIO_HEADER_BYTES);
    dv2.setInt16(0, 16384, true);
    dv2.setInt16(2, -16384, true);
    dv2.setInt16(4, -32768, true);
    dv2.setInt16(6, 0, true);

    const dec2 = decodeAudioPacket(pcm2);
    expect(dec2).not.toBeNull();
    expect(Array.from(dec2!.left)).toEqual([0.5, -1]);
    expect(Array.from(dec2!.right)).toEqual([-0.5, 0]);

    // Mono PCM S16LE duplicates into left & right
    const hdr1 = encodeAudioFrameHeader({
      codec: AUDIO_CODEC_PCM_S16LE,
      channels: 1,
      sampleRate: 44_100,
      frameCount: 2,
      seq: 12,
    });
    const pcm1 = new Uint8Array(AUDIO_HEADER_BYTES + 4);
    pcm1.set(hdr1, 0);
    const dv1 = new DataView(pcm1.buffer, AUDIO_HEADER_BYTES);
    dv1.setInt16(0, 8192, true);
    dv1.setInt16(2, -8192, true);

    const dec1 = decodeAudioPacket(pcm1);
    expect(dec1).not.toBeNull();
    expect(dec1?.channels).toBe(1);
    expect(dec1?.sampleRate).toBe(44_100);
    expect(Array.from(dec1!.left)).toEqual([0.25, -0.25]);
    expect(Array.from(dec1!.right)).toEqual([0.25, -0.25]);

    // Truncated PCM payload returns null
    expect(decodeAudioPacket(pcm2.subarray(0, pcm2.length - 1))).toBeNull();
  });
});
