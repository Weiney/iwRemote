/**
 * Runtime validation of everything that crosses a trust boundary in v3 Direct P2P.
 * Every parser returns a fresh, well-typed object (unknown fields dropped) or null.
 */
import {
  parseAppLaunchResult,
  parseAppListResult,
  parseRemoteWindowInfo,
} from "./app-launcher-guards.js";
import {
  parseHostAuthDialogAction,
  parseHostAuthDialogActionResult,
  parseHostAuthDialogState,
} from "./auth-dialog-guards.js";
import {
  CLIPBOARD_IMAGE_MAX_BYTES,
  CLIPBOARD_IMAGE_MAX_CHUNKS,
  CLIPBOARD_IMAGE_SLICE_BYTES,
  FINGERPRINT_REGEX,
  SCREENSHOT_MAX_BYTES,
} from "./constants.js";
import type {
  AuthFailReason,
  AuthMethod,
  Permissions,
  Platform,
  SessionMode,
} from "./core-api.js";
import type {
  ClipboardImageMime,
  CodecPreference,
  ControlMsg,
  CtlHello,
  DisplayInfo,
  FileMsg,
  FsEntry,
  FsListResult,
  HelloClientInfo,
  HostCapabilities,
  HostHello,
  HostInfoPayload,
  QualityPreset,
  QualitySettings,
  RemoteCursorShape,
  TermMsg,
  VirtualDisplayClarity,
  VirtualDisplayDriver,
  WindowWorkbenchAction,
} from "./datachannel.js";
import type { InputEvent, MouseButton, PenPhase, SpecialAction } from "./input.js";
import type { VirtualDisplayPreset } from "./links.js";

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const isStr = (v: unknown, max = 256): v is string => typeof v === "string" && v.length <= max;
const isNum = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const isBool = (v: unknown): v is boolean => typeof v === "boolean";
const isInt = (v: unknown): v is number => isNum(v) && Number.isInteger(v);
const oneOf = <T extends string>(v: unknown, values: readonly T[]): v is T =>
  typeof v === "string" && (values as readonly string[]).includes(v);
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

const PLATFORMS: readonly Platform[] = ["windows", "macos", "linux", "ios", "android", "web"];
const PEN_PHASES: readonly PenPhase[] = ["hover", "down", "move", "up", "cancel"];
const MODES: readonly SessionMode[] = ["control", "view", "file", "terminal"];
const AUTH_METHODS: readonly AuthMethod[] = ["password", "approve"];
const FAIL_REASONS: readonly AuthFailReason[] = [
  "bad_password",
  "locked",
  "rejected",
  "timeout",
  "disabled",
  "busy",
  "reciprocal_control",
  "self_connection",
];
const SPECIALS: readonly SpecialAction[] = [
  "ctrl-alt-del",
  "lock-screen",
  "task-manager",
  "show-desktop",
  "alt-tab",
  "win",
  "print-screen",
];
const PRESETS: readonly QualityPreset[] = ["smooth", "balanced", "hd", "custom"];
const CODECS: readonly CodecPreference[] = [
  "auto",
  "jpeg",
  "png",
  "h264",
  "vp9",
  "av1",
  "vp8",
];
const VIRTUAL_DISPLAY_PRESETS: readonly VirtualDisplayPreset[] = [
  "auto",
  "phone",
  "tablet",
  "desktop",
  "custom",
];
const VD_CLARITIES: readonly VirtualDisplayClarity[] = ["readable", "sharpest"];
const VD_DRIVERS: readonly VirtualDisplayDriver[] = [
  "vdd",
  "mtt-vdd",
  "cgvirtual",
  "xrandr",
  "companion",
  "simulated",
  "none",
];
const WINDOW_ACTIONS: readonly WindowWorkbenchAction[] = [
  "focus",
  "maximize",
  "left-half",
  "right-half",
  "minimize",
  "snug-fit",
  "restore",
  "close",
];

export function isWindowWorkbenchAction(v: unknown): v is WindowWorkbenchAction {
  return oneOf(v, WINDOW_ACTIONS);
}
const CURSOR_SHAPES: readonly RemoteCursorShape[] = [
  "default",
  "pointer",
  "text",
  "crosshair",
  "move",
  "ew-resize",
  "ns-resize",
  "nwse-resize",
  "nesw-resize",
  "wait",
  "progress",
  "not-allowed",
  "grab",
  "grabbing",
  "none",
];

const B64 = /^[A-Za-z0-9+/]*={0,2}$/;
const isB64 = (v: unknown, max = 512): v is string =>
  isStr(v, max) && v.length > 0 && v.length % 4 === 0 && B64.test(v);
const KEY_CODE = /^[A-Za-z0-9]{1,32}$/;
const TRANSFER_ID = /^[A-Za-z0-9_-]{1,255}$/;
const CLIPBOARD_IMAGE_ID = /^[A-Za-z0-9_-]{1,64}$/;
const CLIPBOARD_IMAGE_MIMES: readonly ClipboardImageMime[] = ["image/png", "image/jpeg"];
const RESUME_TOKEN_REGEX = /^[0-9a-f]{64}$/;

