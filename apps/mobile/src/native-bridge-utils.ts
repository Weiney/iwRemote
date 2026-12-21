export const NATIVE_PREFS_TIMEOUT_MS = 3_000;
export const NATIVE_LAN_PROBE_TIMEOUT_MS = 5_000;
export const NATIVE_CLIPBOARD_TIMEOUT_MS = 3_000;
export const NATIVE_ORIENTATION_TIMEOUT_MS = 2_000;
export const NATIVE_SECURE_TIMEOUT_MS = 5_000;
export const NATIVE_AUTH_TIMEOUT_MS = 60_000;

export class NativeBridgeTimeoutError extends Error {
  readonly label: string;
  readonly timeoutMs: number;

  constructor(label: string, timeoutMs: number) {
    super(`${label} timed out after ${timeoutMs}ms`);
    this.name = "NativeBridgeTimeoutError";
    this.label = label;
    this.timeoutMs = timeoutMs;
  }
}

export function withNativeTimeout<T>(promise: Promise<T>, timeoutMs: number, label: string): Promise<T> {
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) {
    return promise;
  }
  return new Promise<T>((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      reject(new NativeBridgeTimeoutError(label, timeoutMs));
    }, timeoutMs);

    promise.then(
      (value) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(value);
      },
      (err: unknown) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(err);
      },
    );
  });
}

export function isNativeBridgeRejection(err: unknown): boolean {
  return err instanceof Error || typeof err === "string" || (typeof err === "object" && err !== null);
}

export function extractNativeErrorMessage(err: unknown): string | undefined {
  if (err instanceof Error) {
    return err.message.length > 0 ? err.message : err.name || undefined;
  }
  if (typeof err === "string") {
    return err.length > 0 ? err : undefined;
  }
  if (typeof err === "object" && err !== null) {
    if ("message" in err && typeof err.message === "string" && err.message.length > 0) {
      return err.message;
    }
    if ("errorMessage" in err && typeof err.errorMessage === "string" && err.errorMessage.length > 0) {
      return err.errorMessage;
    }
    if ("code" in err && typeof err.code === "string" && err.code.length > 0) {
      return err.code;
    }
  }
  return undefined;
}

const BASE64_ALPHABET_BYTES = new Uint8Array(64);
{
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  for (let i = 0; i < 64; i++) {
    BASE64_ALPHABET_BYTES[i] = alphabet.charCodeAt(i);
  }
}
const BASE64_PAD_BYTE = 61; // '='
const BASE64_SCRATCH_MAX_BYTES = 65_536;
let base64OutScratch = new Uint8Array(8_192);
const asciiDecoder = typeof TextDecoder === "function" ? new TextDecoder("ascii") : null;

export function encodeUint8ToBase64(bytes: Uint8Array): string {
  const len = bytes.byteLength;
  if (len === 0) return "";
  const outLen = Math.ceil(len / 3) * 4;
  let out: Uint8Array;
  if (outLen <= BASE64_SCRATCH_MAX_BYTES) {
    if (base64OutScratch.byteLength < outLen) {
      base64OutScratch = new Uint8Array(outLen);
    }
    out = base64OutScratch.subarray(0, outLen);
  } else {
    out = new Uint8Array(outLen);
  }

  let i = 0;
  let o = 0;
  const fullEnd = len - (len % 3);
  while (i < fullEnd) {
    const b0 = bytes[i++]!;
    const b1 = bytes[i++]!;
    const b2 = bytes[i++]!;
    out[o++] = BASE64_ALPHABET_BYTES[b0 >> 2]!;
    out[o++] = BASE64_ALPHABET_BYTES[((b0 & 0x03) << 4) | (b1 >> 4)]!;
    out[o++] = BASE64_ALPHABET_BYTES[((b1 & 0x0f) << 2) | (b2 >> 6)]!;
    out[o++] = BASE64_ALPHABET_BYTES[b2 & 0x3f]!;
  }

  const rem = len - fullEnd;
  if (rem === 1) {
    const b0 = bytes[i]!;
    out[o++] = BASE64_ALPHABET_BYTES[b0 >> 2]!;
    out[o++] = BASE64_ALPHABET_BYTES[(b0 & 0x03) << 4]!;
    out[o++] = BASE64_PAD_BYTE;
    out[o++] = BASE64_PAD_BYTE;
  } else if (rem === 2) {
    const b0 = bytes[i++]!;
    const b1 = bytes[i]!;
    out[o++] = BASE64_ALPHABET_BYTES[b0 >> 2]!;
    out[o++] = BASE64_ALPHABET_BYTES[((b0 & 0x03) << 4) | (b1 >> 4)]!;
    out[o++] = BASE64_ALPHABET_BYTES[(b1 & 0x0f) << 2]!;
    out[o++] = BASE64_PAD_BYTE;
  }

  if (asciiDecoder) {
    return asciiDecoder.decode(out);
  }
  const CHUNK = 4096;
  let res = "";
  for (let off = 0; off < outLen; off += CHUNK) {
    res += String.fromCharCode(...out.subarray(off, Math.min(outLen, off + CHUNK)));
  }
  return res;
}
