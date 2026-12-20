import { TILE_FLAG_KEYFRAME, TILE_FLAG_LOSSLESS_SETTLE, type DirectVideoFrame } from "@iwr/protocol";
import {
  createH264CanvasDecoder,
  decodeImageAsset,
  decodeTiledAssets,
  paintFullFrameToCanvas,
  paintTiledFrameToCanvas,
  type DecodedTileAsset,
  type H264FallbackReason,
} from "./videoDecode";

export { getCanvasContext2d, invalidateCanvasContext2d } from "./videoDecode";

const DEFAULT_MAX_INFLIGHT = 8;
const MAX_TILED_QUEUE_LEN = 16;
const TILED_DECODE_LOOKAHEAD = 1;
const TELEMETRY_THROTTLE_MS = 800;

export interface ClientRenderTelemetry {
  readonly decodeMs: number | null;
  readonly droppedFrames: number;
  readonly frameBytes: number | null;
  readonly paintedFrames?: number;
  readonly paintedFps?: number | null;
}

export interface VideoPipelineDeps {
  readonly getCanvas: () => HTMLCanvasElement | null;
  readonly ackFrame: (seq: number) => void;
  readonly onDimensions: (dims: { readonly width: number; readonly height: number }) => void;
  readonly onFirstFrame: () => void;
  readonly onTelemetry?: (telemetry: ClientRenderTelemetry) => void;
  readonly onH264Fallback?: (reason: H264FallbackReason) => void;
  readonly h264StallTimeoutMs?: number;
  readonly maxInflight?: number;
}

export interface VideoPipeline {
  enqueue(frame: DirectVideoFrame, shouldAck: boolean): void;
  dispose(): void;
}

interface AckableEntry {
  readonly shouldAck: boolean;
  acked: boolean;
}

interface PendingTiledEntry extends AckableEntry {
  readonly frame: DirectVideoFrame;
  readonly isKeyframe: boolean;
  readonly enqueuedAt: number;
  decodeStartedAt: number | null;
  decodePromise: Promise<{
    readonly assets: DecodedTileAsset[];
    readonly closeAll: () => void;
  }> | null;
}

function nowMs(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function"
    ? performance.now()
    : Date.now();
}

interface PendingFullEntry extends AckableEntry {
  readonly seq: number;
  skipDraw: boolean;
}

