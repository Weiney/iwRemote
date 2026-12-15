import {
  CHAN_CLIPBOARD_IMAGE,
  CHAN_CONTROL,
  CHAN_FILE,
  CHAN_INPUT,
  CHAN_SCREENSHOT,
  CHAN_TERMINAL,
  CHAN_VIDEO,
  CLIPBOARD_IMAGE_SLICE_BYTES,
  DirectionalCipher,
  FILE_CHUNK_BYTES,
  PROTOCOL_VERSION,
  VIDEO_CODEC_JPEG,
  computePasswordProof,
  computeTranscriptHash,
  decodeFileChunk,
  decodeTerminalData,
  derivePasswordKey,
  deriveSessionKeys,
  encodeClipboardImageChunk,
  encodeFileChunk,
  encodeScreenshotChunk,
  encodeTerminalData,
  encodeVideoFrame,
  fingerprintOfPublicKey,
  fromBase64,
  parseControlMsg,
  parseCtlHello,
  parseInputEvent,
  parseJson,
  randomBytes,
  sha512,
  timingSafeEqual,
  toBase64,
  toHex,
  x25519Keypair,
  x25519SharedSecret,
  type AuthMethod,
  type ControlMsg,
  type DisplayInfo,
  type HostAuthDialogActionMsg,
  type HostAuthDialogActionResultPayload,
  type HostAuthDialogStatePayload,
  type HostInfo,
  type InputEvent,
  type RemoteAppInfo,
  type SessionMode,
} from "@iwr/protocol";

// ---------------------------------------------------------------------------
// Minimal RFC 8032 Ed25519 test signer so mock Rust Host produces genuine signatures
// ---------------------------------------------------------------------------

const P_ED = (1n << 255n) - 19n;
const L_ED = (1n << 252n) + 27742317777372353535851937790883648493n;
const modP = (a: bigint) => ((a % P_ED) + P_ED) % P_ED;

function modPowP(base: bigint, exp: bigint): bigint {
  let res = 1n;
  let b = modP(base);
  let e = exp;
  while (e > 0n) {
    if (e & 1n) res = modP(res * b);
    b = modP(b * b);
    e >>= 1n;
  }
  return res;
}

const D_ED = modP(-121665n * modPowP(121666n, P_ED - 2n));
const BY_ED = modP(4n * modPowP(5n, P_ED - 2n));
const BX_ED =
  15112221349535400772501151409588531511454012693041857206046113283949847762202n;

interface EdPt {
  X: bigint;
  Y: bigint;
  Z: bigint;
  T: bigint;
}

const BASE_PT: EdPt = { X: BX_ED, Y: BY_ED, Z: 1n, T: modP(BX_ED * BY_ED) };

function edAdd(p1: EdPt, p2: EdPt): EdPt {
  const A = modP((p1.Y - p1.X) * (p2.Y - p2.X));
  const B = modP((p1.Y + p1.X) * (p2.Y + p2.X));
  const C = modP(p1.T * 2n * D_ED * p2.T);
  const D = modP(p1.Z * 2n * p2.Z);
  const E = modP(B - A);
  const F = modP(D - C);
  const G = modP(D + C);
  const H = modP(B + A);
  return { X: modP(E * F), Y: modP(G * H), T: modP(E * H), Z: modP(F * G) };
}

function edMul(pt: EdPt, scalar: bigint): EdPt {
  let acc: EdPt = { X: 0n, Y: 1n, Z: 1n, T: 0n };
  let cur = pt;
  let k = scalar;
  while (k > 0n) {
    if (k & 1n) acc = edAdd(acc, cur);
    cur = edAdd(cur, cur);
    k >>= 1n;
  }
  return acc;
}

function edEncode(pt: EdPt): Uint8Array {
  const zInv = modPowP(pt.Z, P_ED - 2n);
  const x = modP(pt.X * zInv);
  const y = modP(pt.Y * zInv);
  const out = new Uint8Array(32);
  let v = y;
  for (let i = 0; i < 32; i++) {
    out[i] = Number(v & 0xffn);
    v >>= 8n;
  }
  out[31]! |= Number(x & 1n) << 7;
  return out;
}

function leBigInt(bytes: Uint8Array): bigint {
  let v = 0n;
  for (let i = 0; i < bytes.length; i++) v |= BigInt(bytes[i]!) << BigInt(8 * i);
  return v;
}

