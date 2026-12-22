import { describe, expect, it } from "vitest";
import {
  type AuthenticatedUnlockSecretResult,
  CHAN_CLIPBOARD_IMAGE,
  CHAN_CONTROL,
  CHAN_FILE,
  CHAN_INPUT,
  CHAN_SCREENSHOT,
  CHAN_VIDEO,
  CLIPBOARD_IMAGE_MAX_BYTES,
  CLIPBOARD_IMAGE_MAX_CHUNKS,
  CLIPBOARD_IMAGE_SLICE_BYTES,
  DEFAULT_DIRECT_PORT,
  DEFAULT_DISCOVERY_PORT,
  H264_FLAG_KEYFRAME,
  HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN,
  type LocalAuthErrorCode,
  type LocalAuthOptions,
  type LocalAuthResult,
  MAX_CLIPBOARD_IMAGE_BYTES,
  type OsUnlockCredentialMeta,
  PBKDF2_ITERATIONS,
  PROTOCOL_VERSION,
  TILE_FLAG_KEYFRAME,
  TILE_FLAG_LOSSLESS_SETTLE,
  VIDEO_CODEC_H264,
  VIDEO_CODEC_JPEG,
  VIDEO_CODEC_PNG,
  VIDEO_CODEC_TILED,
  decodeClipboardImageChunk,
  decodeFileChunk,
  decodeH264VideoPayload,
  decodeScreenshotChunk,
  decodeTiledVideoPayload,
  decodeVideoFrame,
  decodeVideoFrameHeader,
  defaultSettings,
  encodeClipboardImageChunk,
  encodeFileChunk,
  encodeH264VideoPayload,
  encodeScreenshotChunk,
  encodeTiledVideoPayload,
  encodeVideoFrame,
  fromHex,
  isDesktopScreenMode,
  isWindowWorkbenchAction,
  normalizeFingerprint,
  parseClientInfo,
  parseControlMsg,
  parseCtlHello,
  parseFileMsg,
  parseHostHello,
  parseInputEvent,
  resolveQuality,
  sanitizeFileName,
  sanitizeRelativeUploadPath,
  toHex,
} from "../src/index.js";

