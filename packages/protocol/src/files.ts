import type { FileSink, FileSource } from "./core-api.js";

/** FileSource over a Blob / File (browser, native WebView, Capacitor). */
export function fileSourceFromBlob(blob: Blob, name?: string): FileSource {
  const fileName = name ?? ((blob as File).name || "file");
  return {
    name: fileName,
    size: blob.size,
    async read(offset: number, length: number): Promise<Uint8Array> {
      const end = Math.min(blob.size, offset + length);
      return new Uint8Array(await blob.slice(offset, end).arrayBuffer());
    },
    async close(): Promise<void> {},
  };
}

/** FileSource over bytes in memory (tests). */
export function fileSourceFromBytes(name: string, bytes: Uint8Array): FileSource {
  return {
    name,
    size: bytes.length,
    async read(offset: number, length: number) {
      return bytes.slice(offset, Math.min(bytes.length, offset + length));
    },
    async close() {},
  };
}

export const DEFAULT_MEMORY_SINK_MAX_BYTES = 256 * 1024 * 1024;

export class MemorySinkLimitError extends Error {
  readonly maxBytes: number;
  readonly attemptedBytes: number;

  constructor(attemptedBytes: number, maxBytes: number) {
    super(`MemorySink size limit exceeded (${attemptedBytes} > ${maxBytes} bytes)`);
    this.name = "MemorySinkLimitError";
    this.attemptedBytes = attemptedBytes;
    this.maxBytes = maxBytes;
  }
}

/** FileSink collecting chunks in memory; `result()` returns the bytes after close (tests, web Blob downloads). */
export function memorySink(
  name = "memory",
  maxBytes = DEFAULT_MEMORY_SINK_MAX_BYTES,
): FileSink & { result(): Uint8Array; aborted: boolean; closed: boolean } {
  const capBytes = Number.isFinite(maxBytes) && maxBytes >= 0 ? Math.trunc(maxBytes) : 0;
  const chunks: Uint8Array[] = [];
  let totalBytes = 0;
  let finalResult: Uint8Array | null = null;
  const sink = {
    aborted: false,
    closed: false,
    async write(chunk: Uint8Array) {
      if (sink.aborted || sink.closed) throw new Error("sink finished");
      const nextTotal = totalBytes + chunk.byteLength;
      if (nextTotal > capBytes) {
        throw new MemorySinkLimitError(nextTotal, capBytes);
      }
      totalBytes = nextTotal;
      chunks.push(chunk.slice());
    },
    async close() {
      sink.closed = true;
      return name;
    },
    async abort() {
      sink.aborted = true;
      chunks.length = 0;
      totalBytes = 0;
      finalResult = null;
    },
    result() {
      if (finalResult !== null && chunks.length === 0) {
        return finalResult;
      }
      let len = 0;
      for (const c of chunks) len += c.length;
      const out = new Uint8Array(len);
      let o = 0;
      for (const c of chunks) {
        out.set(c, o);
        o += c.length;
      }
      chunks.length = 0;
      if (sink.closed) {
        finalResult = out;
      } else if (len > 0) {
        chunks.push(out);
      }
      return out;
    },
  };
  return sink;
}
