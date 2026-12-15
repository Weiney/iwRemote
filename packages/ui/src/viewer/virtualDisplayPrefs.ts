import type { VirtualDisplayClarity } from "@iwr/protocol";

const CLARITY_KEY = "iwr.vd.clarity";
const CUSTOM_SIZE_KEY = "iwr.vd.customSize";
const PINNED_APPS_PREFIX = "iwr.pinnedApps.";

export interface CustomVirtualDisplaySize {
  readonly width: number;
  readonly height: number;
}

export const DEFAULT_CUSTOM_VIRTUAL_SIZE: CustomVirtualDisplaySize = {
  width: 1920,
  height: 1200,
};

function safeGetItem(key: string): string | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function safeSetItem(key: string, value: string): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.setItem(key, value);
  } catch {
    // Ignore storage quota or private-browsing errors.
  }
}

export function loadVirtualDisplayClarity(): VirtualDisplayClarity {
  const raw = safeGetItem(CLARITY_KEY);
  return raw === "sharpest" ? "sharpest" : "readable";
}

export function saveVirtualDisplayClarity(clarity: VirtualDisplayClarity): void {
  safeSetItem(CLARITY_KEY, clarity);
}

export function loadCustomVirtualDisplaySize(): CustomVirtualDisplaySize {
  const raw = safeGetItem(CUSTOM_SIZE_KEY);
  if (!raw) return DEFAULT_CUSTOM_VIRTUAL_SIZE;
  try {
    const parsed = JSON.parse(raw) as { width?: unknown; height?: unknown };
    const w = typeof parsed.width === "number" && Number.isFinite(parsed.width) ? Math.round(parsed.width) : 0;
    const h = typeof parsed.height === "number" && Number.isFinite(parsed.height) ? Math.round(parsed.height) : 0;
    if (w >= 320 && w <= 7680 && h >= 320 && h <= 7680) {
      return { width: w, height: h };
    }
  } catch {
    // Ignore malformed JSON.
  }
  return DEFAULT_CUSTOM_VIRTUAL_SIZE;
}

export function saveCustomVirtualDisplaySize(size: CustomVirtualDisplaySize): void {
  safeSetItem(CUSTOM_SIZE_KEY, JSON.stringify({ width: size.width, height: size.height }));
}

export function loadPinnedAppIds(hostKey: string): string[] {
  const safeHost = hostKey.trim() || "default";
  const raw = safeGetItem(`${PINNED_APPS_PREFIX}${safeHost}`);
  if (!raw) return [];
  try {
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((id): id is string => typeof id === "string" && id.length > 0);
  } catch {
    return [];
  }
}

export function savePinnedAppIds(hostKey: string, ids: readonly string[]): void {
  const safeHost = hostKey.trim() || "default";
  safeSetItem(`${PINNED_APPS_PREFIX}${safeHost}`, JSON.stringify([...new Set(ids)]));
}
