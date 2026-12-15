/**
 * Fake IControllerPeer for v3 Direct P2P viewer tests and UI development.
 * Records every call and lets tests drive events with `emit` / `connect`.
 */
import {
  randomId,
  type AppLaunchResult,
  type ClipboardImagePayload,
  type ControlMsg,
  type ControllerPeerEvents,
  type ControllerPeerOptions,
  type DirectTargetInfo,
  type DirectVideoFrame,
  type DownloadTransferOptions,
  type FileSink,
  type FileSource,
  type FsListResult,
  type HostAuthDialogActionResultPayload,
  type HostAuthDialogOp,
  type HostAuthDialogStatePayload,
  type HostInfo,
  type IControllerPeer,
  type InputEvent,
  type PeerState,
  type QualitySettings,
  type RemoteAppInfo,
  type RemoteWindowInfo,
  type ScreenLockStatePayload,
  type SpecialAction,
  type UnlockOsResultPayload,
  type Unsubscribe,
  type UploadTransferOptions,
  type WindowWorkbenchAction,
} from "@iwr/protocol";
import type { PeerFactory } from "../shared/context";

type Events = ControllerPeerEvents;
export type VirtualDisplayReq = Omit<Extract<ControlMsg, { t: "virtual-display" }>, "t">;

const DEFAULT_SCREENSHOT_PNG_B64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

export interface FakePeer extends IControllerPeer {
  readonly opts: ControllerPeerOptions;
  started: boolean;
  inputs: InputEvent[];
  passwords: string[];
  approvalRequests: number;
  ackedFrames: number[];
  /** Reason passed to close(), null while open. */
  closedWith: string | null;
  uploads: { source: FileSource; targetDir: string | null; options?: UploadTransferOptions }[];
  downloads: { path: string; sink: FileSink; options?: DownloadTransferOptions }[];
  cancelled: string[];
  listFilesCalls: (string | null)[];
  /** Listings returned by listFiles, keyed by path (null => "~"). Missing => rejects. */
  fs: Map<string, FsListResult>;
  qualities: QualitySettings[];
  audio: boolean[];
  clipboardSent: string[];
  clipboardImagesSent: ClipboardImagePayload[];
  sendClipboardImage(image: ClipboardImagePayload): Promise<void>;
  sendClipboardImageHandler: ((image: ClipboardImagePayload) => Promise<void>) | null;
  specials: SpecialAction[];
  wakeDisplayCalls: number;
  unlockOsCalls: string[];
  unlockOsHandler: ((password: string) => Promise<UnlockOsResultPayload> | UnlockOsResultPayload) | null;
  screenLockState: ScreenLockStatePayload | null;
  hostAuthDialog: HostAuthDialogStatePayload;
  hostAuthDialogActions: Array<{ op: HostAuthDialogOp; dialogId?: number }>;
  hostAuthDialogActionHandler:
    | ((
        op: HostAuthDialogOp,
        dialogId?: number,
      ) => Promise<HostAuthDialogActionResultPayload> | HostAuthDialogActionResultPayload)
    | null;
  selectedDisplays: string[];
  viewports: Array<{ width: number; height: number; scaleFactor: number }>;
  cursorShapeEnabledCalls: boolean[];
  textFocusEnabledCalls: boolean[];
  outputScalePermilleCalls: number[];
  virtualDisplayRequests: VirtualDisplayReq[];
  privacyCurtainCalls: boolean[];
  listWindowsCalls: number;
  windows: RemoteWindowInfo[];
  windowActions: { windowId: string; action: WindowWorkbenchAction }[];
  listAppsCalls: number;
  mockApps: RemoteAppInfo[];
  setMockApps(apps: RemoteAppInfo[]): void;
  launchedApps: string[];
  launchAppHandler: ((appId: string) => Promise<AppLaunchResult> | AppLaunchResult) | null;
  listApps(): Promise<RemoteAppInfo[]>;
  launchApp(appId: string): Promise<AppLaunchResult>;
  captureScreenshotCalls: number;
  screenshotResult: { dataB64: string; width: number; height: number };
  terminalOpens: Array<{ id: string; cols: number; rows: number; cwd?: string | null }>;
  terminalWrites: Array<{ id: string; data: Uint8Array; text: string }>;
  terminalResizes: Array<{ id: string; cols: number; rows: number }>;
  terminalCloses: string[];
  terminalShell: string;
  terminalOpenError: string | null;
  emitTerminalData(id: string, data: Uint8Array | string): void;
  emitTerminalExit(id: string, exitCode: number | null, reason?: string): void;
  emit<E extends keyof Events>(event: E, ...args: Parameters<Events[E]>): void;
  /** Updates `state` and emits `state`. */
  setState(s: PeerState): void;
  /** state=connected + host-info. */
  connect(patch?: Partial<HostInfo>): HostInfo;
}