/** Create a bounded video decode/paint pipeline keeping tiled paint order strict and adaptive ACK pacing. */
export function createVideoPipeline(deps: VideoPipelineDeps): VideoPipeline {
  const maxInflight = Math.max(1, deps.maxInflight ?? DEFAULT_MAX_INFLIGHT);
  const fastAckWatermark = Math.max(1, Math.floor(maxInflight / 2));
  let alive = true;
  let firstFrameFired = false;
  let latestDrawnSeq = 0;
  let latestTiledKeyframeSeq = 0;
  let latestFullSeq = 0;
  let lastReportedW = 0;
  let lastReportedH = 0;
  let drainingTiled = false;
  let drainingTiledEntry: PendingTiledEntry | null = null;
  let ewmaDecodeMs: number | null = null;
  let droppedFrames = 0;
  let paintedFrames = 0;
  let paintedWindowCount = 0;
  let paintedWindowStartAt = nowMs();
  let paintedFps: number | null = null;
  let lastFrameBytes: number | null = null;
  let lastTelemetryEmitAt = -Infinity;
  let telemetryTimer: ReturnType<typeof setTimeout> | null = null;
  const tiledQueue: PendingTiledEntry[] = [];
  const pendingFullEntries = new Map<number, PendingFullEntry>();
  const pendingCleanups = new Set<() => void>();

  const h264Decoder = createH264CanvasDecoder({
    onDecodedFrame: ({ videoFrame, seq, width, height, startedAt, byteLength }) => {
      const srcW = videoFrame.displayWidth || videoFrame.codedWidth || width;
      const srcH = videoFrame.displayHeight || videoFrame.codedHeight || height;
      const smooth = srcW > 0 && srcH > 0 && (srcW !== width || srcH !== height);
      if (drawFullToCanvas(seq, { source: videoFrame, width, height, smooth })) {
        paintedFrames += 1;
        paintedWindowCount += 1;
        recordFrameTelemetry(Math.max(0, nowMs() - startedAt), byteLength);
      }
    },
    onDroppedFrame: () => {
      droppedFrames += 1;
      scheduleTelemetry();
    },
    onFallback: (reason) => {
      deps.onH264Fallback?.(reason);
    },
    ...(deps.h264StallTimeoutMs !== undefined ? { stallTimeoutMs: deps.h264StallTimeoutMs } : {}),
  });

  const flushTelemetry = () => {
    telemetryTimer = null;
    if (!alive || !deps.onTelemetry) return;
    const now = nowMs();
    lastTelemetryEmitAt = now;
    const paintedElapsedSec = (now - paintedWindowStartAt) / 1000;
    if (paintedElapsedSec >= 0.25) {
      paintedFps = Math.round(paintedWindowCount / paintedElapsedSec);
      paintedWindowCount = 0;
      paintedWindowStartAt = now;
    }
    deps.onTelemetry({
      decodeMs: ewmaDecodeMs === null ? null : Math.round(ewmaDecodeMs * 10) / 10,
      droppedFrames,
      frameBytes: lastFrameBytes,
      paintedFrames,
      paintedFps,
    });
  };

  const scheduleTelemetry = () => {
    if (!alive || !deps.onTelemetry) return;
    const elapsed = nowMs() - lastTelemetryEmitAt;
    if (elapsed >= TELEMETRY_THROTTLE_MS) {
      if (telemetryTimer !== null) {
        clearTimeout(telemetryTimer);
        telemetryTimer = null;
      }
      flushTelemetry();
      return;
    }
    if (telemetryTimer === null) {
      telemetryTimer = setTimeout(flushTelemetry, Math.max(0, TELEMETRY_THROTTLE_MS - elapsed));
    }
  };

  const recordFrameTelemetry = (decodeDurationMs: number, frameBytes: number) => {
    ewmaDecodeMs = ewmaDecodeMs === null ? decodeDurationMs : ewmaDecodeMs * 0.8 + decodeDurationMs * 0.2;
    lastFrameBytes = frameBytes;
    scheduleTelemetry();
  };

  const markFirstFrame = (width: number, height: number) => {
    if (!firstFrameFired && width > 0 && height > 0) {
      firstFrameFired = true;
      deps.onFirstFrame();
    }
  };

  const reportFrameDimensions = (frame: DirectVideoFrame) => {
    if (frame.width <= 0 || frame.height <= 0 || frame.seq < latestDrawnSeq) return;
    if (lastReportedW !== frame.width || lastReportedH !== frame.height) {
      lastReportedW = frame.width;
      lastReportedH = frame.height;
      deps.onDimensions({ width: frame.width, height: frame.height });
    }
  };

  const drawFullToCanvas = (seq: number, frame: { readonly source: CanvasImageSource; readonly width: number; readonly height: number; readonly smooth?: boolean }): boolean => {
    if (!alive || seq < latestDrawnSeq) return false;
    const canvas = deps.getCanvas();
    if (!canvas) return false;
    if (!paintFullFrameToCanvas(canvas, frame)) return false;
    latestDrawnSeq = seq;
    markFirstFrame(frame.width, frame.height);
    return true;
  };

  const ackEntryOnce = (entry: AckableEntry, seq: number) => {
    if (entry.shouldAck && !entry.acked) {
      entry.acked = true;
      deps.ackFrame(seq);
    }
  };

  const countTiledWaiting = (exclude?: PendingTiledEntry): number => {
    let count = 0;
    for (const queued of tiledQueue) {
      if (queued !== exclude && queued.decodePromise === null) {
        count += 1;
      }
    }
    return count;
  };

  const maybeFastAckTiled = (entry: PendingTiledEntry) => {
    if (!alive || entry.acked || maxInflight < 4) return;
    const hasUnackedAhead =
      (drainingTiledEntry !== null && drainingTiledEntry !== entry && !drainingTiledEntry.acked) ||
      tiledQueue.some((queued) => queued !== entry && queued.frame.seq < entry.frame.seq && !queued.acked);
    if (hasUnackedAhead) return;
    if (countTiledWaiting(entry) <= fastAckWatermark) {
      ackEntryOnce(entry, entry.frame.seq);
    }
  };

  const startTiledDecode = (entry: PendingTiledEntry) => {
    if (entry.decodePromise) return;
    const { frame } = entry;
    const tiles = frame.tiles ?? [];
    if (tiles.length === 0) return;
    maybeFastAckTiled(entry);
    entry.decodeStartedAt = nowMs();
    const promise = decodeTiledAssets(tiles, pendingCleanups);
    promise.catch(() => {});
    entry.decodePromise = promise;
  };

  const kickTiledDecodes = () => {
    if (!alive) return;
    let activeDecodes = drainingTiledEntry ? 1 : 0;
    for (const queued of tiledQueue) {
      if (queued.decodePromise !== null) {
        activeDecodes += 1;
      }
    }
    const maxConcurrentDecodes = 1 + TILED_DECODE_LOOKAHEAD;
    for (const queued of tiledQueue) {
      if (activeDecodes >= maxConcurrentDecodes) break;
      if (queued.decodePromise !== null) continue;
      if ((queued.frame.tiles?.length ?? 0) === 0) continue;
      if (queued.frame.seq < latestTiledKeyframeSeq || queued.frame.seq < latestDrawnSeq) continue;
      startTiledDecode(queued);
      activeDecodes += 1;
    }
  };

  const pruneTiledQueue = () => {
    while (tiledQueue.length > maxInflight) {
      let skipIdx = -1;
      for (let i = 0; i < tiledQueue.length - 1; i++) {
        const candidate = tiledQueue[i];
        if (!candidate) continue;
        const supersededByFull = latestFullSeq > candidate.frame.seq;
        const hasLaterKeyframe = tiledQueue.slice(i + 1).some((later) => later.isKeyframe);
        if (supersededByFull || hasLaterKeyframe) {
          skipIdx = i;
          break;
        }
      }
      // Never skip tiled deltas unless a following keyframe or newer full frame is queued.
      if (skipIdx < 0) break;
      const [skipped] = tiledQueue.splice(skipIdx, 1);
      if (skipped) {
        droppedFrames += 1;
        scheduleTelemetry();
        ackEntryOnce(skipped, skipped.frame.seq);
        if (skipped.decodePromise) {
          void skipped.decodePromise.then(
            ({ closeAll }) => closeAll(),
            () => {},
          );
        }
      }
    }
    while (tiledQueue.length > MAX_TILED_QUEUE_LEN) {
      const oldest = tiledQueue.shift();
      if (!oldest) break;
      droppedFrames += 1;
      scheduleTelemetry();
      ackEntryOnce(oldest, oldest.frame.seq);
      if (oldest.decodePromise) {
        void oldest.decodePromise.then(
          ({ closeAll }) => closeAll(),
          () => {},
        );
      }
    }
  };

  const drainTiledQueue = async () => {
    if (drainingTiled) return;
    drainingTiled = true;
    try {
      while (alive) {
        const entry = tiledQueue.shift();
        if (!entry) break;
        const { frame } = entry;
        const tiles = frame.tiles ?? [];
        if (tiles.length === 0) {
          ackEntryOnce(entry, frame.seq);
          continue;
        }
        if (frame.seq < latestTiledKeyframeSeq || frame.seq < latestDrawnSeq) {
          droppedFrames += 1;
          scheduleTelemetry();
          ackEntryOnce(entry, frame.seq);
          if (entry.decodePromise) {
            void entry.decodePromise.then(
              ({ closeAll }) => closeAll(),
              () => {},
            );
          }
          continue;
        }
        drainingTiledEntry = entry;
        let closeAll: (() => void) | null = null;
        try {
          if (!entry.decodePromise) {
            startTiledDecode(entry);
          } else {
            // If a lookahead decode deferred ACK only because an earlier frame was un-acked, catch up now if queue <= watermark.
            maybeFastAckTiled(entry);
          }
          kickTiledDecodes();
          const decoded = await entry.decodePromise!;
          closeAll = decoded.closeAll;
          if (
            alive &&
            frame.seq >= latestTiledKeyframeSeq &&
            frame.seq >= latestDrawnSeq &&
            decoded.assets.length > 0
          ) {
            const canvas = deps.getCanvas();
            if (
              canvas &&
              paintTiledFrameToCanvas(canvas, {
                width: frame.width,
                height: frame.height,
                assets: decoded.assets,
              })
            ) {
              latestDrawnSeq = Math.max(latestDrawnSeq, frame.seq);
              markFirstFrame(frame.width, frame.height);
              paintedFrames += 1;
              paintedWindowCount += 1;
              const tileBytes = tiles.reduce((sum, tile) => sum + tile.bytes.byteLength, 0);
              recordFrameTelemetry(
                Math.max(0, nowMs() - (entry.decodeStartedAt ?? entry.enqueuedAt)),
                tileBytes > 0 ? tileBytes : frame.bytes.byteLength,
              );
            }
          }
        } catch {
          // Drop malformed/un-decodable tiled frame and keep pipeline healthy
        } finally {
          drainingTiledEntry = null;
          closeAll?.();
          ackEntryOnce(entry, frame.seq);
        }
      }
    } finally {
      drainingTiledEntry = null;
      drainingTiled = false;
      if (alive && tiledQueue.length > 0) {
        void drainTiledQueue();
      }
    }
  };

  const enqueueTiled = (frame: DirectVideoFrame, shouldAck: boolean) => {
    const tiles = frame.tiles ?? [];
    const flags = frame.flags ?? 0;
    const isKeyframe = (flags & TILE_FLAG_KEYFRAME) !== 0;
    const isSettle = (flags & TILE_FLAG_LOSSLESS_SETTLE) !== 0;
    if (isKeyframe && frame.seq > latestTiledKeyframeSeq) {
      latestTiledKeyframeSeq = frame.seq;
    }

    const entry: PendingTiledEntry = {
      frame,
      isKeyframe,
      enqueuedAt: nowMs(),
      shouldAck,
      acked: false,
      decodeStartedAt: null,
      decodePromise: null,
    };

    // Lossless-settle frames must be ACKed immediately on receipt so they never hold the host window.
    // Note: host ACKs are cumulative (fetch_max), so ACKing a settle frame on receipt implicitly ACKs any earlier still-queued frames.
    if (isSettle) {
      ackEntryOnce(entry, frame.seq);
    }

    if (tiles.length === 0) {
      if (tiledQueue.length === 0 && !drainingTiled) {
        ackEntryOnce(entry, frame.seq);
        return;
      }
      tiledQueue.push(entry);
      pruneTiledQueue();
      void drainTiledQueue();
      return;
    }

    tiledQueue.push(entry);
    pruneTiledQueue();
    void drainTiledQueue();
    kickTiledDecodes();
  };

  const enqueueFull = (frame: DirectVideoFrame, shouldAck: boolean) => {
    if (pendingFullEntries.size >= maxInflight * 2) {
      droppedFrames += 1;
      scheduleTelemetry();
      if (shouldAck) deps.ackFrame(frame.seq);
      return;
    }
    if (frame.seq > latestFullSeq) {
      latestFullSeq = frame.seq;
    }
    const startedAt = nowMs();
    const entry: PendingFullEntry = { seq: frame.seq, skipDraw: false, shouldAck, acked: false };
    pendingFullEntries.set(frame.seq, entry);
    if (pendingFullEntries.size > maxInflight) {
      for (const existing of pendingFullEntries.values()) {
        if (existing.seq < latestFullSeq && !existing.skipDraw) {
          existing.skipDraw = true;
          droppedFrames += 1;
          scheduleTelemetry();
          ackEntryOnce(existing, existing.seq);
        }
      }
    }

    const queuedBeforeThis = pendingFullEntries.size - 1;
    if (alive && maxInflight >= 4 && queuedBeforeThis <= fastAckWatermark) {
      ackEntryOnce(entry, frame.seq);
    }

    const mime = frame.codec === "png" ? "image/png" : "image/jpeg";
    void decodeImageAsset(frame.bytes, mime, pendingCleanups)
      .then((asset) => {
        if (!asset) return;
        try {
          if (!entry.skipDraw) {
            const targetW = frame.width || asset.width;
            const targetH = frame.height || asset.height;
            const smooth = asset.width > 0 && asset.height > 0 && (asset.width !== targetW || asset.height !== targetH);
            if (drawFullToCanvas(frame.seq, { source: asset.source, width: targetW, height: targetH, smooth })) {
              paintedFrames += 1;
              paintedWindowCount += 1;
              recordFrameTelemetry(Math.max(0, nowMs() - startedAt), frame.bytes.byteLength);
            }
          }
        } finally {
          asset.close();
        }
      })
      .catch(() => {
        // Drop decode failure and continue
      })
      .finally(() => {
        pendingFullEntries.delete(frame.seq);
        ackEntryOnce(entry, frame.seq);
      });
  };

  const enqueueH264 = (frame: DirectVideoFrame, shouldAck: boolean) => {
    if (frame.seq > latestFullSeq) {
      latestFullSeq = frame.seq;
    }
    const entry: AckableEntry = { shouldAck, acked: false };
    if (alive && maxInflight >= 4 && h264Decoder.pendingCount() <= fastAckWatermark) {
      ackEntryOnce(entry, frame.seq);
    }
    h264Decoder.enqueue({
      seq: frame.seq,
      width: frame.width,
      height: frame.height,
      flags: frame.flags ?? 0,
      bytes: frame.bytes,
      startedAt: nowMs(),
      onSettled: () => ackEntryOnce(entry, frame.seq),
    });
  };

  return {
    enqueue(frame, shouldAck) {
      if (!alive) return;
      reportFrameDimensions(frame);
      if (frame.codec === "h264") {
        enqueueH264(frame, shouldAck);
      } else if (frame.codec === "tiled") {
        enqueueTiled(frame, shouldAck);
      } else {
        enqueueFull(frame, shouldAck);
      }
    },
    dispose() {
      alive = false;
      h264Decoder.dispose();
      if (telemetryTimer !== null) {
        clearTimeout(telemetryTimer);
        telemetryTimer = null;
      }
      for (const fn of [...pendingCleanups]) fn();
      pendingCleanups.clear();
      pendingFullEntries.clear();
      for (const entry of tiledQueue.splice(0)) {
        if (entry.decodePromise) {
          void entry.decodePromise.then(
            ({ closeAll }) => closeAll(),
            () => {},
          );
        }
      }
    },
  };
}
