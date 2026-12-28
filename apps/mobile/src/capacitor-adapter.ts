/**
 * Serverless Direct P2P PlatformAdapter for the Capacitor iOS & Android mobile app:
 * wraps `createBrowserAdapter` with native Preferences storage, Clipboard, deep-link bridging, and Share sheet.
 */
import { Capacitor } from "@capacitor/core";
import { Clipboard } from "@capacitor/clipboard";
import { Directory, Filesystem } from "@capacitor/filesystem";
import { Keyboard } from "@capacitor/keyboard";
import { Preferences } from "@capacitor/preferences";
import { Share } from "@capacitor/share";
import {
  CLIPBOARD_IMAGE_MAX_BYTES,
  DEFAULT_DIRECT_PORT,
  isFingerprint,
  normalizeHostAddr,
  normalizeMacAddr,
  parseConnectLink,
  sanitizeFileName,
  toBase64,
  type AuthenticatedUnlockSecretResult,
  type ClipboardContent,
  type ClipboardMeta,
  type DecodedAudioFrame,
  type HapticFeedbackKind,
  type LanPeer,
  type LocalAuthErrorCode,
  type LocalAuthOptions,
  type LocalAuthResult,
  type OsUnlockCredential,
  type OsUnlockCredentialMeta,
  type Platform,
  type QrScanResult,
  type ScreenOrientationMode,
  type WakeOnLanOptions,
  type WakeOnLanResult,
} from "@iwr/protocol";
import {
  createBrowserAdapter,
  decodeClipboardDataUrlOrBase64,
  parseNativeClipboardResult,
  readDomPeripheralState,
  readTestClipboardHook,
  subscribeDomPeripheralState,
  type BrowserAdapter,
  type KeyValueStorage,
} from "@iwr/web";
import { createCapacitorAppBridge, type CapacitorAppPluginLike } from "./capacitor-app-events";
import { createCapacitorDownloadSink, type CapacitorFilesystemLike } from "./capacitor-download-sink";
import { createCapacitorKeepAwake } from "./capacitor-keep-awake";
import { createCapacitorPeripherals } from "./capacitor-peripherals";
import {
  NATIVE_AUTH_TIMEOUT_MS,
  NATIVE_CLIPBOARD_TIMEOUT_MS,
  NATIVE_LAN_PROBE_TIMEOUT_MS,
  NATIVE_ORIENTATION_TIMEOUT_MS,
  NATIVE_PREFS_TIMEOUT_MS,
  NATIVE_SECURE_TIMEOUT_MS,
  encodeUint8ToBase64,
  extractNativeErrorMessage,
  isNativeBridgeRejection,
  withNativeTimeout,
} from "./native-bridge-utils";

/** KeyValueStorage over @capacitor/preferences (app-private NSUserDefaults on iOS) with in-memory fallback. */
export function preferencesKV(timeoutMs = NATIVE_PREFS_TIMEOUT_MS): KeyValueStorage {
  const fallback = new Map<string, string | null>();
  return {
    async get(key) {
      if (fallback.has(key)) {
        return fallback.get(key) ?? null;
      }
      try {
        const res = await withNativeTimeout(Preferences.get({ key }), timeoutMs, "Preferences.get");
        return res.value;
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        return fallback.get(key) ?? null;
      }
    },
    async set(key, value) {
      try {
        await withNativeTimeout(Preferences.set({ key, value }), timeoutMs, "Preferences.set");
        fallback.delete(key);
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        fallback.set(key, value);
      }
    },
    async remove(key) {
      fallback.delete(key);
      try {
        await withNativeTimeout(Preferences.remove({ key }), timeoutMs, "Preferences.remove");
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        fallback.set(key, null);
      }
    },
  };
}

/**
 * Writes a downloaded file into the app cache and opens the share sheet so the user can save
 * it to Files / AirDrop / another app. Resolves with the cached file URI.
 */
export async function shareDownload(name: string, bytes: Uint8Array): Promise<string> {
  const safe = sanitizeFileName(name) || "download";
  const { uri } = await Filesystem.writeFile({
    path: `downloads/${Date.now()}-${safe}`,
    data: toBase64(bytes),
    directory: Directory.Cache,
    recursive: true,
  });
  try {
    await Share.share({ title: safe, files: [uri] });
  } catch (err) {
    if (!isNativeBridgeRejection(err)) throw err;
    /* user dismissed the share sheet; the file stays in the cache */
  }
  return uri;
}

export interface CapacitorAdapterOptions {
  appVersion: string;
}

type IwrLanPluginLike = {
  probe?: (opts?: { candidates?: string[] }) => Promise<{ peers?: unknown[] } | undefined>;
  sendWakeOnLan?: (opts: {
    mac: string;
    broadcastAddr?: string;
    port?: number;
  }) => Promise<{ ok?: unknown; packetsSent?: unknown; error?: unknown } | undefined>;
};