export function makeEd25519Signer(seed32: Uint8Array = randomBytes(32)) {
  const h = sha512(seed32);
  const aBytes = h.slice(0, 32);
  aBytes[0]! &= 248;
  aBytes[31]! &= 127;
  aBytes[31]! |= 64;
  const a = leBigInt(aBytes);
  const prefix = h.slice(32, 64);
  const pk = edEncode(edMul(BASE_PT, a));
  return {
    publicKey: pk,
    fingerprint: fingerprintOfPublicKey(pk),
    sign(msg: Uint8Array): Uint8Array {
      const rIn = new Uint8Array(32 + msg.length);
      rIn.set(prefix, 0);
      rIn.set(msg, 32);
      const r = leBigInt(sha512(rIn)) % L_ED;
      const R = edEncode(edMul(BASE_PT, r));
      const kIn = new Uint8Array(64 + msg.length);
      kIn.set(R, 0);
      kIn.set(pk, 32);
      kIn.set(msg, 64);
      const k = leBigInt(sha512(kIn)) % L_ED;
      const S = (r + k * a) % L_ED;
      const sig = new Uint8Array(64);
      sig.set(R, 0);
      let sv = S;
      for (let i = 0; i < 32; i++) {
        sig[32 + i] = Number(sv & 0xffn);
        sv >>= 8n;
      }
      return sig;
    },
  };
}

// ---------------------------------------------------------------------------
// Sandbox-safe W3C-conformant in-memory WebSocket transport
// ---------------------------------------------------------------------------

export interface ServerSocketPeer {
  send(data: string | Uint8Array): void;
  close(): void;
  onMessage(cb: (data: string | Uint8Array, isBinary: boolean) => void): void;
  onClose(cb: () => void): void;
}

type Listener = (ev: unknown) => void;

class InMemoryWebSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;

  readonly url: string;
  readyState = 0;
  binaryType: BinaryType = "blob";
  bufferedAmount = 0;

  private readonly listeners = new Map<string, Set<Listener>>();
  private serverSend: ((data: string | Uint8Array, isBinary: boolean) => void) | null = null;
  private serverClose: (() => void) | null = null;

  constructor(url: string, connectHandler?: (peer: ServerSocketPeer) => void) {
    this.url = url;
    if (!connectHandler) {
      queueMicrotask(() => {
        if (this.readyState !== 0) return;
        this.readyState = 3;
        this.dispatch("error", new Event("error"));
        this.dispatch("close", { type: "close" });
      });
      return;
    }

    const msgCbs: Array<(data: string | Uint8Array, isBinary: boolean) => void> = [];
    const closeCbs: Array<() => void> = [];

    const peer: ServerSocketPeer = {
      send: (data: string | Uint8Array) => {
        const copy =
          typeof data === "string"
            ? data
            : data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
        queueMicrotask(() => {
          if (this.readyState !== 1) return;
          this.dispatch("message", { data: copy });
        });
      },
      close: () => {
        queueMicrotask(() => {
          if (this.readyState === 3) return;
          this.readyState = 3;
          this.dispatch("close", { type: "close" });
        });
      },
      onMessage: (cb) => msgCbs.push(cb),
      onClose: (cb) => closeCbs.push(cb),
    };

    this.serverSend = (data, isBinary) => {
      for (const cb of msgCbs) cb(data, isBinary);
    };
    this.serverClose = () => {
      for (const cb of closeCbs) cb();
    };

    connectHandler(peer);
    queueMicrotask(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      this.dispatch("open", new Event("open"));
    });
  }

  addEventListener(type: string, cb: Listener): void {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(cb);
  }

  removeEventListener(type: string, cb: Listener): void {
    this.listeners.get(type)?.delete(cb);
  }

  send(data: string | ArrayBufferLike | Blob | ArrayBufferView): void {
    if (this.readyState !== 1 || !this.serverSend) {
      throw new Error("WebSocket is not open");
    }
    if (typeof data === "string") {
      const deliver = this.serverSend;
      queueMicrotask(() => deliver(data, false));
      return;
    }
    let bytes: Uint8Array;
    if (ArrayBuffer.isView(data)) {
      bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice();
    } else if (data instanceof ArrayBuffer) {
      bytes = new Uint8Array(data).slice();
    } else {
      throw new Error("Unsupported mock WebSocket payload");
    }
    const deliver = this.serverSend;
    queueMicrotask(() => deliver(bytes, true));
  }

  close(): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    const notifyServer = this.serverClose;
    this.serverClose = null;
    queueMicrotask(() => {
      notifyServer?.();
      this.dispatch("close", { type: "close" });
    });
  }

  private dispatch(type: string, ev: unknown): void {
    const set = this.listeners.get(type);
    if (!set) return;
    for (const cb of [...set]) cb(ev);
  }
}

