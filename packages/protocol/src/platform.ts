/**
 * The serverless seam between `@iwr/ui` and its host environment
 * (native Rust `tao`/`wry` desktop WebView, Capacitor iOS, plain browser).
 */
import type { DecodedAudioFrame } from "./audio.js";
import type {
  FileSink,
  FileSource,
  PeerState,
  Permissions,
  Platform,
  SessionMode,
  Unsubscribe,
} from "./core-api.js";
import type {
  ClipboardImageMime,
  DisplayInfo,
  HelloClientInfo,
  HostCapabilities,
  QualitySettings,
} from "./datachannel.js";
import type { ConnectLinkData, VirtualDisplayPreset } from "./links.js";

export type Language = "zh-CN" | "en";
export type ThemeSetting = "system" | "light" | "dark";
export type ScaleMode = "fit" | "original" | "stretch";
export type TouchMode = "touchpad" | "touch" | "inertial";
export type KeyboardPopupMode = "auto" | "pill" | "manual";
export type OutputScalePermille = 500 | 1000;
export type HapticFeedbackKind = "light" | "medium" | "rigid" | "selection";
export type ScreenOrientationMode = "portrait" | "auto" | "landscape";
export type TempPasswordPolicy = "after-session" | "never" | "manual";
export type AutoLockPolicy = "auto" | "always" | "if_was_locked" | "never";
export type PrivacyCurtainPolicy = "off" | "auto" | "always";
export type CloseBehavior = "ask" | "minimize" | "quit";

export interface Settings {
  /** Direct TCP/WebSocket host listen port (default 21120). */
  listenPort: number;
  /** Broadcast & listen for UDP LAN discovery beacons on :21119. */
  lanDiscovery: boolean;
  deviceName: string;
  language: Language;
  theme: ThemeSetting;
  /** Master switch: accept incoming connections at all (desktop only). */
  allowIncoming: boolean;
  /** Which auth methods incoming controllers may use. */
  acceptMethods: { password: boolean; approve: boolean };
  tempPasswordPolicy: TempPasswordPolicy;
  /** Read-only mirror; change via HostControl.setPermanentPassword. */
  permanentPasswordSet: boolean;
  /** Permissions granted to authenticated controllers. */
  defaultPermissions: Permissions;
  /** Quality requested for outgoing (controller) sessions. */
  quality: QualitySettings;
  autoStart: boolean;
  closeBehavior: CloseBehavior;
  shareAudio: boolean;
  clipboardSync: boolean;
  autoLockOnDisconnect?: AutoLockPolicy;
  privacyCurtainPolicy?: PrivacyCurtainPolicy;
  allowRemoteUnlock?: boolean;
  requireAuthForSavedPassword?: boolean;
  /** True once the first-launch virtual display onboarding modal has been presented or dismissed. */
  vddGuideSeen?: boolean;
  /** True when the user collapsed the inline virtual display setup hint on HostCard. */
  vddBannerDismissed?: boolean;
  /** Optional self-hosted zero-knowledge blind E2EE relay base URL (`ws://` or `wss://`). */
  relayUrl?: string;
  /** Optional shared authentication token required to register this host on the blind relay. */
  relayToken?: string;
  viewer: {
    scaleMode: ScaleMode;
    showStats: boolean;
    touchMode: TouchMode;
    keyboardPopupMode?: KeyboardPopupMode;
    outputScalePermille?: OutputScalePermille;
    shortcutGrabEnabled?: boolean;
  };
}

export interface LanPeer {
  fingerprint: string;
  name: string;
  platform: Platform;
  port: number;
  addrs: string[];
  mac?: string;
  lastSeen: number;
}

export interface HostListenStatus {
  listening: boolean;
  port: number;
  addrs: string[];
  fingerprint: string;
  relayUrl?: string;
  error?: string;
}

export interface WindowControls {
  minimize(): void;
  toggleMaximize(): void;
  close(): void;
  startDrag?(): void;
  hideToTray?(): void;
  openMainWindow?(): void;
  quitApp?(): void;
  onCloseRequested?(cb: () => void): Unsubscribe;
  setBarExpanded?(expanded: boolean): void;
}

export interface RecentEntry {
  addr: string;
  altAddrs?: string[];
  fingerprint?: string;
  mac?: string;
  name: string;
  platform: Platform;
  /** ms since epoch */
  lastConnected: number;
}

export type RecentDevice = RecentEntry;

export interface AddressBookEntry {
  id: string;
  addr: string;
  altAddrs?: string[];
  fingerprint?: string;
  mac?: string;
  alias: string;
  platform?: Platform;
  note?: string;
}

