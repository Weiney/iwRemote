import { H264_FLAG_KEYFRAME } from "@iwr/protocol";
import {
  DEFAULT_AVC_BASELINE_CODEC,
  extractAvcCodecFromAnnexB,
  isWebCodecsH264Available,
  probeH264DecoderSupport,
  resolveSupportedH264Config,
  type DecodedH264FrameEvent,
  type H264CanvasDecoder,
  type H264CanvasDecoderCallbacks,
  type H264EnqueueInput,
  type H264FallbackReason,
} from "./h264AnnexB";

export {
  DEFAULT_AVC_BASELINE_CODEC,
  extractAvcCodecFromAnnexB,
  isWebCodecsH264Available,
  probeH264DecoderSupport,
  type DecodedH264FrameEvent,
  type H264CanvasDecoder,
  type H264CanvasDecoderCallbacks,
  type H264EnqueueInput,
  type H264FallbackReason,
};

const MAX_PENDING_H264_CHUNKS = 24;
const MAX_OP_CHAIN_QUEUE = 12;
const DEFAULT_H264_STALL_TIMEOUT_MS = 1_500;
const MAX_CONSECUTIVE_H264_ERRORS = 2;

interface PendingChunkMeta {
  readonly timestampUs: number;
  readonly seq: number;
  readonly width: number;
  readonly height: number;
  readonly startedAt: number;
  readonly byteLength: number;
  readonly onSettled: () => void;
}

interface PendingPaintFrame {
  readonly videoFrame: VideoFrame;
  readonly seq: number;
  readonly width: number;
  readonly height: number;
  readonly startedAt: number;
  readonly byteLength: number;
  readonly meta: PendingChunkMeta | undefined;
}

function closeVideoFrameSafe(frame: VideoFrame): void {
  try {
    frame.close();
  } catch {
    // Ignore duplicate close errors
  }
}

