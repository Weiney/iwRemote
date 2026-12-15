import {
  CLIPBOARD_IMAGE_MAX_BYTES,
  fromBase64,
  type ClipboardContent,
  type ClipboardImageMime,
} from "@iwr/protocol";

declare global {
  interface Window {
    __IWR_TEST_CLIPBOARD_CONTENT__?: ClipboardContent | null;
  }
}

export type NativeClipboardParseResult =
  | { readonly handled: true; readonly content: ClipboardContent | null }
  | { readonly handled: false };

export type TestClipboardHookResult =
  | { readonly present: true; readonly content: ClipboardContent | null }
  | { readonly present: false };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function isClipboardImageMime(value: unknown): value is ClipboardImageMime {
  return value === "image/png" || value === "image/jpeg";
}

function isExpectedClipboardError(err: unknown): boolean {
  if (err instanceof Error) return true;
  if (typeof DOMException !== "undefined" && err instanceof DOMException) return true;
  return false;
}

function toUint8Array(raw: unknown): Uint8Array | null {
  if (raw instanceof Uint8Array) return raw;
  if (ArrayBuffer.isView(raw)) {
    return new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength);
  }
  return null;
}

export function decodeClipboardImageBase64(mime: unknown, base64: unknown): ClipboardContent | null {
  if (!isClipboardImageMime(mime) || typeof base64 !== "string") {
    return null;
  }
  const clean = base64.replace(/\s+/g, "");
  if (clean.length === 0) {
    return null;
  }
  try {
    const bytes = fromBase64(clean);
    if (bytes.byteLength < 1 || bytes.byteLength > CLIPBOARD_IMAGE_MAX_BYTES) {
      return null;
    }
    return { kind: "image", mime, bytes };
  } catch (err) {
    if (err instanceof Error) {
      return null;
    }
    throw err;
  }
}

export function decodeClipboardDataUrlOrBase64(type: unknown, value: unknown): ClipboardContent | null {
  if (typeof value !== "string" || value.length === 0) {
    return null;
  }
  const dataUrlMatch = /^data:(image\/(?:png|jpeg));base64,([A-Za-z0-9+/=\s]+)$/i.exec(value);
  if (dataUrlMatch) {
    return decodeClipboardImageBase64(dataUrlMatch[1]?.toLowerCase(), dataUrlMatch[2]);
  }
  if (isClipboardImageMime(type)) {
    return decodeClipboardImageBase64(type, value);
  }
  return null;
}

export function parseNativeClipboardResult(raw: unknown): NativeClipboardParseResult {
  if (!isRecord(raw) || typeof raw.kind !== "string") {
    return { handled: false };
  }
  switch (raw.kind) {
    case "image":
      return { handled: true, content: decodeClipboardImageBase64(raw.mime, raw.base64) };
    case "text":
      return {
        handled: true,
        content: typeof raw.text === "string" && raw.text.length > 0 ? { kind: "text", text: raw.text } : null,
      };
    case "empty":
      return { handled: true, content: null };
    default:
      return { handled: false };
  }
}

export function readTestClipboardHook(): TestClipboardHookResult {
  if (typeof window === "undefined") {
    return { present: false };
  }
  const loc = window.location;
  const host = loc?.hostname ?? "";
  const proto = loc?.protocol ?? "";
  const isLocalTestOrigin = host === "127.0.0.1" || host === "localhost" || proto === "about:";
  if (!isLocalTestOrigin) {
    return { present: false };
  }
  const raw: unknown = window.__IWR_TEST_CLIPBOARD_CONTENT__;
  if (raw === undefined) {
    return { present: false };
  }
  if (raw === null || !isRecord(raw)) {
    return { present: true, content: null };
  }
  if (raw.kind === "text" && typeof raw.text === "string") {
    return { present: true, content: raw.text.length > 0 ? { kind: "text", text: raw.text } : null };
  }
  if (raw.kind === "image" && isClipboardImageMime(raw.mime)) {
    const bytes = toUint8Array(raw.bytes);
    if (bytes && bytes.byteLength >= 1 && bytes.byteLength <= CLIPBOARD_IMAGE_MAX_BYTES) {
      return { present: true, content: { kind: "image", mime: raw.mime, bytes } };
    }
  }
  return { present: true, content: null };
}

export async function readNavigatorClipboardContent(): Promise<ClipboardContent | null> {
  if (typeof navigator === "undefined" || !navigator.clipboard) {
    return null;
  }
  if (typeof navigator.clipboard.read === "function") {
    try {
      const items = await navigator.clipboard.read();
      let fallbackText: string | null = null;
      for (const item of items) {
        const types = Array.isArray(item.types) ? item.types : [];
        const imageMime = types.find(isClipboardImageMime);
        if (imageMime) {
          const blob = await item.getType(imageMime);
          if (typeof blob.size !== "number" || blob.size <= CLIPBOARD_IMAGE_MAX_BYTES) {
            const bytes = new Uint8Array(await blob.arrayBuffer());
            if (bytes.byteLength >= 1 && bytes.byteLength <= CLIPBOARD_IMAGE_MAX_BYTES) {
              return { kind: "image", mime: imageMime, bytes };
            }
          }
        }
        if (fallbackText === null && types.includes("text/plain")) {
          const blob = await item.getType("text/plain");
          const text = await blob.text();
          if (text.length > 0) {
            fallbackText = text;
          }
        }
      }
      if (fallbackText !== null) {
        return { kind: "text", text: fallbackText };
      }
    } catch (err) {
      if (!isExpectedClipboardError(err)) {
        throw err;
      }
    }
  }
  if (typeof navigator.clipboard.readText === "function") {
    try {
      const text = await navigator.clipboard.readText();
      return text ? { kind: "text", text } : null;
    } catch (err) {
      if (!isExpectedClipboardError(err)) {
        throw err;
      }
    }
  }
  return null;
}

export async function writeNavigatorClipboardImage(png: Uint8Array): Promise<boolean> {
  if (!(png instanceof Uint8Array) || png.byteLength < 1 || png.byteLength > CLIPBOARD_IMAGE_MAX_BYTES) {
    return false;
  }
  if (
    typeof navigator === "undefined" ||
    !navigator.clipboard ||
    typeof navigator.clipboard.write !== "function" ||
    typeof ClipboardItem !== "function"
  ) {
    return false;
  }
  try {
    const copy = new Uint8Array(png.byteLength);
    copy.set(png);
    const blob = new Blob([copy], { type: "image/png" });
    await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
    return true;
  } catch (err) {
    if (isExpectedClipboardError(err)) {
      return false;
    }
    throw err;
  }
}
