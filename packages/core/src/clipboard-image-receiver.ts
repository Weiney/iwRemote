import {
  CLIPBOARD_IMAGE_MAX_BYTES,
  CLIPBOARD_IMAGE_MAX_CHUNKS,
  CLIPBOARD_IMAGE_SLICE_BYTES,
  decodeClipboardImageChunk,
  type ClipboardImageMime,
  type ClipboardImagePayload,
  type ControlMsg,
} from "@iwr/protocol";

const MAX_INBOUND_CLIPBOARD_IMAGES = 2;
const INBOUND_CLIPBOARD_IMAGE_TIMEOUT_MS = 15_000;

interface ActiveInboundClipboardImage {
  readonly id: string;
  readonly mime: ClipboardImageMime;
  readonly totalBytes: number;
  readonly totalChunks: number;
  readonly slices: Map<number, Uint8Array>;
  receivedBytes: number;
  readonly timer: ReturnType<typeof setTimeout>;
}

export type InboundImageStartResult =
  | { readonly ok: true }
  | { readonly ok: false; readonly id: string; readonly error: string };

export type InboundImageChunkResult =
  | { readonly kind: "incomplete" }
  | { readonly kind: "completed"; readonly id: string; readonly image: ClipboardImagePayload }
  | { readonly kind: "error"; readonly id: string | null; readonly error: string };

export class ClipboardImageReceiver {
  private readonly entries = new Map<string, ActiveInboundClipboardImage>();

  start(
    msg: Extract<ControlMsg, { t: "clipboard-image-start" }>,
    onTimeout?: (id: string) => void,
  ): InboundImageStartResult {
    const { id, mime, totalBytes, totalChunks } = msg;
    if (
      totalBytes < 1 ||
      totalBytes > CLIPBOARD_IMAGE_MAX_BYTES ||
      totalChunks < 1 ||
      totalChunks > CLIPBOARD_IMAGE_MAX_CHUNKS
    ) {
      return { ok: false, id, error: "clipboard_image_bounds" };
    }
    const expectedChunks = Math.ceil(totalBytes / CLIPBOARD_IMAGE_SLICE_BYTES);
    if (totalChunks !== expectedChunks) {
      return { ok: false, id, error: "clipboard_image_chunk_count_mismatch" };
    }

    const existing = this.entries.get(id);
    if (existing) {
      clearTimeout(existing.timer);
      this.entries.delete(id);
    } else if (this.entries.size >= MAX_INBOUND_CLIPBOARD_IMAGES) {
      const oldestKey = this.entries.keys().next().value;
      if (oldestKey !== undefined) {
        const oldest = this.entries.get(oldestKey);
        if (oldest) clearTimeout(oldest.timer);
        this.entries.delete(oldestKey);
      }
    }

    const timer = setTimeout(() => {
      this.entries.delete(id);
      onTimeout?.(id);
    }, INBOUND_CLIPBOARD_IMAGE_TIMEOUT_MS);

    this.entries.set(id, {
      id,
      mime,
      totalBytes,
      totalChunks,
      slices: new Map(),
      receivedBytes: 0,
      timer,
    });
    return { ok: true };
  }

  pushChunk(payload: Uint8Array): InboundImageChunkResult {
    let decoded: ReturnType<typeof decodeClipboardImageChunk>;
    try {
      decoded = decodeClipboardImageChunk(payload);
    } catch {
      return { kind: "error", id: null, error: "malformed_clipboard_image_chunk" };
    }
    if (!decoded) {
      return { kind: "error", id: null, error: "malformed_clipboard_image_chunk" };
    }
    const { header, data: bytes } = decoded;
    const entry = this.entries.get(header.id);
    if (!entry) {
      return { kind: "error", id: header.id, error: "unknown_clipboard_image_id" };
    }
    if (header.totalChunks !== entry.totalChunks || header.chunkIndex >= entry.totalChunks) {
      this.remove(header.id);
      return { kind: "error", id: header.id, error: "clipboard_image_chunk_mismatch" };
    }
    if (entry.slices.has(header.chunkIndex)) {
      return { kind: "incomplete" };
    }
    if (entry.receivedBytes + bytes.byteLength > entry.totalBytes) {
      this.remove(header.id);
      return { kind: "error", id: header.id, error: "clipboard_image_size_overflow" };
    }

    entry.slices.set(header.chunkIndex, bytes.slice());
    entry.receivedBytes += bytes.byteLength;

    if (entry.slices.size < entry.totalChunks) {
      return { kind: "incomplete" };
    }
    clearTimeout(entry.timer);
    this.entries.delete(entry.id);

    if (entry.receivedBytes !== entry.totalBytes) {
      return { kind: "error", id: entry.id, error: "clipboard_image_size_mismatch" };
    }

    const full = new Uint8Array(entry.totalBytes);
    let offset = 0;
    for (let i = 0; i < entry.totalChunks; i += 1) {
      const slice = entry.slices.get(i);
      if (!slice) {
        return { kind: "error", id: entry.id, error: "missing_clipboard_image_chunk" };
      }
      full.set(slice, offset);
      offset += slice.byteLength;
    }
    entry.slices.clear();
    return {
      kind: "completed",
      id: entry.id,
      image: { mime: entry.mime, bytes: full },
    };
  }

  remove(id: string): void {
    const entry = this.entries.get(id);
    if (entry) {
      clearTimeout(entry.timer);
      this.entries.delete(id);
    }
  }

  clear(): void {
    for (const [, entry] of this.entries) {
      clearTimeout(entry.timer);
    }
    this.entries.clear();
  }
}
