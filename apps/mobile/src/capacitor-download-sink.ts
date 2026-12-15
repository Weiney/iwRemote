import type { Directory } from "@capacitor/filesystem";
import { memorySink, sanitizeFileName, type FileSink } from "@iwr/protocol";
import { encodeUint8ToBase64, isNativeBridgeRejection } from "./native-bridge-utils";

const STREAM_WRITE_SLICE_BYTES = 64 * 1024;

export interface CapacitorFilesystemLike {
  readonly writeFile?: (opts: {
    path: string;
    data: string;
    directory: Directory;
    recursive?: boolean;
  }) => Promise<{ uri: string }>;
  readonly appendFile?: (opts: {
    path: string;
    data: string;
    directory: Directory;
  }) => Promise<void>;
  readonly deleteFile?: (opts: {
    path: string;
    directory: Directory;
  }) => Promise<void>;
}

export interface CapacitorShareLike {
  readonly share: (opts: { title?: string; files?: string[] }) => Promise<unknown>;
}

export interface CapacitorDownloadSinkOptions {
  readonly name: string;
  readonly isNativePlatform: boolean;
  readonly filesystem: CapacitorFilesystemLike;
  readonly cacheDirectory: Directory;
  readonly share: CapacitorShareLike;
  readonly onFallbackShare: (name: string, bytes: Uint8Array) => Promise<string>;
}

export function createCapacitorDownloadSink(opts: CapacitorDownloadSinkOptions): FileSink {
  const safe = sanitizeFileName(opts.name) || "download";
  const writeFile = opts.filesystem.writeFile;
  const appendFile = opts.filesystem.appendFile;
  const deleteFile = opts.filesystem.deleteFile;

  if (!opts.isNativePlatform || typeof writeFile !== "function" || typeof appendFile !== "function") {
    const mem = memorySink(opts.name);
    return {
      write: (chunk) => mem.write(chunk),
      abort: () => mem.abort(),
      async close() {
        await mem.close();
        return opts.onFallbackShare(opts.name, mem.result());
      },
    };
  }

  const uniqueSuffix = Math.random().toString(36).slice(2, 8);
  const path = `downloads/${Date.now()}-${uniqueSuffix}-${safe}`;
  let started = false;
  let aborted = false;
  let closed = false;
  let fileUri = "";

  const writeBase64Slice = async (b64: string): Promise<void> => {
    if (!started) {
      started = true;
      const res = await writeFile({
        path,
        data: b64,
        directory: opts.cacheDirectory,
        recursive: true,
      });
      fileUri = res.uri;
      return;
    }
    await appendFile({
      path,
      data: b64,
      directory: opts.cacheDirectory,
    });
  };

  const cleanupTempFile = async (): Promise<void> => {
    if (!started || typeof deleteFile !== "function") return;
    try {
      await deleteFile({ path, directory: opts.cacheDirectory });
    } catch (err) {
      if (!isNativeBridgeRejection(err)) throw err;
    }
  };

  return {
    async write(chunk: Uint8Array): Promise<void> {
      if (aborted || closed) {
        throw new Error("sink finished");
      }
      if (chunk.byteLength === 0) return;
      for (let off = 0; off < chunk.byteLength; off += STREAM_WRITE_SLICE_BYTES) {
        if (aborted || closed) {
          throw new Error("sink finished");
        }
        const slice = chunk.subarray(off, Math.min(chunk.byteLength, off + STREAM_WRITE_SLICE_BYTES));
        try {
          await writeBase64Slice(encodeUint8ToBase64(slice));
        } finally {
          if (aborted) {
            await cleanupTempFile();
          }
        }
        if (aborted || closed) {
          throw new Error("sink finished");
        }
      }
    },
    async close(): Promise<string> {
      if (aborted || closed) {
        throw new Error("sink finished");
      }
      closed = true;
      if (!started) {
        await writeBase64Slice("");
      }
      try {
        await opts.share.share({ title: safe, files: [fileUri] });
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
      }
      return fileUri;
    },
    async abort(): Promise<void> {
      if (aborted) return;
      aborted = true;
      await cleanupTempFile();
    },
  };
}
