import {
  CHAN_AUDIO,
  CHAN_CLIPBOARD_IMAGE,
  CHAN_CONTROL,
  CHAN_FILE,
  CHAN_INPUT,
  CHAN_SCREENSHOT,
  CHAN_TERMINAL,
  CHAN_VIDEO,
  CloseReasons,
  DEFAULT_DIRECT_PORT,
  DEFAULT_PERMISSIONS,
  DirectionalCipher,
  FILE_BUFFER_HIGH_WATER,
  FILE_BUFFER_LOW_WATER,
  FILE_CHUNK_BYTES,
  FINGERPRINT_REGEX,
  HELLO_NONCE_BYTES,
  MAX_CLIPBOARD_TEXT,
  MAX_SCREENSHOT_BYTES,
  PBKDF2_ITERATIONS,
  PROTOCOL_VERSION,
  STATS_INTERVAL_MS,
  TERMINAL_CHUNK_BYTES,
  computePasswordProof,
  computeTranscriptHash,
  decodeAudioPacket,
  derivePasswordKeyAsync,
  deriveSessionKeys,
  encodeFileChunk,
  encodeTerminalData,
  extractWsEndpointFingerprint,
  fingerprintOfPublicKey,
  fromBase64,
  hasWsScheme,
  isDesktopScreenMode,
  isRelayWsCandidate,
  normalizeFingerprint,
  normalizeFp16,
  normalizeHostAddr,
  normalizeWsEndpoint,
  parseControlMsg,
  parseHostHello,
  parseInputEvent,
  parseJson,
  randomBytes,
  randomId,
  sanitizeFileName,
  sanitizeRelativeUploadPath,
  toBase64,
  verifyEd25519,
  x25519Keypair,
  x25519SharedSecret,
  type AuthMethod,
  type ClipboardImagePayload,
  type ControlMsg,
  type ControllerPeerEvents,
  type CtlHello,
  type DirectControllerPeerOptions as ProtocolDirectControllerPeerOptions,
  type DirectTargetInfo,
  type DirectVideoFrame,
  type DownloadTransferOptions,
  type FileMsg,
  type FileSink,
  type FileSource,
  type FsListResult,
  type HelloClientInfo,
  type HelloHostInfo,
  type HostAuthDialogActionResultPayload,
  type HostAuthDialogOp,
  type HostAuthDialogStatePayload,
  type HostInfo,
  type IControllerPeer,
  type InputEvent,
  type PeerState,
  type Permissions,
  type QualitySettings,
  type RemoteAppInfo,
  type RemoteCursorShape,
  type RemoteWindowInfo,
  type ScreenLockStatePayload,
  type SpecialAction,
  type TextInputFocusState,
  type TransferInfo,
  type UnlockOsResultPayload,
  type Unsubscribe,
  type UploadTransferOptions,
  type WindowWorkbenchAction,
  type AppLaunchResult,
} from "@iwr/protocol";
import {
  handleAppLaunchResult,
  handleAppListResult,
  rejectPendingAppRequests,
  requestAppLaunch,
  requestAppList,
  type PendingAppLaunch,
  type PendingAppList,
} from "./app-launcher-helper.js";
import {
  sendClipboardImageViaTransport,
  type PendingClipboardImage,
} from "./clipboard-image-sender.js";
import { ClipboardImageReceiver } from "./clipboard-image-receiver.js";
export type { DownloadTransferOptions, UploadTransferOptions } from "@iwr/protocol";
import {
  buildHostAuthDialogActionResult,
  canPerformHostAuthDialogAction,
  mergeHostAuthDialogState,
  type PendingAuthDialogAction,
} from "./host-auth-dialog-helper.js";
import { TypedEmitter, silentLogger } from "./emitter.js";
import {
  parseIncomingVideoFrame,
  tryDecodeFileChunk,
  tryDecodeScreenshotChunk,
  tryDecodeTerminalData,
} from "./peer-frame-handlers.js";

const DEFAULT_CONNECT_TIMEOUT_MS = 4_000;
const HAPPY_EYEBALLS_STAGGER_MS = 300;
const FS_LIST_TIMEOUT_MS = 15_000;
const FS_MKDIR_TIMEOUT_MS = 15_000;
const CLIPBOARD_PULL_TIMEOUT_MS = 10_000;
const WINDOW_LIST_TIMEOUT_MS = 15_000;
const CAPTURE_SHOT_TIMEOUT_MS = 30_000;
const TERM_OPEN_TIMEOUT_MS = 15_000;
const UNLOCK_OS_TIMEOUT_MS = 10_000;
const AUTH_DIALOG_ACTION_TIMEOUT_MS = 8_000;
const DEAD_PEER_TIMEOUT_MS = 15_000;
const PONG_WATCHDOG_TIMEOUT_MS = 12_000;
const DEFAULT_PROBE_ALIVE_TIMEOUT_MS = 3_500;
const UPLOAD_DRAIN_TIMEOUT_MS = 15_000;
const UPLOAD_DONE_TIMEOUT_MS = 15_000;
const MAX_ACTIVE_UPLOADS = 8;
const MAX_PENDING_SHOTS = 2;
const MAX_SHOT_CHUNKS = 1024;
const AUTH_RESPONSE_TIMEOUT_MS = 15_000;
const APPROVAL_HANDSHAKE_TIMEOUT_MS = 35_000;
const MIN_PBKDF2_ITERATIONS = 1_000;
const MAX_PBKDF2_ITERATIONS = 1_000_000;

const utf8Enc = new TextEncoder();
const utf8Dec = new TextDecoder("utf-8", { fatal: true });