export type SavedDevice = AddressBookEntry;

export interface WakeOnLanOptions {
  mac: string;
  broadcastAddr?: string;
  port?: number;
}

export interface WakeOnLanResult {
  ok: boolean;
  error?: string;
}

export interface UpdateCheckResult {
  readonly currentVersion: string;
  readonly latestVersion: string;
  readonly updateAvailable: boolean;
  readonly releaseTag: string;
  readonly releaseUrl?: string;
  readonly releaseNotes?: string;
  readonly assetName?: string;
  readonly assetSize?: number;
  readonly verifiedSignature?: boolean;
}

export interface UpdateInstallOptions {
  readonly relaunch?: boolean;
}

export interface UpdateInstallResult {
  readonly ok: boolean;
  readonly installedVersion?: string;
  readonly relaunching?: boolean;
  readonly error?: string;
}

/** Everything a viewer needs to start a DirectControllerPeer. */
export interface ViewerParams {
  sessionId: string;
  addr: string;
  altAddrs?: string[];
  relay?: string;
  expectedFingerprint?: string;
  targetName?: string;
  targetPlatform?: Platform;
  mode: SessionMode;
  password?: string;
  /** When true, persist `password` only after authentication succeeds. */
  rememberPassword?: boolean;
  virtualDisplay?: VirtualDisplayPreset;
  privacy?: boolean;
}

export interface VirtualDisplayStatus {
  supported: boolean;
  driver: HostCapabilities["virtualDisplayDriver"];
  maxDisplays: number;
  displays: DisplayInfo[];
  privacyCurtain: boolean;
  privacyCurtainEnabled?: boolean;
  privacyCurtainPolicy?: PrivacyCurtainPolicy;
  privacyCurtainSupported?: boolean;
  snugInstalled?: boolean;
  snugRunning?: boolean;
}

export type VirtualDisplayInstallTarget = "parsec-vdd" | "mtt-vdd";

export interface VirtualDisplayInstallResult {
  ok: boolean;
  launched: boolean;
  error?: "canceled" | "winget_unavailable" | "unsupported_platform" | "launch_failed" | string;
}

export interface VirtualDisplaySetupInfo {
  platform: Platform;
  status: VirtualDisplayStatus;
  ready: boolean;
  parsecVddReady?: boolean;
  mttVddReady?: boolean;
  mttVddInstalled?: boolean;
  wingetAvailable?: boolean;
  snugInstalled?: boolean;
  snugRunning?: boolean;
  snugConfiguredScreens?: number;
  linuxDisplayEnv?: "x11" | "xwayland" | "wayland" | "headless";
  companionDisplays: DisplayInfo[];
}

export interface ActiveHostSession {
  sessionId: string;
  controller: HelloClientInfo;
  remoteAddr?: string;
  mode: SessionMode;
  /** ms since epoch */
  startedAt: number;
  state: PeerState | string;
}

export interface IncomingRequest {
  sessionId: string;
  from: HelloClientInfo;
  remoteAddr?: string;
  mode: SessionMode;
  /** ms since epoch when the prompt auto-rejects */
  expiresAt: number;
}

export type OsPermissionState = "granted" | "denied" | "not-determined" | "unsupported";

export type QrScanResult =
  | { text: string }
  | { cancelled: true }
  | { error: string };

export interface OsUnlockCredential {
  password: string;
  autoUnlock: boolean;
}

export interface OsUnlockCredentialMeta {
  hasSaved: boolean;
  autoUnlock: boolean;
}

export type LocalAuthErrorCode =
  | "canceled"
  | "failed"
  | "not_configured"
  | "unavailable";

export interface LocalAuthResult {
  ok: boolean;
  error?: LocalAuthErrorCode;
  message?: string;
}

export interface LocalAuthOptions {
  reason: string;
  sessionScopeId?: string;
  targetKey?: string;
}

export interface AuthenticatedUnlockSecretResult {
  ok: boolean;
  password?: string;
  autoUnlock?: boolean;
  error?: LocalAuthErrorCode | "not_found";
  message?: string;
}

export interface WinlogonServiceStatus {
  supported: boolean;
  installed: boolean;
  running: boolean;
  error?: string;
}

export type ClipboardContent =
  | { readonly kind: "text"; readonly text: string }
  | { readonly kind: "image"; readonly mime: ClipboardImageMime; readonly bytes: Uint8Array };

export interface ClipboardMeta {
  readonly changeCount?: number;
  readonly hasImages?: boolean;
  readonly hasStrings?: boolean;
  readonly hasUrls?: boolean;
}