describe("v3 constants & binary wire headers", () => {
  it("exports pinned v3 constants", () => {
    expect(PROTOCOL_VERSION).toBe(3);
    expect(DEFAULT_DIRECT_PORT).toBe(21120);
    expect(DEFAULT_DISCOVERY_PORT).toBe(21119);
    expect(CHAN_CONTROL).toBe(0x01);
    expect(CHAN_INPUT).toBe(0x02);
    expect(CHAN_VIDEO).toBe(0x03);
    expect(CHAN_FILE).toBe(0x04);
    expect(CHAN_SCREENSHOT).toBe(0x05);
    expect(CHAN_CLIPBOARD_IMAGE).toBe(0x07);
    expect(CLIPBOARD_IMAGE_SLICE_BYTES).toBe(65_536);
    expect(CLIPBOARD_IMAGE_MAX_BYTES).toBe(16_777_216);
    expect(CLIPBOARD_IMAGE_MAX_CHUNKS).toBe(512);
    expect(MAX_CLIPBOARD_IMAGE_BYTES).toBe(CLIPBOARD_IMAGE_MAX_BYTES);
    expect(VIDEO_CODEC_JPEG).toBe(1);
    expect(VIDEO_CODEC_PNG).toBe(2);
    expect(VIDEO_CODEC_TILED).toBe(3);
    expect(VIDEO_CODEC_H264).toBe(4);
    expect(H264_FLAG_KEYFRAME).toBe(0x01);
    expect(TILE_FLAG_KEYFRAME).toBe(0x01);
    expect(TILE_FLAG_LOSSLESS_SETTLE).toBe(0x02);
    expect(PBKDF2_ITERATIONS).toBe(100_000);
  });

  it("encodes and decodes 17-byte VideoFrameHeader matching Rust wire format", () => {
    // Matches v3-test-vectors.json h2cFrames[1].plaintextHex:
    // 01 | 00000001 | 0189 | 0354 | 0000019387872032 | ffd8ffd9
    const expectedHex = "0100000001018903540000019387872032ffd8ffd9";
    const encoded = encodeVideoFrame(
      {
        codec: VIDEO_CODEC_JPEG,
        frameSeq: 1,
        width: 393,
        height: 852,
        timestampMs: 1733145600050,
      },
      new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
    );
    expect(toHex(encoded)).toBe(expectedHex);

    const decoded = decodeVideoFrame(fromHex(expectedHex));
    expect(decoded.header).toEqual({
      codec: VIDEO_CODEC_JPEG,
      frameSeq: 1,
      width: 393,
      height: 852,
      timestampMs: 1733145600050,
    });
    expect(decoded.bytes).toEqual(new Uint8Array([0xff, 0xd8, 0xff, 0xd9]));

    expect(() => decodeVideoFrame(new Uint8Array(16))).toThrow();
    expect(() => decodeVideoFrame(new Uint8Array(17))).toThrow(); // codec 0 invalid
    expect(() => decodeVideoFrame(new Uint8Array([99, ...new Array(16).fill(0)]))).toThrow();

    const tiledPayload = encodeTiledVideoPayload({
      flags: TILE_FLAG_KEYFRAME | TILE_FLAG_LOSSLESS_SETTLE,
      tiles: [
        { x: 0, y: 0, w: 64, h: 64, codec: "jpeg", bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]) },
        { x: 64, y: 32, w: 128, h: 96, codec: "png", bytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47]) },
      ],
    });
    const tiledFrame = encodeVideoFrame(
      { codec: VIDEO_CODEC_TILED, frameSeq: 9, width: 1920, height: 1080, timestampMs: 123456 },
      tiledPayload,
    );
    const decodedFrame = decodeVideoFrame(tiledFrame);
    expect(decodedFrame.header.codec).toBe(VIDEO_CODEC_TILED);
    const decodedTiles = decodeTiledVideoPayload(decodedFrame.bytes, 1920, 1080);
    expect(decodedTiles.flags).toBe(TILE_FLAG_KEYFRAME | TILE_FLAG_LOSSLESS_SETTLE);
    expect(decodedTiles.tiles).toHaveLength(2);
    expect(decodedTiles.tiles[0]).toEqual({
      x: 0,
      y: 0,
      w: 64,
      h: 64,
      codec: "jpeg",
      bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
    });
    expect(decodedTiles.tiles[1]).toEqual({
      x: 64,
      y: 32,
      w: 128,
      h: 96,
      codec: "png",
      bytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47]),
    });

    // Empty rectCount=0 is valid
    const emptyTiles = decodeTiledVideoPayload(
      encodeTiledVideoPayload({ flags: 0, tiles: [] }),
      1920,
      1080,
    );
    expect(emptyTiles).toEqual({ flags: 0, tiles: [] });

    // Bounds & codec validation
    expect(() => decodeTiledVideoPayload(tiledPayload, 100, 100)).toThrow();
    expect(() => decodeTiledVideoPayload(new Uint8Array([0, 0]), 1920, 1080)).toThrow();
    const zeroSizeBuf = encodeTiledVideoPayload({
      flags: 0,
      tiles: [{ x: 0, y: 0, w: 1, h: 1, codec: "jpeg", bytes: new Uint8Array([1]) }],
    });
    zeroSizeBuf[7] = 0; // w = 0
    zeroSizeBuf[8] = 0;
    expect(() => decodeTiledVideoPayload(zeroSizeBuf, 1920, 1080)).toThrow();
    const badCodecBuf = encodeTiledVideoPayload({
      flags: 0,
      tiles: [{ x: 0, y: 0, w: 10, h: 10, codec: "jpeg", bytes: new Uint8Array([1]) }],
    });
    badCodecBuf[11] = 9; // invalid tile codec
    expect(() => decodeTiledVideoPayload(badCodecBuf, 1920, 1080)).toThrow();

    // VIDEO_CODEC_H264 round-trip & Annex-B keyframe/delta validation
    const h264KeyAnnexB = new Uint8Array([
      0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xc0, 0x1f, 0x8c, 0x68, // SPS
      0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x3c, 0x80, // PPS
      0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21, // IDR
    ]);
    const h264KeyPayload = encodeH264VideoPayload({
      flags: H264_FLAG_KEYFRAME,
      annexB: h264KeyAnnexB,
    });
    const h264Wire = encodeVideoFrame(
      { codec: VIDEO_CODEC_H264, frameSeq: 42, width: 1920, height: 1080, timestampMs: 999888 },
      h264KeyPayload,
    );
    expect(decodeVideoFrameHeader(h264Wire)).toEqual({
      codec: VIDEO_CODEC_H264,
      frameSeq: 42,
      width: 1920,
      height: 1080,
      timestampMs: 999888,
    });
    const decH264Frame = decodeVideoFrame(h264Wire);
    expect(decH264Frame.header.codec).toBe(VIDEO_CODEC_H264);
    const decH264Payload = decodeH264VideoPayload(decH264Frame.bytes);
    expect(decH264Payload.flags).toBe(H264_FLAG_KEYFRAME);
    expect(decH264Payload.annexB).toEqual(h264KeyAnnexB);

    const h264DeltaAnnexB = new Uint8Array([0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x02]);
    const decDelta = decodeH264VideoPayload(
      encodeH264VideoPayload({ flags: 0, annexB: h264DeltaAnnexB }),
    );
    expect(decDelta).toEqual({ flags: 0, annexB: h264DeltaAnnexB });

    // Delta frame uses O(1) header validation (does NOT full-scan payload bytes at 120 FPS):
    // an interior 00 00 01 00 byte pattern inside a delta slice does not trigger a full-buffer scan error,
    // while invalid first NAL type 0 or missing Annex-B start code is still rejected.
    const deltaWithInteriorPattern = new Uint8Array([
      0x00, 0x00, 0x01, 0x41, 0x9a, 0x00, 0x00, 0x01, 0x00, 0xff,
    ]);
    expect(
      decodeH264VideoPayload(encodeH264VideoPayload({ flags: 0, annexB: deltaWithInteriorPattern }))
        .annexB,
    ).toEqual(deltaWithInteriorPattern);
    expect(() =>
      decodeH264VideoPayload(
        encodeH264VideoPayload({ flags: 0, annexB: new Uint8Array([0x00, 0x00, 0x00, 0x01, 0x00]) }),
      ),
    ).toThrow();
    expect(() =>
      decodeH264VideoPayload(
        encodeH264VideoPayload({ flags: 0, annexB: new Uint8Array([0x00, 0x00, 0x00, 0x01]) }),
      ),
    ).toThrow();

    expect(() =>
      decodeH264VideoPayload(
        encodeH264VideoPayload({
          flags: H264_FLAG_KEYFRAME,
          annexB: new Uint8Array([0x00, 0x00, 0x00, 0x01, 0x65, 0x88]),
        }),
      ),
    ).toThrow();
    expect(() => decodeH264VideoPayload(new Uint8Array([0x01, 0xaa, 0xbb, 0xcc, 0xdd]))).toThrow();
  });

  it("encodes and decodes FileChunkHeader and ScreenshotChunkHeader", () => {
    const filePayload = new Uint8Array([10, 20, 30, 40]);
    const fileBuf = encodeFileChunk({ id: "tx-01", offset: 65536 }, filePayload);
    const fileDec = decodeFileChunk(fileBuf);
    expect(fileDec.header).toEqual({ id: "tx-01", offset: 65536 });
    expect(fileDec.bytes).toEqual(filePayload);

    const pngSlice = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    const shotBuf = encodeScreenshotChunk(
      { reqId: "shot-99", chunkIdx: 0, totalChunks: 2, width: 1920, height: 1080 },
      pngSlice,
    );
    const shotDec = decodeScreenshotChunk(shotBuf);
    expect(shotDec.header).toEqual({
      reqId: "shot-99",
      chunkIdx: 0,
      totalChunks: 2,
      width: 1920,
      height: 1080,
    });
    expect(shotDec.bytes).toEqual(pngSlice);
  });

  it("encodes and decodes ClipboardImageChunkHeader wire layout and rejects invalid bounds", () => {
    const slice = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a]);
    const encoded = encodeClipboardImageChunk(
      { id: "clip_img-1", chunkIndex: 258, totalChunks: 512 },
      slice,
    );
    // Byte 0: idLen (10), Bytes 1..11: "clip_img-1", Next 2B BE: 258 (0x0102), Next 2B BE: 512 (0x0200)
    expect(encoded[0]).toBe(10);
    expect(encoded[11]).toBe(0x01);
    expect(encoded[12]).toBe(0x02);
    expect(encoded[13]).toBe(0x02);
    expect(encoded[14]).toBe(0x00);

    const decoded = decodeClipboardImageChunk(encoded);
    expect(decoded).not.toBeNull();
    expect(decoded?.header).toEqual({
      id: "clip_img-1",
      chunkIndex: 258,
      totalChunks: 512,
    });
    expect(decoded?.data).toEqual(slice);

    // Invalid decode inputs return null
    expect(decodeClipboardImageChunk(new Uint8Array(0))).toBeNull();
    expect(decodeClipboardImageChunk(new Uint8Array([0, 0, 0, 0, 1, 0xff]))).toBeNull(); // idLen = 0
    expect(
      decodeClipboardImageChunk(
        new Uint8Array([65, ...new Array(65).fill(0x61), 0, 0, 0, 1, 0xff]),
      ),
    ).toBeNull(); // idLen = 65
    expect(
      decodeClipboardImageChunk(new Uint8Array([3, 0x61, 0x2f, 0x62, 0, 0, 0, 1, 0xff])),
    ).toBeNull(); // '/' invalid id char
    expect(
      decodeClipboardImageChunk(new Uint8Array([2, 0x61, 0x62, 0, 0, 0, 1])),
    ).toBeNull(); // 0-byte slice
    expect(
      decodeClipboardImageChunk(new Uint8Array([2, 0x61, 0x62, 0, 0, 0, 0, 0xff])),
    ).toBeNull(); // totalChunks = 0
    expect(
      decodeClipboardImageChunk(new Uint8Array([2, 0x61, 0x62, 0, 0, 0x02, 0x01, 0xff])),
    ).toBeNull(); // totalChunks = 513 > 512
    expect(
      decodeClipboardImageChunk(new Uint8Array([2, 0x61, 0x62, 0, 2, 0, 2, 0xff])),
    ).toBeNull(); // chunkIndex === totalChunks
    const oversizedBuf = new Uint8Array(1 + 2 + 4 + CLIPBOARD_IMAGE_SLICE_BYTES + 1);
    oversizedBuf[0] = 2;
    oversizedBuf[1] = 0x61;
    oversizedBuf[2] = 0x62;
    oversizedBuf[6] = 1; // totalChunks = 1
    expect(decodeClipboardImageChunk(oversizedBuf)).toBeNull();

    // Invalid encode inputs throw
    expect(() =>
      encodeClipboardImageChunk({ id: "", chunkIndex: 0, totalChunks: 1 }, slice),
    ).toThrow();
    expect(() =>
      encodeClipboardImageChunk({ id: "a".repeat(65), chunkIndex: 0, totalChunks: 1 }, slice),
    ).toThrow();
    expect(() =>
      encodeClipboardImageChunk({ id: "bad/id", chunkIndex: 0, totalChunks: 1 }, slice),
    ).toThrow();
    expect(() =>
      encodeClipboardImageChunk({ id: "ok", chunkIndex: 1, totalChunks: 1 }, slice),
    ).toThrow();
    expect(() =>
      encodeClipboardImageChunk({ id: "ok", chunkIndex: 0, totalChunks: 513 }, slice),
    ).toThrow();
    expect(() =>
      encodeClipboardImageChunk({ id: "ok", chunkIndex: 0, totalChunks: 1 }, new Uint8Array(0)),
    ).toThrow();
    expect(() =>
      encodeClipboardImageChunk(
        { id: "ok", chunkIndex: 0, totalChunks: 1 },
        new Uint8Array(CLIPBOARD_IMAGE_SLICE_BYTES + 1),
      ),
    ).toThrow();
  });
});