export const MAX_TEXT_INPUT = 4096;
export const MAX_CLIPBOARD_TEXT = 1024 * 1024;
export const MAX_PATH = 4096;
export const MAX_SCREENSHOT_BYTES = SCREENSHOT_MAX_BYTES;
export const MAX_CLIPBOARD_IMAGE_BYTES = CLIPBOARD_IMAGE_MAX_BYTES;

export function parseJson(raw: string): unknown {
  try {
    return JSON.parse(raw);
  } catch {
    return undefined;
  }
}

export function isFingerprint(v: unknown): v is string {
  return typeof v === "string" && FINGERPRINT_REGEX.test(v.trim().toLowerCase());
}

export function normalizeFingerprint(v: unknown): string | undefined {
  if (typeof v !== "string") return undefined;
  const norm = v.trim().toLowerCase();
  return FINGERPRINT_REGEX.test(norm) ? norm : undefined;
}

export function isDesktopScreenMode(mode: SessionMode): boolean {
  return mode === "control" || mode === "view";
}

export function parseClientInfo(v: unknown): HelloClientInfo | null {
  if (
    !isObj(v) ||
    typeof v.id !== "string" ||
    v.id.length === 0 ||
    v.id.length > 256 ||
    typeof v.name !== "string" ||
    v.name.length === 0 ||
    !oneOf(v.platform, PLATFORMS)
  ) {
    return null;
  }
  const hostFingerprint = normalizeFingerprint(v.hostFingerprint);
  return {
    id: v.id,
    name: v.name.slice(0, 256),
    platform: v.platform,
    ...(hostFingerprint ? { hostFingerprint } : {}),
  };
}

export function parseCtlHello(v: unknown): CtlHello | null {
  if (!isObj(v) || v.t !== "ctl-hello" || !isInt(v.proto)) return null;
  if (!isB64(v.ephemeralPk, 64) || !isB64(v.nonce, 64)) return null;
  const client = parseClientInfo(v.client);
  if (!client || !oneOf(v.mode, MODES)) return null;
  const hello: CtlHello = {
    t: "ctl-hello",
    proto: v.proto,
    ephemeralPk: v.ephemeralPk,
    nonce: v.nonce,
    client,
    mode: v.mode,
  };
  if (v.viewport !== undefined) {
    if (
      !isObj(v.viewport) ||
      !isInt(v.viewport.width) ||
      v.viewport.width <= 0 ||
      v.viewport.width > 0xffff_ffff ||
      !isInt(v.viewport.height) ||
      v.viewport.height <= 0 ||
      v.viewport.height > 0xffff_ffff ||
      !isNum(v.viewport.scaleFactor) ||
      v.viewport.scaleFactor <= 0
    ) {
      return null;
    }
    hello.viewport = {
      width: v.viewport.width,
      height: v.viewport.height,
      scaleFactor: v.viewport.scaleFactor,
    };
  }
  if (v.preferVirtualDisplay !== undefined) {
    if (!isBool(v.preferVirtualDisplay)) return null;
    hello.preferVirtualDisplay = v.preferVirtualDisplay;
  }
  return hello;
}

export function parseHostHello(v: unknown): HostHello | null {
  if (!isObj(v) || v.t !== "host-hello" || !isInt(v.proto)) return null;
  if (
    !isB64(v.ephemeralPk, 64) ||
    !isB64(v.nonce, 64) ||
    !isB64(v.identityPk, 64) ||
    !isB64(v.signature, 128)
  ) {
    return null;
  }
  if (
    !isObj(v.host) ||
    !isFingerprint(v.host.fingerprint) ||
    typeof v.host.name !== "string" ||
    v.host.name.length === 0 ||
    !oneOf(v.host.platform, PLATFORMS)
  ) {
    return null;
  }
  if (
    !isObj(v.auth) ||
    !Array.isArray(v.auth.methods) ||
    v.auth.methods.length > 8 ||
    !v.auth.methods.every((m) => oneOf(m, AUTH_METHODS)) ||
    !isB64(v.auth.salt, 64) ||
    !isInt(v.auth.iterations) ||
    v.auth.iterations < 1
  ) {
    return null;
  }
  return {
    t: "host-hello",
    proto: v.proto,
    ephemeralPk: v.ephemeralPk,
    nonce: v.nonce,
    identityPk: v.identityPk,
    signature: v.signature,
    host: {
      fingerprint: v.host.fingerprint.toLowerCase(),
      name: v.host.name.slice(0, 256),
      platform: v.host.platform,
    },
    auth: {
      methods: [...(v.auth.methods as AuthMethod[])],
      salt: v.auth.salt,
      iterations: v.auth.iterations,
    },
  };
}

function parsePermissions(v: unknown): Permissions | null {
  if (!isObj(v) || !isBool(v.control) || !isBool(v.clipboard) || !isBool(v.files)) return null;
  const audio = v.audio === undefined ? false : v.audio;
  if (!isBool(audio)) return null;
  if (v.terminal !== undefined && v.terminal !== null && !isBool(v.terminal)) return null;
  const terminal = typeof v.terminal === "boolean" ? v.terminal : true;
  return { control: v.control, clipboard: v.clipboard, files: v.files, audio, terminal };
}

