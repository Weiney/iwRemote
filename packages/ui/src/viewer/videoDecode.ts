import { toBase64, type VideoTilePatch } from "@iwr/protocol";

const IMAGE_FALLBACK_TIMEOUT_MS = 2_000;
const BITMAP_DECODE_TIMEOUT_MS = 3_000;
// Keep colorSpaceConversion disabled for faithful RGB blits while using default premultiplyAlpha
// so opaque JPEGs and PNG settle tiles stay on WebKit's fast hardware-accelerated decode path.
const BITMAP_DECODE_OPTIONS: ImageBitmapOptions = {
  colorSpaceConversion: "none",
};
const context2dCache = new WeakMap<HTMLCanvasElement, CanvasRenderingContext2D>();

export interface DecodedCanvasAsset {
  readonly source: CanvasImageSource;
  readonly width: number;
  readonly height: number;
  readonly close: () => void;
}

export interface DecodedTileAsset {
  readonly tile: VideoTilePatch;
  readonly source: CanvasImageSource;
}

function getImageFallbackTimeoutMs(): number {
  return typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent)
    ? 120
    : IMAGE_FALLBACK_TIMEOUT_MS;
}

/** Detect iOS / iPadOS WebKit where `desynchronized: true` Canvas2D triggers GPU IPC stalls. */
export function isIosOrIpadOsWebKit(): boolean {
  if (typeof navigator === "undefined") return false;
  const ua = navigator.userAgent ?? "";
  if (/iPad|iPhone|iPod/i.test(ua)) return true;
  // iPadOS 13+ desktop-class Safari / WKWebView reports Macintosh with touch points
  const maxTouchPoints = typeof navigator.maxTouchPoints === "number" ? navigator.maxTouchPoints : 0;
  return /Macintosh/i.test(ua) && maxTouchPoints > 1;
}

function acquireCanvasContext2d(canvas: HTMLCanvasElement): CanvasRenderingContext2D | null {
  const optionAttempts: ReadonlyArray<CanvasRenderingContext2DSettings | undefined> =
    isIosOrIpadOsWebKit()
      ? [{ alpha: false }, undefined]
      : [{ alpha: false, desynchronized: true }, { alpha: false }, undefined];
  for (const options of optionAttempts) {
    try {
      const ctx = options ? canvas.getContext("2d", options) : canvas.getContext("2d");
      if (ctx) return ctx;
    } catch {
      // Try next context option fallback
    }
  }
  return null;
}

/** Evict any cached 2D context for the given canvas element (e.g. on context loss). */
export function invalidateCanvasContext2d(canvas: HTMLCanvasElement): void {
  context2dCache.delete(canvas);
}

/** Acquire, cache, and configure the 2D context used for remote video rendering. */
export function getCanvasContext2d(
  canvas: HTMLCanvasElement,
  smooth = false,
): CanvasRenderingContext2D | null {
  let ctx = context2dCache.get(canvas) ?? null;
  if (ctx && typeof ctx.isContextLost === "function" && ctx.isContextLost()) {
    context2dCache.delete(canvas);
    ctx = null;
  }
  if (!ctx) {
    ctx = acquireCanvasContext2d(canvas);
    if (ctx) context2dCache.set(canvas, ctx);
  }
  if (ctx) {
    if (ctx.imageSmoothingEnabled !== smooth) {
      ctx.imageSmoothingEnabled = smooth;
    }
    if (smooth && "imageSmoothingQuality" in ctx && ctx.imageSmoothingQuality !== "medium") {
      ctx.imageSmoothingQuality = "medium";
    }
  }
  return ctx;
}

function loadImageElement(
  bytes: Uint8Array,
  mime: string,
  pendingCleanups: Set<() => void>,
): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    if (typeof Image !== "function") {
      reject(new Error("Image constructor unavailable"));
      return;
    }
    let src: string;
    let revoke: (() => void) | null = null;
    if (typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
      const blob = new Blob([bytes as Uint8Array<ArrayBuffer>], { type: mime });
      src = URL.createObjectURL(blob);
      revoke = () => {
        try {
          if (typeof URL.revokeObjectURL === "function") URL.revokeObjectURL(src);
        } catch {
          // Ignore revoke errors
        }
      };
    } else {
      src = `data:${mime};base64,${toBase64(bytes)}`;
    }
    const img = new Image();
    let settled = false;
    const finish = (loaded: boolean) => {
      if (settled) return;
      settled = true;
      pendingCleanups.delete(abort);
      clearTimeout(guardTimer);
      img.onload = null;
      img.onerror = null;
      revoke?.();
      if (loaded) resolve(img);
      else reject(new Error("Failed to decode video image"));
    };
    const abort = () => finish(false);
    pendingCleanups.add(abort);
    const guardTimer = setTimeout(() => finish(false), getImageFallbackTimeoutMs());
    img.onload = () => {
      const nw = typeof img.naturalWidth === "number" ? img.naturalWidth : img.width;
      const nh = typeof img.naturalHeight === "number" ? img.naturalHeight : img.height;
      finish(nw > 0 && nh > 0);
    };
    img.onerror = () => finish(false);
    img.src = src;
  });
}

