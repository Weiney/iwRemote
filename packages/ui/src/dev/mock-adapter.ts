/**
 * In-memory serverless PlatformAdapter for v3 Direct P2P UI development and tests.
 */
import {
  buildRelayConnectEndpoint,
  defaultSettings,
  generateTempPassword,
  memorySink,
  normalizeHostAddr,
  normalizeMacAddr,
  normalizeRelayBaseUrl,
  randomId,
  type ActiveHostSession,
  type AddressBookEntry,
  type ClipboardContent,
  type ConnectLinkData,
  type DisplayInfo,
  type FileSink,
  type FileSource,
  type HelloClientInfo,
  type HostControl,
  type HostListenStatus,
  type IncomingRequest,
  type KeyboardPopupMode,
  type LanPeer,
  type LocalAuthOptions,
  type LocalAuthResult,
  type OsPermissionState,
  type OsUnlockCredential,
  type OsUnlockCredentialMeta,
  type PeripheralState,
  type Platform,
  type PlatformAdapter,
  type PrivacyCurtainPolicy,
  type QrScanResult,
  type RecentEntry,
  type ScreenOrientationMode,
  type Settings,
  type Unsubscribe,
  type UpdateCheckResult,
  type UpdateInstallOptions,
  type UpdateInstallResult,
  type ViewerParams,
  type VirtualDisplayInstallResult,
  type VirtualDisplayInstallTarget,
  type VirtualDisplayPreset,
  type VirtualDisplaySetupInfo,
  type VirtualDisplayStatus,
  type WakeOnLanOptions,
  type WakeOnLanResult,
  type WinlogonServiceStatus,
  type WindowControls,
} from "@iwr/protocol";

type Listener<T> = (v: T) => void;

class Topic<T> {
  private ls = new Set<Listener<T>>();
  on(cb: Listener<T>): Unsubscribe {
    this.ls.add(cb);
    return () => this.ls.delete(cb);
  }
  emit(v: T) {
    for (const l of [...this.ls]) l(v);
  }
}

export interface MockAdapter extends PlatformAdapter {
  setPeripheralState(next: Partial<PeripheralState>): void;
  /** Test hooks */
  mock: {
    clientIdentity: HelloClientInfo;
    listenStatus: HostListenStatus;
    setHostListenStatus(patch: Partial<HostListenStatus>): void;
    lanPeers: LanPeer[];
    setLanPeers(peers: LanPeer[]): void;
    probeLanCalls: number;
    wakeOnLanCalls: WakeOnLanOptions[];
    setWakeOnLanHandler(
      handler: ((opts: WakeOnLanOptions) => WakeOnLanResult | Promise<WakeOnLanResult>) | null,
    ): void;
    windowControlsCalls: {
      minimize: number;
      toggleMaximize: number;
      close: number;
      startDrag: number;
      hideToTray: number;
      openMainWindow: number;
      quitApp: number;
    };
    triggerCloseRequested(): void;
    setBarExpandedCalls: boolean[];
    viewerOpened: ViewerParams[];
    closeViewerCalls: number;
    setScreenOrientationCalls: ScreenOrientationMode[];
    setKeepAwakeCalls: boolean[];
    pushIncoming(req: IncomingRequest): void;
    setSessions(sessions: ActiveHostSession[]): void;
    respondedIncoming: { sessionId: string; accept: boolean }[];
    clipboard: string;
    clipboardContent?: ClipboardContent | null;
    clipboardImagesWritten: Uint8Array[];
    pickFilesResult: FileSource[];
    sinks: ReturnType<typeof memorySink>[];
    getVirtualDisplayState(): VirtualDisplayStatus;
    setVirtualDisplayState(state: VirtualDisplayStatus): void;
    vdProbeCalls: number;
    vdInstallCalls: VirtualDisplayInstallTarget[];
    setVirtualDisplaySetupPatch(patch: Partial<Omit<VirtualDisplaySetupInfo, "status">> | null): void;
    setVirtualDisplayInstallHandler(
      handler:
        | ((target: VirtualDisplayInstallTarget) => VirtualDisplayInstallResult | Promise<VirtualDisplayInstallResult>)
        | null,
    ): void;
    setOsPermissions(perms: { screen: OsPermissionState; accessibility: OsPermissionState }): void;
    setWinlogonServiceStatus(status: WinlogonServiceStatus): void;
    installWinlogonServiceCalls: number;
    setInitialDeepLink(link: ConnectLinkData | null): void;
    pushDeepLink(link: ConnectLinkData): void;
    scanQrCodeCalls: number;
    setQrScanResult(result: QrScanResult | (() => Promise<QrScanResult>) | null): void;
    triggerAppResume(): void;
    localAuthCalls: LocalAuthOptions[];
    clearLocalAuthSessionCalls: Array<string | undefined>;
    setLocalAuthHandler(
      handler: ((options: LocalAuthOptions) => LocalAuthResult | Promise<LocalAuthResult>) | null,
    ): void;
    checkForUpdatesCalls: number;
    installUpdateCalls: Array<UpdateInstallOptions | undefined>;
    setUpdateCheckHandler(
      handler: (() => UpdateCheckResult | Promise<UpdateCheckResult>) | null,
    ): void;
    setUpdateInstallHandler(
      handler:
        | ((opts?: UpdateInstallOptions) => UpdateInstallResult | Promise<UpdateInstallResult>)
        | null,
    ): void;
  };
}

