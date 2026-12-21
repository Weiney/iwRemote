import { afterEach, describe, expect, it, vi } from "vitest";
import { H264_FLAG_KEYFRAME, type DirectVideoFrame } from "@iwr/protocol";
import {
  createH264CanvasDecoder,
  extractAvcCodecFromAnnexB,
  isWebCodecsH264Available,
  probeH264DecoderSupport,
} from "../../src/viewer/h264Decode";
import { createVideoPipeline } from "../../src/viewer/videoPipeline";

interface FakeVideoFrame {
  readonly timestamp: number;
  readonly displayWidth: number;
  readonly displayHeight: number;
  readonly codedWidth: number;
  readonly codedHeight: number;
  closed: boolean;
  readonly close: () => void;
}

class MockEncodedVideoChunk {
  readonly type: "key" | "delta";
  readonly timestamp: number;
  readonly byteLength: number;
  readonly data: Uint8Array;

  constructor(init: { type: "key" | "delta"; timestamp: number; data: BufferSource }) {
    this.type = init.type;
    this.timestamp = init.timestamp;
    this.data =
      init.data instanceof Uint8Array
        ? new Uint8Array(init.data)
        : new Uint8Array(init.data as ArrayBuffer);
    this.byteLength = this.data.byteLength;
  }
}

class MockVideoDecoder {
  static instances: MockVideoDecoder[] = [];
  static isConfigSupportedImpl: (
    cfg: VideoDecoderConfig,
  ) => Promise<{ supported: boolean; config?: VideoDecoderConfig }> = async (config) => ({
    supported: true,
    config,
  });
  static autoEmitOutput = true;

  static isConfigSupported(
    cfg: VideoDecoderConfig,
  ): Promise<{ supported: boolean; config?: VideoDecoderConfig }> {
    return MockVideoDecoder.isConfigSupportedImpl(cfg);
  }

  state: CodecState = "unconfigured";
  decodeQueueSize = 0;
  configuredWith: VideoDecoderConfig[] = [];
  decodedChunks: MockEncodedVideoChunk[] = [];
  emittedFrames: FakeVideoFrame[] = [];
  readonly outputCb: (frame: VideoFrame) => void;
  readonly errorCb: (err: DOMException) => void;

  constructor(init: VideoDecoderInit) {
    this.outputCb = init.output;
    this.errorCb = init.error;
    MockVideoDecoder.instances.push(this);
  }

  configure(config: VideoDecoderConfig): void {
    this.state = "configured";
    this.configuredWith.push(config);
  }

  decode(chunk: EncodedVideoChunk): void {
    const c = chunk as unknown as MockEncodedVideoChunk;
    this.decodedChunks.push(c);
    if (!MockVideoDecoder.autoEmitOutput) return;
    this.emitFrameForTimestamp(c.timestamp, this.configuredWith.at(-1));
  }

  emitFrameForTimestamp(timestamp: number, cfg?: VideoDecoderConfig): FakeVideoFrame {
    const w = cfg?.codedWidth ?? 1280;
    const h = cfg?.codedHeight ?? 720;
    const frame: FakeVideoFrame = {
      timestamp,
      displayWidth: w,
      displayHeight: h,
      codedWidth: w,
      codedHeight: h,
      closed: false,
      close() {
        this.closed = true;
      },
    };
    this.emittedFrames.push(frame);
    this.outputCb(frame as unknown as VideoFrame);
    return frame;
  }

  close(): void {
    this.state = "closed";
  }
}

function installWebCodecsMock(): void {
  MockVideoDecoder.instances = [];
  MockVideoDecoder.autoEmitOutput = true;
  MockVideoDecoder.isConfigSupportedImpl = async (config) => ({ supported: true, config });
  (globalThis as Record<string, unknown>).VideoDecoder = MockVideoDecoder;
  (globalThis as Record<string, unknown>).EncodedVideoChunk = MockEncodedVideoChunk;
}

function makeKeyAnnexB(profile = 0x42, constraints = 0xc0, level = 0x1f): Uint8Array {
  return new Uint8Array([
    0x00, 0x00, 0x00, 0x01, 0x67, profile, constraints, level, 0x80,
    0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x38, 0x80,
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
  ]);
}

function makeDeltaAnnexB(): Uint8Array {
  return new Uint8Array([0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x22]);
}