export interface PeripheralState {
  readonly hasExternalKeyboard: boolean;
  readonly hasExternalPointer: boolean;
  readonly hasExternalPeripheral: boolean;
}

export interface ShortcutGrabState {
  readonly active: boolean;
  readonly enabled: boolean;
  readonly pausedByEscape: boolean;
  readonly permissionMissing: boolean;
  readonly platformSupported: boolean;
}

export interface ShortcutGrabUpdate {
  readonly enabled?: boolean;
  readonly captureEligible?: boolean;
  readonly pausedByEscape?: boolean;
}

/** Host-side controls (desktop only). */
export interface HostControl {
  getPasswords(): Promise<{ temp: string; hasPermanent: boolean }>;
  refreshTempPassword(): Promise<string>;
  /** null clears the permanent password. Min length 6. */
  setPermanentPassword(password: string | null): Promise<void>;
  onPasswords(cb: (p: { temp: string; hasPermanent: boolean }) => void): Unsubscribe;
  listSessions(): Promise<ActiveHostSession[]>;
  onSessions(cb: (sessions: ActiveHostSession[]) => void): Unsubscribe;
  disconnect(sessionId: string): Promise<void>;
  disconnectAll(): Promise<void>;
  /** For the approval window. */
  getIncoming(sessionId: string): Promise<IncomingRequest | null>;
  respondIncoming(sessionId: string, accept: boolean): Promise<void>;
  /** A new approval request arrived (main window may show an in-app banner as well). */
  onIncoming(cb: (req: IncomingRequest) => void): Unsubscribe;
  /** macOS: screen recording & accessibility; other OSes report "unsupported"/"granted". */
  getOsPermissions(): Promise<{ screen: OsPermissionState; accessibility: OsPermissionState }>;
  onOsPermissions?(cb: (perms: { screen: OsPermissionState; accessibility: OsPermissionState }) => void): Unsubscribe;
  openOsPermissionSettings(kind: "screen" | "accessibility"): Promise<void>;
  resetOsPermissions?(kind?: "screen" | "accessibility" | "all"): Promise<void>;
  launchSnugCompanion?(): Promise<boolean>;
  getVirtualDisplayState?(): Promise<VirtualDisplayStatus>;
  onVirtualDisplayState?(cb: (s: VirtualDisplayStatus) => void): Unsubscribe;
  probeVirtualDisplaySetup?(): Promise<VirtualDisplaySetupInfo>;
  installVirtualDisplayDriver?(target: VirtualDisplayInstallTarget): Promise<VirtualDisplayInstallResult>;
  createVirtualDisplay?(spec: {
    preset: VirtualDisplayPreset;
    width?: number;
    height?: number;
    scaleFactor?: number;
  }): Promise<DisplayInfo | null>;
  removeVirtualDisplay?(displayId: string): Promise<void>;
  setPrivacyCurtain?(enabled: boolean): Promise<boolean>;
  setPrivacyCurtainPolicy?(policy: PrivacyCurtainPolicy): Promise<PrivacyCurtainPolicy>;
  getWinlogonServiceStatus?(): Promise<WinlogonServiceStatus>;
  installWinlogonService?(): Promise<WinlogonServiceStatus>;
}

export type HostAdapter = HostControl;

export interface PlatformAdapter {
  readonly kind: "desktop" | "mobile" | "web";
  readonly platform: Platform;
  readonly canHost: boolean;
  readonly isBrowser?: boolean;
  readonly appVersion: string;

  // --- client identity, host listen status & LAN discovery -----------------
  getClientIdentity(): HelloClientInfo;
  getHostListenStatus?(): Promise<HostListenStatus>;
  onHostListenStatus?(cb: (status: HostListenStatus) => void): Unsubscribe;
  listLanPeers?(): Promise<LanPeer[]>;
  onLanPeers?(cb: (peers: LanPeer[]) => void): Unsubscribe;
  probeLanPeers?(): Promise<void>;
  wakeOnLan?(opts: WakeOnLanOptions): Promise<WakeOnLanResult>;
  windowControls?: WindowControls;

  // --- viewer lifecycle -----------------------------------------------------
  openViewer(params: ViewerParams): Promise<void>;
  takeViewerParams(sessionId: string): Promise<ViewerParams | null>;
  /** Reports (or clears with `null`) the verified remote host target for this viewer window so the local host can enforce reciprocal-control guards. */
  reportViewerTarget?(
    sessionId: string,
    target: { fingerprint: string; mode: SessionMode } | null,
  ): Promise<void>;
  closeViewer(): void;
  setFullscreen(on: boolean): Promise<void>;
  setShortcutGrabState?(update: ShortcutGrabUpdate): Promise<void>;
  onShortcutGrabState?(cb: (state: ShortcutGrabState) => void): Unsubscribe;
  setScreenOrientation?(mode: ScreenOrientationMode): Promise<void>;
  /** Prevents or restores OS screen dimming / auto-lock while a foreground session is active. */
  setKeepAwake?(enabled: boolean): Promise<void>;

