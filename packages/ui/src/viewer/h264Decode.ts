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
};

const MAX_PENDING_H264_CHUNKS = 24;

interface PendingChunkMeta {
  readonly timestampUs: number;
  readonly seq: number;
  readonly width: number;
  readonly height: number;
  readonly startedAt: number;
  readonly byteLength: number;
  readonly onSettled: () => void;
}

/** Create a stateful WebCodecs H.264 Annex-B decoder that closes every `VideoFrame` in `finally`. */
export function createH264CanvasDecoder(callbacks: H264CanvasDecoderCallbacks): H264CanvasDecoder {
  let disposed = false;
  let externalEpoch = 0;
  let decoderGen = 0;
  let decoder: VideoDecoder | null = null;
  let configuredCodec = "";
  let configuredW = 0;
  let configuredH = 0;
  let awaitingKeyframe = true;
  let nextTimestampUs = 0;
  let opChain: Promise<void> = Promise.resolve();
  const pendingChunks = new Map<number, PendingChunkMeta>();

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
    decoderGen += 1;
    awaitingKeyframe = true;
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

  const createDecoderForGen = (gen: number): VideoDecoder =>
    new VideoDecoder({
      output: (videoFrame) => {
        let meta: PendingChunkMeta | undefined;
        try {
          if (disposed || gen !== decoderGen) return;
          meta = takePendingMeta(videoFrame.timestamp);
          const width = meta?.width || videoFrame.displayWidth || videoFrame.codedWidth;
          const height = meta?.height || videoFrame.displayHeight || videoFrame.codedHeight;
          callbacks.onDecodedFrame({
            videoFrame,
            seq: meta?.seq ?? 0,
            width,
            height,
            startedAt: meta?.startedAt ?? 0,
            byteLength: meta?.byteLength ?? 0,
          });
        } finally {
          try {
            videoFrame.close();
          } catch {
            // Ignore duplicate close errors
          }
          meta?.onSettled();
        }
      },
      error: (err) => {
        if (disposed || gen !== decoderGen) return;
        resetInternal();
        callbacks.onError?.(err);
      },
    });

  const processChunk = async (input: H264EnqueueInput, enqueueEpoch: number): Promise<void> => {
    if (disposed || enqueueEpoch !== externalEpoch) {
      input.onSettled();
      return;
    }
    if (!isWebCodecsH264Available() || input.width <= 0 || input.height <= 0) {
      callbacks.onDroppedFrame?.();
      input.onSettled();
      return;
    }

    const isKey = (input.flags & H264_FLAG_KEYFRAME) !== 0;
    if (decoder !== null && (input.width !== configuredW || input.height !== configuredH)) {
      resetInternal();
    }
    if (!isKey && (awaitingKeyframe || decoder === null || decoder.state !== "configured")) {
      callbacks.onDroppedFrame?.();
      input.onSettled();
      return;
    }

    if (isKey) {
      const codec = extractAvcCodecFromAnnexB(input.bytes) ?? DEFAULT_AVC_BASELINE_CODEC;
      if (!decoder || decoder.state !== "configured" || codec !== configuredCodec) {
        const activeGen = decoderGen;
        const supportedCfg = await resolveSupportedH264Config(codec, input.width, input.height);
        if (disposed || enqueueEpoch !== externalEpoch || activeGen !== decoderGen || !supportedCfg) {
          if (!disposed && enqueueEpoch === externalEpoch && activeGen === decoderGen) {
            callbacks.onDroppedFrame?.();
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
          resetInternal();
          callbacks.onDroppedFrame?.();
          callbacks.onError?.(err);
          input.onSettled();
          return;
        }
      }
    }

    if (!decoder || decoder.state !== "configured" || (pendingChunks.size >= MAX_PENDING_H264_CHUNKS && !isKey)) {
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

    try {
      decoder.decode(new EncodedVideoChunk({ type: isKey ? "key" : "delta", timestamp: timestampUs, data: input.bytes }));
      awaitingKeyframe = false;
    } catch (err) {
      pendingChunks.delete(timestampUs);
      resetInternal();
      callbacks.onDroppedFrame?.();
      callbacks.onError?.(err);
      input.onSettled();
    }
  };

  return {
    enqueue(input) {
      if (disposed) {
        input.onSettled();
        return;
      }
      const enqueueEpoch = externalEpoch;
      opChain = opChain.then(
        () => processChunk(input, enqueueEpoch),
        () => processChunk(input, enqueueEpoch),
      );
    },
    pendingCount: () => pendingChunks.size + (decoder?.decodeQueueSize ?? 0),
    reset() {
      if (disposed) return;
      externalEpoch += 1;
      resetInternal();
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      externalEpoch += 1;
      resetInternal();
    },
  };
}
