import {
  TILE_FLAG_LOSSLESS_SETTLE,
  VIDEO_CODEC_H264,
  VIDEO_CODEC_PNG,
  VIDEO_CODEC_TILED,
  decodeFileChunk,
  decodeH264VideoPayload,
  decodeScreenshotChunk,
  decodeTerminalData,
  decodeTiledVideoPayload,
  decodeVideoFrame,
  type DirectVideoFrame,
  type FileChunkHeader,
  type ScreenshotChunkHeader,
  type TerminalDataHeader,
} from "@iwr/protocol";

const utf8Dec = new TextDecoder("utf-8", { fatal: true });

export type VideoParseOutcome =
  | {
      readonly ok: true;
      readonly frame: DirectVideoFrame;
      readonly codecLabel: string;
      readonly countFrame: boolean;
    }
  | {
      readonly ok: false;
      readonly ackSeq: number | null;
      readonly error: unknown;
    };

export type ScreenshotParseOutcome =
  | { readonly ok: true; readonly header: ScreenshotChunkHeader; readonly bytes: Uint8Array }
  | { readonly ok: false; readonly error: unknown };

export type TerminalParseOutcome =
  | { readonly ok: true; readonly header: TerminalDataHeader; readonly bytes: Uint8Array }
  | { readonly ok: false; readonly error: unknown };

export type FileChunkParseOutcome =
  | { readonly ok: true; readonly header: FileChunkHeader; readonly bytes: Uint8Array }
  | { readonly ok: false; readonly transferId: string | null; readonly error: unknown };

export function parseIncomingVideoFrame(payload: Uint8Array): VideoParseOutcome {
  let decoded: ReturnType<typeof decodeVideoFrame>;
  try {
    decoded = decodeVideoFrame(payload);
  } catch (error) {
    const ackSeq =
      payload.byteLength >= 5
        ? new DataView(payload.buffer, payload.byteOffset, 5).getUint32(1, false)
        : null;
    return { ok: false, ackSeq, error };
  }

  const { header, bytes } = decoded;
  if (header.codec === VIDEO_CODEC_H264) {
    let h264: ReturnType<typeof decodeH264VideoPayload>;
    try {
      h264 = decodeH264VideoPayload(bytes);
    } catch (error) {
      return { ok: false, ackSeq: header.frameSeq, error };
    }
    return {
      ok: true,
      frame: {
        codec: "h264",
        seq: header.frameSeq,
        width: header.width,
        height: header.height,
        timestampMs: header.timestampMs,
        bytes: h264.annexB,
        flags: h264.flags,
      },
      codecLabel: "H.264",
      countFrame: true,
    };
  }

  if (header.codec === VIDEO_CODEC_TILED) {
    let tiled: ReturnType<typeof decodeTiledVideoPayload>;
    try {
      tiled = decodeTiledVideoPayload(bytes, header.width, header.height);
    } catch (error) {
      return { ok: false, ackSeq: header.frameSeq, error };
    }
    const isSettle = (tiled.flags & TILE_FLAG_LOSSLESS_SETTLE) !== 0;
    const allPng = tiled.tiles.length > 0 && tiled.tiles.every((t) => t.codec === "png");
    return {
      ok: true,
      frame: {
        codec: "tiled",
        seq: header.frameSeq,
        width: header.width,
        height: header.height,
        timestampMs: header.timestampMs,
        bytes,
        flags: tiled.flags,
        tiles: tiled.tiles,
      },
      codecLabel: isSettle || allPng ? "LOSSLESS" : "JPEG",
      countFrame: tiled.tiles.length > 0 && !isSettle,
    };
  }

  const codec = header.codec === VIDEO_CODEC_PNG ? "png" : "jpeg";
  return {
    ok: true,
    frame: {
      codec,
      seq: header.frameSeq,
      width: header.width,
      height: header.height,
      timestampMs: header.timestampMs,
      bytes,
    },
    codecLabel: codec === "png" ? "PNG" : "JPEG",
    countFrame: true,
  };
}

export function tryDecodeScreenshotChunk(payload: Uint8Array): ScreenshotParseOutcome {
  try {
    const { header, bytes } = decodeScreenshotChunk(payload);
    return { ok: true, header, bytes };
  } catch (error) {
    return { ok: false, error };
  }
}

export function tryDecodeTerminalData(payload: Uint8Array): TerminalParseOutcome {
  try {
    const { header, bytes } = decodeTerminalData(payload);
    return { ok: true, header, bytes };
  } catch (error) {
    return { ok: false, error };
  }
}

function extractFileChunkId(payload: Uint8Array): string | null {
  if (payload.byteLength < 2) return null;
  const idLen = payload[0];
  if (idLen === undefined || idLen === 0 || payload.byteLength < 1 + idLen) {
    return null;
  }
  try {
    return utf8Dec.decode(payload.subarray(1, 1 + idLen));
  } catch {
    return null;
  }
}

export function tryDecodeFileChunk(payload: Uint8Array): FileChunkParseOutcome {
  try {
    const { header, bytes } = decodeFileChunk(payload);
    return { ok: true, header, bytes };
  } catch (error) {
    return {
      ok: false,
      transferId: extractFileChunkId(payload),
      error,
    };
  }
}