export function fakeHostInfo(patch: Partial<HostInfo> = {}): HostInfo {
  return {
    fingerprint: "f1e2d3c4b5a69788",
    name: "Office-PC",
    platform: "windows",
    displays: [
      { id: "1", name: "Display 1", width: 1920, height: 1080, scaleFactor: 1, primary: true },
      { id: "2", name: "Display 2", width: 2560, height: 1440, scaleFactor: 1.5, primary: false },
    ],
    activeDisplayId: "1",
    permissions: { control: true, clipboard: true, files: true, audio: true, terminal: true },
    quality: { preset: "balanced", codec: "auto" },
    audio: false,
    ...patch,
  };
}

export function createFakePeer(opts: ControllerPeerOptions): FakePeer {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const listeners = new Map<keyof Events, Set<(...args: any[]) => void>>();
  let state: PeerState = "new";
  let connectedAddr: string | null = null;
  let hostInfo: HostInfo | null = null;
  let lastFrame: DirectVideoFrame | null = null;
  let seq = 0;

  const peer: FakePeer = {
    opts,
    sessionId: opts.sessionId ?? randomId(8),
    target: opts.target as DirectTargetInfo,
    get connectedAddr() {
      return connectedAddr;
    },
    get state() {
      return state;
    },
    get isHandshakeInFlight() {
      return state === "authenticating" || state === "awaiting-approval";
    },
    get hostInfo() {
      return hostInfo;
    },
    get lastFrame() {
      return lastFrame;
    },
    started: false,
    inputs: [],
    passwords: [],
    approvalRequests: 0,
    ackedFrames: [],
    closedWith: null,
    uploads: [],
    downloads: [],
    cancelled: [],
    listFilesCalls: [],
    fs: new Map(),
    qualities: [],
    audio: [],
    clipboardSent: [],
    clipboardImagesSent: [],
    sendClipboardImageHandler: null,
    specials: [],
    wakeDisplayCalls: 0,
    unlockOsCalls: [],
    unlockOsHandler: null,
    screenLockState: null,
    hostAuthDialog: { active: false, canInteract: false },
    hostAuthDialogActions: [],
    hostAuthDialogActionHandler: null,
    selectedDisplays: [],
    viewports: [],
    cursorShapeEnabledCalls: [],
    textFocusEnabledCalls: [],
    outputScalePermilleCalls: [],
    virtualDisplayRequests: [],
    privacyCurtainCalls: [],
    listWindowsCalls: 0,
    windows: [],
    windowActions: [],
    listAppsCalls: 0,
    mockApps: [],
    setMockApps(apps) {
      peer.mockApps = [...apps];
    },
    launchedApps: [],
    launchAppHandler: null,
    captureScreenshotCalls: 0,
    screenshotResult: { dataB64: DEFAULT_SCREENSHOT_PNG_B64, width: 1, height: 1 },
    terminalOpens: [],
    terminalWrites: [],
    terminalResizes: [],
    terminalCloses: [],
    terminalShell: "/bin/zsh",
    terminalOpenError: null,
    emitTerminalData(id, data) {
      const raw = typeof data === "string" ? new TextEncoder().encode(data) : data;
      peer.emit("terminal-data", id, raw);
    },
    emitTerminalExit(id, exitCode, reason) {
      peer.emit("terminal-exit", id, exitCode, reason);
    },
    on(event, cb): Unsubscribe {
      let set = listeners.get(event);
      if (!set) {
        set = new Set();
        listeners.set(event, set);
      }
      set.add(cb);
      return () => set.delete(cb);
    },
    emit(event, ...args) {
      if (event === "host-info") hostInfo = args[0] as HostInfo;
      if (event === "frame") lastFrame = args[0] as DirectVideoFrame;
      if (event === "screen-lock-changed") peer.screenLockState = args[0] as ScreenLockStatePayload;
      if (event === "host-auth-dialog-changed") {
        peer.hostAuthDialog = args[0] as HostAuthDialogStatePayload;
      }
      for (const cb of [...(listeners.get(event) ?? [])]) cb(...args);
    },
    setState(s) {
      state = s;
      peer.emit("state", s);
    },
    connect(patch) {
      const info = fakeHostInfo({
        ...(opts.target.expectedFingerprint ? { fingerprint: opts.target.expectedFingerprint } : {}),
        ...(opts.target.name ? { name: opts.target.name } : {}),
        ...(opts.target.platform ? { platform: opts.target.platform } : {}),
        ...patch,
      });
      hostInfo = info;
      connectedAddr = opts.target.addr;
      peer.setState("connected");
      peer.emit("host-info", info);
      return info;
    },
    start() {
      peer.started = true;
      if (state === "new") peer.setState("authenticating");
    },
    submitPassword(pw) {
      peer.passwords.push(pw);
    },
    requestApproval() {
      peer.approvalRequests++;
    },
    ackFrame(frameSeq) {
      peer.ackedFrames.push(frameSeq);
    },
    sendInput(evt) {
      peer.inputs.push(evt);
    },
    selectDisplay(id) {
      peer.selectedDisplays.push(id);
    },
    setQuality(q) {
      peer.qualities.push(q);
    },
    setAudio(on) {
      peer.audio.push(on);
    },
    sendClipboard(text) {
      peer.clipboardSent.push(text);
    },
    async sendClipboardImage(image) {
      if (peer.sendClipboardImageHandler) {
        await peer.sendClipboardImageHandler(image);
      }
      peer.clipboardImagesSent.push(image);
    },
    special(action) {
      peer.specials.push(action);
    },
    wakeDisplay() {
      peer.wakeDisplayCalls += 1;
    },
    getScreenLockState() {
      return peer.screenLockState ?? { locked: false, canUnlock: false };
    },
    async unlockOs(password) {
      peer.unlockOsCalls.push(password);
      if (peer.unlockOsHandler) {
        const res = await peer.unlockOsHandler(password);
        if (res.ok && !res.locked) {
          peer.emit("screen-lock-changed", {
            locked: false,
            canUnlock: true,
            remainingAttempts: res.remainingAttempts,
          });
        }
        return res;
      }
      const res: UnlockOsResultPayload = { ok: true, locked: false, remainingAttempts: 5 };
      peer.emit("screen-lock-changed", { locked: false, canUnlock: true, remainingAttempts: 5 });
      return res;
    },
    async performHostAuthDialogAction(op, dialogId) {
      peer.hostAuthDialogActions.push({ op, ...(dialogId !== undefined ? { dialogId } : {}) });
      if (peer.hostAuthDialogActionHandler) {
        return await peer.hostAuthDialogActionHandler(op, dialogId);
      }
      return { reqId: `mock-auth-${peer.hostAuthDialogActions.length}`, ok: true, active: true };
    },
    reportViewport(vp) {
      peer.viewports.push({ ...vp });
    },
    setCursorShapeEnabled(enabled) {
      peer.cursorShapeEnabledCalls.push(enabled);
    },
    setTextFocusEnabled(enabled) {
      peer.textFocusEnabledCalls.push(enabled);
    },
    setOutputScalePermille(permille) {
      peer.outputScalePermilleCalls.push(permille);
    },
    configureVirtualDisplay(req) {
      peer.virtualDisplayRequests.push(req);
    },
    setPrivacyCurtain(enabled) {
      peer.privacyCurtainCalls.push(enabled);
      if (hostInfo) {
        hostInfo = { ...hostInfo, privacyCurtain: enabled };
      }
      peer.emit("privacy-state", enabled);
    },
    async listWindows() {
      peer.listWindowsCalls++;
      return [...peer.windows];
    },
    windowAction(windowId, action) {
      peer.windowActions.push({ windowId, action });
    },
    async listApps() {
      peer.listAppsCalls++;
      return [...peer.mockApps];
    },
    async launchApp(appId) {
      peer.launchedApps.push(appId);
      if (peer.launchAppHandler) {
        return await peer.launchAppHandler(appId);
      }
      return { ok: true };
    },
    async captureScreenshot() {
      peer.captureScreenshotCalls++;
      return peer.screenshotResult;
    },
    async listFiles(path) {
      peer.listFilesCalls.push(path);
      const r = peer.fs.get(path ?? "~");
      if (!r) throw new Error("not found");
      return r;
    },
    upload(source, targetDir, options) {
      peer.uploads.push({
        source,
        targetDir,
        ...(options !== undefined ? { options } : {}),
      });
      return `up${++seq}`;
    },
    uploadFileResumable(source, targetDir, options) {
      return peer.upload(source, targetDir, { ...options, offset: options?.offset ?? 0 });
    },
    download(path, sink, options) {
      peer.downloads.push({
        path,
        sink,
        ...(options !== undefined ? { options } : {}),
      });
      return `dl${++seq}`;
    },
    downloadFile(path, sink, options) {
      return peer.download(path, sink, options);
    },
    cancelTransfer(id) {
      peer.cancelled.push(id);
    },
    async openTerminal(openOpts) {
      const id = openOpts.id ?? `term-${++seq}`;
      peer.terminalOpens.push({
        id,
        cols: openOpts.cols,
        rows: openOpts.rows,
        ...(openOpts.cwd !== undefined ? { cwd: openOpts.cwd } : {}),
      });
      if (peer.terminalOpenError) {
        throw new Error(peer.terminalOpenError);
      }
      return { id, shell: peer.terminalShell };
    },
    writeTerminal(id, data) {
      const raw = typeof data === "string" ? new TextEncoder().encode(data) : data;
      const text = typeof data === "string" ? data : new TextDecoder().decode(data);
      peer.terminalWrites.push({ id, data: raw, text });
    },
    resizeTerminal(id, cols, rows) {
      peer.terminalResizes.push({ id, cols, rows });
    },
    closeTerminal(id) {
      peer.terminalCloses.push(id);
    },
    onTerminalData(cb) {
      return peer.on("terminal-data", cb);
    },
    onTerminalExit(cb) {
      return peer.on("terminal-exit", cb);
    },
    close(reason = "user_hangup") {
      if (peer.closedWith !== null) return;
      peer.closedWith = reason;
      state = "closed";
      peer.emit("state", "closed");
      peer.emit("closed", reason);
    },
  };
  return peer;
}

/** A PeerFactory that records every peer it creates. */
export function createFakePeerFactory(): { factory: PeerFactory; peers: FakePeer[] } {
  const peers: FakePeer[] = [];
  const factory: PeerFactory = (opts) => {
    const p = createFakePeer(opts);
    peers.push(p);
    return p;
  };
  return { factory, peers };
}
