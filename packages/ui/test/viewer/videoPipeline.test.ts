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

  it("acks tiled frames at decode start when queued <= fastAckWatermark, defers when backed up or maxInflight < 4, and acks settle frames on receipt", async () => {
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

    // 1. maxInflight = 8 (fastAckWatermark = 4), single frame -> acked AT DECODE START (before createImageBitmap resolves & before drawImage)
    const fastPipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 8,
    });
    manualGate = new Promise<void>((r) => {
      resolveManualDecode = r;
    });
    fastPipeline.enqueue(makeTiledFrame(1, { isKeyframe: true }), true);
    // ACK fires synchronously when decode starts, before createImageBitmap resolves!
    expect(acked).toEqual([1]);
    expect(ackedAtDecodeStart).toEqual([[1]]);
    resolveManualDecode();
    await vi.waitFor(() => expect(ackedAtDraw).toEqual([[1]]));
    fastPipeline.dispose();

    // 2. Bounded lookahead (TILED_DECODE_LOOKAHEAD = 1) + Backed-up queue (> fastAckWatermark = 3 for maxInflight = 6):
    //    - Frame 10 starts decoding (head) -> 0 waiting -> acks at decode start.
    //    - Frame 11 starts decoding (lookahead 1) -> 0 waiting -> acks at decode start.
    //    - Frames 12..16 stay in wait queue (decode NOT started yet -> bounded at 2 concurrent decodes).
    //    - When 10 finishes, 12 starts lookahead decode with 4 frames (13..16) waiting (> 3) -> 12 defers ack until AFTER drawImage!
    //    - When 11 finishes, 13 starts lookahead decode with 3 frames (14..16) waiting (<= 3) -> 13 acks at decode start!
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

    const backedPipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 6,
    });
    for (let seq = 10; seq <= 16; seq++) {
      backedPipeline.enqueue(makeTiledFrame(seq, { isKeyframe: seq === 10 }), true);
    }
    // Bounded overlap: only head (10) + lookahead 1 (11) started decoding concurrently
    expect(createSpy).toHaveBeenCalledTimes(2);
    expect(acked).toEqual([10, 11]);

    // Release head (10): 10 paints, 11 drains, 12 starts lookahead decode with 4 waiting (> 3) -> 12 NOT fast-acked!
    gates.shift()!();
    await vi.waitFor(() => expect(createSpy).toHaveBeenCalledTimes(3));
    expect(ackedAtDecodeStart[2]).toEqual([10, 11]);

    // Release remaining frames one by one
    while (gates.length > 0 || acked.length < 7) {
      if (gates.length > 0) {
        gates.shift()!();
      }
      await Promise.resolve();
    }
    await vi.waitFor(() => expect(acked).toEqual([10, 11, 12, 13, 14, 15, 16]));
    // Frame 12 (draw index 2) had 4 waiting (> 3) when decode started, so ack happened AFTER drawImage
    expect(ackedAtDraw[2]).toEqual([10, 11]);
    // Frame 13 (draw index 3) caught up once frame 12 acked and waiting dropped to 3 (<= 3),
    // and lookahead frame 14 also started decoding and acked before 13 painted
    expect(ackedAtDraw[3]).toEqual([10, 11, 12, 13, 14]);
    // Frame 14 (decode index 4) had 2 waiting (<= 3) with no unacked ahead, so ack happened AT decode start;
    // by the time 14 draws, lookahead frame 15 has also started decoding and fast-acked
    expect(ackedAtDecodeStart[4]).toEqual([10, 11, 12, 13, 14]);
    expect(ackedAtDraw[4]).toEqual([10, 11, 12, 13, 14, 15]);
    expect(new Set(acked).size).toBe(7);
    backedPipeline.dispose();

    // Restore default mock for remaining sub-cases
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi.fn().mockImplementation(async () => {
      ackedAtDecodeStart.push([...acked]);
      if (manualGate) {
        const g = manualGate;
        manualGate = null;
        await g;
      }
      return { width: 64, height: 64, close: vi.fn() };
    });

    // 3. Lossless-settle frame is ACKed immediately on receipt even while queued behind a slow frame, and never double-acked
    acked.length = 0;
    ackedAtDraw.length = 0;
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
    // Frame 21 (settle) acked immediately on receipt while frame 20 is still decoding!
    expect(acked).toEqual([20, 21]);
    resolveManualDecode();
    await vi.waitFor(() => expect(ackedAtDraw).toHaveLength(2));
    expect(acked).toEqual([20, 21]);
    settlePipeline.dispose();

    // 4. maxInflight = 2 (< 4) -> always defers ack until after drawImage
    acked.length = 0;
    ackedAtDecodeStart.length = 0;
    ackedAtDraw.length = 0;
    const lowInflightPipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: (seq) => acked.push(seq),
      onDimensions: () => {},
      onFirstFrame: () => {},
      maxInflight: 2,
    });
    lowInflightPipeline.enqueue(makeTiledFrame(30, { isKeyframe: true }), true);
    await vi.waitFor(() => expect(acked).toEqual([30]));
    expect(ackedAtDecodeStart).toEqual([[]]);
    expect(ackedAtDraw).toEqual([[]]);
    lowInflightPipeline.dispose();
  });

  it("acks full JPEG/PNG frames at decode start under low queue, defers under high backlog, acks dropped/failed frames once, and counts paintedFrames", async () => {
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
        maxInflight: 4, // fastAckWatermark = 2
      });

      // Frames 1..3 have queuedBeforeThis = 0, 1, 2 (<= 2) -> acked at decode start
      // Frame 4 has queuedBeforeThis = 3 (> 2) -> deferred until decode/paint finishes
      for (let seq = 1; seq <= 4; seq++) {
        pipeline.enqueue(
          { codec: "jpeg", seq, width: 640, height: 360, timestampMs: seq * 16, bytes: new Uint8Array([seq]) },
          true,
        );
      }
      expect(acked).toEqual([1, 2, 3]);
      expect(ackedAtDecodeStart).toEqual([[1], [1, 2], [1, 2, 3], [1, 2, 3]]);

      // Frame 5 pushes pendingFullEntries.size to 5 (> maxInflight=4), superseding frames 1..4 (marks skipDraw & acks frame 4 immediately)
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
        maxInflight: 2, // force defer path into finally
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
