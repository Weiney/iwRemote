import { afterEach, describe, expect, it, vi } from "vitest";
import {
  TILE_FLAG_KEYFRAME,
  TILE_FLAG_LOSSLESS_SETTLE,
  type DirectVideoFrame,
} from "@iwr/protocol";
import { decodeImageAsset, getCanvasContext2d } from "../../src/viewer/videoDecode";
import { createVideoPipeline, type ClientRenderTelemetry } from "../../src/viewer/videoPipeline";

function makeTiledFrame(
  seq: number,
  opts: { isKeyframe?: boolean; isSettle?: boolean; codec?: "jpeg" | "png"; width?: number; height?: number } = {},
): DirectVideoFrame {
  const flags =
    (opts.isKeyframe ? TILE_FLAG_KEYFRAME : 0) |
    (opts.isSettle ? TILE_FLAG_LOSSLESS_SETTLE : 0);
  const w = opts.width ?? 1280;
  const h = opts.height ?? 720;
  return {
    codec: "tiled",
    seq,
    width: w,
    height: h,
    timestampMs: seq * 16,
    flags,
    bytes: new Uint8Array([0]),
    tiles: [{ x: 0, y: 0, w: 64, h: 64, codec: opts.codec ?? "jpeg", bytes: new Uint8Array([seq]) }],
  };
}