export class DirectWsNetwork {
  private readonly hosts = new Map<string, (peer: ServerSocketPeer) => void>();

  registerHost(addr: string, onConnection: (peer: ServerSocketPeer) => void): void {
    const url = /^wss?:\/\//i.test(addr) ? addr : `ws://${addr}/iwr-direct`;
    this.hosts.set(url, onConnection);
  }

  readonly WebSocketImpl: { new (url: string): WebSocket } = class extends InMemoryWebSocket {
    constructor(url: string) {
      super(url, netRef.hosts.get(url));
    }
  } as unknown as { new (url: string): WebSocket };

  constructor() {
    const self = this;
    this.WebSocketImpl = class extends InMemoryWebSocket {
      constructor(url: string) {
        super(url, self.hosts.get(url));
      }
    } as unknown as { new (url: string): WebSocket };
  }
}

// unused fallback reference Satisfies TS before constructor overrides
const netRef = { hosts: new Map<string, (peer: ServerSocketPeer) => void>() };

export const TEST_PASSWORD = "direct-v3-password";
export const TEST_ITERATIONS = 2_000;

export async function waitFor<T>(
  fn: () => T | undefined | false | null,
  timeoutMs = 5_000,
): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const v = fn();
    if (v) return v;
    await new Promise((r) => setTimeout(r, 5));
  }
  throw new Error("waitFor timed out");
}

export interface MockDirectHostOptions {
  addr?: string;
  password?: string;
  methods?: AuthMethod[];
  approve?: () => Promise<boolean>;
  corruptSignature?: boolean;
  mismatchedHelloFingerprint?: boolean;
  slicesBeforeResult?: boolean;
  ignoreCaptureShot?: boolean;
  ignorePing?: boolean;
  remoteClipboard?: string;
  remoteClipboardImage?: Uint8Array | null;
  remoteClipboardError?: string;
  mkdirError?: string;
  termShell?: string;
  termOpenError?: string;
  terminalPermission?: boolean;
  ignoreTermOpen?: boolean;
  rawPermissions?: HostInfo["permissions"];
  legacyNoResumeTokens?: boolean;
  rejectResumeTokens?: boolean;
  osUnlockPassword?: string;
  ignoreUnlockOs?: boolean;
  ignoreAuthPassword?: boolean;
  ignoreAuthResume?: boolean;
  appLauncher?: boolean;
  apps?: RemoteAppInfo[];
  appListError?: string;
  ignoreAppList?: boolean;
  ignoreAppLaunch?: boolean;
  onAppLaunch?: (
    appId: string,
  ) => { ok: boolean; windowId?: string; error?: string };
  ignoreHostAuthDialogAction?: boolean;
  onHostAuthDialogAction?: (
    msg: HostAuthDialogActionMsg,
  ) =>
    | Omit<HostAuthDialogActionResultPayload, "reqId">
    | HostAuthDialogActionResultPayload
    | Promise<Omit<HostAuthDialogActionResultPayload, "reqId"> | HostAuthDialogActionResultPayload>;
}

