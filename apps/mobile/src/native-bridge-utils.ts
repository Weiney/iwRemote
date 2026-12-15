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

export function encodeUint8ToBase64(bytes: Uint8Array): string {
  const CHUNK = 8192;
  let bin = "";
  for (let i = 0; i < bytes.length; i += CHUNK) {
    const end = Math.min(bytes.length, i + CHUNK);
    const codes: number[] = [];
    for (let j = i; j < end; j++) {
      codes.push(bytes[j] ?? 0);
    }
    bin += String.fromCharCode(...codes);
  }
  return btoa(bin);
}