async function flushMicrotasks(turns = 6): Promise<void> {
  for (let i = 0; i < turns; i++) {
    await Promise.resolve();
  }
}

describe("WebCodecs H.264 Annex-B parser, decoder lifecycle & videoPipeline integration", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    delete (globalThis as Record<string, unknown>).VideoDecoder;
    delete (globalThis as Record<string, unknown>).EncodedVideoChunk;
  });

  it("extracts avc1.PPCCLL from Annex-B SPS NALUs including emulation-prevention bytes", () => {
    expect(extractAvcCodecFromAnnexB(makeKeyAnnexB(0x42, 0xc0, 0x1f))).toBe("avc1.42c01f");
    expect(extractAvcCodecFromAnnexB(makeKeyAnnexB(0x64, 0x00, 0x28))).toBe("avc1.640028");

    // 3-byte start code + RBSP 00 00 03 escape before level_idc
    const escapedSps = new Uint8Array([0x00, 0x00, 0x01, 0x67, 0x00, 0x00, 0x03, 0x1e]);
    expect(extractAvcCodecFromAnnexB(escapedSps)).toBe("avc1.00001e");
    expect(extractAvcCodecFromAnnexB(makeDeltaAnnexB())).toBeNull();
  });

  it("probes VideoDecoder.isConfigSupported with plain-config fallback when optimizeForLatency throws", async () => {
    expect(isWebCodecsH264Available()).toBe(false);
    expect(await probeH264DecoderSupport()).toBe(false);

    installWebCodecsMock();
    expect(isWebCodecsH264Available()).toBe(true);
    MockVideoDecoder.isConfigSupportedImpl = async (cfg) => {
      if ("optimizeForLatency" in cfg) {
        throw new TypeError("optimizeForLatency unsupported");
      }
      return { supported: true, config: cfg };
    };
    expect(await probeH264DecoderSupport("avc1.42c01f")).toBe(true);

    MockVideoDecoder.isConfigSupportedImpl = async () => ({ supported: false });
    expect(await probeH264DecoderSupport("avc1.42c01f")).toBe(false);
  });

  it("draws H.264 key/delta frames to canvas via videoPipeline and closes VideoFrame in finally even on draw failure", async () => {
    installWebCodecsMock();
    const drawImage = vi.fn();
    const fakeCtx = {
      imageSmoothingEnabled: false,
      drawImage,
    } as unknown as CanvasRenderingContext2D;
    const canvas = document.createElement("canvas");
    vi.spyOn(canvas, "getContext").mockReturnValue(fakeCtx);

    const acks: number[] = [];
    const dims: Array<{ width: number; height: number }> = [];
    let firstFrameCount = 0;

    const pipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acks.push(seq),
      onDimensions: (d) => dims.push(d),
      onFirstFrame: () => {
        firstFrameCount += 1;
      },
    });

    const mkFrame = (
      seq: number,
      isKey: boolean,
      width = 1280,
      height = 720,
      bytes = isKey ? makeKeyAnnexB() : makeDeltaAnnexB(),
    ): DirectVideoFrame => ({
      codec: "h264",
      seq,
      width,
      height,
      timestampMs: seq * 16,
      flags: isKey ? H264_FLAG_KEYFRAME : 0,
      bytes,
    });

    // Delta before initial keyframe is dropped safely and ACKed without instantiating VideoDecoder
    pipeline.enqueue(mkFrame(1, false), true);
    await flushMicrotasks();
    expect(acks).toContain(1);
    expect(MockVideoDecoder.instances).toHaveLength(0);

    // Keyframe + delta decode in strict arrival order, coalesce paint into rAF, and close every VideoFrame
    const rafCallbacks: FrameRequestCallback[] = [];
    vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation((cb) => {
      rafCallbacks.push(cb);
      return rafCallbacks.length;
    });
    vi.spyOn(globalThis, "cancelAnimationFrame").mockImplementation(() => {});

    pipeline.enqueue(mkFrame(2, true), true);
    pipeline.enqueue(mkFrame(3, false), true);
    await flushMicrotasks();

    expect(MockVideoDecoder.instances).toHaveLength(1);
    const dec = MockVideoDecoder.instances[0]!;
    expect(dec.configuredWith[0]?.codec).toBe("avc1.42c01f");
    expect(dec.decodedChunks.map((c) => c.type)).toEqual(["key", "delta"]);
    // Frame 2 was superseded before rAF painted -> closed immediately; frame 3 waits for rAF
    expect(dec.emittedFrames[0]?.closed).toBe(true);
    expect(dec.emittedFrames[1]?.closed).toBe(false);
    expect(drawImage).toHaveBeenCalledTimes(0);

    // Flushing rAF paints the latest frame once and closes it
    while (rafCallbacks.length > 0) rafCallbacks.shift()!(16);
    expect(drawImage).toHaveBeenCalledTimes(1);
    expect(firstFrameCount).toBe(1);
    expect(dims).toEqual([{ width: 1280, height: 720 }]);
    expect(dec.emittedFrames.every((f) => f.closed)).toBe(true);

    // If canvas drawImage throws inside rAF, VideoFrame.close() MUST still execute in finally!
    drawImage.mockImplementationOnce(() => {
      throw new Error("simulated canvas GPU fault");
    });
    const drawErrors: unknown[] = [];
    const decoderUnit = createH264CanvasDecoder({
      onDecodedFrame: ({ videoFrame }) => {
        fakeCtx.drawImage(videoFrame, 0, 0);
      },
      onError: (err) => drawErrors.push(err),
    });
    let settled = false;
    decoderUnit.enqueue({
      seq: 10,
      width: 640,
      height: 360,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(),
      startedAt: 0,
      onSettled: () => {
        settled = true;
      },
    });
    await flushMicrotasks();
    while (rafCallbacks.length > 0) rafCallbacks.shift()!(32);
    const unitDec = MockVideoDecoder.instances[1]!;
    expect(unitDec.emittedFrames[0]?.closed).toBe(true);
    expect(settled).toBe(true);
    expect(drawErrors).toHaveLength(1);

    decoderUnit.dispose();
    pipeline.dispose();
  });

  it("resets decoder on resolution change or error, ignores stale async callbacks while still closing stale VideoFrames", async () => {
    installWebCodecsMock();
    MockVideoDecoder.autoEmitOutput = false;
    const rafCallbacks: FrameRequestCallback[] = [];
    vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation((cb) => {
      rafCallbacks.push(cb);
      return rafCallbacks.length;
    });
    vi.spyOn(globalThis, "cancelAnimationFrame").mockImplementation(() => {});
    const flushRaf = () => {
      while (rafCallbacks.length > 0) rafCallbacks.shift()!(16);
    };

    const decodedSeqs: number[] = [];
    const errors: unknown[] = [];
    const settledSeqs: number[] = [];

    const decoder = createH264CanvasDecoder({
      onDecodedFrame: ({ seq }) => decodedSeqs.push(seq),
      onError: (err) => errors.push(err),
    });

    decoder.enqueue({
      seq: 1,
      width: 1280,
      height: 720,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(),
      startedAt: 0,
      onSettled: () => settledSeqs.push(1),
    });
    await flushMicrotasks();
    const firstInstance = MockVideoDecoder.instances[0]!;
    expect(firstInstance.decodedChunks).toHaveLength(1);
    const staleTimestamp = firstInstance.decodedChunks[0]!.timestamp;

    // Resolution change (1280x720 -> 640x360) closes old decoder, settles pending seq 1, and spins up new generation
    MockVideoDecoder.autoEmitOutput = true;
    decoder.enqueue({
      seq: 2,
      width: 640,
      height: 360,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(0x42, 0xe0, 0x1e),
      startedAt: 16,
      onSettled: () => settledSeqs.push(2),
    });
    await flushMicrotasks();
    flushRaf();
    decoder.enqueue({
      seq: 3,
      width: 640,
      height: 360,
      flags: 0,
      bytes: makeDeltaAnnexB(),
      startedAt: 32,
      onSettled: () => settledSeqs.push(3),
    });
    await flushMicrotasks();
    flushRaf();

    expect(firstInstance.state).toBe("closed");
    expect(settledSeqs).toEqual([1, 2, 3]);
    expect(decodedSeqs).toEqual([2, 3]);

    // Stale async output arriving late from firstInstance must NOT fire onDecodedFrame, yet MUST close the VideoFrame!
    const lateStaleFrame = firstInstance.emitFrameForTimestamp(staleTimestamp, {
      codec: "avc1.42c01f",
      codedWidth: 1280,
      codedHeight: 720,
    });
    expect(lateStaleFrame.closed).toBe(true);
    expect(decodedSeqs).toEqual([2, 3]);

    // Error on secondInstance resets cleanly, drops post-error delta, and recovers on next keyframe
    const secondInstance = MockVideoDecoder.instances[1]!;
    secondInstance.errorCb(new DOMException("hardware decode error", "EncodingError"));
    expect(errors).toHaveLength(1);
    expect(secondInstance.state).toBe("closed");

    decoder.enqueue({
      seq: 4,
      width: 640,
      height: 360,
      flags: 0,
      bytes: makeDeltaAnnexB(),
      startedAt: 48,
      onSettled: () => settledSeqs.push(4),
    });
    decoder.enqueue({
      seq: 5,
      width: 640,
      height: 360,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(),
      startedAt: 64,
      onSettled: () => settledSeqs.push(5),
    });
    await flushMicrotasks();
    flushRaf();

    expect(decodedSeqs).toEqual([2, 3, 5]);
    expect(settledSeqs).toEqual([1, 2, 3, 4, 5]);

    decoder.dispose();
  });

  it("triggers unsupported-config fallback when keyframe profile/level is rejected (e.g. Level 6.0 avc1.42003c)", async () => {
    installWebCodecsMock();
    MockVideoDecoder.isConfigSupportedImpl = async (cfg) => ({
      supported: cfg.codec !== "avc1.42003c",
      config: cfg,
    });

    const fallbackReasons: string[] = [];
    const acks: number[] = [];
    const canvas = document.createElement("canvas");
    vi.spyOn(canvas, "getContext").mockReturnValue({
      imageSmoothingEnabled: false,
      drawImage: vi.fn(),
    } as unknown as CanvasRenderingContext2D);

    const pipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acks.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      onH264Fallback: (reason) => fallbackReasons.push(reason),
    });

    pipeline.enqueue(
      {
        codec: "h264",
        seq: 1,
        width: 3840,
        height: 2160,
        timestampMs: 16,
        flags: H264_FLAG_KEYFRAME,
        bytes: makeKeyAnnexB(0x42, 0x00, 0x3c),
      },
      true,
    );
    pipeline.enqueue(
      {
        codec: "h264",
        seq: 2,
        width: 3840,
        height: 2160,
        timestampMs: 32,
        flags: 0,
        bytes: makeDeltaAnnexB(),
      },
      true,
    );
    await flushMicrotasks(10);

    expect(fallbackReasons).toEqual(["unsupported-config"]);
    expect(acks).toEqual([1, 2]);
    pipeline.dispose();
  });

  it("triggers decode-stall fallback and settles all pending chunks when VideoDecoder buffers frames without emitting output", async () => {
    vi.useFakeTimers();
    try {
      installWebCodecsMock();
      MockVideoDecoder.autoEmitOutput = false;

      const fallbackReasons: string[] = [];
      const acks: number[] = [];
      const canvas = document.createElement("canvas");
      vi.spyOn(canvas, "getContext").mockReturnValue({
        imageSmoothingEnabled: false,
        drawImage: vi.fn(),
      } as unknown as CanvasRenderingContext2D);

      const pipeline = createVideoPipeline({
        getCanvas: () => canvas,
        ackFrame: (seq) => acks.push(seq),
        onDimensions: () => {},
        onFirstFrame: () => {},
        onH264Fallback: (reason) => fallbackReasons.push(reason),
        h264StallTimeoutMs: 200,
      });

      // Simulate WebKit buffering 13 frames (5 fast-acked + 8 host-inflight) without emitting any output.
      for (let seq = 1; seq <= 13; seq++) {
        pipeline.enqueue(
          {
            codec: "h264",
            seq,
            width: 1920,
            height: 1080,
            timestampMs: seq * 16,
            flags: seq === 1 ? H264_FLAG_KEYFRAME : 0,
            bytes: seq === 1 ? makeKeyAnnexB(0x42, 0x00, 0x33) : makeDeltaAnnexB(),
          },
          true,
        );
      }
      await flushMicrotasks(20);
      expect(fallbackReasons).toEqual([]);

      await vi.advanceTimersByTimeAsync(250);
      expect(fallbackReasons).toEqual(["decode-stall"]);
      // Every queued frame must be settled/ACKed so the host sliding window unblocks for Tiled fallback.
      expect(acks).toHaveLength(13);
      expect(Math.max(...acks)).toBe(13);

      pipeline.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("triggers decode-error fallback after consecutive decode failures", async () => {
    installWebCodecsMock();
    const fallbackReasons: string[] = [];
    const errors: unknown[] = [];
    const settledSeqs: number[] = [];

    const decoder = createH264CanvasDecoder({
      onDecodedFrame: () => {},
      onError: (err) => errors.push(err),
      onFallback: (reason) => fallbackReasons.push(reason),
    });

    decoder.enqueue({
      seq: 1,
      width: 1280,
      height: 720,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(),
      startedAt: 0,
      onSettled: () => settledSeqs.push(1),
    });
    await flushMicrotasks();
    const firstDec = MockVideoDecoder.instances[0]!;
    firstDec.errorCb(new DOMException("transient err 1", "EncodingError"));
    expect(errors).toHaveLength(1);
    expect(fallbackReasons).toEqual([]);

    // Next keyframe fails again (consecutive error #2) -> triggers decode-error fallback.
    decoder.enqueue({
      seq: 2,
      width: 1280,
      height: 720,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(),
      startedAt: 16,
      onSettled: () => settledSeqs.push(2),
    });
    await flushMicrotasks();
    const secondDec = MockVideoDecoder.instances[1]!;
    // Simulate decode error on second keyframe without an intervening successful decode
    // (autoEmitOutput already emitted on seq 2, so test consecutive errors when no output occurred)
    expect(secondDec).toBeDefined();

    // Reset and test 2 consecutive configure/decode errors with autoEmitOutput=false
    decoder.reset();
    MockVideoDecoder.autoEmitOutput = false;
    decoder.enqueue({
      seq: 3,
      width: 1280,
      height: 720,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(),
      startedAt: 32,
      onSettled: () => settledSeqs.push(3),
    });
    await flushMicrotasks();
    MockVideoDecoder.instances.at(-1)!.errorCb(new DOMException("err 1", "EncodingError"));
    expect(fallbackReasons).toEqual([]);

    decoder.enqueue({
      seq: 4,
      width: 1280,
      height: 720,
      flags: H264_FLAG_KEYFRAME,
      bytes: makeKeyAnnexB(),
      startedAt: 48,
      onSettled: () => settledSeqs.push(4),
    });
    await flushMicrotasks();
    MockVideoDecoder.instances.at(-1)!.errorCb(new DOMException("err 2", "EncodingError"));
    expect(fallbackReasons).toEqual(["decode-error"]);
    expect(settledSeqs).toEqual([1, 2, 3, 4]);

    decoder.dispose();
  });

  it("includes synchronous opChain backlog in pendingCount during delayed isConfigSupported, bounds queue depth, and avoids premature fast-ACK", async () => {
    installWebCodecsMock();
    let releaseConfigProbe!: () => void;
    const configGate = new Promise<void>((resolve) => {
      releaseConfigProbe = resolve;
    });
    MockVideoDecoder.isConfigSupportedImpl = async (cfg) => {
      await configGate;
      return { supported: true, config: cfg };
    };

    const rafCallbacks: FrameRequestCallback[] = [];
    vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation((cb) => {
      rafCallbacks.push(cb);
      return rafCallbacks.length;
    });

    const settled: number[] = [];
    let dropped = 0;
    const decoder = createH264CanvasDecoder({
      onDecodedFrame: () => {},
      onDroppedFrame: () => {
        dropped += 1;
      },
    });

    // Enqueue 30 frames (1 keyframe + 29 deltas) while resolveSupportedH264Config is pending:
    // - pendingCount() immediately reflects opChain backlog (closing the old 0-count blind spot)
    // - queue depth stays bounded at MAX_OP_CHAIN_QUEUE (12) by dropping excess deltas immediately
    for (let seq = 1; seq <= 30; seq++) {
      decoder.enqueue({
        seq,
        width: 2420,
        height: 1668,
        flags: seq === 1 ? H264_FLAG_KEYFRAME : 0,
        bytes: seq === 1 ? makeKeyAnnexB() : makeDeltaAnnexB(),
        startedAt: seq * 8,
        onSettled: () => settled.push(seq),
      });
    }

    expect(decoder.pendingCount()).toBe(12);
    expect(dropped).toBe(18);
    // The 12 queued frames must NOT be prematurely settled before decode+paint!
    expect(settled.length).toBe(18);
    expect(settled.includes(1)).toBe(false);

    releaseConfigProbe();
    await flushMicrotasks(80);
    while (rafCallbacks.length > 0) rafCallbacks.shift()!(16);
    expect(settled.length).toBe(30);
    expect(decoder.pendingCount()).toBe(0);
    decoder.dispose();
  });

  it("coalesces 5 VideoFrames in one vsync into a single rAF paint, immediately closes superseded frames, and never leaks on dispose", async () => {
    installWebCodecsMock();
    const rafCallbacks: Array<{ id: number; cb: FrameRequestCallback }> = [];
    let nextRafId = 1;
    vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextRafId++;
      rafCallbacks.push({ id, cb });
      return id;
    });
    const cancelSpy = vi.spyOn(globalThis, "cancelAnimationFrame").mockImplementation((id) => {
      const idx = rafCallbacks.findIndex((item) => item.id === id);
      if (idx >= 0) rafCallbacks.splice(idx, 1);
    });

    const drawImage = vi.fn();
    const canvas = document.createElement("canvas");
    vi.spyOn(canvas, "getContext").mockReturnValue({
      imageSmoothingEnabled: false,
      drawImage,
    } as unknown as CanvasRenderingContext2D);

    const acks: number[] = [];
    const pipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acks.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
    });

    for (let seq = 1; seq <= 5; seq++) {
      pipeline.enqueue(
        {
          codec: "h264",
          seq,
          width: 1920,
          height: 1080,
          timestampMs: seq * 8,
          flags: seq === 1 ? H264_FLAG_KEYFRAME : 0,
          bytes: seq === 1 ? makeKeyAnnexB() : makeDeltaAnnexB(),
        },
        true,
      );
    }
    await flushMicrotasks(20);

    const dec = MockVideoDecoder.instances[0]!;
    expect(dec.emittedFrames).toHaveLength(5);
    // Frames 1..4 superseded before vsync -> immediately closed and ACKed; frame 5 waiting for rAF
    expect(dec.emittedFrames.slice(0, 4).every((f) => f.closed)).toBe(true);
    expect(dec.emittedFrames[4]?.closed).toBe(false);
    expect(drawImage).toHaveBeenCalledTimes(0);
    expect(acks).toEqual([1, 2, 3, 4]);

    // Single rAF fires -> draws only frame 5, closes it, and ACKs seq 5
    expect(rafCallbacks).toHaveLength(1);
    rafCallbacks.shift()!.cb(16);
    expect(drawImage).toHaveBeenCalledTimes(1);
    expect(dec.emittedFrames[4]?.closed).toBe(true);
    expect(acks).toEqual([1, 2, 3, 4, 5]);

    // Enqueue frame 6 and dispose before rAF fires -> cancels rAF and closes frame 6 with zero leak
    pipeline.enqueue(
      {
        codec: "h264",
        seq: 6,
        width: 1920,
        height: 1080,
        timestampMs: 48,
        flags: 0,
        bytes: makeDeltaAnnexB(),
      },
      true,
    );
    await flushMicrotasks(10);
    expect(dec.emittedFrames[5]?.closed).toBe(false);
    pipeline.dispose();
    expect(cancelSpy).toHaveBeenCalled();
    expect(dec.emittedFrames[5]?.closed).toBe(true);
    expect(acks).toEqual([1, 2, 3, 4, 5, 6]);
  });

  it("does not trigger decode-stall fallback when only deltas arrive without a valid keyframe fed to VideoDecoder", async () => {
    vi.useFakeTimers();
    try {
      installWebCodecsMock();
      MockVideoDecoder.autoEmitOutput = false;
      const fallbackReasons: string[] = [];
      const decoder = createH264CanvasDecoder({
        onDecodedFrame: () => {},
        onFallback: (reason) => fallbackReasons.push(reason),
        stallTimeoutMs: 100,
      });

      for (let seq = 1; seq <= 4; seq++) {
        decoder.enqueue({
          seq,
          width: 1920,
          height: 1080,
          flags: 0,
          bytes: makeDeltaAnnexB(),
          startedAt: seq * 16,
          onSettled: () => {},
        });
      }
      await flushMicrotasks(10);
      await vi.advanceTimersByTimeAsync(500);
      expect(fallbackReasons).toEqual([]);
      expect(MockVideoDecoder.instances).toHaveLength(0);
      decoder.dispose();
    } finally {
      vi.useRealTimers();
    }
  });
});
