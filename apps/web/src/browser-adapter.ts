/**
 * Serverless Direct P2P PlatformAdapter for browser (`@iwr/web`) and Capacitor iOS (`@iwr/mobile`).
 * Connects directly to hosts over `ws://<ip>:<port>/iwr-direct` via `@iwr/core` with zero central signaling.
 */
import {
  DEFAULT_DIRECT_PORT,
  defaultSettings,
  coalesceDevices,
  deviceAddresses,
  findDevice,
  normalizeFingerprint,
  fileSourceFromBlob,
  fromBase64,
  isFingerprint,
  memorySink,
  normalizeHostAddr,
  normalizeMacAddr,
  parseConnectLink,
  randomId,
  sanitizeFileName,
  toBase64,
  type AddressBookEntry,
  type AuthenticatedUnlockSecretResult,
  type ClipboardContent,
  type ConnectLinkData,
  type FileSink,
  type FileSource,
  type HelloClientInfo,
  type LanPeer,
  type LocalAuthOptions,
  type LocalAuthResult,
  type OsUnlockCredential,
  type OsUnlockCredentialMeta,
  type Platform,
  type PlatformAdapter,
  type RecentEntry,
  type Settings,
  type Unsubscribe,
  type ViewerParams,
} from "@iwr/protocol";
import { createBrowserLocalAuth } from "./browser-local-auth";
import {
  readNavigatorClipboardContent,
  readTestClipboardHook,
  writeNavigatorClipboardImage,
} from "./clipboard";
import {
  readDomPeripheralState,
  subscribeDomPeripheralState,
} from "./peripherals";
import { normalizePersistedViewer, type KeyValueStorage } from "./storage";

export const STORAGE_KEYS = {
  /** `{ id }` stable client identifier generated locally. */
  identity: "iwr.identity",
  settings: "iwr.settings",
  recents: "iwr.recents",
  addressBook: "iwr.addressBook",
  savedPasswords: "iwr.savedPasswords",
  unlockCreds: "iwr.unlockCreds.v1",
  unlockKey: "iwr.unlockKey.v1",
} as const;

const MAX_RECENTS = 50;
const SAVED_PW_AUTH_MIGRATED_V2_KEY = "iwr.migrated.savedPwAuthV2";
const AUDIO_DEFAULT_MIGRATED_V3_KEY = "iwr.migrated.audioDefaultV3";
const LAN_PEER_TTL_MS = 45_000;
const LAN_POLL_INTERVAL_MS = 12_000;
const BEACON_TIMEOUT_MS = 1_200;
const BEACON_CONCURRENCY = 16;
const VALID_PLATFORMS = new Set<Platform>(["windows", "macos", "linux", "ios", "android", "web"]);

type BeaconObservation = LanPeer & { hostAddrs?: string[]; senders?: string[] };

export interface NativeLanDiscoveryHook {
  probe(candidateAddrs: string[]): Promise<BeaconObservation[]>;
  subscribe?(cb: (peers: BeaconObservation[]) => void): Unsubscribe;
}

export interface BrowserAdapterOptions {
  storage: KeyValueStorage;
  kind: "web" | "mobile";
  platform: Platform;
  appVersion: string;
  /** Delivers a finished download; resolves with the saved path/name. Default (web): Blob + <a download>. */
  download?: (name: string, bytes: Uint8Array) => Promise<string>;
  /** Optional native LAN/Tailscale discovery hook (e.g. Capacitor iOS UDP + Bonjour plugin). */
  nativeLanDiscovery?: NativeLanDiscoveryHook;
  /** Opts out of automatic polling timers when subscribing to `onLanPeers`. */
  disableAutoLanPoll?: boolean;
}

export interface BrowserAdapter extends PlatformAdapter {
  readonly kind: "web" | "mobile";
  /** Resolves once local client identity and settings are loaded from storage. */
  readonly ready: Promise<void>;
  /** Detaches deep-link listeners. */
  dispose(): void;
}