describe("videoDecode & adaptive videoPipeline", () => {
  const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;

  afterEach(() => {
    vi.restoreAllMocks();
    if (origCreateImageBitmap !== undefined) {
      (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
    } else {
      delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    }
  });

  it("caches CanvasRenderingContext2D per canvas, tries desynchronized, and disables smoothing for 1:1 blits", () => {
    const fakeCtx = {
      imageSmoothingEnabled: true,
      imageSmoothingQuality: "high" as ImageSmoothingQuality,
      drawImage: vi.fn(),
    } as unknown as CanvasRenderingContext2D;

    const canvas = document.createElement("canvas");
    const getContextSpy = vi.spyOn(canvas, "getContext").mockReturnValue(fakeCtx);

    const first = getCanvasContext2d(canvas);
    const second = getCanvasContext2d(canvas);
    expect(first).toBe(fakeCtx);
    expect(second).toBe(fakeCtx);
    expect(getContextSpy).toHaveBeenCalledTimes(1);
    expect(getContextSpy).toHaveBeenCalledWith("2d", { alpha: false, desynchronized: true });
    expect(fakeCtx.imageSmoothingEnabled).toBe(false);

    // Scaled fallback enables smoothing at medium quality
    getCanvasContext2d(canvas, true);
    expect(fakeCtx.imageSmoothingEnabled).toBe(true);
    expect(fakeCtx.imageSmoothingQuality).toBe("medium");

    // Fallback when desynchronized throws
    const fallbackCanvas = document.createElement("canvas");
    const fallbackCtx = {
      imageSmoothingEnabled: true,
      drawImage: vi.fn(),
    } as unknown as CanvasRenderingContext2D;
    const fallbackSpy = vi
      .spyOn(fallbackCanvas, "getContext")
      .mockImplementation((_id: string, opts?: CanvasRenderingContext2DSettings) => {
        if (opts && "desynchronized" in opts) throw new Error("desynchronized unsupported");
        return fallbackCtx;
      });
    expect(getCanvasContext2d(fallbackCanvas)).toBe(fallbackCtx);
    expect(fallbackSpy).toHaveBeenCalledTimes(2);
    expect(fallbackSpy).toHaveBeenNthCalledWith(2, "2d", { alpha: false });
  });

  it("decodeImageAsset omits premultiplyAlpha for fast WebKit decode, keeps colorSpaceConversion:none, and supports PNG settle tiles", async () => {
    const cleanups = new Set<() => void>();
    const bmp = { width: 64, height: 64, close: vi.fn() };
    const createSpy = vi
      .fn()
      .mockResolvedValueOnce(bmp)
      .mockResolvedValueOnce(bmp)
      .mockRejectedValueOnce(new TypeError("Invalid options"))
      .mockResolvedValueOnce(bmp)
      .mockRejectedValueOnce(new Error("corrupt bytes"));
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = createSpy;

    const res1 = await decodeImageAsset(new Uint8Array([1, 2]), "image/jpeg", cleanups);
    expect(res1?.width).toBe(64);
    expect(createSpy).toHaveBeenNthCalledWith(1, expect.any(Blob), {
      colorSpaceConversion: "none",
    });

    const resPng = await decodeImageAsset(new Uint8Array([0x89, 0x50]), "image/png", cleanups);
    expect(resPng?.width).toBe(64);
    expect(createSpy).toHaveBeenNthCalledWith(2, expect.any(Blob), {
      colorSpaceConversion: "none",
    });

    const res2 = await decodeImageAsset(new Uint8Array([3, 4]), "image/jpeg", cleanups);
    expect(res2?.width).toBe(64);
    expect(createSpy).toHaveBeenNthCalledWith(4, expect.any(Blob));

    // Real decode error does NOT retry and waste next mock call
    await expect(decodeImageAsset(new Uint8Array([5, 6]), "image/jpeg", cleanups)).rejects.toThrow("corrupt bytes");
    expect(createSpy).toHaveBeenCalledTimes(5);
  });

  it("acks tiled frames after decode+paint (no premature pre-decode Fast-ACK), keeps settle behind queued motion frames, and sets lookahead=0 on mobile/WebKit", async () => {
    const ackedAtDecodeStart: number[][] = [];
    const ackedAtDraw: number[][] = [];
    const acked: number[] = [];
    const canvas = document.createElement("canvas");
    vi.spyOn(canvas, "getContext").mockReturnValue({
      imageSmoothingEnabled: true,
      drawImage: () => {
        ackedAtDraw.push([...acked]);
      },
    } as unknown as CanvasRenderingContext2D);

    let resolveManualDecode!: () => void;
    let manualGate: Promise<void> | null = null;
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi.fn().mockImplementation(async () => {
      ackedAtDecodeStart.push([...acked]);
      if (manualGate) {
        const g = manualGate;
        manualGate = null;
        await g;
      }
      return { width: 64, height: 64, close: vi.fn() };
    });

    // 1. Even with maxInflight = 8, frame 1 is NOT prematurely ACKed before decode+paint completes
    const truthfulPipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 8,
    });
    manualGate = new Promise<void>((r) => {
      resolveManualDecode = r;
    });
    truthfulPipeline.enqueue(makeTiledFrame(1, { isKeyframe: true }), true);
    expect(acked).toEqual([]);
    expect(ackedAtDecodeStart).toEqual([[]]);
    resolveManualDecode();
    await vi.waitFor(() => expect(acked).toEqual([1]));
    expect(ackedAtDraw).toEqual([[]]);
    truthfulPipeline.dispose();

    // 2. Desktop lookahead = 1 (bounded at 2 concurrent decodes), truthful post-paint ACKs
    acked.length = 0;
    ackedAtDecodeStart.length = 0;
    ackedAtDraw.length = 0;
    const gates: Array<() => void> = [];
    const createSpy = vi.fn().mockImplementation(
      () =>
        new Promise<{ width: number; height: number; close: () => void }>((resolve) => {
          ackedAtDecodeStart.push([...acked]);
          gates.push(() => resolve({ width: 64, height: 64, close: vi.fn() }));
        }),
    );
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = createSpy;

    const desktopPipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 6,
      isMobile: false,
    });
    for (let seq = 10; seq <= 14; seq++) {
      desktopPipeline.enqueue(makeTiledFrame(seq, { isKeyframe: seq === 10 }), true);
    }
    expect(createSpy).toHaveBeenCalledTimes(2);
    expect(acked).toEqual([]);

    while (gates.length > 0 || acked.length < 5) {
      if (gates.length > 0) gates.shift()!();
      await Promise.resolve();
    }
    await vi.waitFor(() => expect(acked).toEqual([10, 11, 12, 13, 14]));
    expect(new Set(acked).size).toBe(5);
    desktopPipeline.dispose();

    // 3. Mobile / WebKit forces tiledDecodeLookahead = 0 (at most 1 tiled frame decoding at a time)
    createSpy.mockClear();
    gates.length = 0;
    acked.length = 0;
    const mobilePipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 8,
      isMobile: true,
    });
    mobilePipeline.enqueue(makeTiledFrame(40, { isKeyframe: true }), true);
    mobilePipeline.enqueue(makeTiledFrame(41), true);
    mobilePipeline.enqueue(makeTiledFrame(42), true);
    expect(createSpy).toHaveBeenCalledTimes(1);
    gates.shift()!();
    await vi.waitFor(() => expect(createSpy).toHaveBeenCalledTimes(2));
    expect(acked).toEqual([40]);
    while (gates.length > 0 || acked.length < 3) {
      if (gates.length > 0) gates.shift()!();
      await Promise.resolve();
    }
    await vi.waitFor(() => expect(acked).toEqual([40, 41, 42]));
    mobilePipeline.dispose();

    // 4. Lossless-settle frame MUST NOT prematurely ACK while earlier motion frames are queued/decoding;
    //    when queue is idle, settle frame still ACKs immediately on receipt without double-ACK.
    acked.length = 0;
    ackedAtDraw.length = 0;
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi.fn().mockImplementation(async () => {
      if (manualGate) {
        const g = manualGate;
        manualGate = null;
        await g;
      }
      return { width: 64, height: 64, close: vi.fn() };
    });
    manualGate = new Promise<void>((r) => {
      resolveManualDecode = r;
    });
    const settlePipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 8,
    });
    settlePipeline.enqueue(makeTiledFrame(20, { isKeyframe: true }), true);
    settlePipeline.enqueue(makeTiledFrame(21, { isSettle: true, codec: "png" }), true);
    // Frame 21 MUST wait behind undecoded motion frame 20 so host cumulative fetch_max doesn't clear inflight_motion!
    expect(acked).toEqual([]);
    resolveManualDecode();
    await vi.waitFor(() => expect(acked).toEqual([20, 21]));
    expect(ackedAtDraw).toHaveLength(2);

    // Now queue is idle -> next settle frame (22) ACKs immediately on receipt and never double-ACKs
    manualGate = new Promise<void>((r) => {
      resolveManualDecode = r;
    });
    settlePipeline.enqueue(makeTiledFrame(22, { isSettle: true, codec: "png" }), true);
    expect(acked).toEqual([20, 21, 22]);
    resolveManualDecode();
    await vi.waitFor(() => expect(ackedAtDraw).toHaveLength(3));
    expect(acked).toEqual([20, 21, 22]);
    settlePipeline.dispose();
  });

  it("omits desynchronized:true on iOS/iPadOS WebKit Canvas2D context acquisition", () => {
    const origUa = navigator.userAgent;
    Object.defineProperty(navigator, "userAgent", {
      value: "Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15",
      configurable: true,
    });
    try {
      const fakeCtx = {
        imageSmoothingEnabled: true,
        drawImage: vi.fn(),
      } as unknown as CanvasRenderingContext2D;
      const canvas = document.createElement("canvas");
      const getContextSpy = vi.spyOn(canvas, "getContext").mockReturnValue(fakeCtx);
      expect(getCanvasContext2d(canvas)).toBe(fakeCtx);
      expect(getContextSpy).toHaveBeenCalledWith("2d", { alpha: false });
    } finally {
      Object.defineProperty(navigator, "userAgent", {
        value: origUa,
        configurable: true,
      });
    }
  });

  it("acks full JPEG/PNG frames truthfully on settle/supersede, acks failed frames once, and counts paintedFrames", async () => {
    vi.useFakeTimers();
    try {
      const acked: number[] = [];
      const ackedAtDecodeStart: number[][] = [];
      const ackedAtDraw: number[][] = [];
      const telemetrySnapshots: ClientRenderTelemetry[] = [];
      const canvas = document.createElement("canvas");
      vi.spyOn(canvas, "getContext").mockReturnValue({
        imageSmoothingEnabled: true,
        drawImage: () => {
          ackedAtDraw.push([...acked]);
        },
      } as unknown as CanvasRenderingContext2D);

      const gates: Array<() => void> = [];
      (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi.fn().mockImplementation(
        () =>
          new Promise<{ width: number; height: number; close: () => void }>((resolve) => {
            ackedAtDecodeStart.push([...acked]);
            gates.push(() => resolve({ width: 640, height: 360, close: vi.fn() }));
          }),
      );

      const pipeline = createVideoPipeline({
        getCanvas: () => canvas,
        ackFrame: (seq) => acked.push(seq),
        onDimensions: () => {},
        onFirstFrame: () => {},
        onTelemetry: (t) => telemetrySnapshots.push(t),
        maxInflight: 4,
      });

      // Frames 1..4 are NOT prematurely fast-acked before decode finishes
      for (let seq = 1; seq <= 4; seq++) {
        pipeline.enqueue(
          { codec: "jpeg", seq, width: 640, height: 360, timestampMs: seq * 16, bytes: new Uint8Array([seq]) },
          true,
        );
      }
      expect(acked).toEqual([]);
      expect(ackedAtDecodeStart).toEqual([[], [], [], []]);

      // Frame 5 pushes pendingFullEntries.size to 5 (> maxInflight=4), superseding frames 1..4 (marks skipDraw & acks them immediately)
      pipeline.enqueue(
        { codec: "jpeg", seq: 5, width: 640, height: 360, timestampMs: 80, bytes: new Uint8Array([5]) },
        true,
      );
      expect(acked).toEqual([1, 2, 3, 4]);

      // Release all 5 decodes; frame 5 (the only non-skipped frame) paints and gets acked in finally
      while (gates.length > 0) {
        gates.shift()!();
      }
      await vi.waitFor(() => expect(acked).toEqual([1, 2, 3, 4, 5]));
      await vi.advanceTimersByTimeAsync(900);
      expect(ackedAtDraw).toHaveLength(1);
      expect(telemetrySnapshots.at(-1)?.paintedFrames).toBe(1);
      expect(telemetrySnapshots.at(-1)?.droppedFrames).toBe(4);
      pipeline.dispose();

      // Decode failure still acks exactly once
      acked.length = 0;
      (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
        .fn()
        .mockRejectedValueOnce(new Error("decode timeout"));
      const errPipeline = createVideoPipeline({
        getCanvas: () => canvas,
        ackFrame: (seq) => acked.push(seq),
        onDimensions: () => {},
        onFirstFrame: () => {},
        maxInflight: 2,
      });
      errPipeline.enqueue(
        { codec: "png", seq: 99, width: 640, height: 360, timestampMs: 100, bytes: new Uint8Array([0x89]) },
        true,
      );
      await vi.waitFor(() => expect(acked).toEqual([99]));
      errPipeline.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("acks pruned/dropped tiled frames immediately and exactly once, and closes bitmaps for pruned lookahead decodes", async () => {
    const acked: number[] = [];
    const canvas = document.createElement("canvas");
    vi.spyOn(canvas, "getContext").mockReturnValue({
      imageSmoothingEnabled: true,
      drawImage: vi.fn(),
    } as unknown as CanvasRenderingContext2D);

    let releaseHead!: () => void;
    const headGate = new Promise<void>((r) => {
      releaseHead = r;
    });
    const prunedCloseSpy = vi.fn();
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
      .fn()
      .mockImplementationOnce(async () => {
        await headGate;
        return { width: 64, height: 64, close: vi.fn() };
      })
      .mockResolvedValueOnce({ width: 64, height: 64, close: prunedCloseSpy })
      .mockResolvedValue({ width: 64, height: 64, close: vi.fn() });

    const pipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 4,
    });

    pipeline.enqueue(makeTiledFrame(1, { isKeyframe: true }), true); // decoding (head)
    pipeline.enqueue(makeTiledFrame(2), true); // decoding (lookahead 1, gets pruned below)
    pipeline.enqueue(makeTiledFrame(3), true);
    pipeline.enqueue(makeTiledFrame(4), true);
    pipeline.enqueue(makeTiledFrame(5), true);
    // Pushing keyframe 6 makes tiledQueue.length = 5 (> maxInflight=4) and has later keyframe -> prunes frame 2 immediately!
    pipeline.enqueue(makeTiledFrame(6, { isKeyframe: true }), true);
    expect(acked).toContain(2);
    await vi.waitFor(() => expect(prunedCloseSpy).toHaveBeenCalledTimes(1));

    releaseHead();
    await vi.waitFor(() => expect(acked.length).toBe(6));
    expect(new Set(acked)).toEqual(new Set([1, 2, 3, 4, 5, 6]));
    pipeline.dispose();
  });
});