export function parseInputEvent(v: unknown): InputEvent | null {
  if (!isObj(v)) return null;
  switch (v.t) {
    case "mm":
      if (!isNum(v.x) || !isNum(v.y)) return null;
      return { t: "mm", x: clamp(v.x, 0, 1), y: clamp(v.y, 0, 1) };
    case "mr":
      if (!isNum(v.dx) || !isNum(v.dy)) return null;
      return {
        t: "mr",
        dx: Math.round(clamp(v.dx, -10_000, 10_000)),
        dy: Math.round(clamp(v.dy, -10_000, 10_000)),
      };
    case "md":
    case "mu":
      if (!isInt(v.b) || v.b < 0 || v.b > 4) return null;
      return { t: v.t, b: v.b as MouseButton };
    case "wh":
      if (!isNum(v.dx) || !isNum(v.dy)) return null;
      return {
        t: "wh",
        dx: Math.round(clamp(v.dx, -12_000, 12_000)),
        dy: Math.round(clamp(v.dy, -12_000, 12_000)),
      };
    case "kd":
    case "ku":
      if (!isStr(v.code, 32) || !KEY_CODE.test(v.code)) return null;
      return { t: v.t, code: v.code };
    case "tx":
      if (!isStr(v.text, MAX_TEXT_INPUT) || v.text.length === 0) return null;
      return { t: "tx", text: v.text };
    case "pen":
      if (
        !oneOf(v.phase, PEN_PHASES) ||
        !isNum(v.x) ||
        v.x < 0 ||
        v.x > 1 ||
        !isNum(v.y) ||
        v.y < 0 ||
        v.y > 1 ||
        !isNum(v.pressure) ||
        v.pressure < 0 ||
        v.pressure > 1 ||
        !isInt(v.tiltX) ||
        v.tiltX < -90 ||
        v.tiltX > 90 ||
        !isInt(v.tiltY) ||
        v.tiltY < -90 ||
        v.tiltY > 90 ||
        !isInt(v.twist) ||
        v.twist < 0 ||
        v.twist > 359 ||
        !isBool(v.eraser) ||
        !isBool(v.barrel)
      ) {
        return null;
      }
      return {
        t: "pen",
        phase: v.phase,
        x: v.x || 0,
        y: v.y || 0,
        pressure: v.pressure || 0,
        tiltX: v.tiltX || 0,
        tiltY: v.tiltY || 0,
        twist: v.twist || 0,
        eraser: v.eraser,
        barrel: v.barrel,
      };
    case "reset":
      return { t: "reset" };
    default:
      return null;
  }
}

function parseQuality(v: unknown): QualitySettings | null {
  if (!isObj(v) || !oneOf(v.preset, PRESETS)) return null;
  const codec = v.codec === undefined ? "auto" : v.codec;
  if (!oneOf(codec, CODECS)) return null;
  const q: QualitySettings = { preset: v.preset, codec };
  if (v.bitrateKbps !== undefined) {
    if (!isNum(v.bitrateKbps)) return null;
    q.bitrateKbps = Math.round(clamp(v.bitrateKbps, 1_000, 100_000));
  }
  if (v.fps !== undefined) {
    if (!isNum(v.fps)) return null;
    q.fps = Math.round(clamp(v.fps, 15, 144));
  }
  return q;
}

function parseDisplays(v: unknown): DisplayInfo[] | null {
  if (!Array.isArray(v)) return null;
  const out: DisplayInfo[] = [];
  for (const d of v.slice(0, 32)) {
    if (
      !isObj(d) ||
      typeof d.id !== "string" ||
      d.id.length === 0 ||
      typeof d.name !== "string" ||
      d.name.length === 0 ||
      !isInt(d.width) ||
      !isInt(d.height) ||
      !isNum(d.scaleFactor) ||
      !isBool(d.primary)
    ) {
      return null;
    }
    const item: DisplayInfo = {
      id: d.id.slice(0, 256),
      name: d.name.slice(0, 256),
      width: d.width,
      height: d.height,
      scaleFactor: d.scaleFactor,
      primary: d.primary,
    };
    if (d.x !== undefined) {
      if (!isInt(d.x)) return null;
      item.x = d.x;
    }
    if (d.y !== undefined) {
      if (!isInt(d.y)) return null;
      item.y = d.y;
    }
    if (d.virtual !== undefined) {
      if (!isBool(d.virtual)) return null;
      item.virtual = d.virtual;
    }
    const rawPreset = d.preset ?? d.snugPreset;
    if (rawPreset !== undefined) {
      if (!oneOf(rawPreset, VIRTUAL_DISPLAY_PRESETS)) return null;
      item.preset = rawPreset;
    }
    out.push(item);
  }
  return out;
}

