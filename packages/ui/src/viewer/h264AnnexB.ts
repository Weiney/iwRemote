export const DEFAULT_AVC_BASELINE_CODEC = "avc1.42e01f";

export interface DecodedH264FrameEvent {
  readonly videoFrame: VideoFrame;
  readonly seq: number;
  readonly width: number;
  readonly height: number;
  readonly startedAt: number;
  readonly byteLength: number;
}

export type H264FallbackReason = "unsupported-config" | "decode-error" | "decode-stall";

export interface H264CanvasDecoderCallbacks {
  readonly onDecodedFrame: (event: DecodedH264FrameEvent) => void;
  readonly onDroppedFrame?: () => void;
  readonly onError?: (error: unknown) => void;
  readonly onFallback?: (reason: H264FallbackReason) => void;
  readonly stallTimeoutMs?: number;
}

export interface H264EnqueueInput {
  readonly seq: number;
  readonly width: number;
  readonly height: number;
  readonly flags: number;
  readonly bytes: Uint8Array;
  readonly startedAt: number;
  readonly onSettled: () => void;
}

export interface H264CanvasDecoder {
  enqueue(input: H264EnqueueInput): void;
  pendingCount(): number;
  reset(): void;
  dispose(): void;
}

function hexByte(value: number): string {
  return (value & 0xff).toString(16).padStart(2, "0");
}

function findStartCode(
  buf: Uint8Array,
  from: number,
): { readonly pos: number; readonly len: number } | null {
  const limit = buf.byteLength;
  for (let i = from; i + 3 <= limit; i++) {
    if (buf[i] !== 0 || buf[i + 1] !== 0) continue;
    if (buf[i + 2] === 1) return { pos: i, len: 3 };
    if (i + 4 <= limit && buf[i + 2] === 0 && buf[i + 3] === 1) return { pos: i, len: 4 };
  }
  return null;
}

function readSpsProfileBytes(nal: Uint8Array): readonly [number, number, number] | null {
  const out: number[] = [];
  let zeros = (nal[0] ?? 1) === 0 ? 1 : 0;
  for (let i = 1; i < nal.byteLength && out.length < 3; i++) {
    const b = nal[i];
    if (b === undefined) break;
    if (zeros >= 2 && b === 0x03) {
      zeros = 0;
      continue;
    }
    out.push(b);
    zeros = b === 0 ? zeros + 1 : 0;
  }
  if (out.length < 3) return null;
  return [out[0] ?? 0, out[1] ?? 0, out[2] ?? 0];
}

/** Extract `avc1.PPCCLL` codec identifier from the first SPS NALU (type 7) in an Annex-B buffer. */
export function extractAvcCodecFromAnnexB(annexB: Uint8Array): string | null {
  let start = findStartCode(annexB, 0);
  while (start !== null) {
    const nalStart = start.pos + start.len;
    const next = findStartCode(annexB, nalStart);
    const nalEnd = next ? next.pos : annexB.byteLength;
    if (nalEnd > nalStart) {
      const header = annexB[nalStart] ?? 0;
      if ((header & 0x1f) === 7) {
        const spsBytes = readSpsProfileBytes(annexB.subarray(nalStart, nalEnd));
        if (spsBytes) {
          return `avc1.${hexByte(spsBytes[0])}${hexByte(spsBytes[1])}${hexByte(spsBytes[2])}`;
        }
      }
    }
    start = next;
  }
  return null;
}

/** Synchronous check whether WebCodecs `VideoDecoder` and `EncodedVideoChunk` globals exist. */
export function isWebCodecsH264Available(): boolean {
  return typeof VideoDecoder === "function" && typeof EncodedVideoChunk === "function";
}

export async function resolveSupportedH264Config(
  codec: string,
  width?: number,
  height?: number,
): Promise<VideoDecoderConfig | null> {
  if (!isWebCodecsH264Available() || typeof VideoDecoder.isConfigSupported !== "function") {
    return null;
  }
  const dims =
    width !== undefined && width > 0 && height !== undefined && height > 0
      ? { codedWidth: width, codedHeight: height }
      : {};
  const candidates: readonly VideoDecoderConfig[] = [
    { codec, ...dims, optimizeForLatency: true },
    { codec, ...dims },
  ];
  for (const candidate of candidates) {
    try {
      const support = await VideoDecoder.isConfigSupported(candidate);
      if (support.supported === true) {
        return support.config ?? candidate;
      }
    } catch {
      // Fall through to plain config candidate
    }
  }
  return null;
}

/** Probe WebCodecs H.264 decoder capability via `VideoDecoder.isConfigSupported`. */
export async function probeH264DecoderSupport(
  codec = DEFAULT_AVC_BASELINE_CODEC,
): Promise<boolean> {
  return (await resolveSupportedH264Config(codec)) !== null;
}