export function createMockDirectHost(opts: MockDirectHostOptions = {}) {
  const net = new DirectWsNetwork();
  const addr = opts.addr ?? "192.168.1.50:21120";
  const identity = makeEd25519Signer();
  const salt = randomBytes(16);
  const expectedPwKey = derivePasswordKey(
    opts.password ?? TEST_PASSWORD,
    salt,
    TEST_ITERATIONS,
  );
  const methods = opts.methods ?? ["password", "approve"];

  const receivedCtlHellos: Array<Record<string, unknown>> = [];
  const receivedControl: ControlMsg[] = [];
  const receivedAuthDialogActions: HostAuthDialogActionMsg[] = [];
  const receivedInput: InputEvent[] = [];
  const receivedTerminal: Array<{ id: string; bytes: Uint8Array; text: string }> = [];
  const uploadedFiles = new Map<
    string,
    { name: string; targetDir: string | null; bytes: Uint8Array }
  >();
  const partialResumableUploads = new Map<string, Uint8Array>();
  const downloadableFiles = new Map<string, Uint8Array>();
  let hostClipboardImage: Uint8Array | null = opts.remoteClipboardImage ?? null;

  const screenshotBytes = new Uint8Array(90_000);
  screenshotBytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
  for (let i = 8; i < screenshotBytes.length; i++) screenshotBytes[i] = i & 0xff;

  const displays: DisplayInfo[] = [
    { id: "1", name: "Primary", width: 1920, height: 1080, scaleFactor: 1, primary: true },
    { id: "2", name: "Secondary", width: 2560, height: 1440, scaleFactor: 1.5, primary: false },
  ];

  const enc = new TextEncoder();
  const dec = new TextDecoder();

  let activePeer: ServerSocketPeer | null = null;
  let activeTx: DirectionalCipher | null = null;
  let failures = 0;
  let connectionCount = 0;
  const issuedResumeTokens = new Map<string, { clientId: string; mode: SessionMode }>();

  net.registerHost(addr, (sock) => {
    connectionCount += 1;
    activePeer = sock;
    let rxCipher: DirectionalCipher | null = null;
    let txCipher: DirectionalCipher | null = null;
    let authToken: Uint8Array | null = null;
    let mode: SessionMode = "control";
    let clientId = "";
    const pendingUploads = new Map<
      string,
      {
        name: string;
        size: number;
        targetDir: string | null;
        buf: Uint8Array;
        offset: number;
        resumableKey: string | null;
      }
    >();

    sock.onClose(() => {
      for (const [, up] of pendingUploads) {
        if (up.resumableKey && up.offset > 0 && up.offset < up.size) {
          partialResumableUploads.set(up.resumableKey, up.buf.slice(0, up.offset));
        }
      }
      pendingUploads.clear();
    });

    const sendFrame = (ch: number, payload: Uint8Array) => {
      if (!txCipher) return;
      sock.send(txCipher.seal(ch, payload));
    };
    const sendControl = (msg: ControlMsg) => {
      sendFrame(CHAN_CONTROL, enc.encode(JSON.stringify(msg)));
    };
    const streamHostImage = (pngBytes: Uint8Array, id = "hclip_mock_1") => {
      const totalChunks = Math.ceil(pngBytes.byteLength / CLIPBOARD_IMAGE_SLICE_BYTES);
      sendControl({
        t: "clipboard-image-start",
        id,
        mime: "image/png",
        totalBytes: pngBytes.byteLength,
        totalChunks,
      });
      for (let i = 0; i < totalChunks; i += 1) {
        const start = i * CLIPBOARD_IMAGE_SLICE_BYTES;
        const slice = pngBytes.subarray(
          start,
          Math.min(pngBytes.byteLength, start + CLIPBOARD_IMAGE_SLICE_BYTES),
        );
        sendFrame(
          CHAN_CLIPBOARD_IMAGE,
          encodeClipboardImageChunk({ id, chunkIndex: i, totalChunks }, slice),
        );
      }
    };

    sock.onMessage(async (data, isBinary) => {
      if (!rxCipher) {
        if (isBinary || typeof data !== "string") {
          sock.close();
          return;
        }
        const rawHello = parseJson(data);
        const hello = parseCtlHello(rawHello);
        if (!hello || hello.proto !== PROTOCOL_VERSION) {
          sock.close();
          return;
        }
        if (rawHello && typeof rawHello === "object") {
          receivedCtlHellos.push(rawHello as Record<string, unknown>);
        }
        mode = hello.mode;
        clientId = hello.client.id;
        const ctlPk = fromBase64(hello.ephemeralPk);
        const ctlNonce = fromBase64(hello.nonce);
        const hostKp = x25519Keypair();
        const hostNonce = randomBytes(16);
        const shared = x25519SharedSecret(hostKp.secretKey, ctlPk);
        const transcript = computeTranscriptHash(ctlPk, ctlNonce, hostKp.publicKey, hostNonce);
        const keys = deriveSessionKeys(shared, ctlNonce, hostNonce, transcript);
        const sig = identity.sign(transcript);
        if (opts.corruptSignature) sig[0]! ^= 0xff;

        rxCipher = new DirectionalCipher(keys.c2hKey);
        txCipher = new DirectionalCipher(keys.h2cKey);
        activeTx = txCipher;
        authToken = keys.authToken;

        sock.send(
          JSON.stringify({
            t: "host-hello",
            proto: PROTOCOL_VERSION,
            ephemeralPk: toBase64(hostKp.publicKey),
            nonce: toBase64(hostNonce),
            identityPk: toBase64(identity.publicKey),
            signature: toBase64(sig),
            host: {
              fingerprint: opts.mismatchedHelloFingerprint
                ? "0000000000000000"
                : identity.fingerprint,
              name: "Host PC",
              platform: "windows",
            },
            auth: { methods, salt: toBase64(salt), iterations: TEST_ITERATIONS },
          }),
        );
        return;
      }

      if (!isBinary || typeof data === "string") {
        sock.close();
        return;
      }
      let opened: { channel: number; payload: Uint8Array };
      try {
        opened = rxCipher.open(data);
      } catch {
        sock.close();
        return;
      }

      if (opened.channel === CHAN_INPUT) {
        if (mode === "control") {
          const evt = parseInputEvent(parseJson(dec.decode(opened.payload)));
          if (evt) receivedInput.push(evt);
        }
        return;
      }

      if (opened.channel === CHAN_FILE) {
        const { header, bytes } = decodeFileChunk(opened.payload);
        const up = pendingUploads.get(header.id);
        if (up && header.offset === up.offset) {
          up.buf.set(bytes, up.offset);
          up.offset += bytes.byteLength;
        }
        return;
      }

      if (opened.channel === CHAN_TERMINAL) {
        const { header, bytes } = decodeTerminalData(opened.payload);
        const copy = bytes.slice();
        receivedTerminal.push({ id: header.id, bytes: copy, text: dec.decode(copy) });
        return;
      }

      if (opened.channel === CHAN_CONTROL) {
        const msg = parseControlMsg(parseJson(dec.decode(opened.payload)));
        if (!msg) {
          sock.close();
          return;
        }
        receivedControl.push(msg);

        const buildHostInfo = (): HostInfo => ({
          fingerprint: identity.fingerprint,
          name: "Host PC",
          platform: "windows",
          displays,
          activeDisplayId: "1",
          permissions: opts.rawPermissions ?? {
            control: mode === "control",
            clipboard: true,
            files: true,
            audio: false,
            terminal: opts.terminalPermission ?? (mode === "control" || mode === "terminal"),
          },
          quality: { preset: "balanced", codec: "auto" },
          audio: false,
          capabilities: {
            virtualDisplay: true,
            virtualDisplayDriver: "vdd",
            privacyCurtain: true,
            windowWorkbench: true,
            terminal: true,
            ...(opts.appLauncher !== undefined ? { appLauncher: opts.appLauncher } : {}),
          },
          privacyCurtain: false,
        });

        switch (msg.t) {
          case "ping":
            if (!opts.ignorePing) {
              sendControl({ t: "pong", ts: msg.ts });
            }
            break;
          case "auth-password": {
            if (opts.ignoreAuthPassword) break;
            if (!methods.includes("password")) {
              sendControl({ t: "auth-result", ok: false, reason: "disabled", retry: false });
              sock.close();
              break;
            }
            const expectedProof = computePasswordProof(expectedPwKey, authToken!);
            if (timingSafeEqual(expectedProof, fromBase64(msg.proof))) {
              const hi = buildHostInfo();
              const resumeToken = opts.legacyNoResumeTokens ? undefined : toHex(randomBytes(32));
              if (resumeToken) {
                issuedResumeTokens.set(resumeToken, { clientId, mode });
              }
              sendControl({
                t: "auth-result",
                ok: true,
                permissions: hi.permissions,
                hostInfo: hi,
                ...(resumeToken ? { resumeToken } : {}),
              });
            } else {
              failures += 1;
              if (failures >= 5) {
                sendControl({
                  t: "auth-result",
                  ok: false,
                  reason: "locked",
                  retry: false,
                  remaining: 0,
                });
                sock.close();
              } else {
                sendControl({
                  t: "auth-result",
                  ok: false,
                  reason: "bad_password",
                  retry: true,
                  remaining: 5 - failures,
                });
              }
            }
            break;
          }
          case "auth-approve": {
            const ok = opts.approve ? await opts.approve() : false;
            if (ok) {
              const hi = buildHostInfo();
              const resumeToken = opts.legacyNoResumeTokens ? undefined : toHex(randomBytes(32));
              if (resumeToken) {
                issuedResumeTokens.set(resumeToken, { clientId, mode });
              }
              sendControl({
                t: "auth-result",
                ok: true,
                permissions: hi.permissions,
                hostInfo: hi,
                ...(resumeToken ? { resumeToken } : {}),
              });
            } else {
              sendControl({ t: "auth-result", ok: false, reason: "rejected", retry: false });
              sock.close();
            }
            break;
          }
          case "auth-resume": {
            if (opts.ignoreAuthResume) break;
            const entry = issuedResumeTokens.get(msg.token);
            if (entry) issuedResumeTokens.delete(msg.token);
            if (
              !opts.rejectResumeTokens &&
              entry &&
              entry.clientId === clientId &&
              entry.mode === mode
            ) {
              const hi = buildHostInfo();
              const nextToken = opts.legacyNoResumeTokens ? undefined : toHex(randomBytes(32));
              if (nextToken) {
                issuedResumeTokens.set(nextToken, { clientId, mode });
              }
              sendControl({
                t: "auth-result",
                ok: true,
                permissions: hi.permissions,
                hostInfo: hi,
                ...(nextToken ? { resumeToken: nextToken } : {}),
              });
            } else {
              sendControl({
                t: "auth-result",
                ok: false,
                reason: "rejected",
                retry: true,
              });
            }
            break;
          }
          case "select-display":
            sendControl({ t: "display-changed", displays, activeDisplayId: msg.displayId });
            break;
          case "virtual-display": {
            const vd: DisplayInfo = {
              id: "vdd-1",
              name: "Virtual Display",
              width: msg.width ?? 393,
              height: msg.height ?? 852,
              scaleFactor: msg.scaleFactor ?? 2,
              primary: false,
              virtual: true,
              ...(msg.preset ? { preset: msg.preset } : {}),
            };
            const list = msg.action === "remove" ? displays : [...displays, vd];
            sendControl({
              t: "display-changed",
              displays: list,
              activeDisplayId: msg.action === "remove" ? "1" : "vdd-1",
            });
            break;
          }
          case "privacy-curtain":
            sendControl({ t: "privacy-state", enabled: msg.enabled });
            break;
          case "window-list":
            sendControl({
              t: "window-list-result",
              reqId: msg.reqId,
              windows: [{ id: "hwnd-1", title: "Terminal", appName: "pwsh", minimized: false }],
            });
            break;
          case "app-list":
            if (opts.ignoreAppList) break;
            if (opts.appListError !== undefined) {
              sendControl({
                t: "app-list-result",
                reqId: msg.reqId,
                error: opts.appListError,
              });
            } else {
              sendControl({
                t: "app-list-result",
                reqId: msg.reqId,
                apps: opts.apps ?? [
                  {
                    id: "notepad.exe",
                    name: "Notepad",
                    source: "system",
                    iconDataUrl: "data:image/png;base64,iVBORw0KGgo=",
                  },
                ],
              });
            }
            break;
          case "app-launch": {
            if (opts.ignoreAppLaunch) break;
            const res = opts.onAppLaunch
              ? opts.onAppLaunch(msg.appId)
              : { ok: true, windowId: `hwnd-${msg.appId}` };
            sendControl({
              t: "app-launch-result",
              reqId: msg.reqId,
              appId: msg.appId,
              ok: res.ok,
              ...(res.windowId !== undefined ? { windowId: res.windowId } : {}),
              ...(res.error !== undefined ? { error: res.error } : {}),
            });
            break;
          }
          case "capture-shot": {
            if (opts.ignoreCaptureShot) break;
            const slice0 = screenshotBytes.subarray(0, 65536);
            const slice1 = screenshotBytes.subarray(65536);
            const sendSlices = () => {
              sendFrame(
                CHAN_SCREENSHOT,
                encodeScreenshotChunk(
                  { reqId: msg.reqId, chunkIdx: 0, totalChunks: 2, width: 393, height: 852 },
                  slice0,
                ),
              );
              sendFrame(
                CHAN_SCREENSHOT,
                encodeScreenshotChunk(
                  { reqId: msg.reqId, chunkIdx: 1, totalChunks: 2, width: 393, height: 852 },
                  slice1,
                ),
              );
            };
            const sendRes = () =>
              sendControl({
                t: "capture-shot-result",
                reqId: msg.reqId,
                width: 393,
                height: 852,
                totalChunks: 2,
              });
            if (opts.slicesBeforeResult) {
              sendSlices();
              sendRes();
            } else {
              sendRes();
              sendSlices();
            }
            break;
          }
          case "fs-list":
            sendControl({
              t: "fs-list-result",
              reqId: msg.reqId,
              result: {
                path: "C:\\Downloads",
                parent: "C:\\",
                sep: "\\",
                entries: [{ name: "doc.bin", dir: false, size: 100, mtime: 1000 }],
              },
            });
            break;
          case "fs-mkdir":
            if (opts.mkdirError) {
              sendControl({ t: "fs-mkdir-result", reqId: msg.reqId, error: opts.mkdirError });
            } else {
              const base = msg.parent ?? "C:\\Downloads";
              const joined = base.endsWith("\\") ? `${base}${msg.name}` : `${base}\\${msg.name}`;
              sendControl({ t: "fs-mkdir-result", reqId: msg.reqId, path: joined });
            }
            break;
          case "clipboard-pull":
            if (opts.remoteClipboardError) {
              sendControl({
                t: "clipboard-pull-result",
                reqId: msg.reqId,
                error: opts.remoteClipboardError,
              });
            } else {
              if (hostClipboardImage) {
                streamHostImage(hostClipboardImage);
              }
              sendControl({
                t: "clipboard-pull-result",
                reqId: msg.reqId,
                ...(opts.remoteClipboard !== undefined
                  ? { text: opts.remoteClipboard }
                  : hostClipboardImage
                    ? { text: "" }
                    : {}),
              });
            }
            break;
          case "clipboard-image-pull":
            if (hostClipboardImage) {
              streamHostImage(hostClipboardImage, msg.reqId);
            } else {
              sendControl({
                t: "clipboard-image-result",
                id: msg.reqId,
                ok: false,
                error: "no_image",
              });
            }
            break;
          case "file-offer": {
            const resumableKey =
              msg.offset !== undefined
                ? `${msg.targetDir ?? ""}::${msg.name}::${msg.size}`
                : null;
            const buf = new Uint8Array(msg.size);
            let acceptedOffset: number | undefined;
            if (resumableKey !== null && msg.offset !== undefined) {
              const prev = partialResumableUploads.get(resumableKey);
              const prevLen = prev ? Math.min(prev.byteLength, msg.size) : 0;
              acceptedOffset = msg.offset === 0 ? prevLen : Math.min(msg.offset, prevLen);
              if (prev && acceptedOffset > 0) {
                buf.set(prev.subarray(0, acceptedOffset), 0);
              }
            }
            pendingUploads.set(msg.id, {
              name: msg.name,
              size: msg.size,
              targetDir: msg.targetDir,
              buf,
              offset: acceptedOffset ?? 0,
              resumableKey,
            });
            sendControl({
              t: "file-accept",
              id: msg.id,
              ...(acceptedOffset !== undefined ? { offset: acceptedOffset } : {}),
            });
            break;
          }
          case "file-end": {
            const up = pendingUploads.get(msg.id);
            if (up && up.offset === up.size) {
              pendingUploads.delete(msg.id);
              if (up.resumableKey) {
                partialResumableUploads.delete(up.resumableKey);
              }
              uploadedFiles.set(msg.id, { name: up.name, targetDir: up.targetDir, bytes: up.buf });
              sendControl({ t: "file-done", id: msg.id, path: `C:\\Downloads\\${up.name}` });
            }
            break;
          }
          case "file-request": {
            const fileBytes = downloadableFiles.get(msg.path);
            if (!fileBytes) {
              sendControl({ t: "file-reject", id: msg.id, reason: "not_found" });
              break;
            }
            const startOff = msg.offset ?? 0;
            if (startOff > fileBytes.byteLength) {
              sendControl({ t: "file-reject", id: msg.id, reason: "offset_out_of_range" });
              break;
            }
            const name = msg.path.split(/[\\/]/).pop() ?? "file.bin";
            sendControl({
              t: "file-offer",
              id: msg.id,
              name,
              size: fileBytes.byteLength,
              targetDir: null,
              ...(msg.offset !== undefined ? { offset: msg.offset } : {}),
            });
            for (let off = startOff; off < fileBytes.byteLength; off += FILE_CHUNK_BYTES) {
              const chunk = fileBytes.subarray(off, Math.min(fileBytes.byteLength, off + FILE_CHUNK_BYTES));
              sendFrame(CHAN_FILE, encodeFileChunk({ id: msg.id, offset: off }, chunk));
            }
            sendControl({ t: "file-end", id: msg.id });
            break;
          }
          case "term-open": {
            if (opts.ignoreTermOpen) break;
            const perms = buildHostInfo().permissions;
            if (!perms.terminal || opts.termOpenError) {
              sendControl({
                t: "term-ready",
                id: msg.id,
                ok: false,
                error: opts.termOpenError ?? "terminal_disabled",
              });
            } else {
              sendControl({
                t: "term-ready",
                id: msg.id,
                ok: true,
                shell: opts.termShell ?? "/bin/zsh",
              });
            }
            break;
          }
          case "unlock-os": {
            if (opts.ignoreUnlockOs) break;
            if (opts.osUnlockPassword !== undefined && msg.password === opts.osUnlockPassword) {
              sendControl({
                t: "unlock-os-result",
                ok: true,
                locked: false,
                remainingAttempts: 5,
              });
            } else {
              sendControl({
                t: "unlock-os-result",
                ok: false,
                locked: true,
                remainingAttempts: 2,
                error: "bad_credentials",
              });
            }
            break;
          }
          case "host-auth-dialog-action": {
            receivedAuthDialogActions.push(msg);
            if (opts.ignoreHostAuthDialogAction) break;
            const custom = opts.onHostAuthDialogAction
              ? await opts.onHostAuthDialogAction(msg)
              : { ok: true, active: true };
            sendControl({
              t: "host-auth-dialog-action-result",
              reqId: msg.reqId,
              ok: custom.ok,
              active: custom.active,
              ...(custom.error !== undefined ? { error: custom.error } : {}),
            });
            break;
          }
          default:
            break;
        }
      }
    });
  });

  return {
    net,
    addr,
    WebSocketImpl: net.WebSocketImpl,
    identity,
    receivedCtlHellos,
    receivedControl,
    receivedAuthDialogActions,
    receivedInput,
    receivedTerminal,
    uploadedFiles,
    partialResumableUploads,
    downloadableFiles,
    setHostClipboardImage(png: Uint8Array | null) {
      hostClipboardImage = png;
    },
    sendHostClipboardImage(pngBytes: Uint8Array, id = "hclip_push_1") {
      const totalChunks = Math.ceil(pngBytes.byteLength / CLIPBOARD_IMAGE_SLICE_BYTES);
      activePeer!.send(
        activeTx!.seal(
          CHAN_CONTROL,
          enc.encode(
            JSON.stringify({
              t: "clipboard-image-start",
              id,
              mime: "image/png",
              totalBytes: pngBytes.byteLength,
              totalChunks,
            }),
          ),
        ),
      );
      for (let i = 0; i < totalChunks; i += 1) {
        const start = i * CLIPBOARD_IMAGE_SLICE_BYTES;
        const slice = pngBytes.subarray(
          start,
          Math.min(pngBytes.byteLength, start + CLIPBOARD_IMAGE_SLICE_BYTES),
        );
        activePeer!.send(
          activeTx!.seal(
            CHAN_CLIPBOARD_IMAGE,
            encodeClipboardImageChunk({ id, chunkIndex: i, totalChunks }, slice),
          ),
        );
      }
    },
    screenshotBytes,
    get connectionCount() {
      return connectionCount;
    },
    disconnectActivePeer() {
      activePeer?.close();
    },
    sendVideoFrame(
      seq: number,
      width = 1280,
      height = 720,
      bytes = new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
    ) {
      const payload = encodeVideoFrame(
        { codec: VIDEO_CODEC_JPEG, frameSeq: seq, width, height, timestampMs: Date.now() },
        bytes,
      );
      activePeer!.send(activeTx!.seal(CHAN_VIDEO, payload));
    },
    sealRaw(ch: number, payload: Uint8Array): Uint8Array {
      return activeTx!.seal(ch, payload);
    },
    sendRawBinary(raw: Uint8Array) {
      activePeer!.send(raw);
    },
    sendHostControl(msg: ControlMsg) {
      activePeer!.send(activeTx!.seal(CHAN_CONTROL, enc.encode(JSON.stringify(msg))));
    },
    sendTerminalData(id: string, data: Uint8Array | string) {
      const raw = typeof data === "string" ? enc.encode(data) : data;
      activePeer!.send(activeTx!.seal(CHAN_TERMINAL, encodeTerminalData({ id }, raw)));
    },
    sendTerminalExit(id: string, exitCode: number | null, reason?: string) {
      activePeer!.send(
        activeTx!.seal(
          CHAN_CONTROL,
          enc.encode(
            JSON.stringify({
              t: "term-exit",
              id,
              exitCode,
              ...(reason !== undefined ? { reason } : {}),
            }),
          ),
        ),
      );
    },
    sendHostAuthDialogState(payload: HostAuthDialogStatePayload) {
      activePeer!.send(
        activeTx!.seal(
          CHAN_CONTROL,
          enc.encode(JSON.stringify({ t: "host-auth-dialog-state", ...payload })),
        ),
      );
    },
  };
}