function parseCapabilities(v: unknown): HostCapabilities | null {
  if (
    !isObj(v) ||
    !isBool(v.virtualDisplay) ||
    !oneOf(v.virtualDisplayDriver, VD_DRIVERS) ||
    !isBool(v.privacyCurtain) ||
    !isBool(v.windowWorkbench)
  ) {
    return null;
  }
  const caps: HostCapabilities = {
    virtualDisplay: v.virtualDisplay,
    virtualDisplayDriver: v.virtualDisplayDriver,
    privacyCurtain: v.privacyCurtain,
    windowWorkbench: v.windowWorkbench,
  };
  if (v.snugCompanion !== undefined) {
    if (!isBool(v.snugCompanion)) return null;
    caps.snugCompanion = v.snugCompanion;
  }
  if (v.terminal !== undefined && v.terminal !== null) {
    if (!isBool(v.terminal)) return null;
    caps.terminal = v.terminal;
  }
  if (v.remoteUnlock !== undefined && v.remoteUnlock !== null) {
    if (!isBool(v.remoteUnlock)) return null;
    caps.remoteUnlock = v.remoteUnlock;
  }
  if (v.winlogonService !== undefined && v.winlogonService !== null) {
    if (!isBool(v.winlogonService)) return null;
    caps.winlogonService = v.winlogonService;
  }
  if (v.appLauncher !== undefined && v.appLauncher !== null) {
    if (!isBool(v.appLauncher)) return null;
    caps.appLauncher = v.appLauncher;
  }
  return caps;
}

function parseHostInfoPayload(v: unknown): HostInfoPayload | null {
  if (!isObj(v)) return null;
  const displays = parseDisplays(v.displays);
  const permissions = parsePermissions(v.permissions);
  const quality = parseQuality(v.quality);
  const audio = v.audio === undefined ? false : v.audio;
  if (
    !isFingerprint(v.fingerprint) ||
    typeof v.name !== "string" ||
    v.name.length === 0 ||
    !oneOf(v.platform, PLATFORMS) ||
    !displays ||
    typeof v.activeDisplayId !== "string" ||
    !permissions ||
    !quality ||
    !isBool(audio)
  ) {
    return null;
  }
  const info: HostInfoPayload = {
    fingerprint: v.fingerprint.toLowerCase(),
    name: v.name.slice(0, 256),
    platform: v.platform,
    displays,
    activeDisplayId: v.activeDisplayId.slice(0, 256),
    permissions,
    quality,
    audio,
  };
  if (v.capabilities !== undefined) {
    const cap = parseCapabilities(v.capabilities);
    if (!cap) return null;
    info.capabilities = cap;
  }
  if (v.privacyCurtain !== undefined) {
    if (!isBool(v.privacyCurtain)) return null;
    info.privacyCurtain = v.privacyCurtain;
  }
  return info;
}

function parseFsResult(v: unknown): FsListResult | null {
  if (
    !isObj(v) ||
    !isStr(v.path, MAX_PATH) ||
    !(v.parent === null || v.parent === undefined || isStr(v.parent, MAX_PATH)) ||
    !isStr(v.sep, 1)
  ) {
    return null;
  }
  if (!Array.isArray(v.entries) || v.entries.length > 100_000) return null;
  const entries: FsEntry[] = [];
  for (const e of v.entries) {
    if (!isObj(e) || !isStr(e.name, 1024) || !isBool(e.dir) || !isNum(e.size) || !isNum(e.mtime)) {
      return null;
    }
    entries.push({ name: e.name, dir: e.dir, size: e.size, mtime: e.mtime });
  }
  return { path: v.path, parent: (v.parent ?? null) as string | null, entries, sep: v.sep };
}

function parseOptionalFileOffset(v: unknown): number | undefined | null {
  if (v === undefined || v === null) return undefined;
  if (!isInt(v) || v < 0 || v > Number.MAX_SAFE_INTEGER) return null;
  return v;
}

export function parseFileMsg(v: unknown): FileMsg | null {
  if (!isObj(v) || !isStr(v.id, 255) || !TRANSFER_ID.test(v.id)) return null;
  const id = v.id;
  switch (v.t) {
    case "file-offer": {
      if (
        !isStr(v.name, 1024) ||
        v.name.length === 0 ||
        !isInt(v.size) ||
        v.size < 0 ||
        v.size > Number.MAX_SAFE_INTEGER
      ) {
        return null;
      }
      if (!(v.targetDir === null || v.targetDir === undefined || isStr(v.targetDir, MAX_PATH))) {
        return null;
      }
      const offset = parseOptionalFileOffset(v.offset);
      if (offset === null || (offset !== undefined && offset > v.size)) {
        return null;
      }
      return {
        t: "file-offer",
        id,
        name: v.name,
        size: v.size,
        targetDir: (v.targetDir ?? null) as string | null,
        ...(offset !== undefined ? { offset } : {}),
      };
    }
    case "file-accept": {
      const offset = parseOptionalFileOffset(v.offset);
      if (offset === null) return null;
      return {
        t: "file-accept",
        id,
        ...(offset !== undefined ? { offset } : {}),
      };
    }
    case "file-end":
      return { t: "file-end", id };
    case "file-reject":
    case "file-cancel":
      return isStr(v.reason, 512) ? { t: v.t, id, reason: v.reason } : null;
    case "file-done":
      return isStr(v.path, MAX_PATH) ? { t: "file-done", id, path: v.path } : null;
    case "file-request": {
      if (!isStr(v.path, MAX_PATH) || v.path.length === 0) return null;
      const offset = parseOptionalFileOffset(v.offset);
      if (offset === null) return null;
      return {
        t: "file-request",
        id,
        path: v.path,
        ...(offset !== undefined ? { offset } : {}),
      };
    }
    case "file-ack":
      return isInt(v.bytes) && v.bytes > 0 && v.bytes <= Number.MAX_SAFE_INTEGER
        ? { t: "file-ack", id, bytes: v.bytes }
        : null;
    default:
      return null;
  }
}