type IwrQrPluginLike = {
  scan?: () => Promise<{ text?: unknown; cancelled?: unknown; error?: unknown } | undefined>;
};

type IwrOrientationPluginLike = {
  setOrientation?: (opts: { mode: ScreenOrientationMode }) => Promise<unknown>;
  setFullscreen?: (opts: { fullscreen: boolean }) => Promise<{ fullscreen?: boolean } | unknown>;
  setKeepAwake?: (opts: { enabled: boolean }) => Promise<{ enabled?: boolean } | unknown>;
  getPeripheralState?: () => Promise<Record<string, unknown> | undefined>;
};

type IwrHapticsPluginLike = {
  trigger?: (opts: { kind: HapticFeedbackKind }) => Promise<void>;
};

type IwrAudioPluginLike = {
  enqueue?: (opts: { pcm16: string; frames: number; sampleRate: number }) => Promise<void> | void;
  stop?: () => Promise<void>;
};

type IwrClipboardPluginLike = {
  readContent?: () => Promise<
    { kind?: unknown; mime?: unknown; base64?: unknown; text?: unknown } | undefined
  >;
  peekMeta?: () => Promise<
    { changeCount?: unknown; hasImages?: unknown; hasStrings?: unknown; hasUrls?: unknown } | undefined
  >;
  writeImage?: (opts: {
    base64: string;
    mime?: string;
  }) => Promise<{ ok?: unknown; changeCount?: unknown } | undefined>;
};

type IwrSecureStorePluginLike = {
  get?: (opts: { fingerprint: string }) => Promise<{ value?: unknown } | undefined>;
  set?: (opts: { fingerprint: string; value: string }) => Promise<unknown>;
  delete?: (opts: { fingerprint: string }) => Promise<unknown>;
  getMeta?: (opts: { fingerprint: string }) => Promise<{ hasSaved?: unknown; autoUnlock?: unknown } | undefined>;
  readAuthenticated?: (opts: {
    fingerprint: string;
    reason: string;
    sessionScopeId?: string;
    targetKey?: string;
  }) => Promise<
    { ok?: unknown; password?: unknown; autoUnlock?: unknown; error?: unknown; message?: unknown } | undefined
  >;
  updateAutoUnlock?: (opts: {
    fingerprint: string;
    autoUnlock: boolean;
    reason: string;
    sessionScopeId?: string;
    targetKey?: string;
  }) => Promise<{ ok?: unknown; error?: unknown; message?: unknown } | undefined>;
  removeAuthenticated?: (opts: {
    fingerprint: string;
    reason: string;
    sessionScopeId?: string;
    targetKey?: string;
  }) => Promise<{ ok?: unknown; error?: unknown; message?: unknown } | undefined>;
  authenticate?: (opts: {
    reason: string;
    sessionScopeId?: string;
    targetKey?: string;
  }) => Promise<{ ok?: unknown; error?: unknown; message?: unknown } | undefined>;
  clearAuthSession?: (opts?: { sessionScopeId?: string }) => Promise<unknown>;
  getConnPassword?: (opts: { key: string }) => Promise<{ value?: unknown } | undefined>;
  hasConnPassword?: (opts: { key: string }) => Promise<{ hasSaved?: unknown } | undefined>;
  setConnPassword?: (opts: { key: string; value: string }) => Promise<unknown>;
  deleteConnPassword?: (opts: { key: string }) => Promise<unknown>;
};

const UNLOCK_FP_RE = /^[0-9a-f]{16,64}$/;
const LOCAL_AUTH_ERRORS = new Set<LocalAuthErrorCode>(["canceled", "failed", "not_configured", "unavailable"]);

function asLocalAuthErrorCode(raw: unknown): LocalAuthErrorCode | undefined {
  return typeof raw === "string" && LOCAL_AUTH_ERRORS.has(raw as LocalAuthErrorCode)
    ? (raw as LocalAuthErrorCode)
    : undefined;
}

function normalizeLocalAuthResult(raw: unknown): LocalAuthResult {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return { ok: false, error: "failed" };
  const obj = raw as Record<string, unknown>;
  if (obj.ok === true) return { ok: true };
  const error = asLocalAuthErrorCode(obj.error) ?? "failed";
  const message = typeof obj.message === "string" && obj.message ? obj.message : undefined;
  return message ? { ok: false, error, message } : { ok: false, error };
}