class Topic<T> {
  private ls = new Set<(v: T) => void>();
  on(cb: (v: T) => void): Unsubscribe {
    this.ls.add(cb);
    return () => {
      this.ls.delete(cb);
    };
  }
  emit(v: T): void {
    for (const l of [...this.ls]) l(v);
  }
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

function mergeSettings(base: Settings, patch: Partial<Settings>): Settings {
  const rawPort = patch.listenPort ?? base.listenPort;
  const listenPort =
    typeof rawPort === "number" && Number.isInteger(rawPort) && rawPort >= 1024 && rawPort <= 65535
      ? rawPort
      : base.listenPort;

  return {
    listenPort,
    lanDiscovery: typeof patch.lanDiscovery === "boolean" ? patch.lanDiscovery : base.lanDiscovery,
    deviceName: typeof patch.deviceName === "string" && patch.deviceName.trim() ? patch.deviceName : base.deviceName,
    language: patch.language === "en" || patch.language === "zh-CN" ? patch.language : base.language,
    theme:
      patch.theme === "light" || patch.theme === "dark" || patch.theme === "system" ? patch.theme : base.theme,
    allowIncoming: typeof patch.allowIncoming === "boolean" ? patch.allowIncoming : base.allowIncoming,
    acceptMethods: { ...base.acceptMethods, ...(isObj(patch.acceptMethods) ? patch.acceptMethods : {}) },
    tempPasswordPolicy: patch.tempPasswordPolicy ?? base.tempPasswordPolicy,
    permanentPasswordSet: false,
    defaultPermissions: {
      ...base.defaultPermissions,
      ...(isObj(patch.defaultPermissions) ? patch.defaultPermissions : {}),
    },
    quality: { ...base.quality, ...(isObj(patch.quality) ? patch.quality : {}) },
    autoStart: typeof patch.autoStart === "boolean" ? patch.autoStart : base.autoStart,
    closeBehavior:
      patch.closeBehavior === "ask" || patch.closeBehavior === "minimize" || patch.closeBehavior === "quit"
        ? patch.closeBehavior
        : base.closeBehavior,
    shareAudio: typeof patch.shareAudio === "boolean" ? patch.shareAudio : base.shareAudio,
    clipboardSync: typeof patch.clipboardSync === "boolean" ? patch.clipboardSync : base.clipboardSync,
    autoLockOnDisconnect:
      patch.autoLockOnDisconnect === "auto" ||
      patch.autoLockOnDisconnect === "always" ||
      patch.autoLockOnDisconnect === "if_was_locked" ||
      patch.autoLockOnDisconnect === "never"
        ? patch.autoLockOnDisconnect
        : base.autoLockOnDisconnect,
    privacyCurtainPolicy:
      patch.privacyCurtainPolicy === "off" ||
      patch.privacyCurtainPolicy === "auto" ||
      patch.privacyCurtainPolicy === "always"
        ? patch.privacyCurtainPolicy
        : base.privacyCurtainPolicy,
    allowRemoteUnlock:
      typeof patch.allowRemoteUnlock === "boolean" ? patch.allowRemoteUnlock : base.allowRemoteUnlock,
    requireAuthForSavedPassword:
      typeof patch.requireAuthForSavedPassword === "boolean"
        ? patch.requireAuthForSavedPassword
        : typeof base.requireAuthForSavedPassword === "boolean"
          ? base.requireAuthForSavedPassword
          : true,
    viewer: normalizePersistedViewer(patch.viewer, base.viewer),
  };
}

// Saved passwords are obfuscated (base64 UTF-8) so they do not appear in plain text in devtools dumps.
const enc = new TextEncoder();
const dec = new TextDecoder();
const obfuscate = (s: string) => toBase64(enc.encode(s));
const deobfuscate = (s: string) => dec.decode(fromBase64(s));
const UNLOCK_FP_RE = /^[0-9a-f]{16,64}$/;

type StoredUnlockEntry =
  | { v: 1; alg: "AES-GCM"; iv: string; ct: string; autoUnlock?: boolean }
  | { v: 1; alg: "obfuscated"; data: string; autoUnlock?: boolean };

function normalizeUnlockFingerprint(fingerprint: string): string | null {
  if (typeof fingerprint !== "string") return null;
  const clean = fingerprint.trim().toLowerCase();
  return UNLOCK_FP_RE.test(clean) ? clean : null;
}

function getSubtleCrypto(): SubtleCrypto | null {
  const c = globalThis.crypto;
  if (
    !c ||
    typeof c.getRandomValues !== "function" ||
    !c.subtle ||
    typeof c.subtle.importKey !== "function" ||
    typeof c.subtle.encrypt !== "function" ||
    typeof c.subtle.decrypt !== "function"
  ) {
    return null;
  }
  return c.subtle;
}

function parseUnlockCredPayload(raw: unknown): OsUnlockCredential | null {
  if (!isObj(raw) || typeof raw.password !== "string") return null;
  return {
    password: raw.password,
    autoUnlock: Boolean(raw.autoUnlock),
  };
}

/** Web default download: hand the bytes to the browser as a Blob download. */
export async function blobDownload(name: string, bytes: Uint8Array): Promise<string> {
  const safe = sanitizeFileName(name);
  const mime = /\.png$/i.test(safe) ? "image/png" : "application/octet-stream";
  const url = URL.createObjectURL(new Blob([bytes as Uint8Array<ArrayBuffer>], { type: mime }));
  const a = document.createElement("a");
  a.href = url;
  a.download = safe;
  a.rel = "noopener";
  a.style.display = "none";
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  return safe;
}

function pickFilesWithInput(): Promise<FileSource[]> {
  return new Promise((resolve) => {
    const input = document.createElement("input");
    input.type = "file";
    input.multiple = true;
    input.style.display = "none";
    let settled = false;
    let focusTimer: ReturnType<typeof setTimeout> | null = null;
    const onWindowFocus = () => {
      if (settled || focusTimer !== null) return;
      focusTimer = setTimeout(() => {
        focusTimer = null;
        done([]);
      }, 500);
    };
    const done = (files: FileSource[]) => {
      if (settled) return;
      settled = true;
      if (focusTimer !== null) {
        clearTimeout(focusTimer);
        focusTimer = null;
      }
      if (typeof window !== "undefined") {
        window.removeEventListener("focus", onWindowFocus);
      }
      input.remove();
      resolve(files);
    };
    input.addEventListener("change", () => done(Array.from(input.files ?? [], (f) => fileSourceFromBlob(f))));
    input.addEventListener("cancel", () => done([]));
    if (typeof window !== "undefined") {
      window.addEventListener("focus", onWindowFocus);
    }
    document.body.appendChild(input);
    input.click();
  });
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

function isRfc1918Ipv4(host: string): boolean {
  return (
    host.startsWith("192.168.") ||
    host.startsWith("10.") ||
    /^172\.(1[6-9]|2\d|3[0-1])\./.test(host)
  );
}

function normalizedDeviceFields(addr: string, rawAlts: unknown, rawFp: unknown) {
  const fingerprint = normalizeFingerprint(rawFp);
  const altAddrs = Array.isArray(rawAlts) ? deviceAddresses({ addr, altAddrs: rawAlts }).slice(1) : [];
  return {
    ...(fingerprint ? { fingerprint } : {}),
    ...(altAddrs.length ? { altAddrs } : {}),
  };
}
function privateSubnet(addr: string): string | undefined {
  const host = addr.split(":", 1)[0]!;
  if (!/^\d+\.\d+\.\d+\.\d+$/.test(host) || !isRfc1918Ipv4(host)) return undefined;
  return host.slice(0, host.lastIndexOf("."));
}

const isLoopbackHostAddr = (addr: string): boolean => /^(?:127\.|localhost:|\[::1\]:)/i.test(addr);

function resolveBeacon(hosts: string[], senders: Iterable<string>): string[] {
  const seen = new Set(senders);
  const addrs = hosts.filter((a) => seen.has(a));
  for (const a of hosts) if (!seen.has(a)) addrs.push(a);
  const subnets = new Set(hosts.map(privateSubnet));
  for (const addr of seen) {
    if (hosts.length > 0 && isLoopbackHostAddr(addr)) continue;
    const subnet = privateSubnet(addr);
    if (!hosts.includes(addr) && !(subnet && subnets.has(subnet))) addrs.push(addr);
  }
  return addrs;
}

function beaconHosts(raw: readonly unknown[], port: number): string[] {
  const hosts = new Set<string>();
  for (const addr of raw) {
    const norm = typeof addr === "string" && normalizeHostAddr(addr, port);
    if (norm && !isLoopbackHostAddr(norm)) hosts.add(norm);
  }
  return [...hosts];
}

function parseBeaconJson(raw: unknown, respondingAddr: string): BeaconObservation | null {
  if (!isObj(raw) || raw.t !== "iwr-beacon") return null;
  if (!isFingerprint(raw.fingerprint)) return null;
  if (typeof raw.name !== "string" || !raw.name.trim()) return null;
  const plat = typeof raw.platform === "string" && VALID_PLATFORMS.has(raw.platform as Platform)
    ? (raw.platform as Platform)
    : null;
  if (!plat) return null;
  if (typeof raw.port !== "number" || !Number.isInteger(raw.port) || raw.port < 1 || raw.port > 65535) {
    return null;
  }
  if (!Array.isArray(raw.addrs)) return null;

  const normalizedResponding = normalizeHostAddr(respondingAddr, raw.port);
  const hostAddrs = beaconHosts(raw.addrs, raw.port);
  const senders = normalizedResponding ? [normalizedResponding] : [];
  const addrs = resolveBeacon(hostAddrs, senders);
  if (addrs.length === 0) return null;

  const mac = normalizeMacAddr(raw.mac);
  return {
    fingerprint: raw.fingerprint.trim().toLowerCase(),
    hostAddrs,
    senders,
    name: raw.name.slice(0, 256),
    platform: plat,
    port: raw.port,
    addrs,
    ...(mac ? { mac } : {}),
    lastSeen: Date.now(),
  };
}

async function fetchBeacon(addr: string): Promise<BeaconObservation | null> {
  if (typeof fetch !== "function") return null;
  const controller = typeof AbortController === "function" ? new AbortController() : null;
  const timer = controller ? setTimeout(() => controller.abort(), BEACON_TIMEOUT_MS) : null;
  try {
    const res = await fetch(`http://${addr}/iwr-beacon`, {
      method: "GET",
      mode: "cors",
      cache: "no-store",
      ...(controller ? { signal: controller.signal } : {}),
    });
    if (!res.ok) return null;
    const json = (await res.json()) as unknown;
    return parseBeaconJson(json, addr);
  } catch {
    return null;
  } finally {
    if (timer !== null) clearTimeout(timer);
  }
}

function scrubLocationSearch(): void {
  if (typeof window === "undefined" || !window.location?.search) return;
  try {
    window.history?.replaceState?.(null, "", window.location.pathname + window.location.hash);
  } catch {
    // Ignore history security errors in restricted WebViews
  }
}

function extractLocationDeepLink(loc: { href?: string; search?: string; hash?: string } | undefined): ConnectLinkData | null {
  if (!loc) return null;
  if (typeof loc.hash === "string" && loc.hash) {
    const fromHash = parseConnectLink(loc.hash);
    if (fromHash) return fromHash;
  }
  if (typeof loc.search === "string" && loc.search) {
    const sp = new URLSearchParams(loc.search);
    const connectParam = sp.get("connect");
    if (connectParam) {
      const fromParam = parseConnectLink(connectParam);
      if (fromParam) {
        scrubLocationSearch();
        return fromParam;
      }
    }
    if (sp.has("addr") || sp.has("host")) {
      const fromSearch = parseConnectLink(`#/connect?${sp.toString()}`);
      if (fromSearch) {
        scrubLocationSearch();
        return fromSearch;
      }
    }
  }
  if (typeof loc.href === "string" && loc.href) {
    const fromHref = parseConnectLink(loc.href);
    if (fromHref && loc.search) {
      scrubLocationSearch();
    }
    return fromHref;
  }
  return null;
}

export function createBrowserAdapter(opts: BrowserAdapterOptions): BrowserAdapter {
  const { storage, kind, platform, appVersion } = opts;
  const download = opts.download ?? blobDownload;

  const defaults = defaultSettings(
    kind === "mobile" ? (platform === "android" ? "iwRemote Android" : "iwRemote iOS") : "iwRemote Web",
    { mobile: kind === "mobile" },
  );

  let clientId = randomId(8);
  let settings: Settings = defaults;
  let disposed = false;
  const viewerParams = new Map<string, ViewerParams>();

  const settingsTopic = new Topic<Settings>();
  const lanPeersTopic = new Topic<LanPeer[]>();
  const recentsTopic = new Topic<RecentEntry[]>();
  const addressBookTopic = new Topic<AddressBookEntry[]>();
  const lanPeersMap = new Map<string, LanPeer>();
  const observations = new Map<string, Map<string, number>>();
  let lanSubscriberCount = 0;
  let lanPollTimer: ReturnType<typeof setInterval> | null = null;
  let nativeLanUnsub: Unsubscribe | null = null;
  let activeProbePromise: Promise<void> | null = null;
  const deepLinkListeners = new Set<(link: ConnectLinkData) => void>();

  const globalRoot = (typeof window !== "undefined" ? window : globalThis) as unknown as EventTarget & {
    __IWR_INITIAL_URL__?: unknown;
    location?: { href?: string; search?: string; hash?: string };
  };

  let pendingInitialLink: ConnectLinkData | null = (() => {
    if (typeof globalRoot.__IWR_INITIAL_URL__ === "string" && globalRoot.__IWR_INITIAL_URL__) {
      const parsed = parseConnectLink(globalRoot.__IWR_INITIAL_URL__);
      globalRoot.__IWR_INITIAL_URL__ = undefined;
      if (parsed) return parsed;
    }
    const loc = typeof location !== "undefined" ? location : globalRoot.location;
    return extractLocationDeepLink(loc);
  })();

  const onCustomDeepLink = (ev: Event) => {
    if (disposed) return;
    const detail = (ev as CustomEvent).detail;
    if (typeof detail !== "string") return;
    const parsed = parseConnectLink(detail);
    if (!parsed) return;
    globalRoot.__IWR_INITIAL_URL__ = undefined;
    if (deepLinkListeners.size > 0) {
      for (const cb of [...deepLinkListeners]) cb(parsed);
    } else {
      pendingInitialLink = parsed;
    }
  };

  if (typeof globalRoot.addEventListener === "function") {
    globalRoot.addEventListener("iwr:deep-link", onCustomDeepLink);
  }

  const readJson = async (key: string): Promise<unknown> => {
    const raw = await storage.get(key).catch(() => null);
    if (raw === null) return undefined;
    try {
      return JSON.parse(raw) as unknown;
    } catch {
      return undefined;
    }
  };
  const writeJson = (key: string, value: unknown) => storage.set(key, JSON.stringify(value));
  let storageWriteChain: Promise<void> = Promise.resolve();
  const enqueueStorageWrite = <T>(op: () => Promise<T>): Promise<T> => {
    const run = storageWriteChain.then(op, op);
    storageWriteChain = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  };

  const ready = (async () => {
    const savedId = await readJson(STORAGE_KEYS.identity);
    if (isObj(savedId) && typeof savedId.id === "string" && savedId.id.length > 0 && savedId.id.length <= 128) {
      clientId = savedId.id;
    } else {
      await writeJson(STORAGE_KEYS.identity, { id: clientId }).catch(() => {});
    }
    const s = await readJson(STORAGE_KEYS.settings);
    if (isObj(s)) {
      settings = mergeSettings(defaults, s as Partial<Settings>);
    }
    const migratedV2 = (await storage.get(SAVED_PW_AUTH_MIGRATED_V2_KEY).catch(() => null)) === "1";
    const migratedV3 = (await storage.get(AUDIO_DEFAULT_MIGRATED_V3_KEY).catch(() => null)) === "1";
    let shouldPersistMigratedSettings = false;
    if (!migratedV2) {
      settings = { ...settings, requireAuthForSavedPassword: true };
      shouldPersistMigratedSettings = true;
    }
    if (!migratedV3) {
      settings = {
        ...settings,
        shareAudio: true,
        defaultPermissions: { ...settings.defaultPermissions, audio: true },
      };
      shouldPersistMigratedSettings = true;
    }
    if (shouldPersistMigratedSettings && isObj(s)) {
      await writeJson(STORAGE_KEYS.settings, settings).catch(() => {});
    }
    if (!migratedV2) {
      await storage.set(SAVED_PW_AUTH_MIGRATED_V2_KEY, "1").catch(() => {});
    }
    if (!migratedV3) {
      await storage.set(AUDIO_DEFAULT_MIGRATED_V3_KEY, "1").catch(() => {});
    }
  })();

  const parseStoredRecents = async (): Promise<RecentEntry[]> => {
    const v = await readJson(STORAGE_KEYS.recents);
    if (!Array.isArray(v)) return [];
    const out: RecentEntry[] = [];
    for (const item of v) {
      if (!isObj(item) || typeof item.addr !== "string") continue;
      const norm = normalizeHostAddr(item.addr, DEFAULT_DIRECT_PORT);
      if (!norm) continue;
      const mac = normalizeMacAddr(item.mac);
      out.push({
        addr: norm,
        ...normalizedDeviceFields(norm, item.altAddrs, item.fingerprint),
        ...(mac ? { mac } : {}),
        name: typeof item.name === "string" && item.name ? item.name : norm,
        platform: (typeof item.platform === "string" ? item.platform : "windows") as Platform,
        lastConnected: typeof item.lastConnected === "number" ? item.lastConnected : 0,
      });
    }
    return coalesceDevices(out.sort((a, b) => b.lastConnected - a.lastConnected)).slice(0, MAX_RECENTS);
  };

  const listRecents = parseStoredRecents;

  const listAddressBook = async (): Promise<AddressBookEntry[]> => {
    const v = await readJson(STORAGE_KEYS.addressBook);
    if (!Array.isArray(v)) return [];
    const out: AddressBookEntry[] = [];
    for (const item of v) {
      if (!isObj(item) || typeof item.id !== "string" || !item.id || typeof item.addr !== "string") continue;
      const norm = normalizeHostAddr(item.addr, DEFAULT_DIRECT_PORT);
      if (!norm || typeof item.alias !== "string" || !item.alias) continue;
      const mac = normalizeMacAddr(item.mac);
      out.push({
        id: item.id,
        addr: norm,
        ...normalizedDeviceFields(norm, item.altAddrs, item.fingerprint),
        ...(mac ? { mac } : {}),
        alias: item.alias,
        ...(typeof item.platform === "string" ? { platform: item.platform as Platform } : {}),
        ...(typeof item.note === "string" && item.note ? { note: item.note } : {}),
      });
    }
    return coalesceDevices(out);
  };

  const readSavedPasswords = async (): Promise<Record<string, string>> => {
    const v = await readJson(STORAGE_KEYS.savedPasswords);
    return isObj(v) ? (v as Record<string, string>) : {};
  };

  let unlockWriteChain: Promise<void> = Promise.resolve();

  const loadOrCreateUnlockKey = async (subtle: SubtleCrypto, createIfMissing: boolean): Promise<CryptoKey | null> => {
    const stored = await storage.get(STORAGE_KEYS.unlockKey).catch(() => null);
    if (typeof stored === "string" && stored) {
      try {
        const keyBytes = fromBase64(stored);
        if (keyBytes.byteLength === 32) {
          return await subtle.importKey("raw", new Uint8Array(keyBytes), { name: "AES-GCM" }, false, [
            "encrypt",
            "decrypt",
          ]);
        }
      } catch {
        /* regenerate below if allowed */
      }
    }
    if (!createIfMissing) return null;
    const rawKey = new Uint8Array(32);
    globalThis.crypto.getRandomValues(rawKey);
    await storage.set(STORAGE_KEYS.unlockKey, toBase64(rawKey));
    return await subtle.importKey("raw", rawKey, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
  };

  const readUnlockMap = async (): Promise<Record<string, StoredUnlockEntry>> => {
    const v = await readJson(STORAGE_KEYS.unlockCreds);
    return isObj(v) ? (v as Record<string, StoredUnlockEntry>) : {};
  };

  const localAuth = createBrowserLocalAuth(storage);

  const readUnlockCredential = async (fp: string): Promise<OsUnlockCredential | null> => {
    const map = await readUnlockMap();
    const entry = map[fp];
    if (!isObj(entry)) return null;
    try {
      if (entry.alg === "AES-GCM" && typeof entry.iv === "string" && typeof entry.ct === "string") {
        const subtle = getSubtleCrypto();
        if (!subtle) return null;
        const key = await loadOrCreateUnlockKey(subtle, false);
        if (!key) return null;
        const plainBuf = await subtle.decrypt(
          { name: "AES-GCM", iv: new Uint8Array(fromBase64(entry.iv)) },
          key,
          new Uint8Array(fromBase64(entry.ct)),
        );
        return parseUnlockCredPayload(JSON.parse(dec.decode(new Uint8Array(plainBuf))));
      }
      if (entry.alg === "obfuscated" && typeof entry.data === "string") {
        return parseUnlockCredPayload(JSON.parse(deobfuscate(entry.data)));
      }
    } catch {
      return null;
    }
    return null;
  };

  const writeUnlockCredential = async (fp: string, cred: OsUnlockCredential | null): Promise<void> => {
    const run = unlockWriteChain.then(async () => {
      const map = await readUnlockMap();
      if (cred === null) {
        delete map[fp];
        if (Object.keys(map).length === 0) {
          await storage.remove(STORAGE_KEYS.unlockCreds);
        } else {
          await writeJson(STORAGE_KEYS.unlockCreds, map);
        }
        return;
      }
      const autoUnlock = Boolean(cred.autoUnlock);
      const payloadJson = JSON.stringify({
        password: cred.password,
        autoUnlock,
      });
      const subtle = getSubtleCrypto();
      let record: StoredUnlockEntry | null = null;
      if (subtle) {
        try {
          const key = await loadOrCreateUnlockKey(subtle, true);
          if (key) {
            const iv = new Uint8Array(12);
            globalThis.crypto.getRandomValues(iv);
            const cipherBuf = await subtle.encrypt({ name: "AES-GCM", iv }, key, enc.encode(payloadJson));
            record = {
              v: 1,
              alg: "AES-GCM",
              iv: toBase64(iv),
              ct: toBase64(new Uint8Array(cipherBuf)),
              autoUnlock,
            };
          }
        } catch {
          record = null;
        }
      }
      if (!record) {
        record = { v: 1, alg: "obfuscated", data: obfuscate(payloadJson), autoUnlock };
      }
      map[fp] = record;
      await writeJson(STORAGE_KEYS.unlockCreds, map);
    });
    unlockWriteChain = run.catch(() => {});
    await run;
  };

  const pruneLanPeers = (now = Date.now()) => {
    for (const [fp, peer] of lanPeersMap.entries()) {
      if (now - peer.lastSeen > LAN_PEER_TTL_MS) {
        lanPeersMap.delete(fp);
        observations.delete(fp);
      }
    }
  };

  const snapshotLanPeers = (): LanPeer[] => {
    pruneLanPeers();
    return [...lanPeersMap.values()].sort(
      (a, b) => b.lastSeen - a.lastSeen || a.name.localeCompare(b.name),
    );
  };

  const syncDiscoveredPeers = async (learned: ReadonlyMap<string, LanPeer>) => {
    if (!learned.size || disposed) return;
    await enqueueStorageWrite(async () => {
      if (disposed) return;
      const [recents, book] = await Promise.all([listRecents(), listAddressBook()]);
      const sync = (rows: (RecentEntry | AddressBookEntry)[]) => {
        let changed = false;
        for (const row of rows) {
          const peer = row.fingerprint && learned.get(row.fingerprint);
          if (!peer) continue;
          const stale = (addr: string) => {
            const subnet = privateSubnet(addr);
            return subnet && !peer.addrs.includes(addr) && peer.addrs.some((a) => privateSubnet(a) === subnet);
          };
          if (peer.mac && peer.mac !== row.mac) {
            row.mac = peer.mac;
            changed = true;
          }
          if ("lastConnected" in row && stale(row.addr)) {
            row.addr = peer.addrs[0]!;
            changed = true;
          }
          const alts = deviceAddresses(row, peer).filter((a) => a !== row.addr && !stale(a));
          if (alts.length !== (row.altAddrs?.length ?? 0) || alts.some((a, i) => a !== row.altAddrs?.[i])) {
            row.altAddrs = alts.length ? alts : undefined;
            changed = true;
          }
        }
        return changed;
      };
      if (sync(recents)) {
        const next = coalesceDevices(recents);
        await writeJson(STORAGE_KEYS.recents, next);
        if (!disposed) recentsTopic.emit(next);
      }
      if (sync(book)) {
        const next = coalesceDevices(book);
        await writeJson(STORAGE_KEYS.addressBook, next);
        if (!disposed) addressBookTopic.emit(next);
      }
    }).catch(() => {});
  };

  const mergeLanPeers = (incoming: readonly BeaconObservation[]) => {
    const now = Date.now();
    pruneLanPeers(now);
    const learned = new Map<string, LanPeer>();
    for (const p of incoming) {
      const fp = normalizeFingerprint(p.fingerprint);
      if (!fp) continue;
      const port = Number.isInteger(p.port) ? p.port : DEFAULT_DIRECT_PORT;
      const existing = lanPeersMap.get(fp);
      const seen = (existing?.port === port && observations.get(fp)) || new Map<string, number>();
      for (const [a, when] of seen) if (now - when > LAN_PEER_TTL_MS) seen.delete(a);
      for (const raw of p.senders ?? []) {
        const addr = normalizeHostAddr(raw, port);
        if (addr) seen.set(addr, now);
      }
      const hosts = beaconHosts(p.hostAddrs ?? p.addrs, port);
      let addrs = resolveBeacon(hosts, seen.keys());
      if (!addrs.length && p.hostAddrs === undefined && p.senders === undefined) {
        addrs = deviceAddresses({ addrs: p.addrs.map((a) => normalizeHostAddr(a, port) ?? "") });
      }
      if (!addrs.length) continue;
      const mac = normalizeMacAddr(p.mac) ?? existing?.mac;
      const peer = {
        fingerprint: fp,
        name: p.name || existing?.name || fp,
        platform: p.platform,
        port,
        addrs,
        ...(mac ? { mac } : {}),
        lastSeen: Math.max(existing?.lastSeen ?? 0, p.lastSeen || now),
      };
      observations.set(fp, seen);
      lanPeersMap.set(fp, peer);
      learned.set(fp, peer);
    }
    lanPeersTopic.emit(snapshotLanPeers());
    return syncDiscoveredPeers(learned);
  };

  const collectCandidateAddrs = async (): Promise<string[]> => {
    const seen = new Set<string>();
    const add = (raw: string | undefined) => {
      if (!raw) return;
      const norm = normalizeHostAddr(raw, DEFAULT_DIRECT_PORT);
      if (norm) seen.add(norm);
    };
    const [recents, book] = await Promise.all([
      parseStoredRecents().catch(() => [] as RecentEntry[]),
      listAddressBook().catch(() => [] as AddressBookEntry[]),
    ]);
    for (const r of recents) {
      add(r.addr);
      for (const alt of r.altAddrs ?? []) add(alt);
    }
    for (const b of book) {
      add(b.addr);
      for (const alt of b.altAddrs ?? []) add(alt);
    }
    const loc = typeof window !== "undefined" ? window.location : undefined;
    if (loc && (kind === "mobile" || loc.protocol !== "https:")) {
      const host = (loc.hostname || "").trim();
      if (host && isRfc1918Ipv4(host)) {
        add(`${host}:${settings.listenPort || DEFAULT_DIRECT_PORT}`);
        if (settings.listenPort && settings.listenPort !== DEFAULT_DIRECT_PORT) {
          add(`${host}:${DEFAULT_DIRECT_PORT}`);
        }
      }
    }
    return [...seen];
  };

  const canUseHttpBeaconFetch = (): boolean => {
    if (typeof fetch !== "function") return false;
    if (kind === "mobile") return true;
    const proto = typeof window !== "undefined" ? window.location?.protocol : undefined;
    return proto !== "https:";
  };

  const probeHttpBeacons = async (candidates: readonly string[]): Promise<LanPeer[]> => {
    if (candidates.length === 0) return [];
    const results: LanPeer[] = [];
    let cursor = 0;
    const workerCount = Math.min(BEACON_CONCURRENCY, candidates.length);
    const workers = Array.from({ length: workerCount }, async () => {
      while (cursor < candidates.length && !disposed) {
        const addr = candidates[cursor++]!;
        const peer = await fetchBeacon(addr);
        if (peer) results.push(peer);
      }
    });
    await Promise.all(workers);
    return results;
  };

  const runProbeLanPeers = async (): Promise<void> => {
    if (disposed) return;
    if (activeProbePromise) return activeProbePromise;
    activeProbePromise = (async () => {
      try {
        await ready;
        const candidates = await collectCandidateAddrs();
        const [nativePeers, httpPeers] = await Promise.all([
          opts.nativeLanDiscovery?.probe(candidates).catch(() => [] as LanPeer[]) ?? Promise.resolve([] as LanPeer[]),
          canUseHttpBeaconFetch() ? probeHttpBeacons(candidates) : Promise.resolve([] as LanPeer[]),
        ]);
        if (!disposed) {
          await mergeLanPeers([...nativePeers, ...httpPeers]);
        }
      } finally {
        activeProbePromise = null;
      }
    })();
    return activeProbePromise;
  };

  const stopLanPolling = () => {
    if (lanPollTimer !== null) {
      clearInterval(lanPollTimer);
      lanPollTimer = null;
    }
    if (nativeLanUnsub) {
      nativeLanUnsub();
      nativeLanUnsub = null;
    }
  };

  const adapter: BrowserAdapter = {
    kind,
    platform,
    canHost: false,
    isBrowser: true,
    appVersion,
    ready,

    getClientIdentity(): HelloClientInfo {
      return {
        id: clientId,
        name: settings.deviceName,
        platform,
      };
    },

    async listLanPeers() {
      return snapshotLanPeers();
    },

    onLanPeers(cb) {
      const off = lanPeersTopic.on(cb);
      lanSubscriberCount += 1;
      if (lanSubscriberCount === 1 && !disposed) {
        if (opts.nativeLanDiscovery?.subscribe && !nativeLanUnsub) {
          nativeLanUnsub = opts.nativeLanDiscovery.subscribe((peers) => {
            if (!disposed) void mergeLanPeers(peers);
          });
        }
        if (!opts.disableAutoLanPoll) {
          void runProbeLanPeers();
          lanPollTimer = setInterval(() => {
            if (!disposed) void runProbeLanPeers();
          }, LAN_POLL_INTERVAL_MS);
        }
      }
      return () => {
        off();
        lanSubscriberCount = Math.max(0, lanSubscriberCount - 1);
        if (lanSubscriberCount === 0) {
          stopLanPolling();
        }
      };
    },

    async probeLanPeers() {
      await runProbeLanPeers();
    },

    async openViewer(params) {
      viewerParams.set(params.sessionId, params);
      window.location.hash = `#/view/${params.sessionId}`;
    },
    async takeViewerParams(sessionId) {
      const p = viewerParams.get(sessionId) ?? null;
      viewerParams.delete(sessionId);
      return p;
    },
    closeViewer() {
      if (document.fullscreenElement && typeof document.exitFullscreen === "function") {
        void document.exitFullscreen().catch(() => {});
      }
      window.location.hash = "#/";
    },
    async setFullscreen(on) {
      const el = document.documentElement;
      try {
        if (on && !document.fullscreenElement && typeof el.requestFullscreen === "function") {
          await el.requestFullscreen();
        } else if (!on && document.fullscreenElement && typeof document.exitFullscreen === "function") {
          await document.exitFullscreen();
        }
      } catch {
        /* iPhone Safari has no element fullscreen; not fatal */
      }
    },

    async getSettings() {
      await ready;
      return settings;
    },
    async updateSettings(patch) {
      await ready;
      settings = mergeSettings(settings, patch);
      await writeJson(STORAGE_KEYS.settings, settings).catch(() => {});
      settingsTopic.emit(settings);
      return settings;
    },
    onSettings: (cb) => settingsTopic.on(cb),

    async getSavedPassword(key) {
      const v = (await readSavedPasswords())[key];
      if (typeof v !== "string") return null;
      try {
        return deobfuscate(v);
      } catch {
        return null;
      }
    },
    async setSavedPassword(key, password) {
      await enqueueStorageWrite(async () => {
        const all = await readSavedPasswords();
        if (password === null) delete all[key];
        else all[key] = obfuscate(password);
        await writeJson(STORAGE_KEYS.savedPasswords, all);
      });
    },
    async hasSavedPassword(key) {
      const all = await readSavedPasswords();
      return typeof all[key] === "string";
    },

    async getSavedUnlockMeta(fingerprint): Promise<OsUnlockCredentialMeta> {
      const fp = normalizeUnlockFingerprint(fingerprint);
      if (!fp) return { hasSaved: false, autoUnlock: false };
      const entry = (await readUnlockMap())[fp];
      if (!isObj(entry)) return { hasSaved: false, autoUnlock: false };
      const validEntry =
        (entry.alg === "AES-GCM" && typeof entry.iv === "string" && typeof entry.ct === "string") ||
        (entry.alg === "obfuscated" && typeof entry.data === "string");
      if (!validEntry) return { hasSaved: false, autoUnlock: false };
      return { hasSaved: true, autoUnlock: Boolean(entry.autoUnlock) };
    },

    async authenticateLocalOwner(options: LocalAuthOptions): Promise<LocalAuthResult> {
      return localAuth.authenticate(options);
    },

    async clearLocalAuthSession(sessionScopeId?: string): Promise<void> {
      localAuth.clearSession(sessionScopeId);
    },

    async readSavedUnlockCredentialAuthenticated(
      fingerprint: string,
      options: LocalAuthOptions,
    ): Promise<AuthenticatedUnlockSecretResult> {
      const fp = normalizeUnlockFingerprint(fingerprint);
      if (!fp) return { ok: false, error: "not_found" };
      const cred = await readUnlockCredential(fp);
      if (!cred) return { ok: false, error: "not_found" };
      const auth = await localAuth.authenticate({
        ...options,
        targetKey: options.targetKey ?? fp,
      });
      if (!auth.ok) {
        return {
          ok: false,
          error: auth.error ?? "failed",
          ...(auth.message ? { message: auth.message } : {}),
        };
      }
      return { ok: true, password: cred.password, autoUnlock: cred.autoUnlock };
    },

    async updateSavedUnlockAuto(
      fingerprint: string,
      autoUnlock: boolean,
      options: LocalAuthOptions,
    ): Promise<LocalAuthResult> {
      const fp = normalizeUnlockFingerprint(fingerprint);
      if (!fp) return { ok: false, error: "failed", message: "Invalid host fingerprint" };
      const existing = await readUnlockCredential(fp);
      if (!existing) return { ok: false, error: "failed", message: "not_found" };
      if (autoUnlock) {
        const auth = await localAuth.authenticate({
          ...options,
          targetKey: options.targetKey ?? fp,
        });
        if (!auth.ok) return auth;
      }
      await writeUnlockCredential(fp, {
        password: existing.password,
        autoUnlock: Boolean(autoUnlock),
      });
      return { ok: true };
    },

    async removeSavedUnlockCredential(fingerprint: string, options: LocalAuthOptions): Promise<LocalAuthResult> {
      const fp = normalizeUnlockFingerprint(fingerprint);
      if (!fp) return { ok: true };
      const map = await readUnlockMap();
      if (!isObj(map[fp])) return { ok: true };
      const auth = await localAuth.authenticate({
        ...options,
        targetKey: options.targetKey ?? fp,
      });
      if (auth.ok || auth.error === "not_configured" || auth.error === "unavailable") {
        await writeUnlockCredential(fp, null);
        return { ok: true };
      }
      return auth;
    },

    async getSavedUnlockCredential(fingerprint) {
      const fp = normalizeUnlockFingerprint(fingerprint);
      if (!fp) return null;
      return readUnlockCredential(fp);
    },

    async setSavedUnlockCredential(fingerprint, cred) {
      const fp = normalizeUnlockFingerprint(fingerprint);
      if (!fp) {
        throw new Error("Invalid host fingerprint");
      }
      await writeUnlockCredential(fp, cred);
    },

    listRecents,
    onRecents: (cb) => recentsTopic.on(cb),
    async addRecent(entry) {
      const addr = normalizeHostAddr(entry.addr);
      if (!addr) return;
      const { fingerprint, altAddrs, mac, ...rest } = entry;
      const fields = normalizedDeviceFields(addr, altAddrs, fingerprint);
      const resolvedMac = normalizeMacAddr(mac);
      const emitted = await enqueueStorageWrite(async () => {
        const liveMac = resolvedMac ?? (fields.fingerprint ? lanPeersMap.get(fields.fingerprint)?.mac : undefined);
        const incoming: RecentEntry = {
          ...rest,
          addr,
          ...fields,
          ...(liveMac ? { mac: liveMac } : {}),
        };
        const list = coalesceDevices([incoming, ...await listRecents()]);
        list.sort((a, b) => b.lastConnected - a.lastConnected);
        const next = list.slice(0, MAX_RECENTS);
        await writeJson(STORAGE_KEYS.recents, next);
        return next;
      });
      recentsTopic.emit(emitted);
    },
    async removeRecent(addrOrFp) {
      const target = addrOrFp.trim();
      if (!target) return;
      const normTarget = normalizeHostAddr(target, DEFAULT_DIRECT_PORT);
      const lowerTarget = target.toLowerCase();
      const emitted = await enqueueStorageWrite(async () => {
        await writeJson(
          STORAGE_KEYS.recents,
          (await parseStoredRecents()).filter(
            (r) =>
              r.addr !== target &&
              (normTarget === null || r.addr !== normTarget) &&
              (!r.fingerprint || r.fingerprint.toLowerCase() !== lowerTarget),
          ),
        );
        return listRecents();
      });
      recentsTopic.emit(emitted);
    },
    listAddressBook,
    onAddressBook: (cb) => addressBookTopic.on(cb),
    async upsertAddressBook(entry) {
      const addr = normalizeHostAddr(entry.addr);
      if (!addr || !entry.id.trim()) return;
      const { fingerprint, altAddrs, mac, note, ...rest } = entry;
      const fields = normalizedDeviceFields(addr, altAddrs, fingerprint);
      const explicitMac = normalizeMacAddr(mac);
      const explicitNote = typeof note === "string" && note.trim() ? note.trim() : undefined;
      const emitted = await enqueueStorageWrite(async () => {
        const list = await listAddressBook();
        const byId = list.find((e) => e.id === entry.id);
        const hadSavedMac = Boolean(byId?.mac);
        const resolvedMac =
          explicitMac ?? (!hadSavedMac && fields.fingerprint ? lanPeersMap.get(fields.fingerprint)?.mac : undefined);
        const incoming: AddressBookEntry = {
          ...rest,
          addr,
          ...fields,
          ...(resolvedMac ? { mac: resolvedMac } : {}),
          ...(explicitNote ? { note: explicitNote } : {}),
        };
        const match = byId ?? findDevice(list, incoming);
        const index = match ? list.indexOf(match) : list.length;
        if (match) {
          list.splice(index, 1);
          incoming.id = match.id;
          if (!byId || !incoming.alias.trim()) incoming.alias = match.alias;
          if (!byId) {
            const preservedNote = match.note ?? explicitNote;
            if (preservedNote) incoming.note = preservedNote;
            else delete incoming.note;
          }
          if (!byId || findDevice([match], incoming)) list.unshift(match);
        }
        const next = coalesceDevices([incoming, ...list]);
        const merged = next.shift()!;
        if (byId) {
          if (resolvedMac) merged.mac = resolvedMac;
          else delete merged.mac;
          if (explicitNote) merged.note = explicitNote;
          else delete merged.note;
        } else if (!merged.note) {
          delete merged.note;
        }
        next.splice(index, 0, merged);
        await writeJson(STORAGE_KEYS.addressBook, next);
        return next;
      });
      addressBookTopic.emit(emitted);
    },
    async removeAddressBook(id) {
      const emitted = await enqueueStorageWrite(async () => {
        await writeJson(
          STORAGE_KEYS.addressBook,
          (await listAddressBook()).filter((e) => e.id !== id),
        );
        return listAddressBook();
      });
      addressBookTopic.emit(emitted);
    },

    async readClipboard() {
      try {
        return (await navigator.clipboard?.readText()) ?? "";
      } catch {
        return "";
      }
    },
    async readClipboardContent(): Promise<ClipboardContent | null> {
      const testHook = readTestClipboardHook();
      if (testHook.present) {
        return testHook.content;
      }
      return readNavigatorClipboardContent();
    },
    async writeClipboard(text) {
      try {
        await navigator.clipboard?.writeText(text);
      } catch {
        /* permission denied */
      }
    },
    writeClipboardImage: writeNavigatorClipboardImage,

    pickFiles: pickFilesWithInput,
    async createDownloadSink(name: string, _size: number): Promise<FileSink> {
      const mem = memorySink(name);
      return {
        write: (chunk) => mem.write(chunk),
        abort: () => mem.abort(),
        async close() {
          await mem.close();
          return download(name, mem.result());
        },
      };
    },

    openExternal(url) {
      const safe = parseSafeExternalUrl(url);
      if (!safe) return;
      window.open(safe, "_blank", "noopener,noreferrer");
    },

    async consumeInitialDeepLink() {
      if (typeof globalRoot.__IWR_INITIAL_URL__ === "string" && globalRoot.__IWR_INITIAL_URL__) {
        const dyn = parseConnectLink(globalRoot.__IWR_INITIAL_URL__);
        globalRoot.__IWR_INITIAL_URL__ = undefined;
        if (dyn) {
          pendingInitialLink = null;
          return dyn;
        }
      }
      const next = pendingInitialLink;
      pendingInitialLink = null;
      return next;
    },

    onDeepLink(cb) {
      deepLinkListeners.add(cb);
      return () => {
        deepLinkListeners.delete(cb);
      };
    },

    async getPeripheralState() {
      return readDomPeripheralState();
    },

    onPeripheralStateChange(cb) {
      return subscribeDomPeripheralState(cb);
    },

    dispose() {
      disposed = true;
      localAuth.dispose();
      stopLanPolling();
      lanPeersMap.clear();
      observations.clear();
      if (typeof globalRoot.removeEventListener === "function") {
        globalRoot.removeEventListener("iwr:deep-link", onCustomDeepLink);
      }
      deepLinkListeners.clear();
    },
  };
  return adapter;
}
