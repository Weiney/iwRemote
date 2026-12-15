import {
  CHAN_CLIPBOARD_IMAGE,
  CLIPBOARD_IMAGE_MAX_BYTES,
  CLIPBOARD_IMAGE_SLICE_BYTES,
  encodeClipboardImageChunk,
  type ClipboardImagePayload,
  type ControlMsg,
} from "@iwr/protocol";

const CLIPBOARD_IMAGE_TIMEOUT_MS = 15_000;
const CLIPBOARD_IMAGE_HIGH_WATER = 64 * 1024;
const CLIPBOARD_IMAGE_LOW_WATER = 16 * 1024;
const MAX_PENDING_CLIPBOARD_IMAGES = 2;

export interface PendingClipboardImage {
  settled: boolean;
  readonly resolve: () => void;
  readonly reject: (err: Error) => void;
  readonly timer: ReturnType<typeof setTimeout>;
  onAbort?: (() => void) | undefined;
}

export interface ClipboardImageTransport {
  readonly isConnected: () => boolean;
  readonly getBufferedAmount: () => number | null;
  readonly sendControl: (msg: ControlMsg) => void;
  readonly sendChannel: (channel: number, payload: Uint8Array) => void;
  readonly pending: Map<string, PendingClipboardImage>;
  nextId(): string;
}

function waitForDrain(transport: ClipboardImageTransport, entry: PendingClipboardImage): Promise<void> {
  return new Promise<void>((resolve) => {
    let done = false;
    let pollTimer: ReturnType<typeof setTimeout> | null = null;
    const finish = () => {
      if (done) return;
      done = true;
      if (pollTimer !== null) clearTimeout(pollTimer);
      entry.onAbort = undefined;
      resolve();
    };
    entry.onAbort = finish;
    const check = () => {
      const buffered = transport.getBufferedAmount();
      if (entry.settled || !transport.isConnected() || buffered === null || buffered <= CLIPBOARD_IMAGE_LOW_WATER) {
        finish();
        return;
      }
      pollTimer = setTimeout(check, 15);
    };
    pollTimer = setTimeout(check, 15);
  });
}

async function streamChunks(
  transport: ClipboardImageTransport,
  entry: PendingClipboardImage,
  payload: { readonly id: string; readonly bytes: Uint8Array; readonly totalChunks: number },
): Promise<void> {
  let chunksSinceYield = 0;
  try {
    for (let chunkIndex = 0; chunkIndex < payload.totalChunks; chunkIndex += 1) {
      while (!entry.settled && transport.isConnected()) {
        const buffered = transport.getBufferedAmount();
        if (buffered === null || buffered <= CLIPBOARD_IMAGE_HIGH_WATER) break;
        await waitForDrain(transport, entry);
      }
      if (entry.settled) return;
      if (!transport.isConnected()) {
        entry.reject(new Error("peer_not_connected"));
        return;
      }
      const start = chunkIndex * CLIPBOARD_IMAGE_SLICE_BYTES;
      const slice = payload.bytes.subarray(start, Math.min(payload.bytes.byteLength, start + CLIPBOARD_IMAGE_SLICE_BYTES));
      transport.sendChannel(
        CHAN_CLIPBOARD_IMAGE,
        encodeClipboardImageChunk({ id: payload.id, chunkIndex, totalChunks: payload.totalChunks }, slice),
      );
      if (chunkIndex + 1 < payload.totalChunks && ++chunksSinceYield >= 2) {
        chunksSinceYield = 0;
        await new Promise<void>((r) => setTimeout(r, 0));
      }
    }
  } catch (err) {
    if (!entry.settled) entry.reject(err instanceof Error ? err : new Error(String(err)));
  }
}

export function sendClipboardImageViaTransport(
  transport: ClipboardImageTransport,
  image: ClipboardImagePayload,
): Promise<void> {
  if (!transport.isConnected()) return Promise.reject(new Error("peer_not_connected"));
  if (transport.pending.size >= MAX_PENDING_CLIPBOARD_IMAGES) {
    return Promise.reject(new Error("Too many concurrent clipboard image transfers"));
  }
  if (image.mime !== "image/png" && image.mime !== "image/jpeg") {
    return Promise.reject(new Error(`Unsupported clipboard image MIME type: ${String(image.mime)}`));
  }
  const totalBytes = image.bytes.byteLength;
  if (totalBytes < 1 || totalBytes > CLIPBOARD_IMAGE_MAX_BYTES) {
    return Promise.reject(new Error(`Clipboard image byteLength must be 1..${CLIPBOARD_IMAGE_MAX_BYTES}, got ${totalBytes}`));
  }
  const totalChunks = Math.ceil(totalBytes / CLIPBOARD_IMAGE_SLICE_BYTES);
  const id = transport.nextId();
  return new Promise<void>((resolve, reject) => {
    const settle = (err?: Error) => {
      if (entry.settled) return;
      entry.settled = true;
      clearTimeout(entry.timer);
      transport.pending.delete(id);
      entry.onAbort?.();
      if (err) reject(err);
      else resolve();
    };
    const entry: PendingClipboardImage = {
      settled: false,
      resolve: () => settle(),
      reject: (err) => settle(err),
      timer: setTimeout(() => settle(new Error("clipboard_image_timeout")), CLIPBOARD_IMAGE_TIMEOUT_MS),
    };
    transport.pending.set(id, entry);
    transport.sendControl({ t: "clipboard-image-start", id, mime: image.mime, totalBytes, totalChunks });
    void streamChunks(transport, entry, { id, bytes: image.bytes, totalChunks });
  });
}