function normalizeAuthSecretResult(raw: unknown): AuthenticatedUnlockSecretResult {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return { ok: false, error: "failed" };
  const obj = raw as Record<string, unknown>;
  if (obj.ok === true && typeof obj.password === "string") {
    return { ok: true, password: obj.password, autoUnlock: Boolean(obj.autoUnlock) };
  }
  const error: LocalAuthErrorCode | "not_found" =
    obj.error === "not_found" ? "not_found" : (asLocalAuthErrorCode(obj.error) ?? "failed");
  const message = typeof obj.message === "string" && obj.message ? obj.message : undefined;
  return message ? { ok: false, error, message } : { ok: false, error };
}

function normalizeUnlockFingerprint(fingerprint: string): string | null {
  if (typeof fingerprint !== "string") return null;
  const clean = fingerprint.trim().toLowerCase();
  return UNLOCK_FP_RE.test(clean) ? clean : null;
}

function parseUnlockCredentialJson(raw: unknown): OsUnlockCredential | null {
  if (typeof raw !== "string" || !raw) return null;
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    const obj = parsed as Record<string, unknown>;
    if (typeof obj.password !== "string") return null;
    return { password: obj.password, autoUnlock: Boolean(obj.autoUnlock) };
  } catch {
    return null;
  }
}

type ScreenOrientationApiLike = {
  lock?: (orientation: string) => Promise<void>;
  unlock?: () => void;
};

function getScreenOrientationApi(): ScreenOrientationApiLike | undefined {
  return (globalThis as { screen?: { orientation?: ScreenOrientationApiLike } }).screen?.orientation;
}

function floatToInt16(sample: number): number {
  if (!Number.isFinite(sample)) return 0;
  const scaled = Math.round(sample * 32768);
  return scaled < -32768 ? -32768 : scaled > 32767 ? 32767 : scaled;
}

const VALID_PLATFORMS = new Set<Platform>(["windows", "macos", "linux", "ios", "android", "web"]);

/** Returns true on iPadOS devices (including desktop-class Safari UA reporting Macintosh + touch). */
export function isIPadDevice(): boolean {
  if (typeof navigator === "undefined") return false;
  const ua = navigator.userAgent || "";
  if (/iPad/i.test(ua)) return true;
  return /Macintosh/i.test(ua) && (navigator.maxTouchPoints ?? 0) > 1;
}

function parseSafeExternalUrl(raw: string): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    return parsed.toString();
  } catch {
    return null;
  }
}

