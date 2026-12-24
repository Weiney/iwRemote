/**
 * Native Desktop PlatformAdapter bridging `@iwr/ui` to `crates/iwr-desktop` (`tao` + `wry`)
 * via `window.__IWR_NATIVE__`.
 */
import {
  CLIPBOARD_IMAGE_MAX_BYTES,
  defaultSettings,
  fileSourceFromBlob,
  fromBase64,
  normalizeFingerprint,
  normalizeMacAddr,
  parseConnectLink,
  randomId,
  toBase64,
  type ActiveHostSession,
  type AddressBookEntry,
  type AuthenticatedUnlockSecretResult,
  type ClipboardContent,
  type CloseBehavior,
  type ConnectLinkData,
  type DisplayInfo,
  type FileSink,
  type FileSource,
  type HelloClientInfo,
  type HostControl,
  type HostListenStatus,
  type IncomingRequest,
  type LanPeer,
  type LocalAuthErrorCode,
  type LocalAuthOptions,
  type LocalAuthResult,
  type OsPermissionState,
  type OsUnlockCredential,
  type OsUnlockCredentialMeta,
  type Platform,
  type PlatformAdapter,
  type PrivacyCurtainPolicy,
  type RecentEntry,
  type SessionMode,
  type Settings,
  type ShortcutGrabState,
  type ShortcutGrabUpdate,
  type Unsubscribe,
  type UpdateCheckResult,
  type UpdateInstallOptions,
  type UpdateInstallResult,
  type ViewerParams,
  type VirtualDisplayDriver,
  type VirtualDisplayInstallResult,
  type VirtualDisplayInstallTarget,
  type VirtualDisplaySetupInfo,
  type VirtualDisplayStatus,
  type WakeOnLanOptions,
  type WakeOnLanResult,
  type WinlogonServiceStatus,
} from "@iwr/protocol";

import { parseNativeClipboardResult } from "./clipboard";
import { normalizeKeyboardPopupMode, normalizeOutputScalePermille, normalizeTouchMode } from "./storage";

export { defaultSettings, fromBase64, toBase64 };

export interface NativeBridgeEvent {
  event: string;
  payload: unknown;
}

export interface NativeBridge {
  invoke<T = unknown>(method: string, params?: unknown): Promise<T>;
  onEvent(cb: (evt: NativeBridgeEvent) => void): Unsubscribe;
}

export interface NativeBootInfo {
  platform?: Platform;
  appVersion?: string;
  clientId?: string;
  hostFingerprint?: string;
  deviceName?: string;
  startMinimized?: boolean;
}

declare global {
  interface Window {
    __IWR_NATIVE__?: NativeBridge;
    __IWR_NATIVE_BOOT__?: NativeBootInfo;
  }
}

export interface NativeDesktopAdapterOptions {
  platform?: Platform;
  appVersion?: string;
}

