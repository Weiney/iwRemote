import type { KeyboardPopupMode, OutputScalePermille, Settings, TouchMode } from "@iwr/protocol";

/** Async key/value persistence. Web: localStorage; iOS: @capacitor/preferences. */
export interface KeyValueStorage {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  remove(key: string): Promise<void>;
}

/**
 * Normalizes a persisted viewer `touchMode`, seamlessly migrating legacy `"snug"` values
 * to `"inertial"` while preserving valid modes and falling back for unknown values.
 */
export function normalizeTouchMode(raw: unknown, fallback: TouchMode): TouchMode {
  if (raw === "snug" || raw === "inertial") return "inertial";
  if (raw === "touchpad" || raw === "touch") return raw;
  return fallback;
}

export function normalizeKeyboardPopupMode(
  raw: unknown,
  fallback: KeyboardPopupMode = "auto",
): KeyboardPopupMode {
  if (raw === "auto" || raw === "pill" || raw === "manual") return raw;
  return fallback;
}

export function normalizeOutputScalePermille(
  raw: unknown,
  fallback: OutputScalePermille = 1000,
): OutputScalePermille {
  if (raw === 500 || raw === 1000) return raw;
  return fallback;
}

/** Normalizes a persisted `settings.viewer` object against defaults. */
export function normalizePersistedViewer(
  raw: unknown,
  base: Settings["viewer"],
): Settings["viewer"] {
  const basePopupMode = normalizeKeyboardPopupMode(base.keyboardPopupMode, "auto");
  const baseScalePermille = normalizeOutputScalePermille(base.outputScalePermille, 1000);
  const baseShortcutGrab = base.shortcutGrabEnabled ?? true;
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return {
      ...base,
      keyboardPopupMode: basePopupMode,
      outputScalePermille: baseScalePermille,
      shortcutGrabEnabled: baseShortcutGrab,
    };
  }
  const v = raw as Record<string, unknown>;
  return {
    scaleMode:
      v.scaleMode === "fit" || v.scaleMode === "original" || v.scaleMode === "stretch"
        ? v.scaleMode
        : base.scaleMode,
    showStats: typeof v.showStats === "boolean" ? v.showStats : base.showStats,
    touchMode: normalizeTouchMode(v.touchMode, base.touchMode),
    keyboardPopupMode: normalizeKeyboardPopupMode(v.keyboardPopupMode, basePopupMode),
    outputScalePermille: normalizeOutputScalePermille(v.outputScalePermille, baseScalePermille),
    shortcutGrabEnabled:
      typeof v.shortcutGrabEnabled === "boolean" ? v.shortcutGrabEnabled : baseShortcutGrab,
  };
}

function isStorageError(err: unknown): boolean {
  if (err instanceof Error) return true;
  if (typeof err === "object" && err !== null && "name" in err) return true;
  return false;
}

/**
 * KeyValueStorage over `window.localStorage`. Plain text at rest — anything stored here is
 * readable by scripts on this origin and by anyone with access to the browser profile.
 * Lazily resolves storage inside `try/catch` and seamlessly falls back to an in-memory `Map`
 * when `localStorage` is blocked (`SecurityError`) or full (`QuotaExceededError`).
 */
export function localStorageKV(store?: Storage): KeyValueStorage {
  const memoryFallback = new Map<string, string | null>();
  const resolveStore = (): Storage | null => {
    if (store) return store;
    try {
      if (typeof window !== "undefined" && window.localStorage) {
        return window.localStorage;
      }
      if (typeof globalThis !== "undefined" && globalThis.localStorage) {
        return globalThis.localStorage;
      }
    } catch (err) {
      if (isStorageError(err)) return null;
      throw err;
    }
    return null;
  };

  return {
    async get(key) {
      if (memoryFallback.has(key)) {
        return memoryFallback.get(key) ?? null;
      }
      const s = resolveStore();
      if (!s) return null;
      try {
        return s.getItem(key);
      } catch (err) {
        if (isStorageError(err)) return null;
        throw err;
      }
    },
    async set(key, value) {
      const s = resolveStore();
      if (s) {
        try {
          s.setItem(key, value);
          memoryFallback.delete(key);
          return;
        } catch (err) {
          if (!isStorageError(err)) throw err;
        }
      }
      memoryFallback.set(key, value);
    },
    async remove(key) {
      memoryFallback.delete(key);
      const s = resolveStore();
      if (!s) return;
      try {
        s.removeItem(key);
      } catch (err) {
        if (!isStorageError(err)) throw err;
        memoryFallback.set(key, null);
      }
    },
  };
}