export function createCapacitorAdapter(opts: CapacitorAdapterOptions): BrowserAdapter {
  const cap = Capacitor as typeof Capacitor & { getPlatform?: () => string };
  const platform: Platform = cap?.getPlatform?.() === "android" ? "android" : "ios";
  const isNativeMobile = platform === "ios" || platform === "android";
  const plugins = (
    Capacitor as unknown as {
      Plugins?: {
        App?: CapacitorAppPluginLike;
        IwrLan?: IwrLanPluginLike;
        IwrQr?: IwrQrPluginLike;
        IwrOrientation?: IwrOrientationPluginLike;
        IwrHaptics?: IwrHapticsPluginLike;
        IwrAudio?: IwrAudioPluginLike;
        IwrClipboard?: IwrClipboardPluginLike;
        IwrSecureStore?: IwrSecureStorePluginLike;
      };
    }
  ).Plugins;
  const lanPlugin = plugins?.IwrLan;
  const qrPlugin = plugins?.IwrQr;
  const orientationPlugin = plugins?.IwrOrientation;
  const hapticsPlugin = plugins?.IwrHaptics;
  const audioPlugin = plugins?.IwrAudio;
  const clipboardPlugin = plugins?.IwrClipboard;
  const secureStorePlugin = plugins?.IwrSecureStore;
  const base = createBrowserAdapter({
    storage: preferencesKV(),
    kind: "mobile",
    platform,
    appVersion: opts.appVersion,
    download: shareDownload,
    nativeLanDiscovery: {
      async probe(candidateAddrs) {
        if (!lanPlugin?.probe) return [];
        try {
          const res = await withNativeTimeout(
            lanPlugin.probe({ candidates: candidateAddrs }),
            NATIVE_LAN_PROBE_TIMEOUT_MS,
            "IwrLan.probe",
          );
          const rawPeers = Array.isArray(res?.peers) ? res.peers : [];
          const now = Date.now();
          const out: (LanPeer & { hostAddrs?: string[]; senders?: string[] })[] = [];
          for (const item of rawPeers) {
            if (!item || typeof item !== "object") continue;
            const r = item as Record<string, unknown>;
            if (!isFingerprint(r.fingerprint) || typeof r.name !== "string" || !r.name.trim()) continue;
            const port =
              typeof r.port === "number" && Number.isInteger(r.port) && r.port >= 1 && r.port <= 65535
                ? r.port
                : DEFAULT_DIRECT_PORT;
            const rawAddrs = Array.isArray(r.addrs) ? r.addrs : [];
            const addrs: string[] = [];
            for (const a of rawAddrs) {
              if (typeof a !== "string") continue;
              const norm = normalizeHostAddr(a, port);
              if (norm && !addrs.includes(norm)) addrs.push(norm);
            }
            if (addrs.length === 0) continue;
            const peerPlatform: Platform =
              typeof r.platform === "string" && VALID_PLATFORMS.has(r.platform as Platform)
                ? (r.platform as Platform)
                : "macos";
            const mac = normalizeMacAddr(r.mac);
            out.push({
              fingerprint: r.fingerprint.trim().toLowerCase(),
              ...(Array.isArray(r.hostAddrs) ? { hostAddrs: r.hostAddrs } : {}),
              ...(Array.isArray(r.senders) ? { senders: r.senders } : {}),
              name: r.name.trim(),
              platform: peerPlatform,
              port,
              addrs,
              ...(mac ? { mac } : {}),
              lastSeen: typeof r.lastSeen === "number" ? r.lastSeen : now,
            });
          }
          return out;
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          return [];
        }
      },
    },
  });

  if (Capacitor.isNativePlatform()) {
    void Keyboard.setAccessoryBarVisible({ isVisible: false }).catch(() => {});
  }

  const applyScreenOrientation = async (mode: ScreenOrientationMode): Promise<void> => {
    if (platform === "ios" && isIPadDevice()) return;
    if (isNativeMobile && typeof orientationPlugin?.setOrientation === "function") {
      try {
        await withNativeTimeout(
          orientationPlugin.setOrientation({ mode }),
          NATIVE_ORIENTATION_TIMEOUT_MS,
          "IwrOrientation.setOrientation",
        );
        return;
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        /* ignore native orientation errors and fall back to screen.orientation */
      }
    }

    try {
      const orientation = getScreenOrientationApi();
      if (mode === "auto") {
        orientation?.unlock?.();
      } else {
        await orientation?.lock?.(mode);
      }
    } catch {
      /* ignore when screen.orientation is unsupported */
    }
  };

  if (platform === "ios" && !isIPadDevice()) {
    void applyScreenOrientation("portrait");
  }

  const appPlugin = plugins?.App;
  const appBridge = createCapacitorAppBridge(appPlugin, base.onDeepLink);
  const keepAwake = createCapacitorKeepAwake({
    isNativeMobile,
    plugin: orientationPlugin,
    onAppResume: appBridge.onAppResume,
  });
  const peripherals = createCapacitorPeripherals({
    isNativeMobile,
    plugin: orientationPlugin,
    onAppResume: appBridge.onAppResume,
    readFallbackState: readDomPeripheralState,
    subscribeFallbackState: subscribeDomPeripheralState,
  });
  const MAX_NATIVE_AUDIO_INFLIGHT = 6;
  const AUDIO_BURST_MAX_TOKENS = 6;
  let audioPcmScratch = new Int16Array(0);
  let nativeAudioFailed = false;
  let audioInFlightPromises = 0;
  let audioBurstTokens = AUDIO_BURST_MAX_TOKENS;
  let audioBurstLastRefillMs = 0;

  const stopNativeAudio = () => {
    nativeAudioFailed = false;
    audioInFlightPromises = 0;
    audioBurstTokens = AUDIO_BURST_MAX_TOKENS;
    audioBurstLastRefillMs = 0;
    if (isNativeMobile && typeof audioPlugin?.stop === "function") {
      void audioPlugin.stop().catch(() => {
        /* ignore native audio stop failures */
      });
    }
  };

  return {
    ...base,
    isBrowser: false,
    async wakeOnLan(wolOpts: WakeOnLanOptions): Promise<WakeOnLanResult> {
      const mac = normalizeMacAddr(wolOpts.mac);
      if (!mac) {
        return { ok: false, error: "invalid_mac" };
      }
      if (typeof lanPlugin?.sendWakeOnLan !== "function") {
        return { ok: false, error: "unavailable" };
      }
      try {
        const res = await withNativeTimeout(
          lanPlugin.sendWakeOnLan({
            mac,
            ...(wolOpts.broadcastAddr ? { broadcastAddr: wolOpts.broadcastAddr } : {}),
            ...(wolOpts.port !== undefined ? { port: wolOpts.port } : {}),
          }),
          NATIVE_LAN_PROBE_TIMEOUT_MS,
          "IwrLan.sendWakeOnLan",
        );
        if (res?.ok === true) {
          return { ok: true };
        }
        const error = typeof res?.error === "string" && res.error ? res.error : "failed";
        return { ok: false, error };
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        const message = extractNativeErrorMessage(err) ?? "failed";
        return { ok: false, error: message };
      }
    },
    async createDownloadSink(name: string, _size: number) {
      return createCapacitorDownloadSink({
        name,
        isNativePlatform: Capacitor.isNativePlatform(),
        filesystem: Filesystem as CapacitorFilesystemLike,
        cacheDirectory: Directory.Cache,
        share: Share,
        onFallbackShare: shareDownload,
      });
    },
    async setFullscreen(on: boolean) {
      if (isNativeMobile && typeof orientationPlugin?.setFullscreen === "function") {
        try {
          await withNativeTimeout(
            orientationPlugin.setFullscreen({ fullscreen: on }),
            NATIVE_ORIENTATION_TIMEOUT_MS,
            "IwrOrientation.setFullscreen",
          );
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          /* ignore native fullscreen errors */
        }
        if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
          window.dispatchEvent(new CustomEvent("iwr:native-fullscreen", { detail: { fullscreen: on } }));
        }
        return;
      }
      if (platform === "ios") {
        if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
          window.dispatchEvent(new CustomEvent("iwr:native-fullscreen", { detail: { fullscreen: on } }));
        }
        return;
      }
      await base.setFullscreen(on);
    },
    async setScreenOrientation(mode: ScreenOrientationMode) {
      await applyScreenOrientation(mode);
    },
    async setKeepAwake(enabled: boolean) {
      await keepAwake.setKeepAwake(enabled);
    },
    async readClipboard() {
      try {
        const { type, value } = await withNativeTimeout(
          Clipboard.read(),
          NATIVE_CLIPBOARD_TIMEOUT_MS,
          "Clipboard.read",
        );
        return type.startsWith("text") ? value : "";
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        return "";
      }
    },
    async readClipboardContent(): Promise<ClipboardContent | null> {
      if (typeof clipboardPlugin?.readContent === "function") {
        try {
          const parsed = parseNativeClipboardResult(
            await withNativeTimeout(
              clipboardPlugin.readContent(),
              NATIVE_CLIPBOARD_TIMEOUT_MS,
              "IwrClipboard.readContent",
            ),
          );
          return parsed.handled ? parsed.content : null;
        } catch (err) {
          if (isNativeBridgeRejection(err)) {
            return null;
          }
          throw err;
        }
      }
      if (!Capacitor.isNativePlatform()) {
        const testHook = readTestClipboardHook();
        if (testHook.present) {
          return testHook.content;
        }
      }
      try {
        const { type, value } = await withNativeTimeout(
          Clipboard.read(),
          NATIVE_CLIPBOARD_TIMEOUT_MS,
          "Clipboard.read",
        );
        if (typeof type === "string" && type.startsWith("image/")) {
          return decodeClipboardDataUrlOrBase64(type, value);
        }
        if (typeof type === "string" && type.startsWith("text") && typeof value === "string" && value.length > 0) {
          return { kind: "text", text: value };
        }
        return null;
      } catch (err) {
        if (isNativeBridgeRejection(err)) {
          return null;
        }
        throw err;
      }
    },
    async peekClipboardMeta(): Promise<ClipboardMeta | null> {
      if (typeof clipboardPlugin?.peekMeta !== "function") {
        return null;
      }
      try {
        const res = await withNativeTimeout(
          clipboardPlugin.peekMeta(),
          NATIVE_CLIPBOARD_TIMEOUT_MS,
          "IwrClipboard.peekMeta",
        );
        if (!res || typeof res !== "object" || Array.isArray(res)) {
          return null;
        }
        const changeCount =
          typeof res.changeCount === "number" && Number.isInteger(res.changeCount)
            ? res.changeCount
            : undefined;
        return {
          ...(changeCount !== undefined ? { changeCount } : {}),
          hasImages: Boolean(res.hasImages),
          hasStrings: Boolean(res.hasStrings),
          hasUrls: Boolean(res.hasUrls),
        };
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        return null;
      }
    },
    async writeClipboard(text) {
      try {
        await withNativeTimeout(
          Clipboard.write({ string: text }),
          NATIVE_CLIPBOARD_TIMEOUT_MS,
          "Clipboard.write",
        );
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        /* ignore */
      }
    },
    async writeClipboardImage(png: Uint8Array): Promise<boolean> {
      if (!(png instanceof Uint8Array) || png.byteLength < 1 || png.byteLength > CLIPBOARD_IMAGE_MAX_BYTES) {
        return false;
      }
      const base64 = encodeUint8ToBase64(png);
      if (typeof clipboardPlugin?.writeImage === "function") {
        try {
          const res = await withNativeTimeout(
            clipboardPlugin.writeImage({ base64, mime: "image/png" }),
            NATIVE_CLIPBOARD_TIMEOUT_MS,
            "IwrClipboard.writeImage",
          );
          return Boolean(res?.ok === true);
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          return false;
        }
      }
      try {
        await withNativeTimeout(
          Clipboard.write({ image: `data:image/png;base64,${base64}` }),
          NATIVE_CLIPBOARD_TIMEOUT_MS,
          "Clipboard.write",
        );
        return true;
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        return false;
      }
    },
    async getSavedPassword(key: string): Promise<string | null> {
      if (!key) return null;
      if (isNativeMobile && typeof secureStorePlugin?.getConnPassword === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.getConnPassword({ key }),
            NATIVE_SECURE_TIMEOUT_MS,
            "IwrSecureStore.getConnPassword",
          );
          if (typeof res?.value === "string") {
            return res.value;
          }
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          /* fall through to legacy NSUserDefaults check */
        }
        const legacy = await base.getSavedPassword(key);
        if (typeof legacy === "string") {
          if (typeof secureStorePlugin.setConnPassword === "function") {
            try {
              await withNativeTimeout(
                secureStorePlugin.setConnPassword({ key, value: legacy }),
                NATIVE_SECURE_TIMEOUT_MS,
                "IwrSecureStore.setConnPassword",
              );
              await base.setSavedPassword(key, null);
            } catch (err) {
              if (!isNativeBridgeRejection(err)) throw err;
              /* keep legacy entry if Keychain migration write fails */
            }
          }
          return legacy;
        }
        return null;
      }
      return base.getSavedPassword(key);
    },
    async setSavedPassword(key: string, password: string | null): Promise<void> {
      if (
        isNativeMobile &&
        typeof secureStorePlugin?.setConnPassword === "function" &&
        typeof secureStorePlugin?.deleteConnPassword === "function"
      ) {
        try {
          if (password === null) {
            await withNativeTimeout(
              secureStorePlugin.deleteConnPassword({ key }),
              NATIVE_SECURE_TIMEOUT_MS,
              "IwrSecureStore.deleteConnPassword",
            );
          } else {
            await withNativeTimeout(
              secureStorePlugin.setConnPassword({ key, value: password }),
              NATIVE_SECURE_TIMEOUT_MS,
              "IwrSecureStore.setConnPassword",
            );
          }
          await base.setSavedPassword(key, null);
          return;
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          /* Keychain locked/timed out: fall back to shielded Preferences storage */
        }
      }
      await base.setSavedPassword(key, password);
    },
    async hasSavedPassword(key: string): Promise<boolean> {
      if (!key) return false;
      if (isNativeMobile && typeof secureStorePlugin?.hasConnPassword === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.hasConnPassword({ key }),
            NATIVE_SECURE_TIMEOUT_MS,
            "IwrSecureStore.hasConnPassword",
          );
          if (res?.hasSaved === true) return true;
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          /* fall through to legacy check */
        }
        return (await base.hasSavedPassword?.(key)) ?? false;
      }
      return (await base.hasSavedPassword?.(key)) ?? false;
    },
    async getSavedUnlockMeta(fingerprint: string): Promise<OsUnlockCredentialMeta> {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) return { hasSaved: false, autoUnlock: false };
      if (isNativeMobile && typeof secureStorePlugin?.getMeta === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.getMeta({ fingerprint: cleanFp }),
            NATIVE_SECURE_TIMEOUT_MS,
            "IwrSecureStore.getMeta",
          );
          return {
            hasSaved: Boolean(res?.hasSaved),
            autoUnlock: Boolean(res?.autoUnlock),
          };
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          return { hasSaved: false, autoUnlock: false };
        }
      }
      return (await base.getSavedUnlockMeta?.(cleanFp)) ?? { hasSaved: false, autoUnlock: false };
    },
    async readSavedUnlockCredentialAuthenticated(
      fingerprint: string,
      options: LocalAuthOptions,
    ): Promise<AuthenticatedUnlockSecretResult> {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) return { ok: false, error: "not_found" };
      if (isNativeMobile && typeof secureStorePlugin?.readAuthenticated === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.readAuthenticated({
              fingerprint: cleanFp,
              reason: options.reason,
              sessionScopeId: options.sessionScopeId,
              targetKey: options.targetKey ?? cleanFp,
            }),
            NATIVE_AUTH_TIMEOUT_MS,
            "IwrSecureStore.readAuthenticated",
          );
          return normalizeAuthSecretResult(res);
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          const message = extractNativeErrorMessage(err);
          return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
        }
      }
      return (await base.readSavedUnlockCredentialAuthenticated?.(cleanFp, options)) ?? { ok: false, error: "not_found" };
    },
    async updateSavedUnlockAuto(
      fingerprint: string,
      autoUnlock: boolean,
      options: LocalAuthOptions,
    ): Promise<LocalAuthResult> {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) return { ok: false, error: "failed", message: "Invalid host fingerprint" };
      if (isNativeMobile && typeof secureStorePlugin?.updateAutoUnlock === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.updateAutoUnlock({
              fingerprint: cleanFp,
              autoUnlock: Boolean(autoUnlock),
              reason: options.reason,
              sessionScopeId: options.sessionScopeId,
              targetKey: options.targetKey ?? cleanFp,
            }),
            NATIVE_AUTH_TIMEOUT_MS,
            "IwrSecureStore.updateAutoUnlock",
          );
          return normalizeLocalAuthResult(res);
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          const message = extractNativeErrorMessage(err);
          return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
        }
      }
      return (await base.updateSavedUnlockAuto?.(cleanFp, autoUnlock, options)) ?? { ok: false, error: "failed" };
    },
    async removeSavedUnlockCredential(fingerprint: string, options: LocalAuthOptions): Promise<LocalAuthResult> {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) return { ok: true };
      if (isNativeMobile && typeof secureStorePlugin?.removeAuthenticated === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.removeAuthenticated({
              fingerprint: cleanFp,
              reason: options.reason,
              sessionScopeId: options.sessionScopeId,
              targetKey: options.targetKey ?? cleanFp,
            }),
            NATIVE_AUTH_TIMEOUT_MS,
            "IwrSecureStore.removeAuthenticated",
          );
          return normalizeLocalAuthResult(res);
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          const message = extractNativeErrorMessage(err);
          return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
        }
      }
      return (await base.removeSavedUnlockCredential?.(cleanFp, options)) ?? { ok: true };
    },
    async authenticateLocalOwner(options: LocalAuthOptions): Promise<LocalAuthResult> {
      if (isNativeMobile && typeof secureStorePlugin?.authenticate === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.authenticate({
              reason: options.reason,
              sessionScopeId: options.sessionScopeId,
              targetKey: options.targetKey,
            }),
            NATIVE_AUTH_TIMEOUT_MS,
            "IwrSecureStore.authenticate",
          );
          return normalizeLocalAuthResult(res);
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          const message = extractNativeErrorMessage(err);
          return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
        }
      }
      return (await base.authenticateLocalOwner?.(options)) ?? { ok: false, error: "unavailable" };
    },
    async clearLocalAuthSession(sessionScopeId?: string): Promise<void> {
      if (isNativeMobile && typeof secureStorePlugin?.clearAuthSession === "function") {
        await withNativeTimeout(
          secureStorePlugin.clearAuthSession({ sessionScopeId }),
          NATIVE_SECURE_TIMEOUT_MS,
          "IwrSecureStore.clearAuthSession",
        ).catch(() => {});
        return;
      }
      await base.clearLocalAuthSession?.(sessionScopeId);
    },
    async getSavedUnlockCredential(fingerprint: string): Promise<OsUnlockCredential | null> {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) return null;
      if (isNativeMobile && typeof secureStorePlugin?.get === "function") {
        try {
          const res = await withNativeTimeout(
            secureStorePlugin.get({ fingerprint: cleanFp }),
            NATIVE_SECURE_TIMEOUT_MS,
            "IwrSecureStore.get",
          );
          return parseUnlockCredentialJson(res?.value);
        } catch (err) {
          if (!isNativeBridgeRejection(err)) throw err;
          return null;
        }
      }
      return (await base.getSavedUnlockCredential?.(cleanFp)) ?? null;
    },
    async setSavedUnlockCredential(fingerprint: string, cred: OsUnlockCredential | null): Promise<void> {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) {
        throw new Error("Invalid host fingerprint");
      }
      if (
        isNativeMobile &&
        typeof secureStorePlugin?.set === "function" &&
        typeof secureStorePlugin?.delete === "function"
      ) {
        if (cred === null) {
          await withNativeTimeout(
            secureStorePlugin.delete({ fingerprint: cleanFp }),
            NATIVE_SECURE_TIMEOUT_MS,
            "IwrSecureStore.delete",
          );
        } else {
          await withNativeTimeout(
            secureStorePlugin.set({
              fingerprint: cleanFp,
              value: JSON.stringify({
                password: cred.password,
                autoUnlock: Boolean(cred.autoUnlock),
              }),
            }),
            NATIVE_SECURE_TIMEOUT_MS,
            "IwrSecureStore.set",
          );
        }
        return;
      }
      await base.setSavedUnlockCredential?.(cleanFp, cred);
    },
    openExternal(url) {
      const safe = parseSafeExternalUrl(url);
      if (!safe) return;
      if (typeof window !== "undefined") {
        window.open(safe, "_blank", "noopener,noreferrer");
      }
    },
    async consumeInitialDeepLink() {
      const fromBase = await base.consumeInitialDeepLink?.();
      if (fromBase) return fromBase;
      const buffered = appBridge.consumeBufferedDeepLink();
      if (buffered) return buffered;
      try {
        const launch = await appPlugin?.getLaunchUrl?.();
        if (typeof launch?.url === "string") {
          return parseConnectLink(launch.url);
        }
      } catch {
        /* ignore */
      }
      return null;
    },
    onDeepLink: appBridge.onDeepLink,
    onAppResume: appBridge.onAppResume,
    getPeripheralState: peripherals.getPeripheralState,
    onPeripheralStateChange: peripherals.onPeripheralStateChange,
    triggerHaptic(kind: HapticFeedbackKind) {
      if (isNativeMobile && typeof hapticsPlugin?.trigger === "function") {
        void hapticsPlugin.trigger({ kind }).catch(() => {
          /* ignore native haptic failures */
        });
        return;
      }
      if (typeof navigator !== "undefined" && typeof navigator.vibrate === "function") {
        try {
          let durationMs: number;
          switch (kind) {
            case "medium":
              durationMs = 20;
              break;
            case "rigid":
              durationMs = 14;
              break;
            case "light":
              durationMs = 10;
              break;
            case "selection":
              durationMs = 5;
              break;
          }
          navigator.vibrate(durationMs);
        } catch {
          /* ignore when vibration API is unavailable or blocked */
        }
      }
    },
    playAudioFrame(frame: DecodedAudioFrame): boolean {
      if (!isNativeMobile || nativeAudioFailed || typeof audioPlugin?.enqueue !== "function") {
        return false;
      }
      const frames = frame.frameCount;
      if (frames <= 0 || frame.sampleRate <= 0 || frame.left.length < frames) {
        return false;
      }
      // Safe overload backpressure: drop excess packets when native audio bridge falls behind.
      if (audioInFlightPromises >= MAX_NATIVE_AUDIO_INFLIGHT) {
        return true;
      }
      const now =
        typeof performance !== "undefined" && typeof performance.now === "function"
          ? performance.now()
          : Date.now();
      const frameDurationMs = Math.max(1, (frames / frame.sampleRate) * 1000);
      if (audioBurstLastRefillMs === 0) {
        audioBurstLastRefillMs = now;
      } else if (now > audioBurstLastRefillMs) {
        const refill = (now - audioBurstLastRefillMs) / frameDurationMs;
        if (refill >= 0.01) {
          audioBurstTokens = Math.min(AUDIO_BURST_MAX_TOKENS, audioBurstTokens + refill);
          audioBurstLastRefillMs = now;
        }
      }
      if (audioBurstTokens < 1) {
        return true;
      }
      audioBurstTokens -= 1;

      const neededSamples = frames * 2;
      if (audioPcmScratch.length < neededSamples) {
        audioPcmScratch = new Int16Array(neededSamples);
      }
      const left = frame.left;
      const right = frame.right;
      for (let i = 0; i < frames; i++) {
        const l = left[i] ?? 0;
        const r = i < right.length ? (right[i] ?? 0) : l;
        audioPcmScratch[i * 2] = floatToInt16(l);
        audioPcmScratch[i * 2 + 1] = floatToInt16(r);
      }
      const byteView = new Uint8Array(audioPcmScratch.buffer, audioPcmScratch.byteOffset, neededSamples * 2);
      const pcm16 = encodeUint8ToBase64(byteView);
      try {
        const res = audioPlugin.enqueue({ pcm16, frames, sampleRate: frame.sampleRate });
        if (res && typeof (res as Promise<unknown>).then === "function") {
          audioInFlightPromises += 1;
          void (res as Promise<unknown>).then(
            () => {
              audioInFlightPromises = Math.max(0, audioInFlightPromises - 1);
            },
            (err) => {
              audioInFlightPromises = Math.max(0, audioInFlightPromises - 1);
              if (isNativeBridgeRejection(err)) {
                nativeAudioFailed = true;
              }
            },
          );
        }
      } catch (err) {
        if (!isNativeBridgeRejection(err)) throw err;
        nativeAudioFailed = true;
        return false;
      }
      return true;
    },
    stopAudioPlayback() {
      stopNativeAudio();
    },
    ...(typeof qrPlugin?.scan === "function"
      ? {
          async scanQrCode(): Promise<QrScanResult> {
            const scanFn = qrPlugin.scan;
            if (typeof scanFn !== "function") {
              return { error: "scan_unavailable" };
            }
            try {
              const res = await scanFn();
              if (typeof res?.text === "string" && res.text.trim().length > 0) {
                return { text: res.text.trim() };
              }
              if (res?.cancelled === true) {
                return { cancelled: true };
              }
              if (typeof res?.error === "string" && res.error) {
                return { error: res.error };
              }
              return { cancelled: true };
            } catch (err) {
              if (!isNativeBridgeRejection(err)) throw err;
              return { error: extractNativeErrorMessage(err) ?? "scan_failed" };
            }
          },
        }
      : {}),
    dispose() {
      peripherals.dispose();
      keepAwake.dispose();
      stopNativeAudio();
      appBridge.dispose();
      base.dispose();
    },
  };
}