export interface NativeDesktopAdapter extends PlatformAdapter {
  readonly kind: "desktop";
  readonly ready: Promise<void>;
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

const OS_PERMISSION_STATES = new Set<string>(["granted", "denied", "not-determined", "unsupported"]);
const UNLOCK_FP_RE = /^[0-9a-f]{16,64}$/;
const LOCAL_AUTH_ERRORS = new Set<LocalAuthErrorCode>(["canceled", "failed", "not_configured", "unavailable"]);
const PLATFORMS = new Set<Platform>(["windows", "macos", "linux", "ios", "android", "web"]);
const VD_DRIVERS = new Set<VirtualDisplayDriver>([
  "vdd",
  "mtt-vdd",
  "cgvirtual",
  "xrandr",
  "companion",
  "simulated",
  "none",
]);
const LINUX_DISPLAY_ENVS = new Set(["x11", "xwayland", "wayland", "headless"]);

function normalizeVirtualDisplayStatus(raw: unknown): VirtualDisplayStatus {
  if (!isObj(raw)) {
    return {
      supported: false,
      driver: "none",
      maxDisplays: 0,
      displays: [],
      privacyCurtain: false,
    };
  }
  const driver: VirtualDisplayDriver =
    typeof raw.driver === "string" && VD_DRIVERS.has(raw.driver as VirtualDisplayDriver)
      ? (raw.driver as VirtualDisplayDriver)
      : "none";
  const policy = raw.privacyCurtainPolicy;
  const privacyCurtainPolicy: PrivacyCurtainPolicy | undefined =
    policy === "off" || policy === "auto" || policy === "always" ? policy : undefined;
  return {
    supported: Boolean(raw.supported),
    driver,
    maxDisplays: typeof raw.maxDisplays === "number" && Number.isFinite(raw.maxDisplays) ? raw.maxDisplays : 0,
    displays: Array.isArray(raw.displays) ? (raw.displays as DisplayInfo[]) : [],
    privacyCurtain: Boolean(raw.privacyCurtain),
    ...(typeof raw.privacyCurtainEnabled === "boolean"
      ? { privacyCurtainEnabled: raw.privacyCurtainEnabled }
      : {}),
    ...(privacyCurtainPolicy ? { privacyCurtainPolicy } : {}),
    ...(typeof raw.privacyCurtainSupported === "boolean"
      ? { privacyCurtainSupported: raw.privacyCurtainSupported }
      : {}),
    ...(typeof raw.snugInstalled === "boolean" ? { snugInstalled: raw.snugInstalled } : {}),
    ...(typeof raw.snugRunning === "boolean" ? { snugRunning: raw.snugRunning } : {}),
  };
}

function normalizeVirtualDisplaySetupInfo(
  raw: unknown,
  fallbackPlatform: Platform,
): { info: VirtualDisplaySetupInfo; hasStatus: boolean } {
  const obj = isObj(raw) ? raw : {};
  const hasStatus = isObj(obj.status);
  const status = normalizeVirtualDisplayStatus(obj.status);
  const platform: Platform =
    typeof obj.platform === "string" && PLATFORMS.has(obj.platform as Platform)
      ? (obj.platform as Platform)
      : fallbackPlatform;
  const info: VirtualDisplaySetupInfo = {
    platform,
    status,
    ready: Boolean(obj.ready),
    ...(typeof obj.parsecVddReady === "boolean" ? { parsecVddReady: obj.parsecVddReady } : {}),
    ...(typeof obj.mttVddReady === "boolean" ? { mttVddReady: obj.mttVddReady } : {}),
    ...(typeof obj.mttVddInstalled === "boolean" ? { mttVddInstalled: obj.mttVddInstalled } : {}),
    ...(typeof obj.wingetAvailable === "boolean" ? { wingetAvailable: obj.wingetAvailable } : {}),
    ...(typeof obj.snugInstalled === "boolean" ? { snugInstalled: obj.snugInstalled } : {}),
    ...(typeof obj.snugRunning === "boolean" ? { snugRunning: obj.snugRunning } : {}),
    ...(typeof obj.snugConfiguredScreens === "number" && Number.isFinite(obj.snugConfiguredScreens)
      ? { snugConfiguredScreens: obj.snugConfiguredScreens }
      : {}),
    ...(typeof obj.linuxDisplayEnv === "string" && LINUX_DISPLAY_ENVS.has(obj.linuxDisplayEnv)
      ? { linuxDisplayEnv: obj.linuxDisplayEnv as VirtualDisplaySetupInfo["linuxDisplayEnv"] }
      : {}),
    companionDisplays: Array.isArray(obj.companionDisplays) ? (obj.companionDisplays as DisplayInfo[]) : [],
  };
  return { info, hasStatus };
}

function normalizeUnlockFingerprint(fingerprint: string): string | null {
  if (typeof fingerprint !== "string") return null;
  const clean = fingerprint.trim().toLowerCase();
  return UNLOCK_FP_RE.test(clean) ? clean : null;
}

function asLocalAuthErrorCode(raw: unknown): LocalAuthErrorCode | undefined {
  return typeof raw === "string" && LOCAL_AUTH_ERRORS.has(raw as LocalAuthErrorCode)
    ? (raw as LocalAuthErrorCode)
    : undefined;
}

function normalizeLocalAuthResult(raw: unknown): LocalAuthResult {
  if (!isObj(raw)) return { ok: false, error: "failed" };
  if (raw.ok === true) return { ok: true };
  const error = asLocalAuthErrorCode(raw.error) ?? "failed";
  const message = typeof raw.message === "string" && raw.message ? raw.message : undefined;
  return message ? { ok: false, error, message } : { ok: false, error };
}

function normalizeUpdateCheckResult(raw: unknown, fallbackVersion: string): UpdateCheckResult {
  if (!isObj(raw) || typeof raw.latestVersion !== "string" || typeof raw.releaseTag !== "string") {
    throw new Error("Invalid update check response");
  }
  const currentVersion =
    typeof raw.currentVersion === "string" && raw.currentVersion ? raw.currentVersion : fallbackVersion;
  return {
    currentVersion,
    latestVersion: raw.latestVersion,
    updateAvailable: Boolean(raw.updateAvailable),
    releaseTag: raw.releaseTag,
    ...(typeof raw.releaseUrl === "string" && raw.releaseUrl ? { releaseUrl: raw.releaseUrl } : {}),
    ...(typeof raw.releaseNotes === "string" && raw.releaseNotes ? { releaseNotes: raw.releaseNotes } : {}),
    ...(typeof raw.assetName === "string" && raw.assetName ? { assetName: raw.assetName } : {}),
    ...(typeof raw.assetSize === "number" && Number.isFinite(raw.assetSize) ? { assetSize: raw.assetSize } : {}),
    ...(typeof raw.verifiedSignature === "boolean" ? { verifiedSignature: raw.verifiedSignature } : {}),
  };
}

function normalizeUpdateInstallResult(raw: unknown): UpdateInstallResult {
  if (!isObj(raw)) {
    return { ok: false, error: "update_install_failed" };
  }
  if (raw.ok === true) {
    return {
      ok: true,
      ...(typeof raw.installedVersion === "string" && raw.installedVersion
        ? { installedVersion: raw.installedVersion }
        : {}),
      ...(typeof raw.relaunching === "boolean" ? { relaunching: raw.relaunching } : {}),
    };
  }
  const error = typeof raw.error === "string" && raw.error ? raw.error : "update_install_failed";
  return {
    ok: false,
    ...(typeof raw.relaunching === "boolean" ? { relaunching: raw.relaunching } : {}),
    error,
  };
}

function normalizeAuthenticatedSecretResult(raw: unknown): AuthenticatedUnlockSecretResult {
  if (!isObj(raw)) return { ok: false, error: "failed" };
  if (raw.ok === true && typeof raw.password === "string") {
    return { ok: true, password: raw.password, autoUnlock: Boolean(raw.autoUnlock) };
  }
  const error: LocalAuthErrorCode | "not_found" =
    raw.error === "not_found" ? "not_found" : (asLocalAuthErrorCode(raw.error) ?? "failed");
  const message = typeof raw.message === "string" && raw.message ? raw.message : undefined;
  return message ? { ok: false, error, message } : { ok: false, error };
}

function isOsPermissionState(v: unknown): v is OsPermissionState {
  return typeof v === "string" && OS_PERMISSION_STATES.has(v);
}

function normalizeNativeSettings(raw: Settings): Settings {
  if (!isObj(raw)) return raw;
  const normalizedClose: CloseBehavior =
    raw.closeBehavior === "minimize" || raw.closeBehavior === "quit" ? raw.closeBehavior : "ask";
  const rawPerms = isObj(raw.defaultPermissions) ? raw.defaultPermissions : undefined;
  const needsPermDefault = Boolean(rawPerms && typeof rawPerms.terminal !== "boolean");
  const normalizedPerms: Settings["defaultPermissions"] | undefined = needsPermDefault
    ? { ...(raw.defaultPermissions ?? { control: true, clipboard: true, files: true, audio: true }), terminal: true }
    : undefined;
  if (!isObj(raw.viewer)) {
    if (normalizedClose === raw.closeBehavior && !normalizedPerms) return raw;
    return {
      ...raw,
      closeBehavior: normalizedClose,
      ...(normalizedPerms ? { defaultPermissions: normalizedPerms } : {}),
    };
  }
  const rawMode = (raw.viewer as { touchMode?: unknown }).touchMode;
  const rawPopupMode = (raw.viewer as { keyboardPopupMode?: unknown }).keyboardPopupMode;
  const rawScalePermille = (raw.viewer as { outputScalePermille?: unknown }).outputScalePermille;
  const rawShortcutGrab = (raw.viewer as { shortcutGrabEnabled?: unknown }).shortcutGrabEnabled;
  const normalizedMode = normalizeTouchMode(rawMode, "touchpad");
  const normalizedPopupMode = normalizeKeyboardPopupMode(rawPopupMode, "auto");
  const normalizedScalePermille = normalizeOutputScalePermille(rawScalePermille, 1000);
  const normalizedShortcutGrab = typeof rawShortcutGrab === "boolean" ? rawShortcutGrab : true;
  if (
    normalizedClose === raw.closeBehavior &&
    normalizedMode === rawMode &&
    normalizedPopupMode === rawPopupMode &&
    normalizedScalePermille === rawScalePermille &&
    normalizedShortcutGrab === rawShortcutGrab &&
    !normalizedPerms
  ) {
    return raw;
  }
  return {
    ...raw,
    closeBehavior: normalizedClose,
    ...(normalizedPerms ? { defaultPermissions: normalizedPerms } : {}),
    viewer: {
      ...raw.viewer,
      touchMode: normalizedMode,
      keyboardPopupMode: normalizedPopupMode,
      outputScalePermille: normalizedScalePermille,
      shortcutGrabEnabled: normalizedShortcutGrab,
    },
  };
}

function detectDesktopPlatform(): Platform {
  if (typeof navigator === "undefined") return "windows";
  const ua = navigator.userAgent || "";
  if (/Mac/i.test(ua)) return "macos";
  if (/Linux/i.test(ua)) return "linux";
  return "windows";
}

function normalizeLanPeers(raw: unknown): LanPeer[] {
  if (!Array.isArray(raw)) return [];
  const out: LanPeer[] = [];
  for (const item of raw) {
    if (!isObj(item) || typeof item.fingerprint !== "string") continue;
    const lastSeen =
      typeof item.lastSeen === "number"
        ? item.lastSeen
        : typeof item.lastSeenMs === "number"
          ? item.lastSeenMs
          : Date.now();
    const mac = normalizeMacAddr(item.mac);
    out.push({
      fingerprint: item.fingerprint,
      name: typeof item.name === "string" && item.name ? item.name : item.fingerprint,
      platform: (typeof item.platform === "string" ? item.platform : "windows") as Platform,
      port: typeof item.port === "number" ? item.port : 21120,
      addrs: Array.isArray(item.addrs) ? item.addrs.filter((a): a is string => typeof a === "string") : [],
      ...(mac ? { mac } : {}),
      lastSeen,
    });
  }
  return out;
}

function coerceDeepLink(raw: unknown): ConnectLinkData | null {
  if (!raw) return null;
  if (typeof raw === "string") {
    return parseConnectLink(raw);
  }
  if (isObj(raw) && typeof raw.addr === "string" && raw.addr) {
    return raw as unknown as ConnectLinkData;
  }
  return null;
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

export function createNativeDesktopAdapter(
  bridge: NativeBridge,
  opts: NativeDesktopAdapterOptions = {},
): NativeDesktopAdapter {
  const boot: NativeBootInfo | undefined =
    typeof window !== "undefined" ? window.__IWR_NATIVE_BOOT__ : undefined;

  const platform: Platform = opts.platform ?? boot?.platform ?? detectDesktopPlatform();
  const appVersion: string = opts.appVersion ?? boot?.appVersion ?? "3.0.0";

  let clientId =
    typeof boot?.clientId === "string" && boot.clientId.length > 0 ? boot.clientId : randomId(8);
  let hostFingerprint = normalizeFingerprint(boot?.hostFingerprint);
  let currentDeviceName =
    typeof boot?.deviceName === "string" && boot.deviceName.trim()
      ? boot.deviceName
      : "iwRemote Desktop";

  let disposed = false;
  let updatingDepth = 0;
  let pushedDuringUpdate = false;

  const listenStatusTopic = new Topic<HostListenStatus>();
  const lanPeersTopic = new Topic<LanPeer[]>();
  const settingsTopic = new Topic<Settings>();
  const recentsTopic = new Topic<RecentEntry[]>();
  const addressBookTopic = new Topic<AddressBookEntry[]>();
  const passwordsTopic = new Topic<{ temp: string; hasPermanent: boolean }>();
  const sessionsTopic = new Topic<ActiveHostSession[]>();
  const incomingTopic = new Topic<IncomingRequest>();
  const osPermissionsTopic = new Topic<{ screen: OsPermissionState; accessibility: OsPermissionState }>();
  const vdStatusTopic = new Topic<VirtualDisplayStatus>();
  const clipboardTopic = new Topic<string>();
  const closeRequestedTopic = new Topic<void>();
  const shortcutGrabTopic = new Topic<ShortcutGrabState>();
  const deepLinkListeners = new Set<(link: ConnectLinkData) => void>();
  let bufferedDeepLink: ConnectLinkData | null = null;
  let lastHandledDeepLink: { key: string; at: number } | null = null;
  const DEEP_LINK_DEDUP_MS = 1500;

  const deepLinkKey = (link: ConnectLinkData): string => JSON.stringify(link);
  const isDuplicateDeepLink = (link: ConnectLinkData): boolean =>
    lastHandledDeepLink !== null &&
    lastHandledDeepLink.key === deepLinkKey(link) &&
    Date.now() - lastHandledDeepLink.at < DEEP_LINK_DEDUP_MS;
  const markDeepLinkHandled = (link: ConnectLinkData): void => {
    lastHandledDeepLink = { key: deepLinkKey(link), at: Date.now() };
  };

  const deliverDeepLink = (link: ConnectLinkData | null) => {
    if (!link || disposed) return;
    if (isDuplicateDeepLink(link)) return;
    if (deepLinkListeners.size > 0) {
      markDeepLinkHandled(link);
      if (bufferedDeepLink && deepLinkKey(bufferedDeepLink) === deepLinkKey(link)) {
        bufferedDeepLink = null;
      }
      for (const cb of [...deepLinkListeners]) cb(link);
    } else {
      bufferedDeepLink = link;
    }
  };

  const offBridge = bridge.onEvent(({ event, payload }) => {
    if (disposed) return;
    switch (event) {
      case "settings:changed":
        if (isObj(payload)) {
          const s = normalizeNativeSettings(payload as unknown as Settings);
          if (typeof s.deviceName === "string" && s.deviceName.trim()) {
            currentDeviceName = s.deviceName;
          }
          if (updatingDepth > 0) {
            pushedDuringUpdate = true;
          }
          settingsTopic.emit(s);
        }
        break;
      case "host:listen-status":
        if (isObj(payload)) {
          const nextFp = normalizeFingerprint(payload.fingerprint);
          if (nextFp) hostFingerprint = nextFp;
          listenStatusTopic.emit(payload as unknown as HostListenStatus);
        }
        break;
      case "lan:peers":
        lanPeersTopic.emit(normalizeLanPeers(payload));
        break;
      case "host:passwords":
        if (isObj(payload) && typeof payload.temp === "string") {
          passwordsTopic.emit({
            temp: payload.temp,
            hasPermanent: Boolean(payload.hasPermanent),
          });
        }
        break;
      case "host:sessions":
        if (Array.isArray(payload)) {
          sessionsTopic.emit(payload as ActiveHostSession[]);
        }
        break;
      case "host:incoming":
        if (isObj(payload) && typeof payload.sessionId === "string") {
          incomingTopic.emit(payload as unknown as IncomingRequest);
        }
        break;
      case "host:os-permissions":
        if (isObj(payload) && isOsPermissionState(payload.screen) && isOsPermissionState(payload.accessibility)) {
          osPermissionsTopic.emit({
            screen: payload.screen,
            accessibility: payload.accessibility,
          });
        }
        break;
      case "host:vd-status":
        if (isObj(payload)) {
          vdStatusTopic.emit(payload as unknown as VirtualDisplayStatus);
        }
        break;
      case "library:recents-changed":
        if (Array.isArray(payload)) {
          recentsTopic.emit(payload as RecentEntry[]);
        }
        break;
      case "library:book-changed":
        if (Array.isArray(payload)) {
          addressBookTopic.emit(payload as AddressBookEntry[]);
        }
        break;
      case "clipboard:changed":
        if (typeof payload === "string") {
          clipboardTopic.emit(payload);
        } else if (isObj(payload) && typeof payload.text === "string") {
          clipboardTopic.emit(payload.text);
        }
        break;
      case "app:deep-link":
        deliverDeepLink(coerceDeepLink(payload));
        break;
      case "window:close-requested":
        closeRequestedTopic.emit();
        break;
      case "viewer:shortcut-grab-state":
        if (isObj(payload)) {
          shortcutGrabTopic.emit({
            active: Boolean(payload.active),
            enabled: payload.enabled !== false,
            pausedByEscape: Boolean(payload.pausedByEscape),
            permissionMissing: Boolean(payload.permissionMissing),
            platformSupported: Boolean(payload.platformSupported),
          });
        }
        break;
    }
  });

  const onDomDeepLink = (ev: Event) => {
    if (disposed) return;
    const detail = (ev as CustomEvent).detail;
    deliverDeepLink(coerceDeepLink(detail));
  };

  if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
    window.addEventListener("iwr:deep-link", onDomDeepLink);
  }

  const ready = (async () => {
    try {
      const raw = await bridge.invoke<unknown>("app.bootstrap");
      if (isObj(raw)) {
        if (typeof raw.clientId === "string" && raw.clientId.length > 0) {
          clientId = raw.clientId;
        }
        if (isObj(raw.settings) && typeof raw.settings.deviceName === "string" && raw.settings.deviceName.trim()) {
          currentDeviceName = raw.settings.deviceName;
        }
        if (isObj(raw.listenStatus)) {
          const bootFp = normalizeFingerprint(raw.listenStatus.fingerprint);
          if (bootFp) hostFingerprint = bootFp;
        }
      }
    } catch {
      // Fallback gracefully if bootstrap is unavailable in partial mocks
    }
  })();

  const readClipboard = async (): Promise<string> => {
    const text = (await bridge.invoke<string>("clipboard.read").catch(() => "")) ?? "";
    if (platform !== "windows" && !text && typeof navigator !== "undefined" && navigator.clipboard?.readText) {
      return navigator.clipboard.readText().catch(() => "");
    }
    return text;
  };

  const host: HostControl = {
    getPasswords() {
      return bridge.invoke<{ temp: string; hasPermanent: boolean }>("host.passwords");
    },
    refreshTempPassword() {
      return bridge.invoke<string>("host.refresh");
    },
    async setPermanentPassword(password: string | null) {
      await bridge.invoke("host.setPermanent", { password });
    },
    onPasswords: (cb) => passwordsTopic.on(cb),
    listSessions() {
      return bridge.invoke<ActiveHostSession[]>("host.sessions");
    },
    onSessions: (cb) => sessionsTopic.on(cb),
    async disconnect(sessionId: string) {
      await bridge.invoke("host.disconnect", { sessionId });
    },
    async disconnectAll() {
      await bridge.invoke("host.disconnectAll");
    },
    getIncoming(sessionId: string) {
      return bridge.invoke<IncomingRequest | null>("host.getIncoming", { sessionId });
    },
    async respondIncoming(sessionId: string, accept: boolean) {
      await bridge.invoke("host.respondIncoming", { sessionId, accept });
    },
    onIncoming: (cb) => incomingTopic.on(cb),
    getOsPermissions() {
      return bridge.invoke<{ screen: OsPermissionState; accessibility: OsPermissionState }>("host.osPermissions");
    },
    onOsPermissions: (cb) => osPermissionsTopic.on(cb),
    async openOsPermissionSettings(kind: "screen" | "accessibility") {
      await bridge.invoke("host.openOsPermissionSettings", { kind });
    },
    async resetOsPermissions(kind: "screen" | "accessibility" | "all" = "all") {
      await bridge.invoke("host.resetOsPermissions", { kind });
    },
    launchSnugCompanion() {
      return bridge.invoke<boolean>("host.launchSnug", {});
    },
    getVirtualDisplayState() {
      return bridge.invoke<VirtualDisplayStatus>("host.vdStatus");
    },
    onVirtualDisplayState: (cb) => vdStatusTopic.on(cb),
    async probeVirtualDisplaySetup(): Promise<VirtualDisplaySetupInfo> {
      const raw = await bridge.invoke<VirtualDisplaySetupInfo>("host.vdProbe", {});
      const { info, hasStatus } = normalizeVirtualDisplaySetupInfo(raw, platform);
      if (hasStatus) {
        vdStatusTopic.emit(info.status);
      }
      return info;
    },
    async installVirtualDisplayDriver(
      target: VirtualDisplayInstallTarget,
    ): Promise<VirtualDisplayInstallResult> {
      const raw = await bridge.invoke<VirtualDisplayInstallResult>("host.vdInstallDriver", { target });
      if (!isObj(raw)) {
        return { ok: false, launched: false, error: "launch_failed" };
      }
      return {
        ok: Boolean(raw.ok),
        launched: Boolean(raw.launched),
        ...(typeof raw.error === "string" && raw.error ? { error: raw.error } : {}),
      };
    },
    createVirtualDisplay(spec) {
      return bridge.invoke<DisplayInfo | null>("host.vdCreate", spec);
    },
    async removeVirtualDisplay(displayId: string) {
      await bridge.invoke("host.vdRemove", { displayId });
    },
    setPrivacyCurtain(enabled: boolean) {
      return bridge.invoke<boolean>("host.privacySet", { enabled });
    },
    setPrivacyCurtainPolicy(policy: PrivacyCurtainPolicy) {
      return bridge.invoke<PrivacyCurtainPolicy>("host.privacyPolicySet", { policy });
    },
    getWinlogonServiceStatus() {
      return bridge.invoke<WinlogonServiceStatus>("host.winlogonServiceStatus", {});
    },
    installWinlogonService() {
      return bridge.invoke<WinlogonServiceStatus>("host.installWinlogonService", {});
    },
  };

  return {
    kind: "desktop",
    platform,
    canHost: true,
    appVersion,
    ready,
    host,

    windowControls: {
      minimize() {
        void bridge.invoke("window.minimize").catch(() => {});
      },
      toggleMaximize() {
        void bridge.invoke("window.toggleMaximize").catch(() => {});
      },
      close() {
        void bridge.invoke("window.close").catch(() => {});
      },
      startDrag() {
        void bridge.invoke("window.drag").catch(() => {});
      },
      hideToTray() {
        void bridge.invoke("window.hideToTray").catch(() => {});
      },
      openMainWindow() {
        void bridge.invoke("window.openMain").catch(() => {});
      },
      quitApp() {
        void bridge.invoke("app.quit").catch(() => {});
      },
      onCloseRequested: (cb) => closeRequestedTopic.on(cb),
      setBarExpanded(expanded: boolean) {
        void bridge.invoke("window.setBarExpanded", { expanded }).catch(() => {});
      },
    },

    getClientIdentity(): HelloClientInfo {
      return {
        id: clientId,
        name: currentDeviceName,
        platform,
        ...(hostFingerprint ? { hostFingerprint } : {}),
      };
    },

    getHostListenStatus() {
      return bridge.invoke<HostListenStatus>("host.listenStatus");
    },
    onHostListenStatus: (cb) => listenStatusTopic.on(cb),

    async listLanPeers() {
      const raw = await bridge.invoke<unknown>("lan.list");
      return normalizeLanPeers(raw);
    },
    onLanPeers: (cb) => lanPeersTopic.on(cb),
    async probeLanPeers() {
      await bridge.invoke("lan.probe");
    },
    async wakeOnLan(opts: WakeOnLanOptions): Promise<WakeOnLanResult> {
      const mac = normalizeMacAddr(opts.mac);
      if (!mac) {
        return { ok: false, error: "invalid_mac" };
      }
      try {
        const raw = await bridge.invoke<unknown>("wake_on_lan", {
          mac,
          ...(opts.broadcastAddr ? { broadcastAddr: opts.broadcastAddr } : {}),
          ...(opts.port !== undefined ? { port: opts.port } : {}),
        });
        if (!isObj(raw)) {
          return { ok: false, error: "failed" };
        }
        if (raw.ok === true) {
          return { ok: true };
        }
        const error = typeof raw.error === "string" && raw.error ? raw.error : "failed";
        return { ok: false, error };
      } catch (err) {
        const message = err instanceof Error && err.message ? err.message : "failed";
        return { ok: false, error: message };
      }
    },

    async openViewer(params: ViewerParams) {
      await bridge.invoke("viewer.open", params);
    },
    takeViewerParams(sessionId: string) {
      return bridge.invoke<ViewerParams | null>("viewer.takeParams", { sessionId });
    },
    async reportViewerTarget(
      sessionId: string,
      target: { fingerprint: string; mode: SessionMode } | null,
    ) {
      const normalizedFp = target ? normalizeFingerprint(target.fingerprint) : undefined;
      await bridge.invoke("viewer.reportTarget", {
        sessionId,
        ...(target && normalizedFp ? { fingerprint: normalizedFp, mode: target.mode } : { fingerprint: null }),
      });
    },
    closeViewer() {
      void bridge.invoke("viewer.close").catch(() => {});
    },
    async setFullscreen(on: boolean) {
      await bridge.invoke("viewer.setFullscreen", { on });
    },
    async setShortcutGrabState(update: ShortcutGrabUpdate) {
      await bridge.invoke("viewer.setShortcutGrabState", update);
    },
    onShortcutGrabState: (cb) => shortcutGrabTopic.on(cb),

    async getSettings() {
      const s = normalizeNativeSettings(await bridge.invoke<Settings>("settings.get"));
      if (s && typeof s.deviceName === "string" && s.deviceName.trim()) {
        currentDeviceName = s.deviceName;
      }
      return s;
    },
    async updateSettings(patch: Partial<Settings>) {
      updatingDepth++;
      pushedDuringUpdate = false;
      try {
        const updated = normalizeNativeSettings(await bridge.invoke<Settings>("settings.update", patch));
        if (updated && typeof updated.deviceName === "string" && updated.deviceName.trim()) {
          currentDeviceName = updated.deviceName;
        }
        if (!pushedDuringUpdate) {
          settingsTopic.emit(updated);
        }
        return updated;
      } finally {
        updatingDepth--;
      }
    },
    onSettings: (cb) => settingsTopic.on(cb),

    getSavedPassword(key: string) {
      return bridge.invoke<string | null>("library.getSavedPassword", { key });
    },
    async setSavedPassword(key: string, password: string | null) {
      await bridge.invoke("library.setSavedPassword", { key, password });
    },
    async hasSavedPassword(key: string) {
      const res = await bridge.invoke<boolean | { hasSaved?: unknown }>("library.hasSavedPassword", { key });
      return Boolean(typeof res === "boolean" ? res : isObj(res) ? res.hasSaved : false);
    },
    async getSavedUnlockMeta(fingerprint: string): Promise<OsUnlockCredentialMeta> {
      const norm = normalizeUnlockFingerprint(fingerprint);
      if (!norm) return { hasSaved: false, autoUnlock: false };
      const raw = await bridge.invoke<unknown>("library.getSavedUnlockMeta", { fingerprint: norm });
      if (!isObj(raw)) return { hasSaved: false, autoUnlock: false };
      return { hasSaved: Boolean(raw.hasSaved), autoUnlock: Boolean(raw.autoUnlock) };
    },
    async authenticateLocalOwner(options: LocalAuthOptions): Promise<LocalAuthResult> {
      try {
        const raw = await bridge.invoke<unknown>("security.authenticateLocalOwner", {
          reason: options.reason,
          sessionScopeId: options.sessionScopeId,
          targetKey: options.targetKey,
        });
        return normalizeLocalAuthResult(raw);
      } catch (err) {
        const message = err instanceof Error && err.message ? err.message : undefined;
        return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
      }
    },
    async clearLocalAuthSession(sessionScopeId?: string): Promise<void> {
      await bridge.invoke("security.clearLocalAuthSession", { sessionScopeId });
    },
    async readSavedUnlockCredentialAuthenticated(
      fingerprint: string,
      options: LocalAuthOptions,
    ): Promise<AuthenticatedUnlockSecretResult> {
      const norm = normalizeUnlockFingerprint(fingerprint);
      if (!norm) return { ok: false, error: "not_found" };
      try {
        const raw = await bridge.invoke<unknown>("library.readSavedUnlockCredentialAuthenticated", {
          fingerprint: norm,
          reason: options.reason,
          sessionScopeId: options.sessionScopeId,
          targetKey: options.targetKey ?? norm,
        });
        return normalizeAuthenticatedSecretResult(raw);
      } catch (err) {
        const message = err instanceof Error && err.message ? err.message : undefined;
        return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
      }
    },
    async updateSavedUnlockAuto(
      fingerprint: string,
      autoUnlock: boolean,
      options: LocalAuthOptions,
    ): Promise<LocalAuthResult> {
      const norm = normalizeUnlockFingerprint(fingerprint);
      if (!norm) return { ok: false, error: "failed", message: "Invalid host fingerprint" };
      try {
        const raw = await bridge.invoke<unknown>("library.updateSavedUnlockAuto", {
          fingerprint: norm,
          autoUnlock: Boolean(autoUnlock),
          reason: options.reason,
          sessionScopeId: options.sessionScopeId,
          targetKey: options.targetKey ?? norm,
        });
        return normalizeLocalAuthResult(raw);
      } catch (err) {
        const message = err instanceof Error && err.message ? err.message : undefined;
        return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
      }
    },
    async removeSavedUnlockCredential(fingerprint: string, options: LocalAuthOptions): Promise<LocalAuthResult> {
      const norm = normalizeUnlockFingerprint(fingerprint);
      if (!norm) return { ok: true };
      try {
        const raw = await bridge.invoke<unknown>("library.removeSavedUnlockCredential", {
          fingerprint: norm,
          reason: options.reason,
          sessionScopeId: options.sessionScopeId,
          targetKey: options.targetKey ?? norm,
        });
        return normalizeLocalAuthResult(raw);
      } catch (err) {
        const message = err instanceof Error && err.message ? err.message : undefined;
        return message ? { ok: false, error: "failed", message } : { ok: false, error: "failed" };
      }
    },
    async getSavedUnlockCredential(fingerprint: string) {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) return null;
      const raw = await bridge.invoke<OsUnlockCredential | null>("library.getSavedUnlockCredential", {
        fingerprint: cleanFp,
      });
      if (!isObj(raw) || typeof raw.password !== "string") return null;
      return { password: raw.password, autoUnlock: Boolean(raw.autoUnlock) };
    },
    async setSavedUnlockCredential(fingerprint: string, cred: OsUnlockCredential | null) {
      const cleanFp = normalizeUnlockFingerprint(fingerprint);
      if (!cleanFp) {
        throw new Error("Invalid host fingerprint");
      }
      await bridge.invoke("library.setSavedUnlockCredential", {
        fingerprint: cleanFp,
        cred: cred ? { password: cred.password, autoUnlock: Boolean(cred.autoUnlock) } : null,
      });
    },
    listRecents() {
      return bridge.invoke<RecentEntry[]>("library.listRecents");
    },
    onRecents: (cb) => recentsTopic.on(cb),
    async addRecent(entry: RecentEntry) {
      await bridge.invoke("library.addRecent", entry);
    },
    async removeRecent(addrOrFp: string) {
      await bridge.invoke("library.removeRecent", { key: addrOrFp });
    },
    listAddressBook() {
      return bridge.invoke<AddressBookEntry[]>("library.listAddressBook");
    },
    onAddressBook: (cb) => addressBookTopic.on(cb),
    async upsertAddressBook(entry: AddressBookEntry) {
      await bridge.invoke("library.upsertAddressBook", entry);
    },
    async removeAddressBook(id: string) {
      await bridge.invoke("library.removeAddressBook", { id });
    },

    readClipboard,
    async readClipboardContent(): Promise<ClipboardContent | null> {
      try {
        const raw = await bridge.invoke<{
          kind?: string;
          mime?: string;
          base64?: string;
          text?: string;
        }>("clipboard.readContent");
        const parsed = parseNativeClipboardResult(raw);
        if (parsed.handled) {
          return parsed.content;
        }
      } catch (err) {
        if (!(err instanceof Error)) {
          throw err;
        }
      }
      const text = await readClipboard();
      return text ? { kind: "text", text } : null;
    },
    async writeClipboard(text: string) {
      await bridge.invoke("clipboard.write", { text });
      if (platform !== "windows" && typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text).catch(() => {});
      }
    },
    async writeClipboardImage(png: Uint8Array): Promise<boolean> {
      if (!(png instanceof Uint8Array) || png.byteLength < 1 || png.byteLength > CLIPBOARD_IMAGE_MAX_BYTES) {
        return false;
      }
      try {
        const res = await bridge.invoke<{ ok?: unknown } | boolean>("clipboard.writeImage", {
          base64: toBase64(png),
        });
        return typeof res === "boolean" ? res : Boolean(isObj(res) && res.ok === true);
      } catch (err) {
        if (err instanceof Error) {
          return false;
        }
        throw err;
      }
    },
    onClipboardChange: (cb) => clipboardTopic.on(cb),