export function parseTermMsg(v: unknown): TermMsg | null {
  if (!isObj(v) || !isStr(v.id, 255) || !TRANSFER_ID.test(v.id)) return null;
  const id = v.id;
  switch (v.t) {
    case "term-open": {
      if (!isInt(v.cols) || v.cols < 1 || v.cols > 4096 || !isInt(v.rows) || v.rows < 1 || v.rows > 4096) {
        return null;
      }
      const msg: Extract<TermMsg, { t: "term-open" }> = {
        t: "term-open",
        id,
        cols: v.cols,
        rows: v.rows,
      };
      if (v.cwd !== undefined) {
        if (v.cwd !== null && !isStr(v.cwd, MAX_PATH)) return null;
        msg.cwd = v.cwd;
      }
      return msg;
    }
    case "term-ready": {
      if (!isBool(v.ok)) return null;
      const msg: Extract<TermMsg, { t: "term-ready" }> = { t: "term-ready", id, ok: v.ok };
      if (v.shell !== undefined) {
        if (v.shell !== null && !isStr(v.shell, 1024)) return null;
        msg.shell = v.shell;
      }
      if (v.error !== undefined) {
        if (v.error !== null && !isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "term-resize":
      if (!isInt(v.cols) || v.cols < 1 || v.cols > 4096 || !isInt(v.rows) || v.rows < 1 || v.rows > 4096) {
        return null;
      }
      return { t: "term-resize", id, cols: v.cols, rows: v.rows };
    case "term-close":
      return { t: "term-close", id };
    case "term-exit": {
      const msg: Extract<TermMsg, { t: "term-exit" }> = { t: "term-exit", id };
      if (v.exitCode !== undefined) {
        if (v.exitCode !== null && !isInt(v.exitCode)) return null;
        msg.exitCode = v.exitCode;
      }
      if (v.reason !== undefined) {
        if (v.reason !== null && !isStr(v.reason, 1024)) return null;
        msg.reason = v.reason;
      }
      return msg;
    }
    default:
      return null;
  }
}

export function parseControlMsg(v: unknown): ControlMsg | null {
  if (!isObj(v)) return null;
  switch (v.t) {
    case "auth-password":
      return isB64(v.proof, 128) ? { t: "auth-password", proof: v.proof } : null;
    case "auth-approve":
      return { t: "auth-approve" };
    case "auth-resume":
      return typeof v.token === "string" && RESUME_TOKEN_REGEX.test(v.token)
        ? { t: "auth-resume", token: v.token }
        : null;
    case "auth-result": {
      if (!isBool(v.ok)) return null;
      const msg: Extract<ControlMsg, { t: "auth-result" }> = { t: "auth-result", ok: v.ok };
      if (v.permissions !== undefined) {
        const p = parsePermissions(v.permissions);
        if (!p) return null;
        msg.permissions = p;
      }
      if (v.hostInfo !== undefined) {
        const hi = parseHostInfoPayload(v.hostInfo);
        if (!hi) return null;
        msg.hostInfo = hi;
      }
      if (v.reason !== undefined) {
        if (!oneOf(v.reason, FAIL_REASONS)) return null;
        msg.reason = v.reason;
      }
      if (v.retry !== undefined) {
        if (!isBool(v.retry)) return null;
        msg.retry = v.retry;
      }
      if (v.remaining !== undefined) {
        if (!isInt(v.remaining) || v.remaining < 0) return null;
        msg.remaining = v.remaining;
      }
      if (v.resumeToken !== undefined && v.resumeToken !== null) {
        if (typeof v.resumeToken !== "string" || !RESUME_TOKEN_REGEX.test(v.resumeToken)) {
          return null;
        }
        msg.resumeToken = v.resumeToken;
      }
      return msg;
    }
    case "host-info": {
      const hi = parseHostInfoPayload(v);
      return hi ? { t: "host-info", ...hi } : null;
    }
    case "select-display":
      return typeof v.displayId === "string" && v.displayId.length > 0
        ? { t: "select-display", displayId: v.displayId.slice(0, 256) }
        : null;
    case "display-changed": {
      const displays = parseDisplays(v.displays);
      if (!displays || typeof v.activeDisplayId !== "string") return null;
      return {
        t: "display-changed",
        displays,
        activeDisplayId: v.activeDisplayId.slice(0, 256),
      };
    }
    case "set-quality": {
      const q = parseQuality(v.quality);
      return q ? { t: "set-quality", quality: q } : null;
    }
    case "set-audio":
      return isBool(v.enabled) ? { t: "set-audio", enabled: v.enabled } : null;
    case "video-ack":
      return isInt(v.seq) && v.seq >= 0 && v.seq <= 0xffff_ffff ? { t: "video-ack", seq: v.seq } : null;
    case "stream-caps": {
      const msg: Extract<ControlMsg, { t: "stream-caps" }> = { t: "stream-caps" };
      if (v.tiledCodec !== undefined) {
        if (!isBool(v.tiledCodec)) return null;
        msg.tiledCodec = v.tiledCodec;
      }
      if (v.h264Codec !== undefined) {
        if (!isBool(v.h264Codec)) return null;
        msg.h264Codec = v.h264Codec;
      }
      if (v.maxInflight !== undefined) {
        if (!isInt(v.maxInflight) || v.maxInflight < 1 || v.maxInflight > 64) return null;
        msg.maxInflight = v.maxInflight;
      }
      if (v.losslessSettle !== undefined) {
        if (!isBool(v.losslessSettle)) return null;
        msg.losslessSettle = v.losslessSettle;
      }
      if (v.cursorShape !== undefined) {
        if (!isBool(v.cursorShape)) return null;
        msg.cursorShape = v.cursorShape;
      }
      if (v.textFocus !== undefined) {
        if (!isBool(v.textFocus)) return null;
        msg.textFocus = v.textFocus;
      }
      if (v.outputScalePermille !== undefined) {
        if (!isInt(v.outputScalePermille) || v.outputScalePermille < 250 || v.outputScalePermille > 1000) {
          return null;
        }
        msg.outputScalePermille = v.outputScalePermille;
      }
      return msg;
    }
    case "text-input-focus": {
      if (!isBool(v.editable)) return null;
      const msg: Extract<ControlMsg, { t: "text-input-focus" }> = {
        t: "text-input-focus",
        editable: v.editable,
      };
      if (v.elementId !== undefined && v.elementId !== null) {
        if (!isStr(v.elementId, 256)) return null;
        msg.elementId = v.elementId;
      }
      if (v.caretRect !== undefined && v.caretRect !== null) {
        const r = v.caretRect;
        if (!isObj(r) || !isNum(r.x) || !isNum(r.y) || !isNum(r.width) || !isNum(r.height)) {
          return null;
        }
        if (r.width < 0 || r.height < 0) return null;
        msg.caretRect = {
          x: clamp(r.x, 0, 1),
          y: clamp(r.y, 0, 1),
          width: clamp(r.width, 0, 1),
          height: clamp(r.height, 0, 1),
        };
      }
      return msg;
    }
    case "cursor-shape":
      return oneOf(v.shape, CURSOR_SHAPES) ? { t: "cursor-shape", shape: v.shape } : null;
    case "clipboard":
      return isStr(v.text, MAX_CLIPBOARD_TEXT) ? { t: "clipboard", text: v.text } : null;
    case "clipboard-pull":
      return isStr(v.reqId, 64) && v.reqId.length > 0 ? { t: "clipboard-pull", reqId: v.reqId } : null;
    case "clipboard-image-pull":
      return isStr(v.reqId, 64) && v.reqId.length > 0 ? { t: "clipboard-image-pull", reqId: v.reqId } : null;
    case "clipboard-pull-result": {
      if (!isStr(v.reqId, 64) || v.reqId.length === 0) return null;
      const msg: Extract<ControlMsg, { t: "clipboard-pull-result" }> = {
        t: "clipboard-pull-result",
        reqId: v.reqId,
      };
      if (v.text !== undefined) {
        if (!isStr(v.text, MAX_CLIPBOARD_TEXT)) return null;
        msg.text = v.text;
      }
      if (v.error !== undefined) {
        if (!isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "clipboard-image-start": {
      if (
        !isStr(v.id, 64) ||
        !CLIPBOARD_IMAGE_ID.test(v.id) ||
        !oneOf(v.mime, CLIPBOARD_IMAGE_MIMES) ||
        !isInt(v.totalBytes) ||
        v.totalBytes < 1 ||
        v.totalBytes > CLIPBOARD_IMAGE_MAX_BYTES ||
        !isInt(v.totalChunks) ||
        v.totalChunks < 1 ||
        v.totalChunks > CLIPBOARD_IMAGE_MAX_CHUNKS ||
        v.totalChunks !== Math.ceil(v.totalBytes / CLIPBOARD_IMAGE_SLICE_BYTES)
      ) {
        return null;
      }
      return {
        t: "clipboard-image-start",
        id: v.id,
        mime: v.mime,
        totalBytes: v.totalBytes,
        totalChunks: v.totalChunks,
      };
    }
    case "clipboard-image-result": {
      if (!isStr(v.id, 64) || !CLIPBOARD_IMAGE_ID.test(v.id) || !isBool(v.ok)) {
        return null;
      }
      const msg: Extract<ControlMsg, { t: "clipboard-image-result" }> = {
        t: "clipboard-image-result",
        id: v.id,
        ok: v.ok,
      };
      if (v.error !== undefined) {
        if (!isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "special":
      return oneOf(v.action, SPECIALS) ? { t: "special", action: v.action } : null;
    case "client-viewport":
      if (!isNum(v.width) || !isNum(v.height) || !isNum(v.scaleFactor)) return null;
      return {
        t: "client-viewport",
        width: Math.round(clamp(v.width, 240, 7680)),
        height: Math.round(clamp(v.height, 240, 7680)),
        scaleFactor: clamp(v.scaleFactor, 0.5, 4),
      };
    case "fs-list":
      if (!isStr(v.reqId, 64) || !(v.path === null || v.path === undefined || isStr(v.path, MAX_PATH))) {
        return null;
      }
      return { t: "fs-list", reqId: v.reqId, path: (v.path ?? null) as string | null };
    case "fs-list-result": {
      if (!isStr(v.reqId, 64)) return null;
      const msg: Extract<ControlMsg, { t: "fs-list-result" }> = { t: "fs-list-result", reqId: v.reqId };
      if (v.result !== undefined) {
        const r = parseFsResult(v.result);
        if (!r) return null;
        msg.result = r;
      }
      if (v.error !== undefined) {
        if (!isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "fs-mkdir":
      if (
        !isStr(v.reqId, 64) ||
        v.reqId.length === 0 ||
        !(v.parent === null || v.parent === undefined || isStr(v.parent, MAX_PATH)) ||
        !isStr(v.name, 255) ||
        v.name.trim().length === 0
      ) {
        return null;
      }
      return {
        t: "fs-mkdir",
        reqId: v.reqId,
        parent: (v.parent ?? null) as string | null,
        name: v.name,
      };
    case "fs-mkdir-result": {
      if (!isStr(v.reqId, 64) || v.reqId.length === 0) return null;
      const msg: Extract<ControlMsg, { t: "fs-mkdir-result" }> = {
        t: "fs-mkdir-result",
        reqId: v.reqId,
      };
      if (v.path !== undefined) {
        if (!isStr(v.path, MAX_PATH)) return null;
        msg.path = v.path;
      }
      if (v.error !== undefined) {
        if (!isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "ping":
    case "pong":
      return isNum(v.ts) ? { t: v.t, ts: v.ts } : null;
    case "notice":
      if (!oneOf(v.level, ["info", "warn", "error"] as const) || !isStr(v.code, 64) || !isStr(v.text, 1024)) {
        return null;
      }
      return { t: "notice", level: v.level, code: v.code, text: v.text };
    case "hangup": {
      const msg: Extract<ControlMsg, { t: "hangup" }> = { t: "hangup" };
      if (v.reason !== undefined) {
        if (!isStr(v.reason, 256)) return null;
        msg.reason = v.reason;
      }
      return msg;
    }
    case "virtual-display": {
      if (!oneOf(v.action, ["ensure", "resize", "remove"] as const)) return null;
      const msg: Extract<ControlMsg, { t: "virtual-display" }> = {
        t: "virtual-display",
        action: v.action,
      };
      if (v.width !== undefined) {
        if (!isNum(v.width)) return null;
        msg.width = Math.round(clamp(v.width, 320, 7680));
      }
      if (v.height !== undefined) {
        if (!isNum(v.height)) return null;
        msg.height = Math.round(clamp(v.height, 320, 7680));
      }
      if (v.scaleFactor !== undefined) {
        if (!isNum(v.scaleFactor)) return null;
        msg.scaleFactor = clamp(v.scaleFactor, 1, 4);
      }
      if (v.preset !== undefined) {
        if (!oneOf(v.preset, VIRTUAL_DISPLAY_PRESETS)) return null;
        msg.preset = v.preset;
      }
      if (v.clarity !== undefined && v.clarity !== null) {
        if (!oneOf(v.clarity, VD_CLARITIES)) return null;
        msg.clarity = v.clarity;
      }
      return msg;
    }
    case "privacy-curtain":
      return isBool(v.enabled) ? { t: "privacy-curtain", enabled: v.enabled } : null;
    case "privacy-state":
      return isBool(v.enabled) ? { t: "privacy-state", enabled: v.enabled } : null;
    case "window-list":
      return isStr(v.reqId, 64) && v.reqId.length > 0 ? { t: "window-list", reqId: v.reqId } : null;
    case "window-list-result": {
      if (!isStr(v.reqId, 64) || v.reqId.length === 0) return null;
      const msg: Extract<ControlMsg, { t: "window-list-result" }> = {
        t: "window-list-result",
        reqId: v.reqId,
      };
      if (v.windows !== undefined) {
        if (!Array.isArray(v.windows)) return null;
        const windows: NonNullable<typeof msg.windows> = [];
        for (const rawWin of v.windows.slice(0, 256)) {
          const parsed = parseRemoteWindowInfo(rawWin);
          if (!parsed) return null;
          windows.push(parsed);
        }
        msg.windows = windows;
      }
      if (v.error !== undefined) {
        if (!isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "window-action":
      if (!isStr(v.windowId, 256) || v.windowId.length === 0 || !isWindowWorkbenchAction(v.action)) {
        return null;
      }
      return { t: "window-action", windowId: v.windowId, action: v.action };
    case "app-list":
      return isStr(v.reqId, 64) && v.reqId.length > 0 ? { t: "app-list", reqId: v.reqId } : null;
    case "app-list-result":
      return parseAppListResult(v);
    case "app-launch":
      if (
        !isStr(v.reqId, 64) ||
        v.reqId.length === 0 ||
        !isStr(v.appId, 512) ||
        v.appId.length === 0
      ) {
        return null;
      }
      return { t: "app-launch", reqId: v.reqId, appId: v.appId };
    case "app-launch-result":
      return parseAppLaunchResult(v);
    case "capture-shot":
      return isStr(v.reqId, 64) && v.reqId.length > 0 ? { t: "capture-shot", reqId: v.reqId } : null;
    case "capture-shot-result": {
      if (!isStr(v.reqId, 64) || v.reqId.length === 0) return null;
      const msg: Extract<ControlMsg, { t: "capture-shot-result" }> = {
        t: "capture-shot-result",
        reqId: v.reqId,
      };
      if (v.width !== undefined) {
        if (!isInt(v.width) || v.width <= 0 || v.width > 65_535) return null;
        msg.width = v.width;
      }
      if (v.height !== undefined) {
        if (!isInt(v.height) || v.height <= 0 || v.height > 65_535) return null;
        msg.height = v.height;
      }
      if (v.totalChunks !== undefined) {
        if (!isInt(v.totalChunks) || v.totalChunks < 1 || v.totalChunks > 65_535) return null;
        msg.totalChunks = v.totalChunks;
      }
      if (v.error !== undefined) {
        if (!isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "file-offer":
    case "file-accept":
    case "file-reject":
    case "file-end":
    case "file-done":
    case "file-cancel":
    case "file-request":
    case "file-ack":
      return parseFileMsg(v);
    case "term-open":
    case "term-ready":
    case "term-resize":
    case "term-close":
    case "term-exit":
      return parseTermMsg(v);
    case "screen-lock-state": {
      if (!isBool(v.locked) || !isBool(v.canUnlock)) return null;
      const msg: Extract<ControlMsg, { t: "screen-lock-state" }> = {
        t: "screen-lock-state",
        locked: v.locked,
        canUnlock: v.canUnlock,
      };
      if (v.requiresService !== undefined && v.requiresService !== null) {
        if (!isBool(v.requiresService)) return null;
        msg.requiresService = v.requiresService;
      }
      if (v.remainingAttempts !== undefined && v.remainingAttempts !== null) {
        if (!isInt(v.remainingAttempts) || v.remainingAttempts < 0 || v.remainingAttempts > 255) {
          return null;
        }
        msg.remainingAttempts = v.remainingAttempts;
      }
      return msg;
    }
    case "unlock-os":
      return typeof v.password === "string" && v.password.length <= 256
        ? { t: "unlock-os", password: v.password }
        : null;
    case "wake-display":
      return { t: "wake-display" };
    case "unlock-os-result": {
      if (
        !isBool(v.ok) ||
        !isBool(v.locked) ||
        !isInt(v.remainingAttempts) ||
        v.remainingAttempts < 0 ||
        v.remainingAttempts > 255
      ) {
        return null;
      }
      const msg: Extract<ControlMsg, { t: "unlock-os-result" }> = {
        t: "unlock-os-result",
        ok: v.ok,
        locked: v.locked,
        remainingAttempts: v.remainingAttempts,
      };
      if (v.error !== undefined && v.error !== null) {
        if (!isStr(v.error, 1024)) return null;
        msg.error = v.error;
      }
      return msg;
    }
    case "host-auth-dialog-state":
      return parseHostAuthDialogState(v);
    case "host-auth-dialog-action":
      return parseHostAuthDialogAction(v);
    case "host-auth-dialog-action-result":
      return parseHostAuthDialogActionResult(v);
    default:
      return null;
  }
}

/** Strips directory components and characters invalid on Windows/macOS/Linux; never returns "" / "." / "..". */
export function sanitizeFileName(name: string): string {
  const base = name.split(/[\\/]/).pop() ?? "";
  // eslint-disable-next-line no-control-regex
  let cleaned = base.replace(/[<>:"|?*\u0000-\u001f]/g, "_").replace(/[. ]+$/g, "").trim();
  if (/^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$/i.test(cleaned)) cleaned = `_${cleaned}`;
  if (cleaned === "" || cleaned === "." || cleaned === "..") cleaned = "file";
  return cleaned.slice(0, 255);
}

export interface SanitizedRelativeUploadPath {
  readonly dir: string | null;
  readonly name: string;
  readonly relativePath: string;
}

/**
 * Sanitizes a relative nested upload path segment-by-segment.
 * Rejects NUL bytes, leading slashes, Windows drive prefixes, empty trailing slashes, and `..` traversal.
 */
export function sanitizeRelativeUploadPath(rawPath: string): SanitizedRelativeUploadPath | null {
  const trimmed = rawPath.trim();
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_PATH ||
    trimmed.includes("\0") ||
    /^[\\/]/.test(trimmed) ||
    /[\\/]$/.test(trimmed) ||
    /^[A-Za-z]:/.test(trimmed)
  ) {
    return null;
  }
  const parts = trimmed.split(/[\\/]+/);
  if (parts.length === 0 || parts.length > 64) return null;
  const cleanSegments: string[] = [];
  for (const seg of parts) {
    if (seg === "" || seg === "." || seg === "..") return null;
    cleanSegments.push(sanitizeFileName(seg));
  }
  const leaf = cleanSegments[cleanSegments.length - 1];
  if (!leaf) return null;
  const dirParts = cleanSegments.slice(0, -1);
  const dir = dirParts.length > 0 ? dirParts.join("/") : null;
  const relativePath = cleanSegments.join("/");
  if (relativePath.length > MAX_PATH) return null;
  return { dir, name: leaf, relativePath };
}
