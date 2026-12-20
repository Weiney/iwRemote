/**
 * Public API and core domain types of `@iwr/core` and `@iwr/protocol` for
 * v3 Serverless Direct P2P remote sessions.
 */
import type {
  AppLaunchResult,
  ClipboardImageMime,
  ControlMsg,
  DisplayInfo,
  FsListResult,
  HelloClientInfo,
  HelloHostInfo,
  HostAuthDialogActionResultPayload,
  HostAuthDialogOp,
  HostAuthDialogStatePayload,
  HostInfoPayload,
  QualitySettings,
  RemoteAppInfo,
  RemoteCursorShape,
  RemoteWindowInfo,
  ScreenLockStatePayload,
  TextInputFocusState,
  UnlockOsResultPayload,
  VideoTilePatch,
  WindowWorkbenchAction,
} from "./datachannel.js";
import type { DecodedAudioFrame } from "./audio.js";
import type { InputEvent, SpecialAction } from "./input.js";

export type Platform = "windows" | "macos" | "linux" | "ios" | "android" | "web";

/** `control` = full control, `view` = view only (input ignored), `file` = file transfer only (no video), `terminal` = remote PTY shell only (no video). */
export type SessionMode = "control" | "view" | "file" | "terminal";

export type AuthMethod = "password" | "approve";

export type AuthFailReason =
  | "bad_password"
  | "locked"
  | "rejected"
  | "timeout"
  | "disabled"
  | "busy"
  | "reciprocal_control"
  | "self_connection";

export interface Permissions {
  control: boolean;
  clipboard: boolean;
  files: boolean;
  audio: boolean;
  terminal: boolean;
}

export type Unsubscribe = () => void;

export interface Logger {
  debug(msg: string, ...args: unknown[]): void;
  info(msg: string, ...args: unknown[]): void;
  warn(msg: string, ...args: unknown[]): void;
  error(msg: string, ...args: unknown[]): void;
}

/** Typed event emitter surface shared by core objects. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export interface Emitter<Events extends { [K in keyof Events]: (...args: any[]) => void }> {
  on<E extends keyof Events>(event: E, cb: Events[E]): Unsubscribe;
}

export interface FileSource {
  readonly name: string;
  readonly size: number;
  read(offset: number, length: number): Promise<Uint8Array>;
  close(): Promise<void>;
}

export interface FileSink {
  write(chunk: Uint8Array): Promise<void>;
  /** Finish; resolves with the final saved path (or name when there is no path concept). */
  close(): Promise<string>;
  /** Abort and delete partial data. */
  abort(): Promise<void>;
}

export type PeerState =
  | "new"
  | "connecting"
  | "authenticating"
  | "awaiting-approval"
  | "connected"
  | "reconnecting"
  | "closed";

export interface TransferInfo {
  id: string;
  direction: "upload" | "download";
  name: string;
  size: number;
  transferred: number;
  bytesPerSec: number;
  state: "pending" | "active" | "done" | "error" | "cancelled";
  error?: string;
  /** final saved path, when done */
  path?: string;
}

export type HostInfo = HostInfoPayload;

export interface DirectVideoFrame {
  codec: "jpeg" | "png" | "tiled" | "h264";
  seq: number;
  width: number;
  height: number;
  timestampMs: number;
  bytes: Uint8Array;
  flags?: number;
  tiles?: VideoTilePatch[];
}

export interface ConnectionStats {
  rttMs: number | null;
  fps: number | null;
  bitrateKbps: number | null;
  kbps?: number | null;
  width: number | null;
  height: number | null;
  codec: string | null;
  route: "direct" | "unknown";
  packetLossPct: number | null;
  framesDropped: number | null;
  jitterBufferMs: number | null;
}

export interface DirectTargetInfo {
  addr: string;
  altAddrs?: string[];
  relay?: string;
  expectedFingerprint?: string;
  name?: string;
  platform?: Platform;
}

export interface DirectControllerPeerOptions {
  sessionId?: string;
  target: DirectTargetInfo;
  client: HelloClientInfo;
  mode: SessionMode;
  /** If non-empty, automatically submits password proof after host-hello verification. */
  password?: string;
  /** Single-use session resume token previously issued by the same pinned host. */
  resumeToken?: string;
  /** Requested on connect (sent as `set-quality` after `auth-result`). */
  quality?: QualitySettings;
  /** When true, suppresses automatic `video-ack` on `"frame"` so `VideoStage` can call `ackFrame(seq)` after canvas decode. */
  manualVideoAck?: boolean;
  /** When true (default), advertises `cursorShape: true` in `stream-caps` so CSS cursors replace OS cursor compositing; set to `false` on mobile/touch so the remote OS cursor stays rendered in video frames. */
  enableCursorShape?: boolean;
  /** When true, advertises `textFocus: true` in `stream-caps` so the host reports `text-input-focus` state for smart mobile soft keyboard pop-ups. */
  enableTextFocus?: boolean;
  /** Optional output resolution scale in permille (250..1000; absent = 1000 native). */
  outputScalePermille?: number;
  /** Optional explicit preference for attaching to a virtual/Snug display on connect (`ctl-hello.preferVirtualDisplay`). */
  preferVirtualDisplay?: boolean;
  /** Optional override for advertising `h264Codec` in `stream-caps` (defaults to WebCodecs runtime detection). */
  enableH264Codec?: boolean;
  /** Optional local guard returning true if the verified remote host fingerprint currently holds an active inbound desktop-screen (`control`/`view`) session on this device. */
  isInboundDesktopController?: (remoteFingerprint: string) => boolean;
  /** Defaults to `globalThis.WebSocket`. */
  WebSocketImpl?: { new (url: string): WebSocket };
  /** Per-candidate connect/hello timeout in ms (default 4000). */
  connectTimeoutMs?: number;
  logger?: Logger;
}