async function createBitmapFromBlob(blob: Blob): Promise<ImageBitmap> {
  const decodePromise = (async () => {
    try {
      return await createImageBitmap(blob, BITMAP_DECODE_OPTIONS);
    } catch (err) {
      if (
        err instanceof TypeError ||
        (typeof DOMException !== "undefined" && err instanceof DOMException && err.name === "NotSupportedError")
      ) {
        return await createImageBitmap(blob);
      }
      throw err;
    }
  })();

  let timedOut = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const timeoutPromise = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => {
      timedOut = true;
      reject(new Error("ImageBitmap decode timeout"));
    }, BITMAP_DECODE_TIMEOUT_MS);
  });

  try {
    return await Promise.race([decodePromise, timeoutPromise]);
  } finally {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    if (timedOut) {
      void decodePromise.then(
        (lateBmp) => {
          lateBmp?.close?.();
        },
        () => {},
      );
    }
  }
}

/** Decode compressed image bytes via `createImageBitmap` when available, else `HTMLImageElement`. */
export async function decodeImageAsset(
  bytes: Uint8Array,
  mime: string,
  pendingCleanups: Set<() => void>,
): Promise<DecodedCanvasAsset | null> {
  if (typeof createImageBitmap === "function") {
    let aborted = false;
    const onAbort = () => {
      aborted = true;
    };
    pendingCleanups.add(onAbort);
    try {
      const blob = new Blob([bytes as Uint8Array<ArrayBuffer>], { type: mime });
      const bmp = await createBitmapFromBlob(blob);
      if (aborted) {
        bmp.close?.();
        throw new Error("ImageBitmap decode aborted");
      }
      return {
        source: bmp,
        width: bmp.width,
        height: bmp.height,
        close: () => bmp.close?.(),
      };
    } finally {
      pendingCleanups.delete(onAbort);
    }
  }
  if (typeof Image === "function") {
    const img = await loadImageElement(bytes, mime, pendingCleanups);
    const width = img.naturalWidth || img.width;
    const height = img.naturalHeight || img.height;
    return {
      source: img,
      width,
      height,
      close: () => {},
    };
  }
  return null;
}

export interface FullFramePaintInput {
  readonly source: CanvasImageSource;
  readonly width: number;
  readonly height: number;
  readonly smooth?: boolean;
}

export interface TiledFramePaintInput {
  readonly width: number;
  readonly height: number;
  readonly assets: readonly DecodedTileAsset[];
}

function prepareCanvas2d(canvas: HTMLCanvasElement, size: { readonly width: number; readonly height: number }, smooth: boolean): CanvasRenderingContext2D | null {
  if (size.width > 0 && canvas.width !== size.width) canvas.width = size.width;
  if (size.height > 0 && canvas.height !== size.height) canvas.height = size.height;
  return size.width > 0 && size.height > 0 ? getCanvasContext2d(canvas, smooth) : null;
}

/** Resize backing store only on dimension mismatch and draw a full frame. */
export function paintFullFrameToCanvas(canvas: HTMLCanvasElement, frame: FullFramePaintInput): boolean {
  const ctx = prepareCanvas2d(canvas, frame, frame.smooth ?? false);
  if (!ctx) return false;
  ctx.drawImage(frame.source, 0, 0, frame.width, frame.height);
  return true;
}

/** Resize backing store only on dimension mismatch and blit 1:1 tiled patches without smoothing. */
export function paintTiledFrameToCanvas(canvas: HTMLCanvasElement, frame: TiledFramePaintInput): boolean {
  const ctx = prepareCanvas2d(canvas, frame, false);
  if (!ctx) return false;
  for (const { tile, source } of frame.assets) ctx.drawImage(source, tile.x, tile.y, tile.w, tile.h);
  return true;
}

/** Decode all patches for a tiled video frame in parallel and provide a unified releaser. */
export async function decodeTiledAssets(
  tiles: readonly VideoTilePatch[],
  pendingCleanups: Set<() => void>,
): Promise<{ readonly assets: DecodedTileAsset[]; readonly closeAll: () => void }> {
  let aborted = false;
  let closed = false;
  const toClose: Array<() => void> = [];
  const closeAll = () => {
    if (closed) return;
    closed = true;
    for (const fn of toClose) fn();
  };
  const onAbort = () => {
    aborted = true;
    closeAll();
  };
  pendingCleanups.add(onAbort);
  try {
    const assets = await Promise.all(
      tiles.map(async (tile) => {
        const mime = tile.codec === "png" ? "image/png" : "image/jpeg";
        const asset = await decodeImageAsset(tile.bytes, mime, pendingCleanups);
        if (!asset) {
          throw new Error("No image decoder available");
        }
        if (aborted) {
          asset.close();
          throw new Error("Tiled frame decode aborted");
        }
        toClose.push(asset.close);
        return { tile, source: asset.source };
      }),
    );
    return { assets, closeAll };
  } catch (err) {
    aborted = true;
    closeAll();
    throw err;
  } finally {
    pendingCleanups.delete(onAbort);
  }
}

export {
  DEFAULT_AVC_BASELINE_CODEC,
  createH264CanvasDecoder,
  extractAvcCodecFromAnnexB,
  isWebCodecsH264Available,
  probeH264DecoderSupport,
  type DecodedH264FrameEvent,
  type H264CanvasDecoder,
  type H264CanvasDecoderCallbacks,
  type H264EnqueueInput,
  type H264FallbackReason,
} from "./h264Decode";