/** Create a stateful WebCodecs H.264 Annex-B decoder that closes every `VideoFrame` in `finally` and coalesces paints into rAF. */
export function createH264CanvasDecoder(callbacks: H264CanvasDecoderCallbacks): H264CanvasDecoder {
  const stallTimeoutMs = Math.max(50, callbacks.stallTimeoutMs ?? DEFAULT_H264_STALL_TIMEOUT_MS);
  let disposed = false;
  let fallbackTriggered = false;
  let consecutiveErrors = 0;
  let externalEpoch = 0;
  let decoderGen = 0;
  let decoder: VideoDecoder | null = null;
  let configuredCodec = "";
  let configuredW = 0;
  let configuredH = 0;
  let awaitingKeyframe = true;
  let fedKeyframeToCurrentGen = false;
  let overloadAwaitingKeyframe = false;
  let latestEnqueuedKeyframeSeq = 0;
  let queuedInOpChain = 0;
  let nextTimestampUs = 0;
  let stallTimer: ReturnType<typeof setTimeout> | null = null;
  let paintRafId: number | null = null;
  let pendingPaint: PendingPaintFrame | null = null;
  let opChain: Promise<void> = Promise.resolve();
  const pendingChunks = new Map<number, PendingChunkMeta>();

  const clearStallTimer = () => {
    if (stallTimer !== null) {
      clearTimeout(stallTimer);
      stallTimer = null;
    }
  };

  const armStallTimer = () => {
    if (
      disposed ||
      fallbackTriggered ||
      stallTimer !== null ||
      !fedKeyframeToCurrentGen ||
      pendingChunks.size === 0 ||
      !decoder ||
      decoder.state !== "configured"
    ) {
      return;
    }
    stallTimer = setTimeout(() => {
      stallTimer = null;
      if (
        disposed ||
        fallbackTriggered ||
        !fedKeyframeToCurrentGen ||
        pendingChunks.size === 0 ||
        !decoder ||
        decoder.state !== "configured"
      ) {
        return;
      }
      triggerFallback("decode-stall");
    }, stallTimeoutMs);
  };

  const discardPendingPaint = () => {
    if (paintRafId !== null) {
      if (typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(paintRafId);
      }
      paintRafId = null;
    }
    if (pendingPaint !== null) {
      const item = pendingPaint;
      pendingPaint = null;
      closeVideoFrameSafe(item.videoFrame);
      item.meta?.onSettled();
    }
  };

  const flushPendingPaint = () => {
    paintRafId = null;
    const item = pendingPaint;
    pendingPaint = null;
    if (!item) return;
    try {
      if (!disposed) {
        callbacks.onDecodedFrame({
          videoFrame: item.videoFrame,
          seq: item.seq,
          width: item.width,
          height: item.height,
          startedAt: item.startedAt,
          byteLength: item.byteLength,
        });
      }
    } catch (err) {
      callbacks.onError?.(err);
    } finally {
      closeVideoFrameSafe(item.videoFrame);
      item.meta?.onSettled();
    }
  };

  const schedulePaintFrame = (item: PendingPaintFrame) => {
    if (typeof requestAnimationFrame !== "function") {
      try {
        callbacks.onDecodedFrame({
          videoFrame: item.videoFrame,
          seq: item.seq,
          width: item.width,
          height: item.height,
          startedAt: item.startedAt,
          byteLength: item.byteLength,
        });
      } catch (err) {
        callbacks.onError?.(err);
      } finally {
        closeVideoFrameSafe(item.videoFrame);
        item.meta?.onSettled();
      }
      return;
    }

    if (pendingPaint !== null) {
      const superseded = pendingPaint;
      pendingPaint = null;
      closeVideoFrameSafe(superseded.videoFrame);
      callbacks.onDroppedFrame?.();
      superseded.meta?.onSettled();
    }
    pendingPaint = item;
    if (paintRafId === null) {
      paintRafId = requestAnimationFrame(flushPendingPaint);
    }
  };

  const settleAllPending = () => {
    const items = [...pendingChunks.values()];
    pendingChunks.clear();
    for (const item of items) item.onSettled();
  };

  const takePendingMeta = (timestampUs: number | null | undefined): PendingChunkMeta | undefined => {
    const key =
      typeof timestampUs === "number" && pendingChunks.has(timestampUs)
        ? timestampUs
        : pendingChunks.keys().next().value;
    if (key === undefined) return undefined;
    const found = pendingChunks.get(key);
    pendingChunks.delete(key);
    return found;
  };

  const resetInternal = () => {
    clearStallTimer();
    discardPendingPaint();
    decoderGen += 1;
    awaitingKeyframe = true;
    fedKeyframeToCurrentGen = false;
    configuredCodec = "";
    configuredW = 0;
    configuredH = 0;
    const prev = decoder;
    decoder = null;
    if (prev) {
      try {
        if (prev.state !== "closed") prev.close();
      } catch {
        // Ignore close errors on broken/closed decoder
      }
    }
    settleAllPending();
  };

  const triggerFallback = (reason: H264FallbackReason) => {
    if (disposed || fallbackTriggered) return;
    fallbackTriggered = true;
    resetInternal();
    callbacks.onFallback?.(reason);
  };

  const handleDecodeFailure = (err: unknown) => {
    consecutiveErrors += 1;
    resetInternal();
    callbacks.onError?.(err);
    if (consecutiveErrors >= MAX_CONSECUTIVE_H264_ERRORS) {
      triggerFallback("decode-error");
    }
  };

  const createDecoderForGen = (gen: number): VideoDecoder =>
    new VideoDecoder({
      output: (videoFrame) => {
        if (disposed || gen !== decoderGen) {
          closeVideoFrameSafe(videoFrame);
          return;
        }
        consecutiveErrors = 0;
        clearStallTimer();
        const meta = takePendingMeta(videoFrame.timestamp);
        const width = meta?.width || videoFrame.displayWidth || videoFrame.codedWidth;
        const height = meta?.height || videoFrame.displayHeight || videoFrame.codedHeight;
        if (!disposed && !fallbackTriggered && gen === decoderGen && pendingChunks.size > 0) {
          armStallTimer();
        }
        schedulePaintFrame({
          videoFrame,
          seq: meta?.seq ?? 0,
          width,
          height,
          startedAt: meta?.startedAt ?? 0,
          byteLength: meta?.byteLength ?? 0,
          meta,
        });
      },
      error: (err) => {
        if (disposed || gen !== decoderGen) return;
        handleDecodeFailure(err);
      },
    });

  const processChunk = async (input: H264EnqueueInput, enqueueEpoch: number): Promise<void> => {
    let countedInOpChain = true;
    const leaveOpChain = () => {
      if (countedInOpChain) {
        countedInOpChain = false;
        queuedInOpChain = Math.max(0, queuedInOpChain - 1);
      }
    };

    try {
      if (disposed || enqueueEpoch !== externalEpoch) {
        leaveOpChain();
        input.onSettled();
        return;
      }
      if (fallbackTriggered) {
        leaveOpChain();
        callbacks.onDroppedFrame?.();
        input.onSettled();
        return;
      }
      if (!isWebCodecsH264Available() || input.width <= 0 || input.height <= 0) {
        leaveOpChain();
        callbacks.onDroppedFrame?.();
        input.onSettled();
        return;
      }

      const isKey = (input.flags & H264_FLAG_KEYFRAME) !== 0;
      if (input.seq < latestEnqueuedKeyframeSeq) {
        leaveOpChain();
        callbacks.onDroppedFrame?.();
        input.onSettled();
        return;
      }
      if (decoder !== null && (input.width !== configuredW || input.height !== configuredH)) {
        resetInternal();
      }
      if (!isKey && (awaitingKeyframe || decoder === null || decoder.state !== "configured")) {
        leaveOpChain();
        callbacks.onDroppedFrame?.();
        input.onSettled();
        return;
      }

      if (isKey) {
        const codec = extractAvcCodecFromAnnexB(input.bytes) ?? DEFAULT_AVC_BASELINE_CODEC;
        if (!decoder || decoder.state !== "configured" || codec !== configuredCodec) {
          const activeGen = decoderGen;
          const supportedCfg = await resolveSupportedH264Config(codec, input.width, input.height);
          if (
            disposed ||
            fallbackTriggered ||
            enqueueEpoch !== externalEpoch ||
            activeGen !== decoderGen ||
            !supportedCfg
          ) {
            leaveOpChain();
            if (
              !disposed &&
              !fallbackTriggered &&
              enqueueEpoch === externalEpoch &&
              activeGen === decoderGen
            ) {
              callbacks.onDroppedFrame?.();
              triggerFallback("unsupported-config");
            }
            input.onSettled();
            return;
          }
          if (!decoder || decoder.state === "closed") decoder = createDecoderForGen(activeGen);
          try {
            decoder.configure(supportedCfg);
            configuredCodec = codec;
            configuredW = input.width;
            configuredH = input.height;
          } catch (err) {
            leaveOpChain();
            callbacks.onDroppedFrame?.();
            handleDecodeFailure(err);
            input.onSettled();
            return;
          }
        }
      }

      if (
        !decoder ||
        decoder.state !== "configured" ||
        (pendingChunks.size >= MAX_PENDING_H264_CHUNKS && !isKey)
      ) {
        if (!isKey && pendingChunks.size >= MAX_PENDING_H264_CHUNKS) {
          awaitingKeyframe = true;
        }
        leaveOpChain();
        callbacks.onDroppedFrame?.();
        input.onSettled();
        return;
      }

      const timestampUs = (nextTimestampUs += 16_667);
      pendingChunks.set(timestampUs, {
        timestampUs,
        seq: input.seq,
        width: input.width,
        height: input.height,
        startedAt: input.startedAt,
        byteLength: input.bytes.byteLength,
        onSettled: input.onSettled,
      });
      leaveOpChain();

      try {
        decoder.decode(
          new EncodedVideoChunk({
            type: isKey ? "key" : "delta",
            timestamp: timestampUs,
            data: input.bytes,
          }),
        );
        if (isKey) {
          awaitingKeyframe = false;
          fedKeyframeToCurrentGen = true;
        }
        armStallTimer();
      } catch (err) {
        pendingChunks.delete(timestampUs);
        callbacks.onDroppedFrame?.();
        handleDecodeFailure(err);
        input.onSettled();
      }
    } finally {
      leaveOpChain();
    }
  };

  return {
    enqueue(input) {
      if (disposed) {
        input.onSettled();
        return;
      }
      if (fallbackTriggered) {
        callbacks.onDroppedFrame?.();
        input.onSettled();
        return;
      }
      const isKey = (input.flags & H264_FLAG_KEYFRAME) !== 0;
      if (isKey) {
        overloadAwaitingKeyframe = false;
        if (input.seq > latestEnqueuedKeyframeSeq) {
          latestEnqueuedKeyframeSeq = input.seq;
        }
      } else if (overloadAwaitingKeyframe || queuedInOpChain >= MAX_OP_CHAIN_QUEUE) {
        overloadAwaitingKeyframe = true;
        callbacks.onDroppedFrame?.();
        input.onSettled();
        return;
      }
      const enqueueEpoch = externalEpoch;
      queuedInOpChain += 1;
      opChain = opChain.then(
        () => processChunk(input, enqueueEpoch),
        () => processChunk(input, enqueueEpoch),
      );
    },
    pendingCount: () =>
      queuedInOpChain + pendingChunks.size + (decoder?.decodeQueueSize ?? 0) + (pendingPaint ? 1 : 0),
    reset() {
      if (disposed) return;
      fallbackTriggered = false;
      consecutiveErrors = 0;
      overloadAwaitingKeyframe = false;
      latestEnqueuedKeyframeSeq = 0;
      externalEpoch += 1;
      resetInternal();
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      overloadAwaitingKeyframe = false;
      latestEnqueuedKeyframeSeq = 0;
      externalEpoch += 1;
      resetInternal();
    },
  };
}