export type ControllerPeerOptions = DirectControllerPeerOptions;

export interface AuthRequiredInfo {
  reason: "initial" | AuthFailReason;
  remaining?: number;
  methods: AuthMethod[];
  host: HelloHostInfo;
}

export interface ClipboardImagePayload {
  readonly mime: ClipboardImageMime;
  readonly bytes: Uint8Array;
}

export interface UploadTransferOptions {
  readonly offset?: number;
  readonly relativePath?: string;
}

export interface DownloadTransferOptions {
  readonly offset?: number;
}

export interface ControllerPeerEvents {
  state: (state: PeerState) => void;
  "host-verified": (host: HelloHostInfo) => void;
  "auth-required": (info: AuthRequiredInfo) => void;
  "auth-failed": (reason: AuthFailReason) => void;
  "resume-token": (token: string, hostFingerprint: string) => void;
  "resume-rejected": () => void;
  frame: (frame: DirectVideoFrame) => void;
  audio: (frame: DecodedAudioFrame) => void;
  "host-info": (info: HostInfo) => void;
  "display-changed": (displays: DisplayInfo[], activeDisplayId: string) => void;
  "privacy-state": (enabled: boolean) => void;
  "screen-lock-changed": (state: ScreenLockStatePayload) => void;
  "host-auth-dialog-changed": (state: HostAuthDialogStatePayload) => void;
  clipboard: (text: string) => void;
  clipboardImage: (image: ClipboardImagePayload) => void;
  cursor: (shape: RemoteCursorShape) => void;
  "text-input-focus": (state: TextInputFocusState) => void;
  stats: (stats: ConnectionStats) => void;
  transfer: (t: TransferInfo) => void;
  "terminal-data": (id: string, data: Uint8Array) => void;
  "terminal-exit": (id: string, exitCode: number | null, reason?: string) => void;
  notice: (notice: { level: "info" | "warn" | "error"; code: string; text: string }) => void;
  closed: (reason: string) => void;
}

export interface IControllerPeer extends Emitter<ControllerPeerEvents> {
  readonly sessionId: string;
  readonly target: DirectTargetInfo;
  readonly connectedAddr: string | null;
  readonly state: PeerState;
  readonly hostInfo: HostInfo | null;
  readonly lastFrame: DirectVideoFrame | null;
  readonly cursorShape?: RemoteCursorShape;
  start(): void;
  submitPassword(password: string): void;
  requestApproval(): void;
  ackFrame(seq: number): void;
  sendInput(evt: InputEvent): void;
  selectDisplay(displayId: string): void;
  setQuality(q: QualitySettings): void;
  setAudio(enabled: boolean): void;
  sendClipboard(text: string): void;
  pullClipboard?(): Promise<string>;
  pullClipboardImage?(): void;
  sendClipboardImage?(image: ClipboardImagePayload): Promise<void>;
  special(action: SpecialAction): void;
  wakeDisplay?(): void;
  unlockOs?(password: string): Promise<UnlockOsResultPayload>;
  getScreenLockState?(): ScreenLockStatePayload | null;
  readonly hostAuthDialog?: HostAuthDialogStatePayload;
  performHostAuthDialogAction?(
    op: HostAuthDialogOp,
    dialogId?: number,
  ): Promise<HostAuthDialogActionResultPayload>;
  reportViewport?(vp: { width: number; height: number; scaleFactor: number }): void;
  setCursorShapeEnabled?(enabled: boolean): void;
  setTextFocusEnabled?(enabled: boolean): void;
  setOutputScalePermille?(permille: number): void;
  setH264CodecEnabled?(enabled: boolean): void;
  configureVirtualDisplay(req: Omit<Extract<ControlMsg, { t: "virtual-display" }>, "t">): void;
  setPrivacyCurtain(enabled: boolean): void;
  listWindows(): Promise<RemoteWindowInfo[]>;
  windowAction(windowId: string, action: WindowWorkbenchAction): void;
  listApps?(): Promise<RemoteAppInfo[]>;
  launchApp?(appId: string): Promise<AppLaunchResult>;
  captureScreenshot(): Promise<{ dataB64: string; width: number; height: number }>;
  listFiles(path: string | null): Promise<FsListResult>;
  createDirectory?(parent: string | null, name: string): Promise<string>;
  upload(source: FileSource, targetDir: string | null, options?: UploadTransferOptions): string;
  uploadFileResumable?(source: FileSource, targetDir: string | null, options?: UploadTransferOptions): string;
  download(path: string, sink: FileSink, options?: DownloadTransferOptions): string;
  downloadFile?(path: string, sink: FileSink, options?: DownloadTransferOptions): string;
  cancelTransfer(id: string): void;
  openTerminal(opts: {
    id?: string;
    cols: number;
    rows: number;
    cwd?: string | null;
  }): Promise<{ id: string; shell: string }>;
  writeTerminal(id: string, data: Uint8Array | string): void;
  resizeTerminal(id: string, cols: number, rows: number): void;
  closeTerminal(id: string): void;
  onTerminalData?(cb: (id: string, data: Uint8Array) => void): Unsubscribe;
  onTerminalExit?(cb: (id: string, exitCode: number | null, reason?: string) => void): Unsubscribe;
  readonly probeAlive?: (timeoutMs?: number) => void;
  /** True once a transport socket is open and handshake/authentication is in flight. */
  readonly isHandshakeInFlight?: boolean;
  close(reason?: string): void;
}