  // --- persistence ----------------------------------------------------------
  getSettings(): Promise<Settings>;
  updateSettings(patch: Partial<Settings>): Promise<Settings>;
  onSettings(cb: (s: Settings) => void): Unsubscribe;
  getSavedPassword(key: string): Promise<string | null>;
  setSavedPassword(key: string, password: string | null): Promise<void>;
  hasSavedPassword?(key: string): Promise<boolean>;
  getSavedUnlockCredential?(fingerprint: string): Promise<OsUnlockCredential | null>;
  setSavedUnlockCredential?(fingerprint: string, cred: OsUnlockCredential | null): Promise<void>;
  authenticateLocalOwner?(options: LocalAuthOptions): Promise<LocalAuthResult>;
  clearLocalAuthSession?(sessionScopeId?: string): Promise<void>;
  getSavedUnlockMeta?(fingerprint: string): Promise<OsUnlockCredentialMeta>;
  readSavedUnlockCredentialAuthenticated?(
    fingerprint: string,
    options: LocalAuthOptions,
  ): Promise<AuthenticatedUnlockSecretResult>;
  updateSavedUnlockAuto?(
    fingerprint: string,
    autoUnlock: boolean,
    options: LocalAuthOptions,
  ): Promise<LocalAuthResult>;
  removeSavedUnlockCredential?(
    fingerprint: string,
    options: LocalAuthOptions,
  ): Promise<LocalAuthResult>;
  listRecents(): Promise<RecentEntry[]>;
  onRecents?(cb: (entries: RecentEntry[]) => void): Unsubscribe;
  addRecent(entry: RecentEntry): Promise<void>;
  removeRecent(addrOrFp: string): Promise<void>;
  listAddressBook(): Promise<AddressBookEntry[]>;
  onAddressBook?(cb: (entries: AddressBookEntry[]) => void): Unsubscribe;
  upsertAddressBook(entry: AddressBookEntry): Promise<void>;
  removeAddressBook(id: string): Promise<void>;

  // --- clipboard (controller side sync) ------------------------------------
  readClipboard(): Promise<string>;
  readClipboardContent?(): Promise<ClipboardContent | null>;
  /** Optional zero-prompt clipboard metadata probe (e.g. iOS UIPasteboard.changeCount / hasImages). */
  peekClipboardMeta?(): Promise<ClipboardMeta | null>;
  writeClipboard(text: string): Promise<void>;
  writeClipboardImage?(png: Uint8Array): Promise<boolean>;
  onClipboardChange?(cb: (text: string) => void): Unsubscribe;

  // --- files (controller side) ---------------------------------------------
  pickFiles(): Promise<FileSource[]>;
  createDownloadSink(name: string, size: number): Promise<FileSink>;
  revealDownload?(path: string): void;

  // --- misc -----------------------------------------------------------------
  checkForUpdates?(): Promise<UpdateCheckResult>;
  installUpdate?(opts?: UpdateInstallOptions): Promise<UpdateInstallResult>;
  openExternal(url: string): void;
  onDeepLink?(cb: (link: ConnectLinkData) => void): Unsubscribe;
  consumeInitialDeepLink?(): Promise<ConnectLinkData | null>;
  scanQrCode?(): Promise<QrScanResult>;
  /** Fires when a native mobile shell returns to the foreground (e.g. Capacitor appStateChange). */
  onAppResume?(cb: () => void): Unsubscribe;
  /** Emits subtle tactile haptic feedback on supported mobile platforms. */
  triggerHaptic?(kind: HapticFeedbackKind): void;
  /** Native low-latency PCM playback bypass (e.g. iOS AVAudioEngine). Returns true if handled natively. */
  playAudioFrame?(frame: DecodedAudioFrame): boolean;
  /** Stops and flushes native audio playback queue on mute or session teardown. */
  stopAudioPlayback?(): void;
  /** Probes whether an external hardware keyboard or mouse/trackpad is currently connected. */
  getPeripheralState?(): Promise<PeripheralState>;
  /** Subscribes to external hardware keyboard / pointer connect & disconnect updates. */
  onPeripheralStateChange?(cb: (state: PeripheralState) => void): Unsubscribe;
  /** Present only when canHost. */
  host?: HostControl;
}