describe("parseInputEvent, parseCtlHello, parseHostHello, parseControlMsg", () => {
  it("accepts and clamps valid input events and rejects malformed ones", () => {
    expect(parseInputEvent({ t: "mm", x: 1.5, y: -2 })).toEqual({ t: "mm", x: 1, y: 0 });
    expect(parseInputEvent({ t: "md", b: 2 })).toEqual({ t: "md", b: 2 });
    expect(parseInputEvent({ t: "kd", code: "KeyA", extra: 1 })).toEqual({ t: "kd", code: "KeyA" });
    expect(parseInputEvent({ t: "wh", dx: 0, dy: 99999 })).toEqual({ t: "wh", dx: 0, dy: 12000 });
    expect(parseInputEvent({ t: "mr", dx: 1.6, dy: -2.4 })).toEqual({ t: "mr", dx: 2, dy: -2 });
    expect(parseInputEvent({ t: "reset" })).toEqual({ t: "reset" });

    for (const phase of ["hover", "down", "move", "up", "cancel"] as const) {
      expect(
        parseInputEvent({
          t: "pen",
          phase,
          x: 0,
          y: 1,
          pressure: 0.75,
          tiltX: -90,
          tiltY: 90,
          twist: 359,
          eraser: true,
          barrel: false,
          extra: "stripped",
        }),
      ).toEqual({
        t: "pen",
        phase,
        x: 0,
        y: 1,
        pressure: 0.75,
        tiltX: -90,
        tiltY: 90,
        twist: 359,
        eraser: true,
        barrel: false,
      });
    }

    const basePen = {
      t: "pen",
      phase: "down",
      x: 0.5,
      y: 0.5,
      pressure: 0.5,
      tiltX: 0,
      tiltY: 0,
      twist: 0,
      eraser: false,
      barrel: false,
    };
    expect(parseInputEvent({ ...basePen, phase: "tap" })).toBeNull();
    expect(parseInputEvent({ ...basePen, x: -0.01 })).toBeNull();
    expect(parseInputEvent({ ...basePen, x: 1.01 })).toBeNull();
    expect(parseInputEvent({ ...basePen, x: Number.NaN })).toBeNull();
    expect(parseInputEvent({ ...basePen, y: Number.POSITIVE_INFINITY })).toBeNull();
    expect(parseInputEvent({ ...basePen, pressure: -0.01 })).toBeNull();
    expect(parseInputEvent({ ...basePen, pressure: 1.01 })).toBeNull();
    expect(parseInputEvent({ ...basePen, tiltX: -91 })).toBeNull();
    expect(parseInputEvent({ ...basePen, tiltX: 91 })).toBeNull();
    expect(parseInputEvent({ ...basePen, tiltX: 12.5 })).toBeNull();
    expect(parseInputEvent({ ...basePen, tiltY: -91 })).toBeNull();
    expect(parseInputEvent({ ...basePen, tiltY: 91 })).toBeNull();
    expect(parseInputEvent({ ...basePen, twist: -1 })).toBeNull();
    expect(parseInputEvent({ ...basePen, twist: 360 })).toBeNull();
    expect(parseInputEvent({ ...basePen, twist: 45.5 })).toBeNull();
    expect(parseInputEvent({ ...basePen, eraser: 1 })).toBeNull();
    expect(parseInputEvent({ ...basePen, barrel: "false" })).toBeNull();

    expect(parseInputEvent(null)).toBeNull();
    expect(parseInputEvent({ t: "mm", x: Number.NaN, y: 0 })).toBeNull();
    expect(parseInputEvent({ t: "md", b: 5 })).toBeNull();
    expect(parseInputEvent({ t: "kd", code: "Key A" })).toBeNull();
    expect(parseInputEvent({ t: "tx", text: "" })).toBeNull();
  });

  it("validates CtlHello and HostHello handshake frames", () => {
    const baseCtlHello = {
      t: "ctl-hello",
      proto: 3,
      ephemeralPk: "j0DFrbaPJWJK5bIU6nZ6bslNgp09e14a0bpvPiE4KF8=",
      nonce: "oKGio6SlpqeoqaqrrK2urw==",
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
    };
    expect(parseCtlHello(baseCtlHello)).toEqual(baseCtlHello);
    expect(
      parseCtlHello({
        ...baseCtlHello,
        viewport: { width: 393, height: 852, scaleFactor: 3 },
      }),
    ).toEqual({
      ...baseCtlHello,
      viewport: { width: 393, height: 852, scaleFactor: 3 },
    });
    expect(parseCtlHello({ ...baseCtlHello, viewport: null })).toBeNull();
    expect(
      parseCtlHello({ ...baseCtlHello, viewport: { width: 0, height: 852, scaleFactor: 3 } }),
    ).toBeNull();
    expect(
      parseCtlHello({ ...baseCtlHello, viewport: { width: 393.5, height: 852, scaleFactor: 3 } }),
    ).toBeNull();
    expect(
      parseCtlHello({ ...baseCtlHello, viewport: { width: 393, height: -1, scaleFactor: 3 } }),
    ).toBeNull();
    expect(
      parseCtlHello({ ...baseCtlHello, viewport: { width: 393, height: 852, scaleFactor: 0 } }),
    ).toBeNull();
    expect(
      parseCtlHello({
        ...baseCtlHello,
        viewport: { width: 393, height: 852, scaleFactor: Number.POSITIVE_INFINITY },
      }),
    ).toBeNull();
    expect(parseCtlHello({ ...baseCtlHello, preferVirtualDisplay: true })).toEqual({
      ...baseCtlHello,
      preferVirtualDisplay: true,
    });
    expect(parseCtlHello({ ...baseCtlHello, preferVirtualDisplay: false })).toEqual({
      ...baseCtlHello,
      preferVirtualDisplay: false,
    });
    expect(parseCtlHello({ ...baseCtlHello, preferVirtualDisplay: "auto" })).toBeNull();
    expect(parseCtlHello({ ...baseCtlHello, preferVirtualDisplay: null })).toBeNull();

    expect(
      parseHostHello({
        t: "host-hello",
        proto: 3,
        ephemeralPk: "NYBy1jZYgNGu6jKa35EhODhR7SGijjt16WXQ0s0WYlQ=",
        nonce: "sLGys7S1tre4ubq7vL2+vw==",
        identityPk: "JUO5L/EJVRFHatyDadtt3JM2ZaEZeN2hQE7hBmypVZ0=",
        signature:
          "VmeMI52lcD05lg4Agpt1NmidqdsZrFiDVpuujpKfD9P8vQxNVsonkL6qatfIjMRBDJ6azG6P6BUJuRPSvTsyDw==",
        host: { fingerprint: "03396219237f75a6", name: "Desktop-PC", platform: "windows" },
        auth: { methods: ["password", "approve"], salt: "wMHCw8TFxsfIycrLzM3Ozw==", iterations: 100000 },
      }),
    ).not.toBeNull();
  });

  it("validates DirectControlMsg variants and serverless defaultSettings", () => {
    expect(parseControlMsg({ t: "video-ack", seq: 42 })).toEqual({ t: "video-ack", seq: 42 });
    expect(parseControlMsg({ t: "auth-password", proof: "bDIfWpJeydgOdiY+8TxD/rynnwj57dsSZ+zf1VGN6ko=" })).not.toBeNull();
    expect(parseControlMsg({ t: "auth-approve" })).toEqual({ t: "auth-approve" });
    const validToken = "a".repeat(64);
    expect(parseControlMsg({ t: "auth-resume", token: validToken })).toEqual({
      t: "auth-resume",
      token: validToken,
    });
    expect(parseControlMsg({ t: "auth-resume", token: "A".repeat(64) })).toBeNull();
    expect(parseControlMsg({ t: "auth-resume", token: "short" })).toBeNull();
    expect(
      parseControlMsg({ t: "auth-result", ok: true, resumeToken: validToken }),
    ).toEqual({ t: "auth-result", ok: true, resumeToken: validToken });
    expect(parseControlMsg({ t: "auth-result", ok: true, resumeToken: null })).toEqual({
      t: "auth-result",
      ok: true,
    });
    expect(parseControlMsg({ t: "auth-result", ok: true, resumeToken: "bad" })).toBeNull();
    expect(parseControlMsg({ t: "set-quality", quality: { preset: "balanced", codec: "jpeg" } })).toEqual({
      t: "set-quality",
      quality: { preset: "balanced", codec: "jpeg" },
    });
    expect(
      parseControlMsg({
        t: "set-quality",
        quality: { preset: "custom", bitrateKbps: 100_000, fps: 120, codec: "auto" },
      }),
    ).toEqual({
      t: "set-quality",
      quality: { preset: "custom", bitrateKbps: 100_000, fps: 120, codec: "auto" },
    });
    expect(
      parseControlMsg({
        t: "set-quality",
        quality: { preset: "custom", bitrateKbps: 100_000, fps: 240, codec: "auto" },
      }),
    ).toEqual({
      t: "set-quality",
      quality: { preset: "custom", bitrateKbps: 100_000, fps: 144, codec: "auto" },
    });

    const hostInfo = {
      t: "host-info" as const,
      fingerprint: "03396219237f75a6",
      name: "Workstation",
      platform: "windows" as const,
      displays: [
        {
          id: "vdd-1",
          name: "Virtual Display 1",
          width: 393,
          height: 852,
          scaleFactor: 2,
          primary: false,
          virtual: true,
          preset: "phone" as const,
        },
      ],
      activeDisplayId: "vdd-1",
      permissions: { control: true, clipboard: true, files: true, audio: false, terminal: true },
      quality: { preset: "balanced" as const, codec: "auto" as const },
      audio: false,
      capabilities: {
        virtualDisplay: true,
        virtualDisplayDriver: "vdd" as const,
        privacyCurtain: true,
        windowWorkbench: true,
        snugCompanion: false,
      },
      privacyCurtain: true,
    };
    expect(parseControlMsg(hostInfo)).toEqual(hostInfo);
    expect(parseControlMsg({ t: "client-viewport", width: 393, height: 852, scaleFactor: 3 })).toEqual({
      t: "client-viewport",
      width: 393,
      height: 852,
      scaleFactor: 3,
    });

    expect(parseFileMsg({ t: "file-offer", id: "0a1b2c3d4e5f6071", name: "a.txt", size: 10, targetDir: null })).toEqual({
      t: "file-offer",
      id: "0a1b2c3d4e5f6071",
      name: "a.txt",
      size: 10,
      targetDir: null,
    });
    expect(parseFileMsg({ t: "file-ack", id: "dl-1", bytes: 65536 })).toEqual({
      t: "file-ack",
      id: "dl-1",
      bytes: 65536,
    });
    expect(parseFileMsg({ t: "file-ack", id: "dl-1", bytes: 0 })).toBeNull();
    expect(parseControlMsg({ t: "fs-mkdir", reqId: "mk-1", parent: "C:\\Users", name: "docs" })).toEqual({
      t: "fs-mkdir",
      reqId: "mk-1",
      parent: "C:\\Users",
      name: "docs",
    });
    expect(parseControlMsg({ t: "fs-mkdir", reqId: "mk-1", parent: null, name: "   " })).toBeNull();
    expect(parseControlMsg({ t: "fs-mkdir-result", reqId: "mk-1", path: "C:\\Users\\docs" })).toEqual({
      t: "fs-mkdir-result",
      reqId: "mk-1",
      path: "C:\\Users\\docs",
    });
    expect(parseControlMsg({ t: "clipboard-pull", reqId: "cp-1" })).toEqual({
      t: "clipboard-pull",
      reqId: "cp-1",
    });
    expect(parseControlMsg({ t: "clipboard-pull-result", reqId: "cp-1", text: "hello" })).toEqual({
      t: "clipboard-pull-result",
      reqId: "cp-1",
      text: "hello",
    });
    expect(
      parseControlMsg({
        t: "stream-caps",
        tiledCodec: true,
        h264Codec: true,
        maxInflight: 8,
        losslessSettle: true,
        cursorShape: true,
        textFocus: true,
        outputScalePermille: 500,
        extra: "ignored",
      }),
    ).toEqual({
      t: "stream-caps",
      tiledCodec: true,
      h264Codec: true,
      maxInflight: 8,
      losslessSettle: true,
      cursorShape: true,
      textFocus: true,
      outputScalePermille: 500,
    });
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: 250 })).toEqual({
      t: "stream-caps",
      outputScalePermille: 250,
    });
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: 1000 })).toEqual({
      t: "stream-caps",
      outputScalePermille: 1000,
    });
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: 249 })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: 1001 })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: 500.5 })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: Number.NaN })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: "500" })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", outputScalePermille: null })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", maxInflight: 0 })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", tiledCodec: "yes" })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", h264Codec: "yes" })).toBeNull();
    expect(parseControlMsg({ t: "stream-caps", textFocus: "yes" })).toBeNull();
    expect(
      parseControlMsg({
        t: "text-input-focus",
        editable: true,
        elementId: "chat-box",
        caretRect: { x: 0.2, y: 0.85, width: 0.4, height: 0.05 },
        extra: "ignored",
      }),
    ).toEqual({
      t: "text-input-focus",
      editable: true,
      elementId: "chat-box",
      caretRect: { x: 0.2, y: 0.85, width: 0.4, height: 0.05 },
    });
    expect(
      parseControlMsg({
        t: "text-input-focus",
        editable: false,
        caretRect: { x: -0.1, y: 1.2, width: 0.3, height: 0.04 },
      }),
    ).toEqual({
      t: "text-input-focus",
      editable: false,
      caretRect: { x: 0, y: 1, width: 0.3, height: 0.04 },
    });
    expect(parseControlMsg({ t: "text-input-focus", editable: "yes" })).toBeNull();
    expect(
      parseControlMsg({
        t: "text-input-focus",
        editable: true,
        caretRect: { x: 0.1, y: 0.2, width: -0.1, height: 0.1 },
      }),
    ).toBeNull();
    expect(parseControlMsg({ t: "cursor-shape", shape: "pointer" })).toEqual({
      t: "cursor-shape",
      shape: "pointer",
    });
    expect(parseControlMsg({ t: "cursor-shape", shape: "invalid-cursor" })).toBeNull();

    const desktopSettings = defaultSettings("Desktop");
    expect(desktopSettings.listenPort).toBe(21120);
    expect(desktopSettings.lanDiscovery).toBe(true);
    expect(desktopSettings.closeBehavior).toBe("ask");
    expect(desktopSettings.autoLockOnDisconnect).toBe("auto");
    expect(desktopSettings.privacyCurtainPolicy).toBe("auto");
    expect(desktopSettings.allowRemoteUnlock).toBe(true);
    expect(desktopSettings.requireAuthForSavedPassword).toBe(true);
    expect(desktopSettings.vddGuideSeen).toBe(false);
    expect(desktopSettings.vddBannerDismissed).toBe(false);
    expect("serverUrl" in (desktopSettings as unknown as Record<string, unknown>)).toBe(false);
    expect(desktopSettings.viewer.touchMode).toBe("touchpad");
    expect(desktopSettings.viewer.keyboardPopupMode).toBe("auto");
    expect(desktopSettings.viewer.outputScalePermille).toBe(1000);
    expect(defaultSettings("iPhone", { mobile: true }).viewer.touchMode).toBe("inertial");
    expect(defaultSettings("iPhone", { mobile: true }).viewer.keyboardPopupMode).toBe("auto");
    expect(defaultSettings("iPhone", { mobile: true }).viewer.outputScalePermille).toBe(1000);
  });

  it("validates remote unlock capabilities and screen-lock / unlock-os control messages", () => {
    const capsHost = parseControlMsg({
      t: "host-info",
      fingerprint: "03396219237f75a6",
      name: "Workstation",
      platform: "windows",
      displays: [
        {
          id: "1",
          name: "Primary",
          width: 1920,
          height: 1080,
          scaleFactor: 1,
          primary: true,
        },
      ],
      activeDisplayId: "1",
      permissions: { control: true, clipboard: true, files: true, audio: false, terminal: true },
      quality: { preset: "balanced", codec: "auto" },
      audio: false,
      capabilities: {
        virtualDisplay: false,
        virtualDisplayDriver: "none",
        privacyCurtain: false,
        windowWorkbench: false,
        remoteUnlock: true,
        winlogonService: false,
      },
    });
    expect(capsHost).not.toBeNull();
    if (capsHost?.t === "host-info") {
      expect(capsHost.capabilities?.remoteUnlock).toBe(true);
      expect(capsHost.capabilities?.winlogonService).toBe(false);
    }

    expect(
      parseControlMsg({
        t: "screen-lock-state",
        locked: true,
        canUnlock: true,
        requiresService: false,
        remainingAttempts: 5,
        extra: "dropped",
      }),
    ).toEqual({
      t: "screen-lock-state",
      locked: true,
      canUnlock: true,
      requiresService: false,
      remainingAttempts: 5,
    });
    expect(parseControlMsg({ t: "screen-lock-state", locked: false, canUnlock: false })).toEqual({
      t: "screen-lock-state",
      locked: false,
      canUnlock: false,
    });
    expect(parseControlMsg({ t: "screen-lock-state", locked: "yes", canUnlock: true })).toBeNull();
    expect(
      parseControlMsg({ t: "screen-lock-state", locked: true, canUnlock: true, remainingAttempts: 256 }),
    ).toBeNull();

    expect(parseControlMsg({ t: "unlock-os", password: "s3cr3t-password" })).toEqual({
      t: "unlock-os",
      password: "s3cr3t-password",
    });
    expect(parseControlMsg({ t: "unlock-os", password: "p".repeat(256) })).toEqual({
      t: "unlock-os",
      password: "p".repeat(256),
    });
    expect(parseControlMsg({ t: "unlock-os", password: "p".repeat(257) })).toBeNull();
    expect(parseControlMsg({ t: "unlock-os", password: 12345 })).toBeNull();

    expect(
      parseControlMsg({
        t: "unlock-os-result",
        ok: true,
        locked: false,
        remainingAttempts: 5,
      }),
    ).toEqual({
      t: "unlock-os-result",
      ok: true,
      locked: false,
      remainingAttempts: 5,
    });
    expect(
      parseControlMsg({
        t: "unlock-os-result",
        ok: false,
        locked: true,
        remainingAttempts: 2,
        error: "bad_credentials",
      }),
    ).toEqual({
      t: "unlock-os-result",
      ok: false,
      locked: true,
      remainingAttempts: 2,
      error: "bad_credentials",
    });
    expect(
      parseControlMsg({
        t: "unlock-os-result",
        ok: false,
        locked: true,
        remainingAttempts: -1,
      }),
    ).toBeNull();

    expect(parseControlMsg({ t: "wake-display", extra: "ignored" })).toEqual({
      t: "wake-display",
    });
  });

  it("validates clipboard-image-start and clipboard-image-result control messages", () => {
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "clipimg_1-abc",
        mime: "image/png",
        totalBytes: 150 * 1024,
        totalChunks: 3,
        extra: "dropped",
      }),
    ).toEqual({
      t: "clipboard-image-start",
      id: "clipimg_1-abc",
      mime: "image/png",
      totalBytes: 150 * 1024,
      totalChunks: 3,
    });
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "img_2",
        mime: "image/jpeg",
        totalBytes: CLIPBOARD_IMAGE_MAX_BYTES,
        totalChunks: Math.ceil(CLIPBOARD_IMAGE_MAX_BYTES / CLIPBOARD_IMAGE_SLICE_BYTES),
      }),
    ).toEqual({
      t: "clipboard-image-start",
      id: "img_2",
      mime: "image/jpeg",
      totalBytes: CLIPBOARD_IMAGE_MAX_BYTES,
      totalChunks: 256,
    });

    // Reject invalid clipboard-image-start bounds and mismatches
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "bad id!",
        mime: "image/png",
        totalBytes: 100,
        totalChunks: 1,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "a".repeat(65),
        mime: "image/png",
        totalBytes: 100,
        totalChunks: 1,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "img_1",
        mime: "image/webp",
        totalBytes: 100,
        totalChunks: 1,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "img_1",
        mime: "image/png",
        totalBytes: 0,
        totalChunks: 1,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "img_1",
        mime: "image/png",
        totalBytes: CLIPBOARD_IMAGE_MAX_BYTES + 1,
        totalChunks: 257,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "clipboard-image-start",
        id: "img_1",
        mime: "image/png",
        totalBytes: 150 * 1024,
        totalChunks: 2, // mismatch: ceil(153600 / 65536) = 3
      }),
    ).toBeNull();

    expect(
      parseControlMsg({ t: "clipboard-image-result", id: "img_1", ok: true, extra: 1 }),
    ).toEqual({ t: "clipboard-image-result", id: "img_1", ok: true });
    expect(
      parseControlMsg({
        t: "clipboard-image-result",
        id: "img_1",
        ok: false,
        error: "permission_denied",
      }),
    ).toEqual({
      t: "clipboard-image-result",
      id: "img_1",
      ok: false,
      error: "permission_denied",
    });

    expect(
      parseControlMsg({ t: "clipboard-image-result", id: "", ok: true }),
    ).toBeNull();
    expect(
      parseControlMsg({ t: "clipboard-image-result", id: "img_1", ok: "yes" }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "clipboard-image-result",
        id: "img_1",
        ok: false,
        error: "e".repeat(1025),
      }),
    ).toBeNull();
  });

  it("truncates long Win32 DisplayInfo.name, HostInfo.name, and >128 WindowListResult entries instead of returning null", () => {
    const longDisplayName = `Display 1 (${"W".repeat(180)})`;
    const longHostName = `WORKSTATION-${"X".repeat(280)}`;
    const parsedHost = parseControlMsg({
      t: "host-info",
      fingerprint: "03396219237f75a6",
      name: longHostName,
      platform: "windows",
      displays: [
        {
          id: `\\\\.\\DISPLAY_${"1".repeat(100)}`,
          name: longDisplayName,
          width: 1920,
          height: 1080,
          scaleFactor: 1,
          primary: true,
        },
      ],
      activeDisplayId: `\\\\.\\DISPLAY_${"1".repeat(100)}`,
      permissions: { control: true, clipboard: true, files: true, audio: false },
      quality: { preset: "balanced", codec: "auto" },
      audio: false,
    });
    expect(parsedHost).not.toBeNull();
    if (parsedHost?.t === "host-info") {
      expect(parsedHost.name).toHaveLength(256); // max 256 slice when > 256, or exact if <= 256
      expect(parsedHost.displays[0]?.name).toBe(longDisplayName.slice(0, 256));
    }

    const longTitle = `Document - ${"T".repeat(700)}`;
    const manyWindows = Array.from({ length: 150 }, (_, idx) => ({
      id: `hwnd-${idx}`,
      title: idx === 0 ? longTitle : `Window ${idx}`,
      appName: `App-${"A".repeat(300)}`,
      minimized: false,
      ...(idx === 0 ? { onActiveDisplay: true } : idx === 1 ? { onActiveDisplay: false } : {}),
    }));
    const parsedWinList = parseControlMsg({
      t: "window-list-result",
      reqId: "req-win-150",
      windows: manyWindows,
    });
    expect(parsedWinList).not.toBeNull();
    if (parsedWinList?.t === "window-list-result") {
      expect(parsedWinList.windows).toHaveLength(150);
      expect(parsedWinList.windows?.[0]?.title).toHaveLength(512);
      expect(parsedWinList.windows?.[0]?.appName).toHaveLength(256);
      expect(parsedWinList.windows?.[0]?.onActiveDisplay).toBe(true);
      expect(parsedWinList.windows?.[1]?.onActiveDisplay).toBe(false);
      expect(parsedWinList.windows?.[2]?.onActiveDisplay).toBeUndefined();
    }
  });

  it("strips paths and illegal characters in sanitizeFileName", () => {
    expect(sanitizeFileName("../../etc/passwd")).toBe("passwd");
    expect(sanitizeFileName("C:\\Windows\\evil.exe")).toBe("evil.exe");
    expect(sanitizeFileName('a<b>c:"d|e?f*.txt')).toBe("a_b_c__d_e_f_.txt");
    expect(sanitizeFileName("..")).toBe("file");
    expect(sanitizeFileName("CON.txt")).toBe("_CON.txt");
    expect(sanitizeFileName("name. ")).toBe("name");
  });

  it("maps custom bitrateKbps (1_000..=100_000, default 8_000) identically to Rust encode.rs", () => {
    expect(resolveQuality({ preset: "smooth", codec: "auto" }).jpegQuality).toBe(45);
    expect(resolveQuality({ preset: "balanced", codec: "auto" }).jpegQuality).toBe(70);
    expect(resolveQuality({ preset: "hd", codec: "auto" }).jpegQuality).toBe(88);

    const defaultCustom = resolveQuality({ preset: "custom", codec: "jpeg" });
    expect(defaultCustom.maxBitrateKbps).toBe(8_000);
    expect(defaultCustom.jpegQuality).toBe(50);

    const points: Array<[number, number]> = [
      [1_000, 35],
      [8_000, 50],
      [20_000, 77],
      [50_000, 90],
      [100_000, 95],
    ];
    for (const [bitrateKbps, expectedQuality] of points) {
      const resolved = resolveQuality({ preset: "custom", bitrateKbps, codec: "jpeg" });
      expect(resolved.maxBitrateKbps).toBe(bitrateKbps);
      expect(resolved.jpegQuality).toBe(expectedQuality);
    }

    expect(resolveQuality({ preset: "custom", bitrateKbps: 500, codec: "jpeg" }).jpegQuality).toBe(35);
    expect(resolveQuality({ preset: "custom", bitrateKbps: 250_000, codec: "jpeg" }).jpegQuality).toBe(95);
    expect(resolveQuality({ preset: "custom", bitrateKbps: 100_000, fps: 120, codec: "auto" }).maxFps).toBe(120);
    expect(resolveQuality({ preset: "custom", bitrateKbps: 100_000, fps: 240, codec: "auto" }).maxFps).toBe(144);
    expect(resolveQuality({ preset: "custom", bitrateKbps: 100_000, fps: 5, codec: "auto" }).maxFps).toBe(15);
  });

  it("re-exports local owner auth and unlock credential metadata types", () => {
    const meta: OsUnlockCredentialMeta = { hasSaved: true, autoUnlock: false };
    const code: LocalAuthErrorCode = "canceled";
    const opts: LocalAuthOptions = { reason: "unlock", sessionScopeId: "s1", targetKey: "k1" };
    const authRes: LocalAuthResult = { ok: false, error: code, message: "cancelled" };
    const secretRes: AuthenticatedUnlockSecretResult = { ok: false, error: "not_found" };
    expect(meta.hasSaved).toBe(true);
    expect(opts.reason).toBe("unlock");
    expect(authRes.ok).toBe(false);
    expect(secretRes.error).toBe("not_found");
  });

  it("validates host-auth-dialog-state, host-auth-dialog-action, and host-auth-dialog-action-result", () => {
    expect(HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN).toBe(512 * 1024);

    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        dialogId: 42,
        owner: "coreautha",
        width: 420,
        height: 260,
        imageJpegBase64: "/9j/4AAQ",
        canInteract: true,
        screenRecordingPermitted: true,
        extra: "dropped",
      }),
    ).toEqual({
      t: "host-auth-dialog-state",
      active: true,
      dialogId: 42,
      owner: "coreautha",
      width: 420,
      height: 260,
      imageJpegBase64: "/9j/4AAQ",
      canInteract: true,
      screenRecordingPermitted: true,
    });
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        canInteract: true,
        screenRecordingPermitted: false,
      }),
    ).toEqual({
      t: "host-auth-dialog-state",
      active: true,
      canInteract: true,
      screenRecordingPermitted: false,
    });
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        canInteract: true,
        screenRecordingPermitted: "yes",
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: false,
        canInteract: false,
      }),
    ).toEqual({
      t: "host-auth-dialog-state",
      active: false,
      canInteract: false,
    });
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        canInteract: true,
        dialogId: -1,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        canInteract: true,
        width: 0,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        canInteract: true,
        height: 16385,
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        canInteract: true,
        imageJpegBase64: "",
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-state",
        active: true,
        canInteract: true,
        imageJpegBase64: "A".repeat(HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN + 1),
      }),
    ).toBeNull();

    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "req-1",
        dialogId: 42,
        op: { kind: "click", nx: 0.5, ny: 0.25 },
      }),
    ).toEqual({
      t: "host-auth-dialog-action",
      reqId: "req-1",
      dialogId: 42,
      op: { kind: "click", nx: 0.5, ny: 0.25 },
    });
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "req-2",
        op: { kind: "submitText", text: "pass", pressEnter: true },
      }),
    ).toEqual({
      t: "host-auth-dialog-action",
      reqId: "req-2",
      op: { kind: "submitText", text: "pass", pressEnter: true },
    });
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "req-3",
        op: { kind: "key", key: "escape" },
      }),
    ).toEqual({
      t: "host-auth-dialog-action",
      reqId: "req-3",
      op: { kind: "key", key: "escape" },
    });

    // Reject invalid action boundaries
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "",
        op: { kind: "key", key: "enter" },
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "req-bad-click",
        op: { kind: "click", nx: 1.1, ny: 0.5 },
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "req-bad-text",
        op: { kind: "submitText", text: "" },
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "req-long-text",
        op: { kind: "submitText", text: "x".repeat(257) },
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action",
        reqId: "req-bad-key",
        op: { kind: "key", key: "delete" },
      }),
    ).toBeNull();

    expect(
      parseControlMsg({
        t: "host-auth-dialog-action-result",
        reqId: "req-1",
        ok: true,
        active: false,
      }),
    ).toEqual({
      t: "host-auth-dialog-action-result",
      reqId: "req-1",
      ok: true,
      active: false,
    });
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action-result",
        reqId: "req-2",
        ok: false,
        active: true,
        error: "dialog_closed",
      }),
    ).toEqual({
      t: "host-auth-dialog-action-result",
      reqId: "req-2",
      ok: false,
      active: true,
      error: "dialog_closed",
    });
    expect(
      parseControlMsg({
        t: "host-auth-dialog-action-result",
        reqId: "",
        ok: true,
        active: true,
      }),
    ).toBeNull();
  });

  it("validates virtual-display clarity, new WindowWorkbenchAction variants, RemoteWindowInfo fields, and app-launcher messages", () => {
    for (const clarity of ["readable", "sharpest"] as const) {
      expect(
        parseControlMsg({
          t: "virtual-display",
          action: "ensure",
          preset: "phone",
          width: 393,
          height: 852,
          scaleFactor: 2,
          clarity,
        }),
      ).toEqual({
        t: "virtual-display",
        action: "ensure",
        preset: "phone",
        width: 393,
        height: 852,
        scaleFactor: 2,
        clarity,
      });
    }
    expect(parseControlMsg({ t: "virtual-display", action: "resize", width: 800, height: 600 })).toEqual({
      t: "virtual-display",
      action: "resize",
      width: 800,
      height: 600,
    });
    expect(parseControlMsg({ t: "virtual-display", action: "ensure", clarity: "ultra" })).toBeNull();
    expect(parseControlMsg({ t: "virtual-display", action: "ensure", clarity: 123 })).toBeNull();

    for (const action of [
      "focus",
      "maximize",
      "left-half",
      "right-half",
      "minimize",
      "snug-fit",
      "restore",
      "close",
    ] as const) {
      expect(isWindowWorkbenchAction(action)).toBe(true);
      expect(parseControlMsg({ t: "window-action", windowId: "hwnd-1", action })).toEqual({
        t: "window-action",
        windowId: "hwnd-1",
        action,
      });
    }
    expect(isWindowWorkbenchAction("explode")).toBe(false);
    expect(parseControlMsg({ t: "window-action", windowId: "hwnd-1", action: "explode" })).toBeNull();

    expect(
      parseControlMsg({
        t: "window-list-result",
        reqId: "w-1",
        windows: [
          {
            id: "hwnd-1",
            title: "Code",
            appName: "Visual Studio Code",
            minimized: false,
            onActiveDisplay: true,
            iconDataUrl: "data:image/png;base64,iVBORw0KGgo=",
            canRestore: true,
            executable: "Code.exe",
            extra: "dropped",
          },
          {
            id: "hwnd-2",
            title: "Legacy",
            appName: "Notepad",
            minimized: true,
          },
        ],
      }),
    ).toEqual({
      t: "window-list-result",
      reqId: "w-1",
      windows: [
        {
          id: "hwnd-1",
          title: "Code",
          appName: "Visual Studio Code",
          minimized: false,
          onActiveDisplay: true,
          iconDataUrl: "data:image/png;base64,iVBORw0KGgo=",
          canRestore: true,
          executable: "Code.exe",
        },
        {
          id: "hwnd-2",
          title: "Legacy",
          appName: "Notepad",
          minimized: true,
        },
      ],
    });
    expect(
      parseControlMsg({
        t: "window-list-result",
        reqId: "w-bad-icon",
        windows: [
          {
            id: "hwnd-1",
            title: "Code",
            appName: "Code",
            minimized: false,
            iconDataUrl: "data:image/svg+xml;base64,PHN2Zz4=",
          },
        ],
      }),
    ).toBeNull();
    expect(
      parseControlMsg({
        t: "window-list-result",
        reqId: "w-bad-restore",
        windows: [
          {
            id: "hwnd-1",
            title: "Code",
            appName: "Code",
            minimized: false,
            canRestore: "yes",
          },
        ],
      }),
    ).toBeNull();

    const hostWithApps = parseControlMsg({
      t: "host-info",
      fingerprint: "03396219237f75a6",
      name: "Workstation",
      platform: "windows",
      displays: [{ id: "1", name: "Primary", width: 1920, height: 1080, scaleFactor: 1, primary: true }],
      activeDisplayId: "1",
      permissions: { control: true, clipboard: true, files: true, audio: false, terminal: true },
      quality: { preset: "balanced", codec: "auto" },
      audio: false,
      capabilities: {
        virtualDisplay: true,
        virtualDisplayDriver: "vdd",
        privacyCurtain: true,
        windowWorkbench: true,
        appLauncher: true,
      },
    });
    expect(hostWithApps).not.toBeNull();
    if (hostWithApps?.t === "host-info") {
      expect(hostWithApps.capabilities?.appLauncher).toBe(true);
    }

    expect(parseControlMsg({ t: "app-list", reqId: "al-1", extra: 1 })).toEqual({
      t: "app-list",
      reqId: "al-1",
    });
    expect(parseControlMsg({ t: "app-list", reqId: "" })).toBeNull();

    expect(
      parseControlMsg({
        t: "app-list-result",
        reqId: "al-1",
        apps: [
          {
            id: "Microsoft.WindowsTerminal",
            name: "Terminal",
            iconDataUrl: "data:image/png;base64,AAAA",
            source: "start-menu",
            extra: "ignored",
          },
          {
            id: "cmd.exe",
            name: "Command Prompt",
            source: "system",
          },
        ],
      }),
    ).toEqual({
      t: "app-list-result",
      reqId: "al-1",
      apps: [
        {
          id: "Microsoft.WindowsTerminal",
          name: "Terminal",
          iconDataUrl: "data:image/png;base64,AAAA",
          source: "start-menu",
        },
        {
          id: "cmd.exe",
          name: "Command Prompt",
          source: "system",
        },
      ],
    });
    expect(parseControlMsg({ t: "app-list-result", reqId: "al-err", error: "locked" })).toEqual({
      t: "app-list-result",
      reqId: "al-err",
      error: "locked",
    });
    expect(parseControlMsg({ t: "app-list-result", reqId: "al-empty" })).toBeNull();
    expect(
      parseControlMsg({
        t: "app-list-result",
        reqId: "al-bad-src",
        apps: [{ id: "x", name: "X", source: "registry" }],
      }),
    ).toBeNull();

    expect(parseControlMsg({ t: "app-launch", reqId: "ap-1", appId: "notepad.exe" })).toEqual({
      t: "app-launch",
      reqId: "ap-1",
      appId: "notepad.exe",
    });
    expect(parseControlMsg({ t: "app-launch", reqId: "ap-1", appId: "" })).toBeNull();

    expect(
      parseControlMsg({
        t: "app-launch-result",
        reqId: "ap-1",
        appId: "notepad.exe",
        ok: true,
        windowId: "hwnd-42",
      }),
    ).toEqual({
      t: "app-launch-result",
      reqId: "ap-1",
      appId: "notepad.exe",
      ok: true,
      windowId: "hwnd-42",
    });
    expect(
      parseControlMsg({
        t: "app-launch-result",
        reqId: "ap-2",
        appId: "missing.exe",
        ok: false,
        error: "not_found",
      }),
    ).toEqual({
      t: "app-launch-result",
      reqId: "ap-2",
      appId: "missing.exe",
      ok: false,
      error: "not_found",
    });
    expect(
      parseControlMsg({ t: "app-launch-result", reqId: "ap-bad", appId: "x", ok: "true" }),
    ).toBeNull();
  });

  it("validates resumable file offsets, clipboard-image-pull, and sanitizeRelativeUploadPath", () => {
    expect(parseControlMsg({ t: "clipboard-image-pull", reqId: "pull-img-1", extra: 1 })).toEqual({
      t: "clipboard-image-pull",
      reqId: "pull-img-1",
    });
    expect(parseControlMsg({ t: "clipboard-image-pull", reqId: "" })).toBeNull();

    expect(
      parseFileMsg({
        t: "file-offer",
        id: "tx_1",
        name: "archive.zip",
        size: 4096,
        targetDir: "sub/dir",
        offset: 1024,
      }),
    ).toEqual({
      t: "file-offer",
      id: "tx_1",
      name: "archive.zip",
      size: 4096,
      targetDir: "sub/dir",
      offset: 1024,
    });
    expect(
      parseFileMsg({
        t: "file-offer",
        id: "tx_1",
        name: "archive.zip",
        size: 4096,
        targetDir: null,
        offset: 4097,
      }),
    ).toBeNull();
    expect(
      parseFileMsg({
        t: "file-offer",
        id: "tx_1",
        name: "archive.zip",
        size: 4096,
        targetDir: null,
        offset: -1,
      }),
    ).toBeNull();

    expect(parseFileMsg({ t: "file-accept", id: "tx_1", offset: 2048 })).toEqual({
      t: "file-accept",
      id: "tx_1",
      offset: 2048,
    });
    expect(parseFileMsg({ t: "file-accept", id: "tx_1" })).toEqual({
      t: "file-accept",
      id: "tx_1",
    });
    expect(parseFileMsg({ t: "file-accept", id: "tx_1", offset: 1.5 })).toBeNull();

    expect(parseFileMsg({ t: "file-request", id: "dl_1", path: "docs", offset: 512 })).toEqual({
      t: "file-request",
      id: "dl_1",
      path: "docs",
      offset: 512,
    });
    expect(parseFileMsg({ t: "file-request", id: "dl_1", path: "docs", offset: -5 })).toBeNull();

    expect(sanitizeRelativeUploadPath("Photos/2026/cat:1.png")).toEqual({
      dir: "Photos/2026",
      name: "cat_1.png",
      relativePath: "Photos/2026/cat_1.png",
    });
    expect(sanitizeRelativeUploadPath("single.txt")).toEqual({
      dir: null,
      name: "single.txt",
      relativePath: "single.txt",
    });
    expect(sanitizeRelativeUploadPath("../secret.txt")).toBeNull();
    expect(sanitizeRelativeUploadPath("a/../b.txt")).toBeNull();
    expect(sanitizeRelativeUploadPath("/abs/path.txt")).toBeNull();
    expect(sanitizeRelativeUploadPath("C:\\Windows\\win.ini")).toBeNull();
    expect(sanitizeRelativeUploadPath("trailing/")).toBeNull();
  });

  it("validates optional hostFingerprint in parseClientInfo/parseCtlHello and loop-guard FAIL_REASONS", () => {
    expect(isDesktopScreenMode("control")).toBe(true);
    expect(isDesktopScreenMode("view")).toBe(true);
    expect(isDesktopScreenMode("file")).toBe(false);
    expect(isDesktopScreenMode("terminal")).toBe(false);

    expect(normalizeFingerprint("  AABBCCDD11223344 ")).toBe("aabbccdd11223344");
    expect(normalizeFingerprint("invalid-fp")).toBeUndefined();

    // Valid uppercase hostFingerprint normalized to lowercase 16-hex
    expect(
      parseClientInfo({
        id: "0123456789abcdef",
        name: "Desktop",
        platform: "macos",
        hostFingerprint: " AABBCCDD11223344 ",
      }),
    ).toEqual({
      id: "0123456789abcdef",
      name: "Desktop",
      platform: "macos",
      hostFingerprint: "aabbccdd11223344",
    });

    // Absent, null, or invalid hostFingerprint omitted by whitelist
    for (const raw of [undefined, null, "", "short", "zzzzzzzzzzzzzzzz"]) {
      const parsed = parseClientInfo({
        id: "0123456789abcdef",
        name: "Client",
        platform: "web",
        hostFingerprint: raw,
      });
      expect(parsed).toEqual({
        id: "0123456789abcdef",
        name: "Client",
        platform: "web",
      });
    }

    const ctlHello = parseCtlHello({
      t: "ctl-hello",
      proto: PROTOCOL_VERSION,
      ephemeralPk: "AAAA",
      nonce: "BBBB",
      client: {
        id: "0123456789abcdef",
        name: "Desktop",
        platform: "windows",
        hostFingerprint: "1122334455667788",
      },
      mode: "control",
    });
    expect(ctlHello?.client.hostFingerprint).toBe("1122334455667788");

    expect(
      parseControlMsg({
        t: "auth-result",
        ok: false,
        reason: "reciprocal_control",
        retry: false,
      }),
    ).toEqual({
      t: "auth-result",
      ok: false,
      reason: "reciprocal_control",
      retry: false,
    });

    expect(
      parseControlMsg({
        t: "auth-result",
        ok: false,
        reason: "self_connection",
        retry: false,
      }),
    ).toEqual({
      t: "auth-result",
      ok: false,
      reason: "self_connection",
      retry: false,
    });
  });
});