interface PendingFsList {
  resolve: (res: FsListResult) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingFsMkdir {
  resolve: (path: string) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingClipboardPull {
  resolve: (text: string) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingClipboardImagePull {
  resolve: (image: ClipboardImagePayload | null) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingWindowList {
  resolve: (windows: RemoteWindowInfo[]) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingTermOpen {
  resolve: (res: { id: string; shell: string }) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingUnlockOs {
  resolve: (res: UnlockOsResultPayload) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface PendingShot {
  slices: Map<number, Uint8Array>;
  totalBytes: number;
  meta: { width: number; height: number; totalChunks: number } | null;
  resolve: (res: { dataB64: string; width: number; height: number }) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

interface OutgoingUpload {
  id: string;
  direction: "upload";
  name: string;
  wireName: string;
  targetDir: string | null;
  requestedOffset?: number;
  acceptedOffset: number;
  offerDispatched: boolean;
  size: number;
  source: FileSource;
  transferred: number;
  bytesPerSec: number;
  state: TransferInfo["state"];
  error?: string;
  path?: string;
  started: boolean;
  cancelled: boolean;
  startTime: number;
  doneTimer?: ReturnType<typeof setTimeout>;
}

interface IncomingDownload {
  id: string;
  direction: "download";
  name: string;
  size: number;
  sink: FileSink;
  requestedOffset?: number;
  initialOffset: number;
  expectedOffset: number;
  transferred: number;
  bytesPerSec: number;
  state: TransferInfo["state"];
  error?: string;
  path?: string;
  accepted: boolean;
  cancelled: boolean;
  startTime: number;
  writeChain: Promise<void>;
}

function errMsg(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function calcRate(bytes: number, startTime: number): number {
  const elapsedSec = (Date.now() - startTime) / 1000;
  return elapsedSec > 0.005 ? Math.round(bytes / elapsedSec) : 0;
}

function snapshotTransfer(t: OutgoingUpload | IncomingDownload): TransferInfo {
  const info: TransferInfo = {
    id: t.id,
    direction: t.direction,
    name: t.name,
    size: t.size,
    transferred: t.transferred,
    bytesPerSec: t.bytesPerSec,
    state: t.state,
  };
  if (t.error !== undefined) info.error = t.error;
  if (t.path !== undefined) info.path = t.path;
  return info;
}

export interface InitialViewportInfo {
  readonly width: number;
  readonly height: number;
  readonly scaleFactor: number;
}

export type DirectControllerPeerOptions = ProtocolDirectControllerPeerOptions & {
  initialViewport?: InitialViewportInfo;
  authTimeoutMs?: number;
};

export type ControllerPeerOptions = DirectControllerPeerOptions;

function normalizeInitialViewport(
  vp: InitialViewportInfo | undefined,
): { width: number; height: number; scaleFactor: number } | undefined {
  if (
    !vp ||
    !Number.isFinite(vp.width) ||
    vp.width <= 0 ||
    !Number.isFinite(vp.height) ||
    vp.height <= 0 ||
    !Number.isFinite(vp.scaleFactor) ||
    vp.scaleFactor <= 0
  ) {
    return undefined;
  }
  return {
    width: Math.round(Math.min(7680, Math.max(320, vp.width))),
    height: Math.round(Math.min(7680, Math.max(320, vp.height))),
    scaleFactor: Math.min(4, Math.max(1, Math.round(vp.scaleFactor * 100) / 100)),
  };
}

function detectWebCodecsH264Support(): boolean {
  const g = globalThis as {
    VideoDecoder?: unknown;
    EncodedVideoChunk?: unknown;
  };
  return typeof g.VideoDecoder === "function" && typeof g.EncodedVideoChunk === "function";
}

interface DialCandidate {
  readonly addr: string;
  readonly wsUrl: string;
  readonly isRelay: boolean;
  readonly urlFp: string | null;
}

function buildDialCandidate(
  normAddr: string,
  expectedFpRaw: string | undefined,
  isExplicitRelay: boolean,
): DialCandidate | null {
  if (!hasWsScheme(normAddr)) {
    return {
      addr: normAddr,
      wsUrl: `ws://${normAddr}/iwr-direct`,
      isRelay: false,
      urlFp: null,
    };
  }
  const normWs = normalizeWsEndpoint(normAddr);
  if (!normWs) return null;
  const urlFp = extractWsEndpointFingerprint(normWs);
  const validExpectedFp = expectedFpRaw ? normalizeFp16(expectedFpRaw.trim()) : null;
  const m = /^(wss?:\/\/[^/?]+)(\/[^?]*)?(?:\?(.*))?$/.exec(normWs);
  if (!m || !m[1]) return null;
  const origin = m[1];
  const path = m[2] ?? "";
  const query = m[3] ?? "";
  const isRelay = isExplicitRelay || isRelayWsCandidate(normWs);

  let wsUrl: string;
  if (path === "") {
    const fp = urlFp ?? validExpectedFp;
    if (isRelay) {
      wsUrl = fp ? `${origin}/iwr-relay/connect?fp=${fp}` : `${origin}/iwr-relay/connect`;
    } else if (fp) {
      wsUrl = `${origin}/iwr-relay/connect?fp=${fp}`;
    } else {
      wsUrl = `${origin}/iwr-direct`;
    }
  } else if (path === "/") {
    wsUrl = query ? `${origin}/iwr-direct?${query}` : `${origin}/iwr-direct`;
  } else if (!urlFp && validExpectedFp) {
    const nextQuery = query ? `${query}&fp=${validExpectedFp}` : `fp=${validExpectedFp}`;
    wsUrl = `${origin}${path}?${nextQuery}`;
  } else {
    wsUrl = normWs;
  }

  return {
    addr: normWs,
    wsUrl,
    isRelay: isRelay || wsUrl.includes("/iwr-relay/") || urlFp !== null || Boolean(validExpectedFp && path === ""),
    urlFp: extractWsEndpointFingerprint(wsUrl) ?? urlFp,
  };
}

function clampPermissionsForMode(perms: Permissions, mode: DirectControllerPeerOptions["mode"]): Permissions {
  switch (mode) {
    case "control":
      return { ...perms };
    case "view":
      return { ...perms, control: false, terminal: false };
    case "file":
      return { ...perms, control: false, audio: false, terminal: false };
    case "terminal":
      return { ...perms, control: false, audio: false };
  }
}

export class DirectControllerPeer
  extends TypedEmitter<ControllerPeerEvents>
  implements IControllerPeer
{
  readonly sessionId: string;

  private _state: PeerState = "new";
  private _connectedAddr: string | null = null;
  private connectedViaRelay = false;
  private connectedUrlFp: string | null = null;
  private _hostInfo: HostInfo | null = null;
  private _lastFrame: DirectVideoFrame | null = null;
  private _cursorShape: RemoteCursorShape = "default";
  private h264CodecEnabled: boolean;
  private h264CodecExplicit: boolean;
  private cursorShapeEnabled: boolean;
  private textFocusEnabled: boolean;
  private textFocusExplicit: boolean;
  private outputScalePermille: number;
  private outputScalePermilleExplicit: boolean;
  private streamCapsSent = false;

  private started = false;
  private cancelCandidateRace: (() => void) | null = null;
  private ws: WebSocket | null = null;
  private txCipher: DirectionalCipher | null = null;
  private rxCipher: DirectionalCipher | null = null;
  private rxPending: Array<
    | { readonly kind: "message"; readonly data: unknown }
    | { readonly kind: "close"; readonly ws: WebSocket }
  > = [];
  private rxDraining = false;
  private rxYieldTimer: ReturnType<typeof setTimeout> | null = null;
  private rxSliceWorkMs = 0;
  private rxLastWorkAt = 0;

  private ctlEphSk: Uint8Array | null = null;
  private ctlEphPk: Uint8Array | null = null;
  private ctlNonce: Uint8Array | null = null;
  private helloDone = false;
  private helloTimer: ReturnType<typeof setTimeout> | null = null;
  private authTimer: ReturnType<typeof setTimeout> | null = null;
  private approvalTimer: ReturnType<typeof setTimeout> | null = null;

  private verifiedHost: HelloHostInfo | null = null;
  private authMethods: AuthMethod[] = [];
  private authSalt: Uint8Array | null = null;
  private authIterations = PBKDF2_ITERATIONS;
  private authToken: Uint8Array | null = null;
  private autoPassword: string | undefined;
  private pendingResumeToken: string | undefined;
  private awaitingResumeResult = false;
  private passwordSubmitSeq = 0;

  private readonly pendingFs = new Map<string, PendingFsList>();
  private readonly pendingMkdirs = new Map<string, PendingFsMkdir>();
  private readonly pendingClipboardPulls = new Map<string, PendingClipboardPull>();
  private readonly pendingClipboardImagePulls = new Map<string, PendingClipboardImagePull>();
  private readonly pendingClipboardImages = new Map<string, PendingClipboardImage>();
  private readonly clipboardImageRx = new ClipboardImageReceiver();
  private clipboardImageSeq = 0;
  private readonly pendingWindows = new Map<string, PendingWindowList>();
  private readonly pendingApps = new Map<string, PendingAppList>();
  private readonly pendingAppLaunches = new Map<string, PendingAppLaunch>();
  private readonly pendingShots = new Map<string, PendingShot>();
  private readonly pendingTerminals = new Map<string, PendingTermOpen>();
  private readonly pendingUnlockOs: PendingUnlockOs[] = [];
  private readonly pendingAuthDialogActions = new Map<string, PendingAuthDialogAction>();
  private authDialogActionSeq = 0;
  private _hostAuthDialog: HostAuthDialogStatePayload = { active: false, canInteract: false };
  private ignoredLateUnlockResponses = 0;
  private screenLockState: ScreenLockStatePayload | null = null;
  private readonly uploads = new Map<string, OutgoingUpload>();
  private readonly downloads = new Map<string, IncomingDownload>();

  private statsTimer: ReturnType<typeof setInterval> | null = null;
  private probeTimer: ReturnType<typeof setTimeout> | null = null;
  private lastStatsAt = 0;
  private lastRxAt = 0;
  private lastPongAt = 0;
  private lastPingSentAt = 0;
  private rxSeq = 0;
  private pongSeq = 0;
  private frameCountWindow = 0;
  private byteCountWindow = 0;
  private framesDroppedTotal = 0;
  private rttMs: number | null = null;
  private lastWidth: number | null = null;
  private lastHeight: number | null = null;
  private lastCodec: string | null = null;
  private initialStatsSent = false;

  constructor(private readonly opts: DirectControllerPeerOptions) {
    super(opts.logger ?? silentLogger);
    this.sessionId = opts.sessionId ?? randomId(8);
    this.autoPassword = opts.password && opts.password.length > 0 ? opts.password : undefined;
    this.pendingResumeToken =
      opts.resumeToken && /^[0-9a-f]{64}$/.test(opts.resumeToken) ? opts.resumeToken : undefined;
    this.h264CodecExplicit = opts.enableH264Codec !== undefined;
    this.h264CodecEnabled = opts.enableH264Codec ?? detectWebCodecsH264Support();
    this.cursorShapeEnabled = opts.enableCursorShape ?? true;
    this.textFocusExplicit = opts.enableTextFocus !== undefined;
    this.textFocusEnabled = opts.enableTextFocus ?? false;
    this.outputScalePermilleExplicit =
      typeof opts.outputScalePermille === "number" && Number.isFinite(opts.outputScalePermille);
    this.outputScalePermille = this.outputScalePermilleExplicit
      ? Math.round(Math.min(1000, Math.max(250, opts.outputScalePermille!)))
      : 1000;
    if (!this.h264CodecExplicit && this.h264CodecEnabled) {
      this.probeAsyncWebCodecsH264();
    }
  }

  get target(): DirectTargetInfo {
    return this.opts.target;
  }

  get connectedAddr(): string | null {
    return this._connectedAddr;
  }

  get state(): PeerState {
    return this._state;
  }

  /** True once a transport socket has opened and handshake/authentication is in flight. */
  get isHandshakeInFlight(): boolean {
    if (this.isClosed) return false;
    if (this._state === "authenticating" || this._state === "awaiting-approval") {
      return true;
    }
    return this.ws !== null && this.ws.readyState === 1 && this._state !== "connected";
  }

  get hostInfo(): HostInfo | null {
    return this._hostInfo;
  }

  get lastFrame(): DirectVideoFrame | null {
    return this._lastFrame;
  }

  get cursorShape(): RemoteCursorShape {
    return this._cursorShape;
  }

  get hostAuthDialog(): HostAuthDialogStatePayload {
    return this._hostAuthDialog;
  }

  private get isClosed(): boolean {
    return this._state === "closed";
  }

  start(): void {
    if (this.started || this._state !== "new") return;
    this.started = true;
    void this.connectCandidates();
  }

  probeAlive(timeoutMs = DEFAULT_PROBE_ALIVE_TIMEOUT_MS): void {
    if (this.isClosed) return;
    if (this.ws && this.ws.readyState !== 1) {
      this.close(CloseReasons.peerGone);
      return;
    }
    if (this._state !== "connected") return;
    this.clearProbeTimer();
    const baselinePongAt = this.lastPongAt;
    const baselineRxAt = this.lastRxAt;
    const baselinePongSeq = this.pongSeq;
    const baselineRxSeq = this.rxSeq;
    const now = Date.now();
    this.lastPingSentAt = now;
    this.sendControl({ t: "ping", ts: now });
    if (this.isClosed || this._state !== "connected") return;
    const waitMs =
      Number.isFinite(timeoutMs) && timeoutMs > 0 ? timeoutMs : DEFAULT_PROBE_ALIVE_TIMEOUT_MS;
    this.probeTimer = setTimeout(() => {
      this.probeTimer = null;
      if (this.isClosed || this._state !== "connected") return;
      const rxAdvanced = this.lastRxAt > baselineRxAt || this.rxSeq > baselineRxSeq;
      const pongAdvanced = this.lastPongAt > baselinePongAt || this.pongSeq > baselinePongSeq;
      if (!rxAdvanced && !pongAdvanced) {
        this.close(CloseReasons.timeout);
      }
    }, waitMs);
  }

  submitPassword(password: string): void {
    if (
      this._state !== "authenticating" ||
      !this.authSalt ||
      !this.authToken ||
      !this.txCipher
    ) {
      return;
    }
    this.clearAuthTimer();
    const seq = ++this.passwordSubmitSeq;
    const salt = this.authSalt;
    const token = this.authToken;
    const iterations = this.authIterations;
    const cipher = this.txCipher;
    void derivePasswordKeyAsync(password, salt, iterations)
      .then((pwKey) => {
        if (
          seq !== this.passwordSubmitSeq ||
          this.isClosed ||
          this._state !== "authenticating" ||
          this.txCipher !== cipher ||
          this.authToken !== token
        ) {
          return;
        }
        const proof = computePasswordProof(pwKey, token);
        this.armAuthTimer();
        this.sendControl({ t: "auth-password", proof: toBase64(proof) });
      })
      .catch((err) => {
        this.log.error("submitPassword failed", err);
        this.close(CloseReasons.error);
      });
  }

  requestApproval(): void {
    if (this._state !== "authenticating" || !this.txCipher) return;
    this.clearAuthTimer();
    this.setState("awaiting-approval");
    this.clearApprovalTimer();
    this.approvalTimer = setTimeout(() => {
      this.approvalTimer = null;
      if (this._state !== "awaiting-approval" || this.isClosed) return;
      this.emit("auth-failed", "timeout");
      this.close(CloseReasons.timeout);
    }, APPROVAL_HANDSHAKE_TIMEOUT_MS);
    this.sendControl({ t: "auth-approve" });
  }

  private armAuthTimer(): void {
    this.clearAuthTimer();
    const timeoutMs = this.opts.authTimeoutMs ?? AUTH_RESPONSE_TIMEOUT_MS;
    this.authTimer = setTimeout(() => {
      this.authTimer = null;
      if (this.isClosed || this._state !== "authenticating") return;
      this.close(CloseReasons.timeout);
    }, timeoutMs);
  }

  private clearAuthTimer(): void {
    if (this.authTimer) {
      clearTimeout(this.authTimer);
      this.authTimer = null;
    }
  }

  private clearApprovalTimer(): void {
    if (this.approvalTimer) {
      clearTimeout(this.approvalTimer);
      this.approvalTimer = null;
    }
  }

  ackFrame(seq: number): void {
    if (this._state !== "connected") return;
    this.sendControl({ t: "video-ack", seq: seq >>> 0 });
  }

  sendInput(evt: InputEvent): void {
    if (
      this._state !== "connected" ||
      this.opts.mode !== "control" ||
      !this._hostInfo?.permissions.control
    ) {
      return;
    }
    const clean = parseInputEvent(evt);
    if (!clean) return;
    this.sendEncrypted(CHAN_INPUT, utf8Enc.encode(JSON.stringify(clean)));
  }

  selectDisplay(displayId: string): void {
    if (this._state !== "connected") return;
    this.sendControl({ t: "select-display", displayId });
  }

  setQuality(q: QualitySettings): void {
    if (this._state !== "connected") return;
    if (this._hostInfo) {
      this._hostInfo = { ...this._hostInfo, quality: q };
    }
    this.sendControl({ t: "set-quality", quality: q });
  }

  setAudio(enabled: boolean): void {
    if (this._state !== "connected" || !this._hostInfo?.permissions.audio) return;
    if (this._hostInfo) {
      this._hostInfo = { ...this._hostInfo, audio: enabled };
    }
    this.sendControl({ t: "set-audio", enabled });
  }

  sendClipboard(text: string): void {
    if (this._state !== "connected" || !this._hostInfo?.permissions.clipboard) return;
    if (text.length > MAX_CLIPBOARD_TEXT) return;
    this.sendControl({ t: "clipboard", text });
  }

  pullClipboard(): Promise<string> {
    if (this._state !== "connected" || !this._hostInfo?.permissions.clipboard) {
      return Promise.reject(new Error("Clipboard access not permitted"));
    }
    const reqId = randomId(8);
    return new Promise<string>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingClipboardPulls.delete(reqId);
        reject(new Error("clipboard-pull timed out"));
      }, CLIPBOARD_PULL_TIMEOUT_MS);
      this.pendingClipboardPulls.set(reqId, { resolve, reject, timer });
      this.sendControl({ t: "clipboard-pull", reqId });
    });
  }

  pullClipboardImage(): Promise<ClipboardImagePayload | null> {
    if (this._state !== "connected" || !this._hostInfo?.permissions.clipboard) {
      return Promise.reject(new Error("Clipboard access not permitted"));
    }
    const reqId = `clippull_${++this.clipboardImageSeq}_${Date.now().toString(36)}`;
    return new Promise<ClipboardImagePayload | null>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingClipboardImagePulls.delete(reqId);
        this.clipboardImageRx.remove(reqId);
        reject(new Error("clipboard-image-pull timed out"));
      }, CLIPBOARD_PULL_TIMEOUT_MS);
      this.pendingClipboardImagePulls.set(reqId, { resolve, reject, timer });
      this.sendControl({ t: "clipboard-image-pull", reqId });
    });
  }

  sendClipboardImage(image: ClipboardImagePayload): Promise<void> {
    return sendClipboardImageViaTransport(
      {
        isConnected: () =>
          !this.isClosed &&
          this._state === "connected" &&
          this.txCipher !== null &&
          this.ws !== null &&
          this.ws.readyState === 1,
        getBufferedAmount: () =>
          this.ws && this.ws.readyState === 1 ? this.ws.bufferedAmount : null,
        sendControl: (msg) => this.sendControl(msg),
        sendChannel: (channel, payload) => this.sendEncrypted(channel, payload),
        pending: this.pendingClipboardImages,
        nextId: () => `clipimg_${++this.clipboardImageSeq}_${Date.now().toString(36)}`,
      },
      image,
    );
  }

  special(action: SpecialAction): void {
    if (
      this._state !== "connected" ||
      this.opts.mode !== "control" ||
      !this._hostInfo?.permissions.control
    ) {
      return;
    }
    this.sendControl({ t: "special", action });
  }

  wakeDisplay(): void {
    if (this._state !== "connected") return;
    this.sendControl({ t: "wake-display" });
  }

  getScreenLockState(): ScreenLockStatePayload | null {
    return this.screenLockState;
  }

  unlockOs(password: string): Promise<UnlockOsResultPayload> {
    const perms = this._hostInfo?.permissions;
    const modePermitted =
      (this.opts.mode === "control" && Boolean(perms?.control)) ||
      (this.opts.mode === "terminal" && Boolean(perms?.terminal)) ||
      (this.opts.mode === "file" && Boolean(perms?.files));
    if (this._state !== "connected" || !modePermitted) {
      return Promise.resolve({
        ok: false,
        locked: true,
        remainingAttempts: 0,
        error: "permission_denied",
      });
    }
    if (typeof password !== "string" || password.length > 256) {
      return Promise.resolve({
        ok: false,
        locked: this.screenLockState?.locked ?? true,
        remainingAttempts: this.screenLockState?.remainingAttempts ?? 0,
        error: "password_too_long",
      });
    }
    return new Promise<UnlockOsResultPayload>((resolve) => {
      const entry: PendingUnlockOs = {
        resolve,
        timer: setTimeout(() => {
          const idx = this.pendingUnlockOs.indexOf(entry);
          if (idx !== -1) {
            this.pendingUnlockOs.splice(idx, 1);
            this.ignoredLateUnlockResponses += 1;
          }
          resolve({
            ok: false,
            locked: this.screenLockState?.locked ?? true,
            remainingAttempts: this.screenLockState?.remainingAttempts ?? 0,
            error: "timeout",
          });
        }, UNLOCK_OS_TIMEOUT_MS),
      };
      this.pendingUnlockOs.push(entry);
      this.sendControl({ t: "unlock-os", password });
    });
  }

  async performHostAuthDialogAction(
    op: HostAuthDialogOp,
    dialogId?: number,
  ): Promise<HostAuthDialogActionResultPayload> {
    if (this._state !== "connected" || this.isClosed || !this.txCipher || !this.ws || this.ws.readyState !== 1) {
      throw new Error("Session is not connected");
    }
    if (!canPerformHostAuthDialogAction(this.opts.mode, this._hostInfo?.permissions)) {
      throw new Error("Host auth dialog action requires control or terminal permission");
    }
    const reqId = `authdlg-${++this.authDialogActionSeq}`;
    return new Promise<HostAuthDialogActionResultPayload>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingAuthDialogActions.delete(reqId);
        reject(new Error("host-auth-dialog-action timed out"));
      }, AUTH_DIALOG_ACTION_TIMEOUT_MS);
      this.pendingAuthDialogActions.set(reqId, { resolve, reject, timer });
      this.sendControl({
        t: "host-auth-dialog-action",
        reqId,
        ...(dialogId !== undefined ? { dialogId } : {}),
        op,
      });
    });
  }

  reportViewport(vp: { width: number; height: number; scaleFactor: number }): void {
    if (this._state !== "connected") return;
    if (
      !Number.isFinite(vp.width) ||
      !Number.isFinite(vp.height) ||
      !Number.isFinite(vp.scaleFactor)
    ) {
      return;
    }
    const width = Math.round(Math.min(7680, Math.max(240, vp.width)));
    const height = Math.round(Math.min(7680, Math.max(240, vp.height)));
    const scaleFactor = Math.min(4, Math.max(0.5, Math.round(vp.scaleFactor * 100) / 100));
    this.sendControl({ t: "client-viewport", width, height, scaleFactor });
  }

  setH264CodecEnabled(enabled: boolean): void {
    const next = Boolean(enabled);
    const changed = !this.h264CodecExplicit || this.h264CodecEnabled !== next;
    this.h264CodecExplicit = true;
    this.h264CodecEnabled = next;
    if (this._state === "connected" && (changed || !this.streamCapsSent)) {
      this.sendStreamCaps();
    }
  }

  private probeAsyncWebCodecsH264(): void {
    const vd = (
      globalThis as {
        VideoDecoder?: {
          isConfigSupported?: (cfg: { codec: string }) => Promise<{ supported?: boolean }>;
        };
      }
    ).VideoDecoder;
    if (!vd || typeof vd.isConfigSupported !== "function") return;
    void Promise.resolve()
      .then(() => vd.isConfigSupported!({ codec: "avc1.42e01f" }))
      .then((res) => {
        if (this.isClosed || this.h264CodecExplicit) return;
        if (res?.supported === false && this.h264CodecEnabled) {
          this.h264CodecEnabled = false;
          if (this._state === "connected") {
            this.sendStreamCaps();
          }
        }
      })
      .catch(() => {
        if (this.isClosed || this.h264CodecExplicit) return;
        if (this.h264CodecEnabled) {
          this.h264CodecEnabled = false;
          if (this._state === "connected") {
            this.sendStreamCaps();
          }
        }
      });
  }

  setCursorShapeEnabled(enabled: boolean): void {
    const changed = this.cursorShapeEnabled !== enabled;
    this.cursorShapeEnabled = enabled;
    if (this._state === "connected" && (changed || !this.streamCapsSent)) {
      this.sendStreamCaps();
    }
  }

  setTextFocusEnabled(enabled: boolean): void {
    const next = Boolean(enabled);
    const changed = !this.textFocusExplicit || this.textFocusEnabled !== next;
    this.textFocusExplicit = true;
    this.textFocusEnabled = next;
    if (this._state === "connected" && (changed || !this.streamCapsSent)) {
      this.sendStreamCaps();
    }
  }

  setOutputScalePermille(permille: number): void {
    if (!Number.isFinite(permille)) return;
    const next = Math.round(Math.min(1000, Math.max(250, permille)));
    const changed = !this.outputScalePermilleExplicit || this.outputScalePermille !== next;
    this.outputScalePermilleExplicit = true;
    this.outputScalePermille = next;
    if (this._state === "connected" && (changed || !this.streamCapsSent)) {
      this.sendStreamCaps();
    }
  }

  private sendStreamCaps(): void {
    this.streamCapsSent = true;
    this.sendControl({
      t: "stream-caps",
      tiledCodec: true,
      ...(this.h264CodecExplicit || this.h264CodecEnabled
        ? { h264Codec: this.h264CodecEnabled }
        : {}),
      maxInflight: 8,
      losslessSettle: true,
      cursorShape: this.cursorShapeEnabled,
      ...(this.textFocusExplicit ? { textFocus: this.textFocusEnabled } : {}),
      ...(this.outputScalePermilleExplicit || this.outputScalePermille !== 1000
        ? { outputScalePermille: this.outputScalePermille }
        : {}),
    });
  }

  configureVirtualDisplay(req: Omit<Extract<ControlMsg, { t: "virtual-display" }>, "t">): void {
    if (
      this._state !== "connected" ||
      this.opts.mode !== "control" ||
      !this._hostInfo?.permissions.control
    ) {
      return;
    }
    this.sendControl({ t: "virtual-display", ...req });
  }

  setPrivacyCurtain(enabled: boolean): void {
    if (
      this._state !== "connected" ||
      this.opts.mode !== "control" ||
      !this._hostInfo?.permissions.control
    ) {
      return;
    }
    this.sendControl({ t: "privacy-curtain", enabled });
  }

  listWindows(): Promise<RemoteWindowInfo[]> {
    if (this._state !== "connected" || !this._hostInfo?.permissions.control) {
      return Promise.reject(new Error("Control permission required"));
    }
    const reqId = randomId(8);
    return new Promise<RemoteWindowInfo[]>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingWindows.delete(reqId);
        reject(new Error("window-list timed out"));
      }, WINDOW_LIST_TIMEOUT_MS);
      this.pendingWindows.set(reqId, { resolve, reject, timer });
      this.sendControl({ t: "window-list", reqId });
    });
  }

  windowAction(windowId: string, action: WindowWorkbenchAction): void {
    if (
      this._state !== "connected" ||
      this.opts.mode !== "control" ||
      !this._hostInfo?.permissions.control
    ) {
      return;
    }
    this.sendControl({ t: "window-action", windowId, action });
  }

  listApps(): Promise<RemoteAppInfo[]> {
    return requestAppList({
      isConnected: this._state === "connected" && !this.isClosed,
      hasControlPermission:
        this.opts.mode === "control" && Boolean(this._hostInfo?.permissions.control),
      appLauncherSupported: this._hostInfo?.capabilities?.appLauncher,
      pending: this.pendingApps,
      sendControl: (msg) => this.sendControl(msg),
    });
  }

  launchApp(appId: string): Promise<AppLaunchResult> {
    return requestAppLaunch(
      {
        isConnected:
          this._state === "connected" &&
          !this.isClosed &&
          this.txCipher !== null &&
          this.ws !== null &&
          this.ws.readyState === 1,
        hasControlPermission:
          this.opts.mode === "control" && Boolean(this._hostInfo?.permissions.control),
        appLauncherSupported: this._hostInfo?.capabilities?.appLauncher,
        pending: this.pendingAppLaunches,
        sendControl: (msg) => this.sendControl(msg),
      },
      appId,
    );
  }

  captureScreenshot(): Promise<{ dataB64: string; width: number; height: number }> {
    if (this._state !== "connected" || this.opts.mode === "file" || this.opts.mode === "terminal") {
      return Promise.reject(new Error("Screenshot capture not available"));
    }
    if (this.pendingShots.size >= MAX_PENDING_SHOTS) {
      return Promise.reject(new Error("Too many concurrent screenshot captures"));
    }
    const reqId = randomId(8);
    return new Promise<{ dataB64: string; width: number; height: number }>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingShots.delete(reqId);
        reject(new Error("capture-shot timed out"));
      }, CAPTURE_SHOT_TIMEOUT_MS);
      this.pendingShots.set(reqId, {
        slices: new Map(),
        totalBytes: 0,
        meta: null,
        resolve,
        reject,
        timer,
      });
      this.sendControl({ t: "capture-shot", reqId });
    });
  }

  listFiles(path: string | null): Promise<FsListResult> {
    if (this._state !== "connected" || !this._hostInfo?.permissions.files) {
      return Promise.reject(new Error("File access not permitted"));
    }
    const reqId = randomId(8);
    return new Promise<FsListResult>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingFs.delete(reqId);
        reject(new Error("fs-list timed out"));
      }, FS_LIST_TIMEOUT_MS);
      this.pendingFs.set(reqId, { resolve, reject, timer });
      this.sendControl({ t: "fs-list", reqId, path });
    });
  }

  createDirectory(parent: string | null, name: string): Promise<string> {
    if (this._state !== "connected" || !this._hostInfo?.permissions.files) {
      return Promise.reject(new Error("File access not permitted"));
    }
    const trimmed = name.trim();
    if (!trimmed) {
      return Promise.reject(new Error("Folder name is empty"));
    }
    const reqId = randomId(8);
    return new Promise<string>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingMkdirs.delete(reqId);
        reject(new Error("fs-mkdir timed out"));
      }, FS_MKDIR_TIMEOUT_MS);
      this.pendingMkdirs.set(reqId, { resolve, reject, timer });
      this.sendControl({ t: "fs-mkdir", reqId, parent, name: trimmed });
    });
  }

  upload(source: FileSource, targetDir: string | null, options?: UploadTransferOptions): string {
    const id = randomId(8);
    const explicitRel = options?.relativePath;
    const parsedRel = sanitizeRelativeUploadPath(explicitRel ?? source.name);
    const fallbackLeaf = sanitizeFileName(source.name);
    if (explicitRel !== undefined && parsedRel === null) {
      void source.close().catch(() => {});
      this.emit("transfer", {
        id,
        direction: "upload",
        name: fallbackLeaf,
        size: source.size,
        transferred: 0,
        bytesPerSec: 0,
        state: "error",
        error: "Invalid relative upload path",
      });
      return id;
    }
    const wireName = parsedRel ? parsedRel.relativePath : fallbackLeaf;
    const displayName = wireName;
    if (this._state !== "connected" || !this._hostInfo?.permissions.files) {
      void source.close().catch(() => {});
      this.emit("transfer", {
        id,
        direction: "upload",
        name: displayName,
        size: source.size,
        transferred: 0,
        bytesPerSec: 0,
        state: "error",
        error: "File transfer not permitted",
      });
      return id;
    }
    const reqOffset = options?.offset;
    if (
      reqOffset !== undefined &&
      (!Number.isInteger(reqOffset) || reqOffset < 0 || reqOffset > source.size)
    ) {
      void source.close().catch(() => {});
      this.emit("transfer", {
        id,
        direction: "upload",
        name: displayName,
        size: source.size,
        transferred: 0,
        bytesPerSec: 0,
        state: "error",
        error: "Invalid upload resume offset",
      });
      return id;
    }
    const up: OutgoingUpload = {
      id,
      direction: "upload",
      name: displayName,
      wireName,
      targetDir,
      ...(reqOffset !== undefined ? { requestedOffset: reqOffset } : {}),
      acceptedOffset: 0,
      offerDispatched: false,
      size: source.size,
      source,
      transferred: reqOffset ?? 0,
      bytesPerSec: 0,
      state: "pending",
      started: false,
      cancelled: false,
      startTime: Date.now(),
    };
    this.uploads.set(id, up);
    this.emit("transfer", snapshotTransfer(up));
    this.drainUploadQueue();
    return id;
  }

  uploadFileResumable(
    source: FileSource,
    targetDir: string | null,
    options?: UploadTransferOptions,
  ): string {
    return this.upload(source, targetDir, {
      ...options,
      offset: options?.offset ?? 0,
    });
  }

  private drainUploadQueue(): void {
    if (this._state !== "connected" || this.isClosed) return;
    let activeOffers = 0;
    for (const u of this.uploads.values()) {
      if (u.offerDispatched && !u.cancelled) {
        activeOffers += 1;
      }
    }
    for (const u of this.uploads.values()) {
      if (activeOffers >= MAX_ACTIVE_UPLOADS) break;
      if (u.offerDispatched || u.cancelled) continue;
      u.offerDispatched = true;
      activeOffers += 1;
      this.sendControl({
        t: "file-offer",
        id: u.id,
        name: u.wireName,
        size: u.size,
        targetDir: u.targetDir,
        ...(u.requestedOffset !== undefined ? { offset: u.requestedOffset } : {}),
      });
    }
  }

  download(path: string, sink: FileSink, options?: DownloadTransferOptions): string {
    const id = randomId(8);
    const name = sanitizeFileName(path);
    if (this._state !== "connected" || !this._hostInfo?.permissions.files) {
      void sink.abort().catch(() => {});
      this.emit("transfer", {
        id,
        direction: "download",
        name,
        size: 0,
        transferred: 0,
        bytesPerSec: 0,
        state: "error",
        error: "File transfer not permitted",
      });
      return id;
    }
    const reqOffset = options?.offset;
    if (reqOffset !== undefined && (!Number.isInteger(reqOffset) || reqOffset < 0)) {
      void sink.abort().catch(() => {});
      this.emit("transfer", {
        id,
        direction: "download",
        name,
        size: 0,
        transferred: 0,
        bytesPerSec: 0,
        state: "error",
        error: "Invalid download resume offset",
      });
      return id;
    }
    const initialOffset = reqOffset ?? 0;
    const dl: IncomingDownload = {
      id,
      direction: "download",
      name,
      size: 0,
      sink,
      ...(reqOffset !== undefined ? { requestedOffset: reqOffset } : {}),
      initialOffset,
      expectedOffset: initialOffset,
      transferred: initialOffset,
      bytesPerSec: 0,
      state: "pending",
      accepted: false,
      cancelled: false,
      startTime: Date.now(),
      writeChain: Promise.resolve(),
    };
    this.downloads.set(id, dl);
    this.emit("transfer", snapshotTransfer(dl));
    this.sendControl({
      t: "file-request",
      id,
      path,
      ...(reqOffset !== undefined ? { offset: reqOffset } : {}),
    });
    return id;
  }

  downloadFile(path: string, sink: FileSink, options?: DownloadTransferOptions): string {
    return this.download(path, sink, options);
  }

  cancelTransfer(id: string): void {
    const up = this.uploads.get(id);
    if (up) {
      up.cancelled = true;
      if (up.doneTimer) {
        clearTimeout(up.doneTimer);
        up.doneTimer = undefined;
      }
      this.uploads.delete(id);
      void up.source.close().catch(() => {});
      if (this._state === "connected" && up.offerDispatched) {
        this.sendControl({ t: "file-cancel", id, reason: "cancelled" });
      }
      up.state = "cancelled";
      this.emit("transfer", snapshotTransfer(up));
      this.drainUploadQueue();
      return;
    }
    const dl = this.downloads.get(id);
    if (dl) {
      dl.cancelled = true;
      this.downloads.delete(id);
      if (this._state === "connected") {
        this.sendControl({ t: "file-cancel", id, reason: "cancelled" });
      }
      this.enqueueDownloadStep(dl, async () => {
        await dl.sink.abort().catch(() => {});
      });
      dl.state = "cancelled";
      this.emit("transfer", snapshotTransfer(dl));
    }
  }

  openTerminal(opts: {
    id?: string;
    cols: number;
    rows: number;
    cwd?: string | null;
  }): Promise<{ id: string; shell: string }> {
    if (
      this._state !== "connected" ||
      (this.opts.mode !== "control" && this.opts.mode !== "terminal") ||
      !this._hostInfo?.permissions.terminal
    ) {
      return Promise.reject(new Error("Terminal access not permitted"));
    }
    const rawId = opts.id?.trim();
    const id = rawId && rawId.length > 0 ? rawId : randomId(8);
    if (!/^[A-Za-z0-9_-]{1,255}$/.test(id)) {
      return Promise.reject(new Error("Invalid terminal id"));
    }
    if (this.pendingTerminals.has(id)) {
      return Promise.reject(new Error("Terminal open already pending"));
    }
    const cols = Math.max(2, Math.min(4096, Math.round(Number.isFinite(opts.cols) ? opts.cols : 80)));
    const rows = Math.max(1, Math.min(4096, Math.round(Number.isFinite(opts.rows) ? opts.rows : 24)));
    return new Promise<{ id: string; shell: string }>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingTerminals.delete(id);
        reject(new Error("term-open timed out"));
      }, TERM_OPEN_TIMEOUT_MS);
      this.pendingTerminals.set(id, { resolve, reject, timer });
      this.sendControl({
        t: "term-open",
        id,
        cols,
        rows,
        ...(opts.cwd !== undefined ? { cwd: opts.cwd } : {}),
      });
    });
  }

  writeTerminal(id: string, data: Uint8Array | string): void {
    if (
      this._state !== "connected" ||
      (this.opts.mode !== "control" && this.opts.mode !== "terminal") ||
      !this._hostInfo?.permissions.terminal ||
      !id
    ) {
      return;
    }
    const raw = typeof data === "string" ? utf8Enc.encode(data) : data;
    if (raw.byteLength === 0) return;
    for (let off = 0; off < raw.byteLength; off += TERMINAL_CHUNK_BYTES) {
      const slice = raw.subarray(off, Math.min(raw.byteLength, off + TERMINAL_CHUNK_BYTES));
      this.sendEncrypted(CHAN_TERMINAL, encodeTerminalData({ id }, slice));
    }
  }

  resizeTerminal(id: string, cols: number, rows: number): void {
    if (
      this._state !== "connected" ||
      (this.opts.mode !== "control" && this.opts.mode !== "terminal") ||
      !this._hostInfo?.permissions.terminal ||
      !id ||
      !Number.isFinite(cols) ||
      !Number.isFinite(rows)
    ) {
      return;
    }
    const cleanCols = Math.max(2, Math.min(4096, Math.round(cols)));
    const cleanRows = Math.max(1, Math.min(4096, Math.round(rows)));
    this.sendControl({ t: "term-resize", id, cols: cleanCols, rows: cleanRows });
  }

  closeTerminal(id: string): void {
    const pending = this.pendingTerminals.get(id);
    if (pending) {
      clearTimeout(pending.timer);
      this.pendingTerminals.delete(id);
      pending.reject(new Error("Terminal closed"));
    }
    if (this._state !== "connected" || !id) return;
    this.sendControl({ t: "term-close", id });
  }

  onTerminalData(cb: (id: string, data: Uint8Array) => void): Unsubscribe {
    return this.on("terminal-data", cb);
  }

  onTerminalExit(cb: (id: string, exitCode: number | null, reason?: string) => void): Unsubscribe {
    return this.on("terminal-exit", cb);
  }

  close(reason: string = CloseReasons.userHangup): void {
    if (this._state === "closed") return;

    this.cancelCandidateRace?.();
    this.cancelCandidateRace = null;

    if (this.rxYieldTimer !== null) {
      clearTimeout(this.rxYieldTimer);
      this.rxYieldTimer = null;
    }
    this.rxPending.length = 0;
    this.rxDraining = false;
    this.rxSliceWorkMs = 0;

    if (this.helloTimer) {
      clearTimeout(this.helloTimer);
      this.helloTimer = null;
    }
    this.clearAuthTimer();
    this.clearApprovalTimer();
    this.pendingResumeToken = undefined;
    this.awaitingResumeResult = false;
    this.stopStats();

    if (
      reason === CloseReasons.userHangup &&
      this._state === "connected" &&
      this.txCipher &&
      this.ws?.readyState === 1
    ) {
      try {
        this.sendControl({ t: "hangup", reason });
      } catch {
        // ignore
      }
    }

    for (const [, p] of this.pendingFs) {
      clearTimeout(p.timer);
      p.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingFs.clear();

    for (const [, p] of this.pendingMkdirs) {
      clearTimeout(p.timer);
      p.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingMkdirs.clear();

    for (const [, p] of this.pendingClipboardPulls) {
      clearTimeout(p.timer);
      p.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingClipboardPulls.clear();

    for (const [, p] of this.pendingClipboardImagePulls) {
      clearTimeout(p.timer);
      p.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingClipboardImagePulls.clear();
    this.clipboardImageRx.clear();

    for (const [, p] of [...this.pendingClipboardImages]) {
      p.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingClipboardImages.clear();

    for (const [, p] of this.pendingWindows) {
      clearTimeout(p.timer);
      p.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingWindows.clear();

    rejectPendingAppRequests(this.pendingApps, this.pendingAppLaunches, reason);

    for (const [, s] of this.pendingShots) {
      clearTimeout(s.timer);
      s.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingShots.clear();

    for (const [, t] of this.pendingTerminals) {
      clearTimeout(t.timer);
      t.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingTerminals.clear();

    while (this.pendingUnlockOs.length > 0) {
      const entry = this.pendingUnlockOs.shift()!;
      clearTimeout(entry.timer);
      entry.resolve({
        ok: false,
        locked: this.screenLockState?.locked ?? true,
        remainingAttempts: this.screenLockState?.remainingAttempts ?? 0,
        error: "closed",
      });
    }
    this.ignoredLateUnlockResponses = 0;

    for (const [, pending] of this.pendingAuthDialogActions) {
      clearTimeout(pending.timer);
      pending.reject(new Error(`Session closed: ${reason}`));
    }
    this.pendingAuthDialogActions.clear();
    this._hostAuthDialog = { active: false, canInteract: false };

    for (const [, up] of this.uploads) {
      up.cancelled = true;
      if (up.doneTimer) {
        clearTimeout(up.doneTimer);
        up.doneTimer = undefined;
      }
      void up.source.close().catch(() => {});
    }
    this.uploads.clear();

    for (const [, dl] of this.downloads) {
      dl.cancelled = true;
      this.enqueueDownloadStep(dl, async () => {
        await dl.sink.abort().catch(() => {});
      });
    }
    this.downloads.clear();

    const sock = this.ws;
    this.ws = null;
    this.txCipher = null;
    this.rxCipher = null;
    if (sock) {
      try {
        sock.close();
      } catch {
        // ignore
      }
    }

    this._state = "closed";
    this.emit("state", "closed");
    this.emit("closed", reason);
  }

  // ---------------------------------------------------------------------------
  // Candidate Connection & Handshake
  // ---------------------------------------------------------------------------

  private collectCandidates(): DialCandidate[] {
    const out: DialCandidate[] = [];
    const seenUrls = new Set<string>();
    const normRelay = this.opts.target.relay
      ? normalizeHostAddr(this.opts.target.relay, DEFAULT_DIRECT_PORT)
      : null;
    const rawList: Array<{ raw: string; explicitRelay: boolean }> = [
      { raw: this.opts.target.addr, explicitRelay: false },
      ...(this.opts.target.altAddrs ?? []).map((raw) => ({ raw, explicitRelay: false })),
      ...(this.opts.target.relay ? [{ raw: this.opts.target.relay, explicitRelay: true }] : []),
    ];
    for (const item of rawList) {
      const norm = normalizeHostAddr(item.raw, DEFAULT_DIRECT_PORT);
      if (!norm) continue;
      const cand = buildDialCandidate(
        norm,
        this.opts.target.expectedFingerprint,
        item.explicitRelay || (normRelay !== null && norm === normRelay),
      );
      if (cand && !seenUrls.has(cand.wsUrl)) {
        seenUrls.add(cand.wsUrl);
        out.push(cand);
      }
    }
    return out;
  }

  private async connectCandidates(): Promise<void> {
    try {
      if (this.isClosed) return;
      const candidates = this.collectCandidates();
      if (candidates.length === 0) {
        await Promise.resolve();
        this.close(CloseReasons.unreachable);
        return;
      }

      this.setState("connecting");
      const WS = this.opts.WebSocketImpl ?? globalThis.WebSocket;
      if (!WS) {
        await Promise.resolve();
        this.close(CloseReasons.error);
        return;
      }

      const timeoutMs = this.opts.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS;
      const winner = await this.raceCandidates(WS, candidates, timeoutMs);
      if (this.isClosed) {
        try {
          winner?.ws.close();
        } catch {
          // ignore
        }
        return;
      }

      if (!winner) {
        this.close(CloseReasons.unreachable);
        return;
      }

      this._connectedAddr = winner.candidate.addr;
      this.connectedViaRelay = winner.candidate.isRelay;
      this.connectedUrlFp = winner.candidate.urlFp;
      this.ws = winner.ws;
      this.attachSessionSocket(winner.ws, timeoutMs);
    } catch (err) {
      this.log.error("connectCandidates failed", err);
      this.close(CloseReasons.error);
    }
  }

  private raceCandidates(
    WS: { new (url: string): WebSocket },
    candidates: DialCandidate[],
    timeoutMs: number,
  ): Promise<{ ws: WebSocket; candidate: DialCandidate } | null> {
    return new Promise((resolve) => {
      let settled = false;
      let nextIdx = 0;
      let inFlightCount = 0;
      let staggerTimer: ReturnType<typeof setTimeout> | null = null;
      const inFlight = new Set<{ ws: WebSocket; abort: () => void }>();

      const cancelRest = (winnerWs?: WebSocket) => {
        if (staggerTimer !== null) {
          clearTimeout(staggerTimer);
          staggerTimer = null;
        }
        for (const entry of [...inFlight]) {
          if (entry.ws !== winnerWs) {
            entry.abort();
          }
        }
        inFlight.clear();
      };

      this.cancelCandidateRace = () => {
        if (settled) return;
        settled = true;
        cancelRest();
        resolve(null);
      };

      const launchNext = () => {
        if (settled || this.isClosed || nextIdx >= candidates.length) return;
        const candidate = candidates[nextIdx++]!;
        inFlightCount += 1;

        if (nextIdx < candidates.length && staggerTimer === null) {
          staggerTimer = setTimeout(() => {
            staggerTimer = null;
            launchNext();
          }, HAPPY_EYEBALLS_STAGGER_MS);
        }

        let ws: WebSocket;
        try {
          ws = new WS(candidate.wsUrl);
        } catch {
          inFlightCount -= 1;
          if (!settled) {
            if (nextIdx < candidates.length && inFlightCount === 0) {
              if (staggerTimer !== null) {
                clearTimeout(staggerTimer);
                staggerTimer = null;
              }
              launchNext();
            } else if (nextIdx >= candidates.length && inFlightCount === 0) {
              settled = true;
              this.cancelCandidateRace = null;
              cancelRest();
              resolve(null);
            }
          }
          return;
        }

        try {
          ws.binaryType = "arraybuffer";
        } catch {
          // ignore if read-only in custom WebSocket
        }

        let attemptDone = false;
        const detach = () => {
          clearTimeout(timer);
          ws.removeEventListener("open", onOpen);
          ws.removeEventListener("error", onFail);
          ws.removeEventListener("close", onFail);
        };

        const entry = {
          ws,
          abort: () => {
            if (attemptDone) return;
            attemptDone = true;
            detach();
            inFlight.delete(entry);
            try {
              ws.close();
            } catch {
              // ignore
            }
          },
        };
        inFlight.add(entry);

        const onOpen = () => {
          if (attemptDone) return;
          attemptDone = true;
          detach();
          inFlight.delete(entry);
          inFlightCount -= 1;
          if (settled || this.isClosed) {
            try {
              ws.close();
            } catch {
              // ignore
            }
            return;
          }
          settled = true;
          this.cancelCandidateRace = null;
          cancelRest(ws);
          resolve({ ws, candidate });
        };

        const onFail = () => {
          if (attemptDone) return;
          attemptDone = true;
          detach();
          inFlight.delete(entry);
          inFlightCount -= 1;
          try {
            ws.close();
          } catch {
            // ignore
          }
          if (settled || this.isClosed) return;
          if (nextIdx < candidates.length && inFlightCount === 0) {
            if (staggerTimer !== null) {
              clearTimeout(staggerTimer);
              staggerTimer = null;
            }
            launchNext();
          } else if (nextIdx >= candidates.length && inFlightCount === 0) {
            settled = true;
            this.cancelCandidateRace = null;
            cancelRest();
            resolve(null);
          }
        };

        const timer = setTimeout(onFail, timeoutMs);
        ws.addEventListener("open", onOpen);
        ws.addEventListener("error", onFail);
        ws.addEventListener("close", onFail);
      };

      launchNext();
    });
  }

  private attachSessionSocket(ws: WebSocket, helloTimeoutMs: number): void {
    const kp = x25519Keypair();
    this.ctlEphSk = kp.secretKey;
    this.ctlEphPk = kp.publicKey;
    this.ctlNonce = randomBytes(HELLO_NONCE_BYTES);

    ws.addEventListener("message", (ev: MessageEvent) => {
      if (this.isClosed || this.ws !== ws) return;
      this.lastRxAt = Date.now();
      this.rxSeq += 1;
      this.rxPending.push({ kind: "message", data: ev.data });
      if (!this.rxDraining && this.rxYieldTimer === null) {
        this.drainRxQueue();
      }
    });

    ws.addEventListener("close", () => {
      this.rxPending.push({ kind: "close", ws });
      if (!this.rxDraining && this.rxYieldTimer === null) {
        this.drainRxQueue();
      }
    });

    ws.addEventListener("error", () => {
      // `close` will follow; log silently
    });

    this.helloTimer = setTimeout(() => {
      if (!this.helloDone && !this.isClosed) {
        this.close(CloseReasons.timeout);
      }
    }, Math.max(helloTimeoutMs, 5_000));

    const initialViewport = normalizeInitialViewport(this.opts.initialViewport);
    const normalizedHostFp = normalizeFingerprint(this.opts.client.hostFingerprint);
    const helloClient: HelloClientInfo = {
      id: this.opts.client.id,
      name: this.opts.client.name,
      platform: this.opts.client.platform,
      ...(normalizedHostFp ? { hostFingerprint: normalizedHostFp } : {}),
    };
    const ctlHello: CtlHello = {
      t: "ctl-hello",
      proto: PROTOCOL_VERSION,
      ephemeralPk: toBase64(this.ctlEphPk),
      nonce: toBase64(this.ctlNonce),
      client: helloClient,
      mode: this.opts.mode,
      ...(initialViewport ? { viewport: initialViewport } : {}),
      ...(typeof this.opts.preferVirtualDisplay === "boolean"
        ? { preferVirtualDisplay: this.opts.preferVirtualDisplay }
        : {}),
    };
    try {
      ws.send(JSON.stringify(ctlHello));
    } catch {
      this.close(CloseReasons.unreachable);
    }
  }

  private static readonly RX_SLICE_BUDGET_MS = 5;

  private static nowMonotonicMs(): number {
    return typeof performance !== "undefined" && typeof performance.now === "function"
      ? performance.now()
      : Date.now();
  }

  private scheduleRxYield(): void {
    if (this.rxYieldTimer !== null || this.isClosed) return;
    this.rxYieldTimer = setTimeout(() => {
      this.rxYieldTimer = null;
      this.rxSliceWorkMs = 0;
      if (!this.isClosed && this.rxPending.length > 0 && !this.rxDraining) {
        this.drainRxQueue();
      }
    }, 0);
  }

  private drainRxQueue(): void {
    if (this.rxDraining || this.isClosed) return;
    this.rxDraining = true;
    const now = DirectControllerPeer.nowMonotonicMs();
    if (this.rxLastWorkAt > 0 && now - this.rxLastWorkAt >= 8) {
      this.rxSliceWorkMs = 0;
    }

    let headIdx = 0;
    let processedInSlice = 0;
    try {
      while (headIdx < this.rxPending.length) {
        if (this.isClosed) {
          this.rxPending.length = 0;
          this.rxDraining = false;
          return;
        }
        if (processedInSlice > 0 && this.rxSliceWorkMs >= DirectControllerPeer.RX_SLICE_BUDGET_MS) {
          this.rxPending = this.rxPending.slice(headIdx);
          this.rxDraining = false;
          this.scheduleRxYield();
          return;
        }

        const item = this.rxPending[headIdx++]!;
        if (item.kind === "close") {
          if (!this.isClosed && this.ws === item.ws) {
            this.close(CloseReasons.peerGone);
          }
          processedInSlice += 1;
          continue;
        }

        const t0 = DirectControllerPeer.nowMonotonicMs();
        let pendingAsync: Promise<void> | null = null;
        try {
          pendingAsync = this.onSocketMessage(item.data);
        } catch (err) {
          this.log.error("direct socket message handler failed", err);
          this.close(CloseReasons.protocolError);
          this.rxPending.length = 0;
          this.rxDraining = false;
          return;
        }

        const t1 = DirectControllerPeer.nowMonotonicMs();
        this.rxSliceWorkMs += Math.max(0, t1 - t0);
        this.rxLastWorkAt = t1;
        processedInSlice += 1;

        if (pendingAsync !== null) {
          this.rxPending = this.rxPending.slice(headIdx);
          pendingAsync
            .then(
              () => {},
              (err) => {
                this.log.error("direct socket message handler failed", err);
                this.close(CloseReasons.protocolError);
              },
            )
            .finally(() => {
              this.rxDraining = false;
              if (this.isClosed || this.rxPending.length === 0) return;
              if (this.rxSliceWorkMs >= DirectControllerPeer.RX_SLICE_BUDGET_MS) {
                this.scheduleRxYield();
              } else {
                this.drainRxQueue();
              }
            });
          return;
        }
      }

      this.rxPending.length = 0;
      this.rxDraining = false;
      if (this.rxSliceWorkMs >= DirectControllerPeer.RX_SLICE_BUDGET_MS) {
        this.scheduleRxYield();
      }
    } catch (err) {
      this.rxPending.length = 0;
      this.rxDraining = false;
      this.log.error("direct socket rx drain failed", err);
      this.close(CloseReasons.protocolError);
    }
  }

  private dispatchEncryptedBytes(raw: Uint8Array): void {
    if (this.isClosed) return;
    if (!this.rxCipher) {
      this.close(CloseReasons.protocolError);
      return;
    }

    let opened: { channel: number; payload: Uint8Array };
    try {
      opened = this.rxCipher.open(raw);
    } catch {
      // Review Focus #2: ANY Poly1305 tag tamper or duplicate/out-of-order seq aborts immediately!
      this.close(CloseReasons.protocolError);
      return;
    }

    this.handleDecryptedFrame(opened.channel, opened.payload);
  }

  private onSocketMessage(data: unknown): Promise<void> | null {
    if (this.isClosed) return null;

    if (!this.helloDone) {
      if (typeof data !== "string") {
        this.close(CloseReasons.protocolError);
        return null;
      }
      this.handleHostHello(data);
      return null;
    }

    // Post-hello: ONLY encrypted binary DirectionalCipher frames are permitted!
    if (data instanceof ArrayBuffer) {
      this.dispatchEncryptedBytes(new Uint8Array(data));
      return null;
    }
    if (ArrayBuffer.isView(data)) {
      this.dispatchEncryptedBytes(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
      return null;
    }
    if (typeof Blob !== "undefined" && data instanceof Blob) {
      return data.arrayBuffer().then((buf) => {
        if (!this.isClosed) {
          this.dispatchEncryptedBytes(new Uint8Array(buf));
        }
      });
    }
    this.close(CloseReasons.protocolError);
    return null;
  }

  private handleHostHello(rawText: string): void {
    if (this.helloTimer) {
      clearTimeout(this.helloTimer);
      this.helloTimer = null;
    }

    const hello = parseHostHello(parseJson(rawText));
    if (!hello || hello.proto !== PROTOCOL_VERSION || !this.ctlEphSk || !this.ctlEphPk || !this.ctlNonce) {
      this.close(CloseReasons.protocolError);
      return;
    }

    let hostEphPk: Uint8Array;
    let hostNonce: Uint8Array;
    let identityPk: Uint8Array;
    let signature: Uint8Array;
    let salt: Uint8Array;
    try {
      hostEphPk = fromBase64(hello.ephemeralPk);
      hostNonce = fromBase64(hello.nonce);
      identityPk = fromBase64(hello.identityPk);
      signature = fromBase64(hello.signature);
      salt = fromBase64(hello.auth.salt);
    } catch {
      this.close(CloseReasons.protocolError);
      return;
    }

    if (
      hostEphPk.length !== 32 ||
      hostNonce.length !== 16 ||
      identityPk.length !== 32 ||
      signature.length !== 64 ||
      salt.length !== 16
    ) {
      this.close(CloseReasons.protocolError);
      return;
    }

    const actualFp = fingerprintOfPublicKey(identityPk);
    if (actualFp !== hello.host.fingerprint.toLowerCase()) {
      this.close(CloseReasons.protocolError);
      return;
    }

    const transcript = computeTranscriptHash(this.ctlEphPk, this.ctlNonce, hostEphPk, hostNonce);
    if (!verifyEd25519(identityPk, transcript, signature)) {
      this.close(CloseReasons.protocolError);
      return;
    }

    // Review Focus #1: Strict fingerprint pinning BEFORE deriving/sending any password proof!
    const expectedFpRaw = this.opts.target.expectedFingerprint?.trim().toLowerCase() ?? "";
    if (expectedFpRaw.length > 0 && this.connectedUrlFp && expectedFpRaw !== this.connectedUrlFp) {
      this.close(CloseReasons.fingerprintMismatch);
      return;
    }
    const effectiveExpectedFp =
      expectedFpRaw.length > 0 ? expectedFpRaw : (this.connectedUrlFp ?? "");
    if (this.connectedViaRelay && !FINGERPRINT_REGEX.test(effectiveExpectedFp)) {
      this.close(CloseReasons.fingerprintMismatch);
      return;
    }
    if (effectiveExpectedFp.length > 0 && actualFp !== effectiveExpectedFp) {
      this.close(CloseReasons.fingerprintMismatch);
      return;
    }

    // Layer 2 pre-password guard: block desktop-screen (`control`/`view`) self-connection
    // and reciprocal-control loops before deriving keys or transmitting any auth proof.
    if (isDesktopScreenMode(this.opts.mode)) {
      const localHostFp = normalizeFingerprint(this.opts.client.hostFingerprint);
      if (localHostFp && actualFp === localHostFp) {
        this.emit("auth-failed", "self_connection");
        this.close(CloseReasons.selfConnection);
        return;
      }
      if (this.opts.isInboundDesktopController?.(actualFp)) {
        this.emit("auth-failed", "reciprocal_control");
        this.close(CloseReasons.reciprocalControl);
        return;
      }
    }

    let keys: ReturnType<typeof deriveSessionKeys>;
    try {
      const shared = x25519SharedSecret(this.ctlEphSk, hostEphPk);
      keys = deriveSessionKeys(shared, this.ctlNonce, hostNonce, transcript);
    } catch {
      this.close(CloseReasons.protocolError);
      return;
    }

    this.helloDone = true;
    this.ctlEphSk.fill(0);
    this.ctlEphSk = null;

    this.txCipher = new DirectionalCipher(keys.c2hKey);
    this.rxCipher = new DirectionalCipher(keys.h2cKey);
    this.authToken = keys.authToken;
    this.authSalt = salt;
    this.authIterations = Math.min(
      MAX_PBKDF2_ITERATIONS,
      Math.max(MIN_PBKDF2_ITERATIONS, Math.trunc(hello.auth.iterations || PBKDF2_ITERATIONS)),
    );
    this.authMethods = hello.auth.methods;
    this.verifiedHost = {
      fingerprint: actualFp,
      name: hello.host.name,
      platform: hello.host.platform,
    };
    this.emit("host-verified", this.verifiedHost);

    this.setState("authenticating");

    if (this.authMethods.length === 0) {
      this.emit("auth-failed", "disabled");
      this.close(CloseReasons.authFailed);
      return;
    }

    if (
      this.pendingResumeToken &&
      expectedFpRaw &&
      expectedFpRaw.toLowerCase() === actualFp
    ) {
      const token = this.pendingResumeToken;
      this.pendingResumeToken = undefined;
      this.awaitingResumeResult = true;
      this.armAuthTimer();
      this.sendControl({ t: "auth-resume", token });
      return;
    }

    if (this.autoPassword !== undefined) {
      const pw = this.autoPassword;
      this.autoPassword = undefined;
      if (this.authMethods.includes("password")) {
        this.submitPassword(pw);
        return;
      }
    }

    this.emit("auth-required", {
      reason: "initial",
      methods: this.authMethods,
      host: this.verifiedHost,
    });
  }

  // ---------------------------------------------------------------------------
  // Encrypted Frame Dispatch
  // ---------------------------------------------------------------------------

  private handleDecryptedFrame(channel: number, payload: Uint8Array): void {
    if (this.isClosed) return;

    if (this._state !== "connected") {
      if (channel !== CHAN_CONTROL) {
        this.close(CloseReasons.protocolError);
        return;
      }
      const ctrl = this.decodeControlPayload(payload);
      if (!ctrl) {
        this.close(CloseReasons.protocolError);
        return;
      }
      this.handleAuthPhaseControl(ctrl);
      return;
    }

    switch (channel) {
      case CHAN_CONTROL: {
        const ctrl = this.decodeControlPayload(payload);
        if (!ctrl) return;
        this.handleSessionControl(ctrl);
        break;
      }
      case CHAN_VIDEO: {
        this.handleVideoFrame(payload);
        break;
      }
      case CHAN_FILE: {
        this.handleFileChunk(payload);
        break;
      }
      case CHAN_SCREENSHOT: {
        this.handleScreenshotChunk(payload);
        break;
      }
      case CHAN_TERMINAL: {
        this.handleTerminalData(payload);
        break;
      }
      case CHAN_AUDIO: {
        this.handleAudioFrame(payload);
        break;
      }
      case CHAN_CLIPBOARD_IMAGE: {
        this.handleClipboardImageChunk(payload);
        break;
      }
      default:
        break;
    }
  }

  private decodeControlPayload(payload: Uint8Array): ControlMsg | null {
    try {
      const jsonText = utf8Dec.decode(payload);
      const parsed = parseControlMsg(parseJson(jsonText));
      if (!parsed) {
        this.log.warn("dropped unrecognized or malformed control payload");
      }
      return parsed;
    } catch (err) {
      this.log.warn("failed to decode UTF-8 control payload", err);
      return null;
    }
  }

  private handleAuthPhaseControl(msg: ControlMsg): void {
    switch (msg.t) {
      case "ping":
        this.sendControl({ t: "pong", ts: msg.ts });
        break;
      case "pong": {
        const now = Date.now();
        this.lastPongAt = now;
        this.pongSeq += 1;
        this.rttMs = Math.max(0, Math.round(now - msg.ts));
        break;
      }
      case "hangup":
        this.close(msg.reason || CloseReasons.hostDisconnect);
        break;
      case "auth-result": {
        this.clearAuthTimer();
        this.clearApprovalTimer();
        const wasResumeAttempt = this.awaitingResumeResult;
        this.awaitingResumeResult = false;
        if (!msg.ok) {
          if (wasResumeAttempt) {
            this.emit("resume-rejected");
            if (msg.retry && this.verifiedHost) {
              this.setState("authenticating");
              if (this.autoPassword !== undefined && this.authMethods.includes("password")) {
                const pw = this.autoPassword;
                this.autoPassword = undefined;
                this.submitPassword(pw);
                return;
              }
              this.emit("auth-required", {
                reason: "initial",
                methods: this.authMethods,
                host: this.verifiedHost,
              });
              return;
            }
          }
          const reason = msg.reason ?? "bad_password";
          if (msg.retry && this.verifiedHost) {
            this.setState("authenticating");
            this.emit("auth-required", {
              reason,
              ...(msg.remaining !== undefined ? { remaining: msg.remaining } : {}),
              methods: this.authMethods,
              host: this.verifiedHost,
            });
            return;
          }
          this.emit("auth-failed", reason);
          const closeReason =
            reason === "rejected"
              ? CloseReasons.rejected
              : reason === "timeout"
                ? CloseReasons.timeout
                : reason === "reciprocal_control"
                  ? CloseReasons.reciprocalControl
                  : reason === "self_connection"
                    ? CloseReasons.selfConnection
                    : CloseReasons.authFailed;
          this.close(closeReason);
          return;
        }

        const verifiedFp = this.verifiedHost?.fingerprint ?? "";
        const rawPerms = msg.permissions ?? msg.hostInfo?.permissions ?? DEFAULT_PERMISSIONS;
        const effectivePerms = clampPermissionsForMode(rawPerms, this.opts.mode);

        const baseInfo = msg.hostInfo;
        const hostInfo: HostInfo = baseInfo
          ? {
              ...baseInfo,
              fingerprint: verifiedFp,
              permissions: effectivePerms,
            }
          : {
              fingerprint: verifiedFp,
              name: this.verifiedHost?.name ?? this.opts.target.name ?? "Host",
              platform: this.verifiedHost?.platform ?? this.opts.target.platform ?? "windows",
              displays: [],
              activeDisplayId: "",
              permissions: effectivePerms,
              quality: { preset: "balanced", codec: "auto" },
              audio: false,
            };

        this._hostInfo = hostInfo;
        this.setState("connected");
        this.emit("host-info", hostInfo);
        if (msg.resumeToken) {
          this.emit("resume-token", msg.resumeToken, verifiedFp);
        }
        if (!this.streamCapsSent) {
          this.sendStreamCaps();
        }
        if (this.opts.quality) {
          this.setQuality(this.opts.quality);
        }
        this.startStats();
        break;
      }
      default:
        break;
    }
  }

  private handleSessionControl(msg: ControlMsg): void {
    switch (msg.t) {
      case "ping":
        this.sendControl({ t: "pong", ts: msg.ts });
        break;
      case "pong": {
        const now = Date.now();
        this.lastPongAt = now;
        this.pongSeq += 1;
        this.rttMs = Math.max(0, Math.round(now - msg.ts));
        this.maybeEmitInitialStats();
        break;
      }
      case "hangup":
        this.close(msg.reason || CloseReasons.hostDisconnect);
        break;
      case "host-info": {
        const { t: _unused, ...rest } = msg;
        const verifiedFp = this.verifiedHost?.fingerprint ?? rest.fingerprint;
        const effective: HostInfo = {
          ...rest,
          fingerprint: verifiedFp,
          permissions: clampPermissionsForMode(rest.permissions, this.opts.mode),
        };
        this._hostInfo = effective;
        this.emit("host-info", effective);
        break;
      }
      case "display-changed": {
        if (this._hostInfo) {
          this._hostInfo = {
            ...this._hostInfo,
            displays: msg.displays,
            activeDisplayId: msg.activeDisplayId,
          };
        }
        this.emit("display-changed", msg.displays, msg.activeDisplayId);
        break;
      }
      case "privacy-state": {
        if (this._hostInfo) {
          this._hostInfo = { ...this._hostInfo, privacyCurtain: msg.enabled };
        }
        this.emit("privacy-state", msg.enabled);
        break;
      }
      case "cursor-shape": {
        this._cursorShape = msg.shape;
        this.emit("cursor", msg.shape);
        break;
      }
      case "text-input-focus": {
        const focusState: TextInputFocusState = {
          editable: msg.editable,
          ...(msg.elementId !== undefined ? { elementId: msg.elementId } : {}),
          ...(msg.caretRect !== undefined ? { caretRect: msg.caretRect } : {}),
        };
        this.emit("text-input-focus", focusState);
        break;
      }
      case "clipboard": {
        if (!this._hostInfo?.permissions.clipboard) break;
        this.emit("clipboard", msg.text);
        break;
      }
      case "clipboard-pull-result": {
        const p = this.pendingClipboardPulls.get(msg.reqId);
        if (!p) break;
        clearTimeout(p.timer);
        this.pendingClipboardPulls.delete(msg.reqId);
        if (msg.error === undefined) {
          p.resolve(msg.text ?? "");
        } else {
          p.reject(new Error(msg.error || "clipboard-pull failed"));
        }
        break;
      }
      case "clipboard-image-start": {
        if (!this._hostInfo?.permissions.clipboard) {
          this.clipboardImageRx.remove(msg.id);
          this.sendControl({
            t: "clipboard-image-result",
            id: msg.id,
            ok: false,
            error: "clipboard_disabled",
          });
          break;
        }
        const startRes = this.clipboardImageRx.start(msg, (timedOutId) => {
          const pull = this.pendingClipboardImagePulls.get(timedOutId);
          if (pull) {
            clearTimeout(pull.timer);
            this.pendingClipboardImagePulls.delete(timedOutId);
            pull.reject(new Error("clipboard-image-pull timed out"));
          }
        });
        if (!startRes.ok) {
          this.sendControl({
            t: "clipboard-image-result",
            id: startRes.id,
            ok: false,
            error: startRes.error,
          });
        }
        break;
      }
      case "clipboard-image-result": {
        const pull = this.pendingClipboardImagePulls.get(msg.id);
        if (pull) {
          clearTimeout(pull.timer);
          this.pendingClipboardImagePulls.delete(msg.id);
          this.clipboardImageRx.remove(msg.id);
          if (!msg.ok && msg.error === "no_image") {
            pull.resolve(null);
          } else if (!msg.ok) {
            pull.reject(new Error(msg.error || "clipboard_image_rejected"));
          }
          break;
        }
        const p = this.pendingClipboardImages.get(msg.id);
        if (!p) break;
        if (msg.ok) {
          p.resolve();
        } else {
          p.reject(new Error(msg.error || "clipboard_image_rejected"));
        }
        break;
      }
      case "notice": {
        this.emit("notice", { level: msg.level, code: msg.code, text: msg.text });
        break;
      }
      case "window-list-result": {
        const p = this.pendingWindows.get(msg.reqId);
        if (!p) break;
        clearTimeout(p.timer);
        this.pendingWindows.delete(msg.reqId);
        if (msg.windows !== undefined && msg.error === undefined) {
          p.resolve(msg.windows);
        } else {
          p.reject(new Error(msg.error ?? "window-list failed"));
        }
        break;
      }
      case "app-list-result": {
        handleAppListResult(this.pendingApps, msg);
        break;
      }
      case "app-launch-result": {
        handleAppLaunchResult(this.pendingAppLaunches, msg);
        break;
      }
      case "fs-list-result": {
        const p = this.pendingFs.get(msg.reqId);
        if (!p) break;
        clearTimeout(p.timer);
        this.pendingFs.delete(msg.reqId);
        if (msg.result && msg.error === undefined) {
          p.resolve(msg.result);
        } else {
          p.reject(new Error(msg.error ?? "fs-list failed"));
        }
        break;
      }
      case "fs-mkdir-result": {
        const p = this.pendingMkdirs.get(msg.reqId);
        if (!p) break;
        clearTimeout(p.timer);
        this.pendingMkdirs.delete(msg.reqId);
        if (msg.path !== undefined && msg.error === undefined) {
          p.resolve(msg.path);
        } else {
          p.reject(new Error(msg.error ?? "fs-mkdir failed"));
        }
        break;
      }
      case "capture-shot-result": {
        const shot = this.pendingShots.get(msg.reqId);
        if (!shot) break;
        if (msg.error !== undefined) {
          clearTimeout(shot.timer);
          this.pendingShots.delete(msg.reqId);
          shot.reject(new Error(msg.error || "capture-shot failed"));
          break;
        }
        if (
          msg.width === undefined ||
          msg.height === undefined ||
          msg.totalChunks === undefined ||
          msg.totalChunks < 1 ||
          msg.totalChunks > MAX_SHOT_CHUNKS
        ) {
          clearTimeout(shot.timer);
          this.pendingShots.delete(msg.reqId);
          shot.reject(new Error("Malformed capture-shot-result"));
          break;
        }
        for (const idx of shot.slices.keys()) {
          if (idx >= msg.totalChunks) {
            clearTimeout(shot.timer);
            this.pendingShots.delete(msg.reqId);
            shot.reject(new Error("Screenshot slice index out of bounds"));
            return;
          }
        }
        shot.meta = {
          width: msg.width,
          height: msg.height,
          totalChunks: msg.totalChunks,
        };
        this.tryFinishShot(msg.reqId, shot);
        break;
      }
      case "file-offer":
      case "file-accept":
      case "file-reject":
      case "file-end":
      case "file-done":
      case "file-cancel":
      case "file-request":
      case "file-ack":
        this.handleFileControlMsg(msg);
        break;
      case "term-ready": {
        const p = this.pendingTerminals.get(msg.id);
        if (!p) break;
        clearTimeout(p.timer);
        this.pendingTerminals.delete(msg.id);
        if (msg.ok) {
          p.resolve({ id: msg.id, shell: msg.shell ?? "" });
        } else {
          p.reject(new Error(msg.error || "term-open failed"));
        }
        break;
      }
      case "term-exit": {
        const p = this.pendingTerminals.get(msg.id);
        if (p) {
          clearTimeout(p.timer);
          this.pendingTerminals.delete(msg.id);
          p.reject(new Error(msg.reason || "Terminal exited before ready"));
        }
        this.emit("terminal-exit", msg.id, msg.exitCode ?? null, msg.reason ?? undefined);
        break;
      }
      case "term-open":
      case "term-resize":
      case "term-close":
        break;
      case "screen-lock-state": {
        const next: ScreenLockStatePayload = {
          locked: msg.locked,
          canUnlock: msg.canUnlock,
          ...(msg.requiresService !== undefined ? { requiresService: msg.requiresService } : {}),
          ...(msg.remainingAttempts !== undefined ? { remainingAttempts: msg.remainingAttempts } : {}),
        };
        this.screenLockState = next;
        this.emit("screen-lock-changed", next);
        break;
      }
      case "unlock-os-result": {
        const nextState: ScreenLockStatePayload = {
          ...(this.screenLockState ?? { canUnlock: msg.remainingAttempts > 0 }),
          locked: msg.locked,
          remainingAttempts: msg.remainingAttempts,
        };
        this.screenLockState = nextState;
        this.emit("screen-lock-changed", nextState);

        if (this.ignoredLateUnlockResponses > 0) {
          this.ignoredLateUnlockResponses -= 1;
          break;
        }

        const pending = this.pendingUnlockOs.shift();
        if (pending) {
          clearTimeout(pending.timer);
          pending.resolve({
            ok: msg.ok,
            locked: msg.locked,
            remainingAttempts: msg.remainingAttempts,
            ...(msg.error !== undefined ? { error: msg.error } : {}),
          });
        }
        break;
      }
      case "host-auth-dialog-state": {
        this._hostAuthDialog = mergeHostAuthDialogState(this._hostAuthDialog, msg);
        this.emit("host-auth-dialog-changed", this._hostAuthDialog);
        break;
      }
      case "host-auth-dialog-action-result": {
        const pending = this.pendingAuthDialogActions.get(msg.reqId);
        if (!pending) break;
        clearTimeout(pending.timer);
        this.pendingAuthDialogActions.delete(msg.reqId);
        pending.resolve(buildHostAuthDialogActionResult(msg));
        break;
      }
      case "host-auth-dialog-action":
        break;
      default:
        break;
    }
  }

  // ---------------------------------------------------------------------------
  // Video (`0x03`), Screenshot (`0x05`), & File Transfer (`0x04`)
  // ---------------------------------------------------------------------------

  private handleVideoFrame(payload: Uint8Array): void {
    const res = parseIncomingVideoFrame(payload);
    if (!res.ok) {
      this.framesDroppedTotal += 1;
      this.log.warn("dropped malformed video frame", res.error);
      if (res.ackSeq !== null) {
        this.sendControl({ t: "video-ack", seq: res.ackSeq });
      }
      return;
    }

    const { frame, codecLabel, countFrame } = res;
    this.lastCodec = codecLabel;
    if (countFrame) {
      this.frameCountWindow += 1;
    }

    this._lastFrame = frame;
    this.byteCountWindow += payload.byteLength;
    this.lastWidth = frame.width;
    this.lastHeight = frame.height;

    this.emit("frame", frame);
    if (!this.opts.manualVideoAck) {
      this.sendControl({ t: "video-ack", seq: frame.seq });
    }
    this.maybeEmitInitialStats();
  }

  private handleScreenshotChunk(payload: Uint8Array): void {
    const res = tryDecodeScreenshotChunk(payload);
    if (!res.ok) {
      this.log.warn("dropped malformed screenshot chunk", res.error);
      return;
    }
    const { header, bytes } = res;
    const shot = this.pendingShots.get(header.reqId);
    if (!shot) return;

    if (header.totalChunks > MAX_SHOT_CHUNKS || header.chunkIdx >= header.totalChunks) {
      clearTimeout(shot.timer);
      this.pendingShots.delete(header.reqId);
      shot.reject(new Error("Screenshot chunk bounds exceeded"));
      return;
    }

    if (
      shot.meta &&
      (header.totalChunks !== shot.meta.totalChunks || header.chunkIdx >= shot.meta.totalChunks)
    ) {
      clearTimeout(shot.timer);
      this.pendingShots.delete(header.reqId);
      shot.reject(new Error("Mismatched screenshot chunk metadata"));
      return;
    }

    if (!shot.slices.has(header.chunkIdx)) {
      if (shot.totalBytes + bytes.byteLength > MAX_SCREENSHOT_BYTES) {
        clearTimeout(shot.timer);
        this.pendingShots.delete(header.reqId);
        shot.reject(new Error("Screenshot exceeds maximum allowed size"));
        return;
      }
      shot.slices.set(header.chunkIdx, bytes.slice());
      shot.totalBytes += bytes.byteLength;
    }

    if (!shot.meta) {
      // Remember dimensions if all chunks arrive before capture-shot-result, but wait for capture-shot-result too
    }
    this.tryFinishShot(header.reqId, shot);
  }

  private tryFinishShot(reqId: string, shot: PendingShot): void {
    if (!shot.meta) return;
    if (shot.slices.size < shot.meta.totalChunks) return;

    const full = new Uint8Array(shot.totalBytes);
    let offset = 0;
    for (let i = 0; i < shot.meta.totalChunks; i++) {
      const slice = shot.slices.get(i);
      if (!slice) return;
      full.set(slice, offset);
      offset += slice.byteLength;
    }

    clearTimeout(shot.timer);
    this.pendingShots.delete(reqId);
    shot.slices.clear();
    shot.resolve({
      dataB64: toBase64(full),
      width: shot.meta.width,
      height: shot.meta.height,
    });
  }

  private handleTerminalData(payload: Uint8Array): void {
    const res = tryDecodeTerminalData(payload);
    if (!res.ok) {
      this.log.warn("dropped malformed terminal frame", res.error);
      return;
    }
    this.byteCountWindow += payload.byteLength;
    this.emit("terminal-data", res.header.id, res.bytes);
  }

  private handleAudioFrame(payload: Uint8Array): void {
    if (this._hostInfo?.audio === false) return;
    const frame = decodeAudioPacket(payload);
    if (!frame) {
      this.log.warn("dropped malformed audio frame");
      return;
    }
    this.byteCountWindow += payload.byteLength;
    this.emit("audio", frame);
  }

  private handleClipboardImageChunk(payload: Uint8Array): void {
    if (!this._hostInfo?.permissions.clipboard) return;
    const outcome = this.clipboardImageRx.pushChunk(payload);
    if (outcome.kind === "completed") {
      this.sendControl({ t: "clipboard-image-result", id: outcome.id, ok: true });
      const pull = this.pendingClipboardImagePulls.get(outcome.id);
      if (pull) {
        clearTimeout(pull.timer);
        this.pendingClipboardImagePulls.delete(outcome.id);
        pull.resolve(outcome.image);
      }
      this.emit("clipboardImage", outcome.image);
    } else if (outcome.kind === "error" && outcome.id) {
      this.sendControl({
        t: "clipboard-image-result",
        id: outcome.id,
        ok: false,
        error: outcome.error,
      });
      const pull = this.pendingClipboardImagePulls.get(outcome.id);
      if (pull) {
        clearTimeout(pull.timer);
        this.pendingClipboardImagePulls.delete(outcome.id);
        pull.reject(new Error(outcome.error));
      }
    }
  }

  private handleFileControlMsg(msg: FileMsg): void {
    switch (msg.t) {
      case "file-accept": {
        const up = this.uploads.get(msg.id);
        if (!up || up.started || up.cancelled) return;
        const acceptedOffset = msg.offset ?? 0;
        if (!Number.isInteger(acceptedOffset) || acceptedOffset < 0 || acceptedOffset > up.size) {
          up.cancelled = true;
          this.uploads.delete(up.id);
          void up.source.close().catch(() => {});
          up.state = "error";
          up.error = "invalid_accept_offset";
          this.emit("transfer", snapshotTransfer(up));
          this.sendControl({ t: "file-cancel", id: up.id, reason: "invalid_accept_offset" });
          this.drainUploadQueue();
          return;
        }
        up.acceptedOffset = acceptedOffset;
        up.transferred = acceptedOffset;
        up.started = true;
        void this.pumpUpload(up);
        break;
      }
      case "file-done": {
        const up = this.uploads.get(msg.id);
        if (!up) return;
        if (up.doneTimer) {
          clearTimeout(up.doneTimer);
          up.doneTimer = undefined;
        }
        this.uploads.delete(msg.id);
        up.transferred = up.size;
        up.state = "done";
        up.path = msg.path;
        this.emit("transfer", snapshotTransfer(up));
        this.drainUploadQueue();
        break;
      }
      case "file-offer": {
        const dl = this.downloads.get(msg.id);
        if (!dl || dl.accepted || dl.cancelled) {
          this.sendControl({ t: "file-cancel", id: msg.id, reason: "unexpected_offer" });
          return;
        }
        if (
          dl.requestedOffset !== undefined &&
          dl.requestedOffset > 0 &&
          msg.offset !== dl.requestedOffset
        ) {
          this.failDownloadTransfer(dl, "resume_offset_mismatch");
          return;
        }
        const startOffset = msg.offset ?? 0;
        if (!Number.isInteger(startOffset) || startOffset < 0 || startOffset > msg.size) {
          this.failDownloadTransfer(dl, "invalid_offer_offset");
          return;
        }
        dl.name = sanitizeFileName(msg.name);
        dl.size = msg.size;
        dl.initialOffset = startOffset;
        dl.expectedOffset = startOffset;
        dl.transferred = startOffset;
        dl.state = "active";
        dl.accepted = true;
        dl.startTime = Date.now();
        this.emit("transfer", snapshotTransfer(dl));
        break;
      }
      case "file-end": {
        const dl = this.downloads.get(msg.id);
        if (!dl || !dl.accepted || dl.cancelled) return;
        this.enqueueDownloadStep(dl, async () => {
          if (dl.cancelled || this.isClosed) return;
          this.downloads.delete(msg.id);
          if (dl.transferred !== dl.size) {
            dl.cancelled = true;
            await dl.sink.abort().catch(() => {});
            dl.state = "error";
            dl.error = "size_mismatch";
            this.emit("transfer", snapshotTransfer(dl));
            return;
          }
          try {
            const savedPath = await dl.sink.close();
            dl.state = "done";
            dl.path = savedPath;
            this.emit("transfer", snapshotTransfer(dl));
          } catch (err) {
            await dl.sink.abort().catch(() => {});
            dl.state = "error";
            dl.error = errMsg(err);
            this.emit("transfer", snapshotTransfer(dl));
          }
        });
        break;
      }
      case "file-reject": {
        const up = this.uploads.get(msg.id);
        if (up) {
          up.cancelled = true;
          if (up.doneTimer) {
            clearTimeout(up.doneTimer);
            up.doneTimer = undefined;
          }
          this.uploads.delete(msg.id);
          void up.source.close().catch(() => {});
          up.state = "error";
          up.error = msg.reason;
          this.emit("transfer", snapshotTransfer(up));
          this.drainUploadQueue();
        }
        const dl = this.downloads.get(msg.id);
        if (dl) {
          dl.cancelled = true;
          this.downloads.delete(msg.id);
          this.enqueueDownloadStep(dl, async () => {
            await dl.sink.abort().catch(() => {});
            dl.state = "error";
            dl.error = msg.reason;
            this.emit("transfer", snapshotTransfer(dl));
          });
        }
        break;
      }
      case "file-cancel": {
        const up = this.uploads.get(msg.id);
        if (up) {
          up.cancelled = true;
          if (up.doneTimer) {
            clearTimeout(up.doneTimer);
            up.doneTimer = undefined;
          }
          this.uploads.delete(msg.id);
          void up.source.close().catch(() => {});
          up.state = "cancelled";
          up.error = msg.reason;
          this.emit("transfer", snapshotTransfer(up));
          this.drainUploadQueue();
        }
        const dl = this.downloads.get(msg.id);
        if (dl) {
          dl.cancelled = true;
          this.downloads.delete(msg.id);
          this.enqueueDownloadStep(dl, async () => {
            await dl.sink.abort().catch(() => {});
            dl.state = "cancelled";
            dl.error = msg.reason;
            this.emit("transfer", snapshotTransfer(dl));
          });
        }
        break;
      }
      case "file-request":
      case "file-ack":
        break;
    }
  }

  private enqueueDownloadStep(dl: IncomingDownload, step: () => Promise<void>): void {
    dl.writeChain = dl.writeChain
      .catch(() => {})
      .then(step)
      .catch((err) => {
        this.log.warn("download writeChain step failed", err);
      });
  }

  private failDownloadTransfer(dl: IncomingDownload, reason: string): void {
    dl.cancelled = true;
    this.downloads.delete(dl.id);
    this.sendControl({ t: "file-cancel", id: dl.id, reason });
    this.enqueueDownloadStep(dl, async () => {
      await dl.sink.abort().catch(() => {});
      dl.state = "error";
      dl.error = reason;
      this.emit("transfer", snapshotTransfer(dl));
    });
  }

  private handleFileChunk(payload: Uint8Array): void {
    const res = tryDecodeFileChunk(payload);
    if (!res.ok) {
      this.log.warn("malformed file chunk frame", res.error);
      const targetDl = res.transferId
        ? this.downloads.get(res.transferId)
        : this.downloads.size === 1
          ? [...this.downloads.values()][0]
          : undefined;
      if (targetDl && !targetDl.cancelled) {
        this.failDownloadTransfer(targetDl, "corrupted_chunk");
      }
      return;
    }
    const { header, bytes } = res;
    const dl = this.downloads.get(header.id);
    if (!dl || !dl.accepted || dl.cancelled) return;

    if (header.offset !== dl.expectedOffset || dl.expectedOffset + bytes.byteLength > dl.size) {
      this.failDownloadTransfer(dl, "invalid_chunk_offset");
      return;
    }

    const chunkCopy = bytes.slice();
    dl.expectedOffset += chunkCopy.byteLength;
    this.enqueueDownloadStep(dl, async () => {
      if (dl.cancelled || this.isClosed) return;
      try {
        await dl.sink.write(chunkCopy);
        if (dl.cancelled || this.isClosed) return;
        dl.transferred += chunkCopy.byteLength;
        dl.bytesPerSec = calcRate(dl.transferred - dl.initialOffset, dl.startTime);
        this.emit("transfer", snapshotTransfer(dl));
        if (chunkCopy.byteLength > 0 && this._state === "connected" && this.downloads.has(header.id)) {
          this.sendControl({ t: "file-ack", id: header.id, bytes: chunkCopy.byteLength });
        }
      } catch (err) {
        dl.cancelled = true;
        this.downloads.delete(header.id);
        await dl.sink.abort().catch(() => {});
        dl.state = "error";
        dl.error = errMsg(err);
        this.emit("transfer", snapshotTransfer(dl));
        this.sendControl({ t: "file-cancel", id: header.id, reason: dl.error });
      }
    });
  }

  private uploadBufferLimits(): { high: number; low: number } {
    return this.opts.mode === "control" || this.opts.mode === "view"
      ? { high: 64 * 1024, low: 16 * 1024 }
      : { high: FILE_BUFFER_HIGH_WATER, low: FILE_BUFFER_LOW_WATER };
  }

  private async pumpUpload(up: OutgoingUpload): Promise<void> {
    up.state = "active";
    up.startTime = Date.now();
    this.emit("transfer", snapshotTransfer(up));

    const { high } = this.uploadBufferLimits();
    const baseOffset = up.acceptedOffset;
    let offset = baseOffset;
    let chunksSinceYield = 0;
    try {
      while (offset < up.size && !up.cancelled && !this.isClosed) {
        while (
          !up.cancelled &&
          !this.isClosed &&
          this.ws &&
          this.ws.readyState === 1 &&
          this.ws.bufferedAmount > high
        ) {
          const drained = await this.waitForSocketDrain(up);
          if (!drained) {
            throw new Error("upload_drain_timeout");
          }
        }
        if (up.cancelled || this.isClosed || !this.ws || this.ws.readyState !== 1) {
          this.uploads.delete(up.id);
          await up.source.close().catch(() => {});
          this.drainUploadQueue();
          return;
        }

        const want = Math.min(FILE_CHUNK_BYTES, up.size - offset);
        const data = await up.source.read(offset, want);
        if (up.cancelled || this.isClosed) {
          this.uploads.delete(up.id);
          await up.source.close().catch(() => {});
          this.drainUploadQueue();
          return;
        }
        if (data.byteLength === 0) {
          throw new Error("Unexpected EOF while reading upload source");
        }

        const chunkPayload = encodeFileChunk({ id: up.id, offset }, data);
        this.sendEncrypted(CHAN_FILE, chunkPayload);

        offset += data.byteLength;
        up.transferred = offset;
        up.bytesPerSec = calcRate(offset - baseOffset, up.startTime);
        this.emit("transfer", snapshotTransfer(up));

        if (this.opts.mode !== "file" && offset < up.size) {
          chunksSinceYield += 1;
          if (chunksSinceYield >= 2) {
            chunksSinceYield = 0;
            await new Promise<void>((r) => setTimeout(r, 0));
          }
        }
      }

      if (up.cancelled || this.isClosed) {
        this.uploads.delete(up.id);
        await up.source.close().catch(() => {});
        this.drainUploadQueue();
        return;
      }
      await up.source.close().catch(() => {});
      this.sendControl({ t: "file-end", id: up.id });
      if (this.uploads.has(up.id) && !up.cancelled && !this.isClosed) {
        up.doneTimer = setTimeout(() => {
          up.doneTimer = undefined;
          if (!this.uploads.has(up.id) || up.cancelled || this.isClosed) return;
          this.uploads.delete(up.id);
          up.state = "error";
          up.error = "file_done_timeout";
          this.emit("transfer", snapshotTransfer(up));
          this.sendControl({ t: "file-cancel", id: up.id, reason: "file_done_timeout" });
          this.drainUploadQueue();
        }, UPLOAD_DONE_TIMEOUT_MS);
      }
    } catch (err) {
      this.uploads.delete(up.id);
      await up.source.close().catch(() => {});
      if (up.cancelled || this.isClosed) {
        this.drainUploadQueue();
        return;
      }
      const reason = errMsg(err);
      up.state = "error";
      up.error = reason;
      this.emit("transfer", snapshotTransfer(up));
      this.sendControl({ t: "file-cancel", id: up.id, reason });
      this.drainUploadQueue();
    }
  }

  private waitForSocketDrain(up: OutgoingUpload): Promise<boolean> {
    const { low } = this.uploadBufferLimits();
    const deadline = Date.now() + UPLOAD_DRAIN_TIMEOUT_MS;
    return new Promise<boolean>((resolve) => {
      if (
        up.cancelled ||
        this.isClosed ||
        !this.ws ||
        this.ws.readyState !== 1 ||
        this.ws.bufferedAmount <= low
      ) {
        resolve(true);
        return;
      }
      const check = () => {
        if (
          up.cancelled ||
          this.isClosed ||
          !this.ws ||
          this.ws.readyState !== 1 ||
          this.ws.bufferedAmount <= low
        ) {
          resolve(true);
          return;
        }
        if (Date.now() >= deadline) {
          resolve(false);
          return;
        }
        setTimeout(check, 15);
      };
      setTimeout(check, 15);
    });
  }

  // ---------------------------------------------------------------------------
  // Stats, Ping, & Encrypted Send
  // ---------------------------------------------------------------------------

  private startStats(): void {
    this.stopStats();
    const now = Date.now();
    this.lastStatsAt = now;
    this.lastRxAt = now;
    this.lastPongAt = now;
    this.lastPingSentAt = now;
    this.frameCountWindow = 0;
    this.byteCountWindow = 0;
    this.framesDroppedTotal = 0;
    this.initialStatsSent = false;

    this.sendControl({ t: "ping", ts: now });

    this.statsTimer = setInterval(() => {
      if (this._state !== "connected") return;
      const tickNow = Date.now();
      if (tickNow - this.lastRxAt > DEAD_PEER_TIMEOUT_MS) {
        this.close(CloseReasons.timeout);
        return;
      }
      if (this.lastPingSentAt > 0 && tickNow - this.lastPongAt > PONG_WATCHDOG_TIMEOUT_MS) {
        this.close(CloseReasons.timeout);
        return;
      }
      this.lastPingSentAt = tickNow;
      this.sendControl({ t: "ping", ts: tickNow });
      this.emitRollingStats();
    }, STATS_INTERVAL_MS);
  }

  private maybeEmitInitialStats(): void {
    if (this.initialStatsSent || this._state !== "connected") return;
    if (this.rttMs === null || this.lastWidth === null || this.lastHeight === null) return;
    this.initialStatsSent = true;
    this.emitRollingStats();
  }

  private emitRollingStats(): void {
    const now = Date.now();
    const elapsedSec = Math.max(0.05, (now - this.lastStatsAt) / 1000);
    const fps = Math.round(this.frameCountWindow / elapsedSec);
    const kbps = Math.round((this.byteCountWindow * 8) / 1000 / elapsedSec);
    this.frameCountWindow = 0;
    this.byteCountWindow = 0;
    this.lastStatsAt = now;

    this.emit("stats", {
      rttMs: this.rttMs,
      fps,
      bitrateKbps: kbps,
      kbps,
      width: this.lastWidth,
      height: this.lastHeight,
      codec: this.lastCodec,
      route: "direct",
      packetLossPct: 0,
      framesDropped: this.framesDroppedTotal,
      jitterBufferMs: null,
    });
  }

  private clearProbeTimer(): void {
    if (this.probeTimer) {
      clearTimeout(this.probeTimer);
      this.probeTimer = null;
    }
  }

  private stopStats(): void {
    this.clearProbeTimer();
    if (this.statsTimer) {
      clearInterval(this.statsTimer);
      this.statsTimer = null;
    }
  }

  private sendControl(msg: ControlMsg): void {
    this.sendEncrypted(CHAN_CONTROL, utf8Enc.encode(JSON.stringify(msg)));
  }

  private sendEncrypted(channel: number, payload: Uint8Array): void {
    if (this.isClosed) return;
    if (this.ws && this.ws.readyState > 1) {
      this.close(CloseReasons.peerGone);
      return;
    }
    if (!this.txCipher || !this.ws || this.ws.readyState !== 1) return;
    try {
      const frame = this.txCipher.seal(channel, payload);
      this.ws.send(frame);
    } catch (err) {
      this.log.warn("encrypted frame send failed", err);
      this.close(CloseReasons.error);
    }
  }

  private setState(next: PeerState): void {
    if (this._state === next || this._state === "closed") return;
    this._state = next;
    this.emit("state", next);
  }
}

export function createControllerPeer(opts: DirectControllerPeerOptions): IControllerPeer {
  return new DirectControllerPeer(opts);
}