const PRESET_DIMS: Record<VirtualDisplayPreset, { width: number; height: number; scaleFactor: number }> = {
  auto: { width: 1920, height: 1080, scaleFactor: 1 },
  phone: { width: 1179, height: 2556, scaleFactor: 2 },
  tablet: { width: 2360, height: 1640, scaleFactor: 2 },
  desktop: { width: 1920, height: 1080, scaleFactor: 1 },
  custom: { width: 1920, height: 1080, scaleFactor: 1 },
};

export function createMockAdapter(
  opts: {
    kind?: PlatformAdapter["kind"];
    canHost?: boolean;
    platform?: Platform;
    lanPeers?: LanPeer[];
    windowControls?: boolean;
    peripheralState?: Partial<PeripheralState>;
  } = {},
): MockAdapter {
  const kind = opts.kind ?? "desktop";
  const platform: Platform = opts.platform ?? (kind === "mobile" ? "ios" : kind === "web" ? "web" : "windows");
  const canHost = opts.canHost ?? kind === "desktop";

  let settings: Settings = defaultSettings("My-PC", { mobile: kind === "mobile" });
  const clientId = "ctl-mock-01";
  let listenStatus: HostListenStatus = {
    listening: true,
    port: settings.listenPort,
    addrs: [`192.168.1.50:${settings.listenPort}`, `100.64.0.8:${settings.listenPort}`],
    fingerprint: "a1b2c3d4e5f60718",
  };
  let lanPeers: LanPeer[] = opts.lanPeers ?? [
    {
      fingerprint: "f1e2d3c4b5a69788",
      name: "Office-PC",
      platform: "windows",
      port: 21120,
      addrs: ["192.168.1.88:21120", "100.64.0.88:21120"],
      lastSeen: Date.now(),
    },
  ];

  let temp = generateTempPassword();
  let hasPermanent = false;
  let sessions: ActiveHostSession[] = [];
  let vddSeq = 0;
  let osPermissions: { screen: OsPermissionState; accessibility: OsPermissionState } = {
    screen: "granted",
    accessibility: "granted",
  };
  let virtualDisplayState: VirtualDisplayStatus = {
    supported: true,
    driver: "simulated",
    maxDisplays: 4,
    displays: [],
    privacyCurtain: false,
    privacyCurtainEnabled: false,
    privacyCurtainPolicy: "auto",
    privacyCurtainSupported: true,
  };
  let initialDeepLink: ConnectLinkData | null = null;
  let qrScanHandler: (() => Promise<QrScanResult>) | null = null;
  let localAuthHandler: ((options: LocalAuthOptions) => LocalAuthResult | Promise<LocalAuthResult>) | null = null;
  let vdSetupPatch: Partial<Omit<VirtualDisplaySetupInfo, "status">> | null = null;
  let vdInstallHandler:
    | ((target: VirtualDisplayInstallTarget) => VirtualDisplayInstallResult | Promise<VirtualDisplayInstallResult>)
    | null = null;
  let wolHandler: ((opts: WakeOnLanOptions) => WakeOnLanResult | Promise<WakeOnLanResult>) | null = null;
  let updateCheckHandler: (() => UpdateCheckResult | Promise<UpdateCheckResult>) | null = null;
  let updateInstallHandler:
    | ((opts?: UpdateInstallOptions) => UpdateInstallResult | Promise<UpdateInstallResult>)
    | null = null;
  const incoming = new Map<string, IncomingRequest>();
  const recents: RecentEntry[] = [];
  const book: AddressBookEntry[] = [];
  const saved = new Map<string, string>();
  const unlockCreds = new Map<string, OsUnlockCredential>();
  const pendingViewer = new Map<string, ViewerParams>();
  let winlogonStatus: WinlogonServiceStatus = {
    supported: platform === "windows",
    installed: false,
    running: false,
  };
  const UNLOCK_FP_RE = /^[0-9a-f]{16,64}$/;

  const listenStatusTopic = new Topic<HostListenStatus>();
  const lanPeersTopic = new Topic<LanPeer[]>();
  const settingsTopic = new Topic<Settings>();
  const recentsTopic = new Topic<RecentEntry[]>();
  const addressBookTopic = new Topic<AddressBookEntry[]>();
  const pwTopic = new Topic<{ temp: string; hasPermanent: boolean }>();
  const sessionsTopic = new Topic<ActiveHostSession[]>();
  const incomingTopic = new Topic<IncomingRequest>();
  const osPermissionsTopic = new Topic<{ screen: OsPermissionState; accessibility: OsPermissionState }>();
  const clipboardTopic = new Topic<string>();
  const virtualDisplayTopic = new Topic<VirtualDisplayStatus>();
  const deepLinkTopic = new Topic<ConnectLinkData>();
  const appResumeTopic = new Topic<void>();
  const closeRequestedTopic = new Topic<void>();
  const peripheralTopic = new Topic<PeripheralState>();

  const normalizePeripheralPatch = (
    base: PeripheralState,
    next: Partial<PeripheralState>,
  ): PeripheralState => {
    if (
      next.hasExternalPeripheral === false &&
      next.hasExternalKeyboard === undefined &&
      next.hasExternalPointer === undefined
    ) {
      return {
        hasExternalKeyboard: false,
        hasExternalPointer: false,
        hasExternalPeripheral: false,
      };
    }
    const hasExternalKeyboard = next.hasExternalKeyboard ?? base.hasExternalKeyboard;
    const hasExternalPointer = next.hasExternalPointer ?? base.hasExternalPointer;
    return {
      hasExternalKeyboard,
      hasExternalPointer,
      hasExternalPeripheral: hasExternalKeyboard || hasExternalPointer,
    };
  };

  let peripheralState: PeripheralState = normalizePeripheralPatch(
    { hasExternalKeyboard: false, hasExternalPointer: false, hasExternalPeripheral: false },
    opts.peripheralState ?? {},
  );

  const mock: MockAdapter["mock"] = {
    get clientIdentity() {
      return { id: clientId, name: settings.deviceName, platform };
    },
    get listenStatus() {
      return listenStatus;
    },
    setHostListenStatus(patch) {
      listenStatus = { ...listenStatus, ...patch };
      listenStatusTopic.emit(listenStatus);
    },
    get lanPeers() {
      return lanPeers;
    },
    setLanPeers(peers) {
      lanPeers = [...peers];
      lanPeersTopic.emit(lanPeers);
    },
    probeLanCalls: 0,
    wakeOnLanCalls: [],
    setWakeOnLanHandler(handler) {
      wolHandler = handler;
    },
    windowControlsCalls: {
      minimize: 0,
      toggleMaximize: 0,
      close: 0,
      startDrag: 0,
      hideToTray: 0,
      openMainWindow: 0,
      quitApp: 0,
    },
    triggerCloseRequested() {
      closeRequestedTopic.emit();
    },
    setBarExpandedCalls: [],
    viewerOpened: [],
    closeViewerCalls: 0,
    setScreenOrientationCalls: [],
    setKeepAwakeCalls: [],
    pushIncoming(req) {
      incoming.set(req.sessionId, req);
      incomingTopic.emit(req);
    },
    setSessions(s) {
      sessions = s;
      sessionsTopic.emit(s);
      if (virtualDisplayState.privacyCurtainEnabled || virtualDisplayState.privacyCurtainPolicy === "always") {
        const nextActive = s.some((item) => item.mode === "control");
        if (virtualDisplayState.privacyCurtain !== nextActive) {
          virtualDisplayState = {
            ...virtualDisplayState,
            privacyCurtain: nextActive,
          };
          virtualDisplayTopic.emit(virtualDisplayState);
        }
      }
    },
    respondedIncoming: [],
    clipboard: "",
    clipboardContent: undefined,
    clipboardImagesWritten: [],
    pickFilesResult: [],
    sinks: [],
    getVirtualDisplayState() {
      return virtualDisplayState;
    },
    setVirtualDisplayState(next) {
      virtualDisplayState = next;
      virtualDisplayTopic.emit(virtualDisplayState);
    },
    vdProbeCalls: 0,
    vdInstallCalls: [],
    setVirtualDisplaySetupPatch(patch) {
      vdSetupPatch = patch ? { ...patch } : null;
    },
    setVirtualDisplayInstallHandler(handler) {
      vdInstallHandler = handler;
    },
    setOsPermissions(next) {
      osPermissions = { ...next };
      osPermissionsTopic.emit(osPermissions);
    },
    setWinlogonServiceStatus(next) {
      winlogonStatus = { ...next };
    },
    installWinlogonServiceCalls: 0,
    setInitialDeepLink(link) {
      initialDeepLink = link;
    },
    pushDeepLink(link) {
      deepLinkTopic.emit(link);
    },
    scanQrCodeCalls: 0,
    setQrScanResult(result) {
      if (result === null) {
        qrScanHandler = null;
        delete adapter.scanQrCode;
      } else {
        qrScanHandler = typeof result === "function" ? result : async () => result;
        adapter.scanQrCode = async () => {
          mock.scanQrCodeCalls++;
          return qrScanHandler!();
        };
      }
    },
    triggerAppResume() {
      appResumeTopic.emit();
    },
    localAuthCalls: [],
    clearLocalAuthSessionCalls: [],
    setLocalAuthHandler(handler) {
      localAuthHandler = handler;
    },
    checkForUpdatesCalls: 0,
    installUpdateCalls: [],
    setUpdateCheckHandler(handler) {
      updateCheckHandler = handler;
      if (handler === null) {
        delete adapter.checkForUpdates;
      } else {
        adapter.checkForUpdates = runCheckForUpdates;
      }
    },
    setUpdateInstallHandler(handler) {
      updateInstallHandler = handler;
      if (handler === null) {
        delete adapter.installUpdate;
      } else {
        adapter.installUpdate = runInstallUpdate;
      }
    },
  };

  const windowControls: WindowControls | undefined =
    (opts.windowControls ?? kind === "desktop")
      ? {
          minimize() {
            mock.windowControlsCalls.minimize++;
          },
          toggleMaximize() {
            mock.windowControlsCalls.toggleMaximize++;
          },
          close() {
            mock.windowControlsCalls.close++;
          },
          startDrag() {
            mock.windowControlsCalls.startDrag++;
          },
          hideToTray() {
            mock.windowControlsCalls.hideToTray++;
          },
          openMainWindow() {
            mock.windowControlsCalls.openMainWindow++;
          },
          quitApp() {
            mock.windowControlsCalls.quitApp++;
          },
          onCloseRequested: (cb) => closeRequestedTopic.on(cb),
          setBarExpanded(expanded: boolean) {
            mock.setBarExpandedCalls.push(expanded);
          },
        }
      : undefined;

  const host: HostControl = {
    async getPasswords() {
      return { temp, hasPermanent };
    },
    async refreshTempPassword() {
      temp = generateTempPassword();
      pwTopic.emit({ temp, hasPermanent });
      return temp;
    },
    async setPermanentPassword(pw) {
      if (pw !== null && pw.length < 6) throw new Error("password too short");
      hasPermanent = pw !== null;
      settings = { ...settings, permanentPasswordSet: hasPermanent };
      pwTopic.emit({ temp, hasPermanent });
      settingsTopic.emit(settings);
    },
    onPasswords: (cb) => pwTopic.on(cb),
    async listSessions() {
      return sessions;
    },
    onSessions: (cb) => sessionsTopic.on(cb),
    async disconnect(id) {
      mock.setSessions(sessions.filter((s) => s.sessionId !== id));
    },
    async disconnectAll() {
      mock.setSessions([]);
    },
    async getIncoming(id) {
      return incoming.get(id) ?? null;
    },
    async respondIncoming(sessionId, accept) {
      mock.respondedIncoming.push({ sessionId, accept });
      incoming.delete(sessionId);
    },
    onIncoming: (cb) => incomingTopic.on(cb),
    async getOsPermissions() {
      return { ...osPermissions };
    },
    onOsPermissions: (cb) => osPermissionsTopic.on(cb),
    async openOsPermissionSettings() {},
    async resetOsPermissions() {},
    async launchSnugCompanion() {
      return true;
    },
    async getVirtualDisplayState() {
      return virtualDisplayState;
    },
    onVirtualDisplayState: (cb) => virtualDisplayTopic.on(cb),
    async probeVirtualDisplaySetup() {
      mock.vdProbeCalls += 1;
      const status: VirtualDisplayStatus = { ...virtualDisplayState };
      const defaultReady =
        platform === "macos"
          ? status.displays.length > 0 ||
            Boolean(status.snugInstalled && status.snugRunning) ||
            (status.supported && !status.snugInstalled)
          : status.supported;
      const base: VirtualDisplaySetupInfo = {
        platform,
        status,
        ready: defaultReady,
        ...(platform === "windows" ? { wingetAvailable: true } : {}),
        ...(typeof status.snugInstalled === "boolean" ? { snugInstalled: status.snugInstalled } : {}),
        ...(typeof status.snugRunning === "boolean" ? { snugRunning: status.snugRunning } : {}),
        ...(platform === "linux" ? { linuxDisplayEnv: "x11" as const } : {}),
        companionDisplays: status.displays.filter((d) => !d.primary),
      };
      const info: VirtualDisplaySetupInfo = vdSetupPatch
        ? { ...base, ...vdSetupPatch, status }
        : base;
      virtualDisplayTopic.emit(virtualDisplayState);
      return info;
    },
    async installVirtualDisplayDriver(target) {
      mock.vdInstallCalls.push(target);
      if (vdInstallHandler) {
        return await vdInstallHandler(target);
      }
      return {
        ok: platform === "windows",
        launched: platform === "windows",
        ...(platform === "windows" ? {} : { error: "unsupported_platform" }),
      };
    },
    async createVirtualDisplay(spec) {
      if (!virtualDisplayState.supported || virtualDisplayState.displays.length >= virtualDisplayState.maxDisplays) {
        return null;
      }
      const preset = PRESET_DIMS[spec.preset] ?? PRESET_DIMS.desktop;
      const width = spec.preset === "custom" && spec.width ? spec.width : preset.width;
      const height = spec.preset === "custom" && spec.height ? spec.height : preset.height;
      const scaleFactor = spec.preset === "custom" && spec.scaleFactor ? spec.scaleFactor : preset.scaleFactor;
      const id = `vdd-${++vddSeq}`;
      const display: DisplayInfo = {
        id,
        name: `虚拟屏 ${vddSeq}`,
        width,
        height,
        scaleFactor,
        primary: false,
        virtual: true,
        preset: spec.preset === "auto" ? "desktop" : spec.preset,
      };
      virtualDisplayState = {
        ...virtualDisplayState,
        displays: [...virtualDisplayState.displays, display],
      };
      virtualDisplayTopic.emit(virtualDisplayState);
      return display;
    },
    async removeVirtualDisplay(displayId) {
      virtualDisplayState = {
        ...virtualDisplayState,
        displays: virtualDisplayState.displays.filter((d) => d.id !== displayId),
      };
      virtualDisplayTopic.emit(virtualDisplayState);
    },
    async setPrivacyCurtain(enabled) {
      const hasControl = sessions.some((s) => s.mode === "control");
      const policy: PrivacyCurtainPolicy = enabled ? "always" : "off";
      virtualDisplayState = {
        ...virtualDisplayState,
        privacyCurtainPolicy: policy,
        privacyCurtainEnabled: enabled,
        privacyCurtain: enabled && hasControl,
      };
      settings = { ...settings, privacyCurtainPolicy: policy };
      settingsTopic.emit(settings);
      virtualDisplayTopic.emit(virtualDisplayState);
      return enabled;
    },
    async setPrivacyCurtainPolicy(policy) {
      const hasControl = sessions.some((s) => s.mode === "control");
      const enabled = policy === "always";
      virtualDisplayState = {
        ...virtualDisplayState,
        privacyCurtainPolicy: policy,
        privacyCurtainEnabled: enabled,
        privacyCurtain: enabled && hasControl,
      };
      settings = { ...settings, privacyCurtainPolicy: policy };
      settingsTopic.emit(settings);
      virtualDisplayTopic.emit(virtualDisplayState);
      return policy;
    },
    async getWinlogonServiceStatus() {
      return { ...winlogonStatus };
    },
    async installWinlogonService() {
      mock.installWinlogonServiceCalls += 1;
      winlogonStatus = {
        supported: platform === "windows",
        installed: platform === "windows",
        running: platform === "windows",
      };
      return { ...winlogonStatus };
    },
  };

  const runCheckForUpdates = async (): Promise<UpdateCheckResult> => {
    mock.checkForUpdatesCalls += 1;
    if (updateCheckHandler) {
      return await updateCheckHandler();
    }
    return {
      currentVersion: adapter.appVersion,
      latestVersion: adapter.appVersion,
      updateAvailable: false,
      releaseTag: `v${adapter.appVersion}`,
      verifiedSignature: false,
    };
  };

  const runInstallUpdate = async (updateOpts?: UpdateInstallOptions): Promise<UpdateInstallResult> => {
    mock.installUpdateCalls.push(updateOpts);
    if (updateInstallHandler) {
      return await updateInstallHandler(updateOpts);
    }
    return {
      ok: true,
      installedVersion: adapter.appVersion,
      relaunching: updateOpts?.relaunch ?? true,
    };
  };

  const adapter: MockAdapter = {
    kind,
    platform,
    canHost,
    appVersion: "3.0.0-dev",
    ...(kind === "desktop"
      ? {
          checkForUpdates: runCheckForUpdates,
          installUpdate: runInstallUpdate,
        }
      : {}),
    getClientIdentity() {
      return { id: clientId, name: settings.deviceName, platform };
    },
    async getHostListenStatus() {
      return listenStatus;
    },
    onHostListenStatus: (cb) => listenStatusTopic.on(cb),
    async listLanPeers() {
      return [...lanPeers];
    },
    onLanPeers: (cb) => lanPeersTopic.on(cb),
    async probeLanPeers() {
      mock.probeLanCalls++;
      lanPeersTopic.emit([...lanPeers]);
    },
    async wakeOnLan(wolOpts) {
      const mac = normalizeMacAddr(wolOpts.mac);
      if (!mac) {
        return { ok: false, error: "invalid_mac" };
      }
      const normalizedOpts: WakeOnLanOptions = {
        mac,
        ...(wolOpts.broadcastAddr ? { broadcastAddr: wolOpts.broadcastAddr } : {}),
        ...(wolOpts.port !== undefined ? { port: wolOpts.port } : {}),
      };
      mock.wakeOnLanCalls.push(normalizedOpts);
      if (wolHandler) {
        return await wolHandler(normalizedOpts);
      }
      return { ok: true };
    },
    ...(windowControls ? { windowControls } : {}),
    async openViewer(params) {
      mock.viewerOpened.push(params);
      pendingViewer.set(params.sessionId, params);
      if (kind !== "desktop") window.location.hash = `#/view/${params.sessionId}`;
    },
    async takeViewerParams(sessionId) {
      const p = pendingViewer.get(sessionId) ?? null;
      pendingViewer.delete(sessionId);
      return p;
    },
    closeViewer() {
      mock.closeViewerCalls++;
      if (kind !== "desktop") window.location.hash = "#/";
    },
    async setFullscreen() {},
    async setScreenOrientation(mode) {
      mock.setScreenOrientationCalls.push(mode);
    },
    async setKeepAwake(enabled) {
      mock.setKeepAwakeCalls.push(enabled);
    },
    async getSettings() {
      return settings;
    },
    async updateSettings(patch) {
      const prevPort = settings.listenPort;
      const nextViewerRaw = patch.viewer ? { ...settings.viewer, ...patch.viewer } : settings.viewer;
      const rawPopupMode = nextViewerRaw.keyboardPopupMode;
      const keyboardPopupMode: KeyboardPopupMode =
        rawPopupMode === "auto" || rawPopupMode === "pill" || rawPopupMode === "manual"
          ? rawPopupMode
          : settings.viewer.keyboardPopupMode ?? "auto";
      const nextViewer: Settings["viewer"] = {
        ...nextViewerRaw,
        keyboardPopupMode,
      };
      const nextRelayUrl =
        patch.relayUrl !== undefined
          ? patch.relayUrl.trim() === ""
            ? undefined
            : (normalizeRelayBaseUrl(patch.relayUrl) ?? undefined)
          : settings.relayUrl;
      const nextRelayToken =
        patch.relayToken !== undefined
          ? patch.relayToken.trim() === ""
            ? undefined
            : patch.relayToken.trim()
          : settings.relayToken;
      settings = {
        ...settings,
        ...patch,
        relayUrl: nextRelayUrl,
        relayToken: nextRelayToken,
        viewer: nextViewer,
        permanentPasswordSet: hasPermanent,
      };
      if (settings.relayUrl === undefined) delete settings.relayUrl;
      if (settings.relayToken === undefined) delete settings.relayToken;
      const relayEp = settings.relayUrl
        ? (buildRelayConnectEndpoint(settings.relayUrl, listenStatus.fingerprint) ?? undefined)
        : undefined;
      if ((patch.listenPort !== undefined && patch.listenPort !== prevPort) || patch.relayUrl !== undefined) {
        listenStatus = {
          ...listenStatus,
          port: settings.listenPort,
          addrs: [`192.168.1.50:${settings.listenPort}`, `100.64.0.8:${settings.listenPort}`],
          ...(relayEp ? { relayUrl: relayEp } : {}),
        };
        if (!relayEp) delete listenStatus.relayUrl;
        listenStatusTopic.emit(listenStatus);
      }
      if (patch.privacyCurtainPolicy !== undefined && patch.privacyCurtainPolicy !== virtualDisplayState.privacyCurtainPolicy) {
        const hasControl = sessions.some((s) => s.mode === "control");
        const enabled = patch.privacyCurtainPolicy === "always";
        virtualDisplayState = {
          ...virtualDisplayState,
          privacyCurtainPolicy: patch.privacyCurtainPolicy,
          privacyCurtainEnabled: enabled,
          privacyCurtain: enabled && hasControl,
        };
        virtualDisplayTopic.emit(virtualDisplayState);
      }
      settingsTopic.emit(settings);
      return settings;
    },
    onSettings: (cb) => settingsTopic.on(cb),
    async getSavedPassword(key) {
      return saved.get(key) ?? null;
    },
    async setSavedPassword(key, pw) {
      if (pw === null) saved.delete(key);
      else saved.set(key, pw);
    },
    async hasSavedPassword(key) {
      return saved.has(key);
    },
    async authenticateLocalOwner(options) {
      mock.localAuthCalls.push(options);
      if (localAuthHandler) {
        return await localAuthHandler(options);
      }
      return { ok: true };
    },
    async clearLocalAuthSession(sessionScopeId) {
      mock.clearLocalAuthSessionCalls.push(sessionScopeId);
    },
    async getSavedUnlockCredential(fingerprint) {
      const clean = typeof fingerprint === "string" ? fingerprint.trim().toLowerCase() : "";
      if (!UNLOCK_FP_RE.test(clean)) return null;
      const found = unlockCreds.get(clean);
      return found ? { ...found } : null;
    },
    async getSavedUnlockMeta(fingerprint): Promise<OsUnlockCredentialMeta> {
      const clean = typeof fingerprint === "string" ? fingerprint.trim().toLowerCase() : "";
      if (!UNLOCK_FP_RE.test(clean)) return { hasSaved: false, autoUnlock: false };
      const found = unlockCreds.get(clean);
      return { hasSaved: Boolean(found), autoUnlock: Boolean(found?.autoUnlock) };
    },
    async setSavedUnlockCredential(fingerprint, cred) {
      const clean = typeof fingerprint === "string" ? fingerprint.trim().toLowerCase() : "";
      if (!UNLOCK_FP_RE.test(clean)) {
        throw new Error("Invalid host fingerprint");
      }
      if (cred === null) {
        unlockCreds.delete(clean);
      } else {
        unlockCreds.set(clean, { password: cred.password, autoUnlock: Boolean(cred.autoUnlock) });
      }
    },
    async readSavedUnlockCredentialAuthenticated(fingerprint, options) {
      const clean = typeof fingerprint === "string" ? fingerprint.trim().toLowerCase() : "";
      if (!UNLOCK_FP_RE.test(clean)) return { ok: false, error: "not_found" };
      const found = unlockCreds.get(clean);
      if (!found) return { ok: false, error: "not_found" };
      const auth = await adapter.authenticateLocalOwner!(options);
      if (!auth.ok) {
        return { ok: false, error: auth.error ?? "failed", ...(auth.message ? { message: auth.message } : {}) };
      }
      return { ok: true, password: found.password, autoUnlock: found.autoUnlock };
    },
    async updateSavedUnlockAuto(fingerprint, autoUnlock, options) {
      const clean = typeof fingerprint === "string" ? fingerprint.trim().toLowerCase() : "";
      const found = UNLOCK_FP_RE.test(clean) ? unlockCreds.get(clean) : undefined;
      if (!found) return { ok: false, error: "failed", message: "Credential not found" };
      if (autoUnlock) {
        const auth = await adapter.authenticateLocalOwner!(options);
        if (!auth.ok) return auth;
      }
      unlockCreds.set(clean, { ...found, autoUnlock: Boolean(autoUnlock) });
      return { ok: true };
    },
    async removeSavedUnlockCredential(fingerprint, options) {
      const clean = typeof fingerprint === "string" ? fingerprint.trim().toLowerCase() : "";
      const found = UNLOCK_FP_RE.test(clean) ? unlockCreds.get(clean) : undefined;
      if (!found) return { ok: true };
      const auth = await adapter.authenticateLocalOwner!(options);
      if (!auth.ok) return auth;
      unlockCreds.delete(clean);
      return { ok: true };
    },
    async listRecents() {
      return [...recents].sort((a, b) => b.lastConnected - a.lastConnected);
    },
    onRecents: (cb) => recentsTopic.on(cb),
    async addRecent(e) {
      const norm = normalizeHostAddr(e.addr) ?? e.addr.trim();
      if (!norm) return;
      const normFp = e.fingerprint?.trim().toLowerCase() || undefined;
      const explicitMac = normalizeMacAddr(e.mac);
      let preservedMac: string | undefined;
      for (let i = recents.length - 1; i >= 0; i--) {
        const r = recents[i]!;
        const rFp = r.fingerprint?.trim().toLowerCase();
        if (r.addr === norm || (normFp && rFp === normFp)) {
          preservedMac = preservedMac ?? normalizeMacAddr(r.mac);
          recents.splice(i, 1);
        }
      }
      const resolvedMac = explicitMac ?? preservedMac;
      const { fingerprint: _rawFp, mac: _rawMac, ...rest } = e;
      recents.push({
        ...rest,
        addr: norm,
        ...(normFp ? { fingerprint: normFp } : {}),
        ...(resolvedMac ? { mac: resolvedMac } : {}),
      });
      recentsTopic.emit([...recents].sort((a, b) => b.lastConnected - a.lastConnected));
    },
    async removeRecent(addrOrFp) {
      const target = addrOrFp.trim();
      if (!target) return;
      const normTarget = normalizeHostAddr(target);
      const lowerTarget = target.toLowerCase();
      for (let i = recents.length - 1; i >= 0; i--) {
        const r = recents[i]!;
        const rFp = r.fingerprint?.trim().toLowerCase();
        if (
          r.addr === target ||
          (normTarget !== null && r.addr === normTarget) ||
          (rFp && rFp === lowerTarget)
        ) {
          recents.splice(i, 1);
        }
      }
      recentsTopic.emit([...recents].sort((a, b) => b.lastConnected - a.lastConnected));
    },
    async listAddressBook() {
      return [...book];
    },
    onAddressBook: (cb) => addressBookTopic.on(cb),
    async upsertAddressBook(e) {
      const normMac = normalizeMacAddr(e.mac);
      const { mac: _rawMac, ...rest } = e;
      const normalized: AddressBookEntry = {
        ...rest,
        ...(normMac ? { mac: normMac } : {}),
      };
      const i = book.findIndex((b) => b.id === normalized.id);
      if (i >= 0) book[i] = normalized;
      else book.push(normalized);
      addressBookTopic.emit([...book]);
    },
    async removeAddressBook(id) {
      const i = book.findIndex((b) => b.id === id);
      if (i >= 0) book.splice(i, 1);
      addressBookTopic.emit([...book]);
    },
    async readClipboard() {
      return mock.clipboard;
    },
    async readClipboardContent() {
      if (mock.clipboardContent !== undefined) return mock.clipboardContent;
      return mock.clipboard ? { kind: "text", text: mock.clipboard } : null;
    },
    async writeClipboard(text) {
      mock.clipboard = text;
      clipboardTopic.emit(text);
    },
    async writeClipboardImage(png) {
      const copy = png.slice();
      mock.clipboardImagesWritten.push(copy);
      mock.clipboardContent = { kind: "image", mime: "image/png", bytes: copy };
      return true;
    },
    onClipboardChange: (cb) => clipboardTopic.on(cb),
    async pickFiles() {
      return mock.pickFilesResult;
    },
    async createDownloadSink(name: string): Promise<FileSink> {
      const s = memorySink(name);
      mock.sinks.push(s);
      return s;
    },
    openExternal() {},
    async consumeInitialDeepLink() {
      const link = initialDeepLink;
      initialDeepLink = null;
      return link;
    },
    onDeepLink: (cb) => deepLinkTopic.on(cb),
    onAppResume: (cb) => appResumeTopic.on(cb),
    setPeripheralState(next) {
      peripheralState = normalizePeripheralPatch(peripheralState, next);
      peripheralTopic.emit(peripheralState);
    },
    async getPeripheralState() {
      return peripheralState;
    },
    onPeripheralStateChange: (cb) => peripheralTopic.on(cb),
    mock,
  };
  if (canHost) adapter.host = host;
  return adapter;
}