    pickFiles: pickFilesWithInput,

    async createDownloadSink(name: string, size: number): Promise<FileSink> {
      const downloadId = randomId(8);
      let closed = false;
      let aborted = false;
      return {
        async write(chunk: Uint8Array) {
          if (closed || aborted) throw new Error("download sink already closed");
          await bridge.invoke("files.saveDownloadChunk", {
            downloadId,
            name,
            size,
            chunkBase64: toBase64(chunk),
          });
        },
        async close() {
          if (aborted) throw new Error("download sink aborted");
          closed = true;
          const res = await bridge.invoke<{ path?: string } | string>("files.finishDownload", {
            downloadId,
            name,
            size,
          });
          if (typeof res === "string") return res;
          return res?.path ?? name;
        },
        async abort() {
          if (closed || aborted) return;
          aborted = true;
          await bridge.invoke("files.abortDownload", { downloadId }).catch(() => {});
        },
      };
    },
    revealDownload(path: string) {
      void bridge.invoke("files.revealDownload", { path }).catch(() => {});
    },

    async checkForUpdates(): Promise<UpdateCheckResult> {
      const raw = await bridge.invoke<unknown>("check_for_updates", {});
      return normalizeUpdateCheckResult(raw, appVersion);
    },

    async installUpdate(updateOpts?: UpdateInstallOptions): Promise<UpdateInstallResult> {
      const params =
        updateOpts?.relaunch !== undefined ? { relaunch: Boolean(updateOpts.relaunch) } : {};
      try {
        const raw = await bridge.invoke<unknown>("install_update", params);
        return normalizeUpdateInstallResult(raw);
      } catch (err) {
        if (err instanceof Error) {
          return { ok: false, error: err.message || "update_install_failed" };
        }
        throw err;
      }
    },

    openExternal(url: string) {
      void bridge.invoke("app.openExternal", { url }).catch(() => {});
    },

    async consumeInitialDeepLink() {
      if (bufferedDeepLink) {
        const next = bufferedDeepLink;
        bufferedDeepLink = null;
        if (!isDuplicateDeepLink(next)) {
          markDeepLinkHandled(next);
          void bridge.invoke("app.consumeInitialDeepLink").catch(() => null);
          return next;
        }
      }
      const fromNative = await bridge
        .invoke<ConnectLinkData | string | null>("app.consumeInitialDeepLink")
        .catch(() => null);
      const coerced = coerceDeepLink(fromNative);
      if (!coerced || isDuplicateDeepLink(coerced)) {
        return null;
      }
      markDeepLinkHandled(coerced);
      return coerced;
    },
    onDeepLink(cb) {
      deepLinkListeners.add(cb);
      return () => {
        deepLinkListeners.delete(cb);
      };
    },

    dispose() {
      disposed = true;
      offBridge();
      if (typeof window !== "undefined" && typeof window.removeEventListener === "function") {
        window.removeEventListener("iwr:deep-link", onDomDeepLink);
      }
      deepLinkListeners.clear();
    },
  };
}
