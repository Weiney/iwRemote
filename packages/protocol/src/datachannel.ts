/**
 * Direct P2P wire message types and binary frame header codecs.
 * Mirrors `crates/iwr-protocol/src/wire.rs` byte-for-byte.
 *
 * Channels inside DirectionalCipher encrypted binary WebSocket frames:
 * - `0x01` (`CHAN_CONTROL`): JSON UTF-8 `ControlMsg` (auth, display, quality, video-ack, files, workbench, screenshot meta)
 * - `0x02` (`CHAN_INPUT`):   JSON UTF-8 `InputEvent`
 * - `0x03` (`CHAN_VIDEO`):   17B `VideoFrameHeader` + JPEG/PNG bytes
 * - `0x04` (`CHAN_FILE`):    `FileChunkHeader` + raw file slice bytes
 * - `0x05` (`CHAN_SCREENSHOT`): `ScreenshotChunkHeader` + lossless PNG slice bytes
 * - `0x06` (`CHAN_TERMINAL`): `TerminalDataHeader` + raw PTY UTF-8/ANSI bytes
 * - `0x07` (`CHAN_CLIPBOARD_IMAGE`): `ClipboardImageChunkHeader` + raw PNG/JPEG slice bytes
 */
import {
  CLIPBOARD_IMAGE_MAX_CHUNKS,
  CLIPBOARD_IMAGE_SLICE_BYTES,
  H264_FLAG_KEYFRAME,
  VIDEO_CODEC_H264,
  VIDEO_CODEC_JPEG,
  VIDEO_CODEC_PNG,
  VIDEO_CODEC_TILED,
} from "./constants.js";
import type {
  AuthFailReason,
  AuthMethod,
  Permissions,
  Platform,
  SessionMode,
} from "./core-api.js";
import type { SpecialAction } from "./input.js";
import type { VirtualDisplayPreset } from "./links.js";

export type QualityPreset = "smooth" | "balanced" | "hd" | "custom";
export type CodecPreference = "auto" | "jpeg" | "png" | "h264" | "vp9" | "av1" | "vp8";

export interface QualitySettings {
  preset: QualityPreset;
  /** only for preset "custom": 1000..100000 */
  bitrateKbps?: number;
  /** only for preset "custom": 15..144 */
  fps?: number;
  codec: CodecPreference;
}

export interface DisplayInfo {
  id: string;
  name: string;
  x?: number;
  y?: number;
  /** Size in physical pixels. */
  width: number;
  height: number;
  scaleFactor: number;
  primary: boolean;
  virtual?: boolean;
  preset?: VirtualDisplayPreset;
}

export type VirtualDisplayClarity = "readable" | "sharpest";

export interface VirtualDisplayConfigurePayload {
  action: "ensure" | "resize" | "remove";
  width?: number;
  height?: number;
  scaleFactor?: number;
  preset?: VirtualDisplayPreset;
  clarity?: VirtualDisplayClarity;
}

export type VirtualDisplayDriver =
  | "vdd"
  | "mtt-vdd"
  | "cgvirtual"
  | "xrandr"
  | "companion"
  | "simulated"
  | "none";

export interface HostCapabilities {
  virtualDisplay: boolean;
  virtualDisplayDriver: VirtualDisplayDriver;
  privacyCurtain: boolean;
  windowWorkbench: boolean;
  /** True when the remote macOS host has third-party zephyr4123/snug active or attached. */
  snugCompanion?: boolean;
  /** True when the remote host supports interactive PTY terminal sessions (`CHAN_TERMINAL`). */
  terminal?: boolean;
  remoteUnlock?: boolean;
  winlogonService?: boolean;
  /** True when the remote host supports `app-list` / `app-launch`. */
  appLauncher?: boolean;
}

export interface RemoteWindowInfo {
  id: string;
  title: string;
  appName: string;
  minimized: boolean;
  onActiveDisplay?: boolean;
  iconDataUrl?: string;
  canRestore?: boolean;
  executable?: string;
}

export type WindowWorkbenchAction =
  | "focus"
  | "maximize"
  | "left-half"
  | "right-half"
  | "minimize"
  | "snug-fit"
  | "restore"
  | "close";

export type RemoteAppSource = "system" | "start-menu";

export interface RemoteAppInfo {
  id: string;
  name: string;
  iconDataUrl?: string;
  source?: RemoteAppSource;
}

export interface AppLaunchResult {
  ok: boolean;
  windowId?: string;
  error?: string;
}

export interface FsEntry {
  name: string;
  dir: boolean;
  /** bytes, 0 for directories */
  size: number;
  /** ms since epoch */
  mtime: number;
}

export interface FsListResult {
  path: string;
  parent: string | null;
  entries: FsEntry[];
  /** Path separator of the host ("\\" or "/"). */
  sep: string;
}

// ---------------------------------------------------------------------------
// 1-RTT Handshake Text JSON Frames (pre-encryption)
// ---------------------------------------------------------------------------

export interface HelloClientInfo {
  id: string;
  name: string;
  platform: Platform;
  /** Optional permanent 16-hex Ed25519 fingerprint of the controller's own local desktop host. */
  hostFingerprint?: string;
}

export interface ClientViewportInfo {
  width: number;
  height: number;
  scaleFactor: number;
}

export interface CtlHello {
  t: "ctl-hello";
  proto: number;
  ephemeralPk: string;
  nonce: string;
  client: HelloClientInfo;
  mode: SessionMode;
  viewport?: ClientViewportInfo;
  preferVirtualDisplay?: boolean;
}

export interface HelloHostInfo {
  fingerprint: string;
  name: string;
  platform: Platform;
}

export interface HelloAuthParams {
  methods: AuthMethod[];
  salt: string;
  iterations: number;
}

export interface HostHello {
  t: "host-hello";
  proto: number;
  ephemeralPk: string;
  nonce: string;
  identityPk: string;
  signature: string;
  host: HelloHostInfo;
  auth: HelloAuthParams;
}

// ---------------------------------------------------------------------------
// Channel 0x01 (`CHAN_CONTROL`) JSON messages
// ---------------------------------------------------------------------------

export interface HostInfoPayload {
  fingerprint: string;
  name: string;
  platform: Platform;
  displays: DisplayInfo[];
  activeDisplayId: string;
  permissions: Permissions;
  quality: QualitySettings;
  audio: boolean;
  capabilities?: HostCapabilities;
  privacyCurtain?: boolean;
}

export type FileMsg =
  | { t: "file-offer"; id: string; name: string; size: number; targetDir: string | null; offset?: number }
  | { t: "file-accept"; id: string; offset?: number }
  | { t: "file-reject"; id: string; reason: string }
  | { t: "file-end"; id: string }
  | { t: "file-done"; id: string; path: string }
  | { t: "file-cancel"; id: string; reason: string }
  | { t: "file-request"; id: string; path: string; offset?: number }
  | { t: "file-ack"; id: string; bytes: number };

export type TermMsg =
  | { t: "term-open"; id: string; cols: number; rows: number; cwd?: string | null }
  | { t: "term-ready"; id: string; ok: boolean; shell?: string | null; error?: string | null }
  | { t: "term-resize"; id: string; cols: number; rows: number }
  | { t: "term-close"; id: string }
  | { t: "term-exit"; id: string; exitCode?: number | null; reason?: string | null };

export interface ScreenLockStatePayload {
  locked: boolean;
  canUnlock: boolean;
  requiresService?: boolean;
  remainingAttempts?: number;
}

export interface UnlockOsResultPayload {
  ok: boolean;
  locked: boolean;
  remainingAttempts: number;
  error?: string;
}

export type ScreenLockStateMsg = { t: "screen-lock-state" } & ScreenLockStatePayload;
export type UnlockOsResultMsg = { t: "unlock-os-result" } & UnlockOsResultPayload;
export type UnlockOsMsg = { t: "unlock-os"; password: string };
export interface WakeDisplayMsg {
  t: "wake-display";
}

export type HostAuthDialogKey = "enter" | "escape" | "tab" | "backspace" | "space";

export type HostAuthDialogOp =
  | { readonly kind: "click"; readonly nx: number; readonly ny: number }
  | { readonly kind: "submitText"; readonly text: string; readonly pressEnter?: boolean }
  | { readonly kind: "key"; readonly key: HostAuthDialogKey };

export interface HostAuthDialogStatePayload {
  readonly active: boolean;
  readonly dialogId?: number;
  readonly owner?: string;
  readonly width?: number;
  readonly height?: number;
  readonly imageJpegBase64?: string;
  readonly canInteract: boolean;
  readonly screenRecordingPermitted?: boolean;
}

export type HostAuthDialogStateMsg = {
  readonly t: "host-auth-dialog-state";
} & HostAuthDialogStatePayload;

export interface HostAuthDialogActionMsg {
  readonly t: "host-auth-dialog-action";
  readonly reqId: string;
  readonly dialogId?: number;
  readonly op: HostAuthDialogOp;
}

export interface HostAuthDialogActionResultPayload {
  readonly reqId: string;
  readonly ok: boolean;
  readonly active: boolean;
  readonly error?: string;
}

export type HostAuthDialogActionResultMsg = {
  readonly t: "host-auth-dialog-action-result";
} & HostAuthDialogActionResultPayload;

export type RemoteCursorShape =
  | "default"
  | "pointer"
  | "text"
  | "crosshair"
  | "move"
  | "ew-resize"
  | "ns-resize"
  | "nwse-resize"
  | "nesw-resize"
  | "wait"
  | "progress"
  | "not-allowed"
  | "grab"
  | "grabbing"
  | "none";

export interface VideoTilePatch {
  x: number;
  y: number;
  w: number;
  h: number;
  codec: "jpeg" | "png";
  bytes: Uint8Array;
}

export interface TiledVideoPayload {
  flags: number;
  tiles: VideoTilePatch[];
}

export type ClipboardImageMime = "image/png" | "image/jpeg";

export interface NormalizedRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface TextInputFocusState {
  editable: boolean;
  elementId?: string;
  caretRect?: NormalizedRect;
}

export type ControlMsg =
  | { t: "auth-password"; proof: string }
  | { t: "auth-approve" }
  | { t: "auth-resume"; token: string }
  | {
      t: "auth-result";
      ok: boolean;
      permissions?: Permissions;
      hostInfo?: HostInfoPayload;
      reason?: AuthFailReason;
      retry?: boolean;
      remaining?: number;
      resumeToken?: string;
    }
  | ({ t: "host-info" } & HostInfoPayload)
  | { t: "select-display"; displayId: string }
  | { t: "display-changed"; displays: DisplayInfo[]; activeDisplayId: string }
  | { t: "set-quality"; quality: QualitySettings }
  | { t: "set-audio"; enabled: boolean }
  | { t: "video-ack"; seq: number }
  | {
      t: "stream-caps";
      tiledCodec?: boolean;
      h264Codec?: boolean;
      maxInflight?: number;
      losslessSettle?: boolean;
      cursorShape?: boolean;
      textFocus?: boolean;
      outputScalePermille?: number;
    }
  | ({ t: "text-input-focus" } & TextInputFocusState)
  | { t: "cursor-shape"; shape: RemoteCursorShape }
  | { t: "clipboard"; text: string }
  | { t: "clipboard-pull"; reqId: string }
  | { t: "clipboard-pull-result"; reqId: string; text?: string; error?: string }
  | { t: "clipboard-image-pull"; reqId: string }
  | {
      t: "clipboard-image-start";
      id: string;
      mime: ClipboardImageMime;
      totalBytes: number;
      totalChunks: number;
    }
  | { t: "clipboard-image-result"; id: string; ok: boolean; error?: string }
  | { t: "special"; action: SpecialAction }
  | {
      t: "client-viewport";
      width: number;
      height: number;
      scaleFactor: number;
    }
  | ({ t: "virtual-display" } & VirtualDisplayConfigurePayload)
  | { t: "privacy-curtain"; enabled: boolean }
  | { t: "privacy-state"; enabled: boolean }
  | { t: "window-list"; reqId: string }
  | { t: "window-list-result"; reqId: string; windows?: RemoteWindowInfo[]; error?: string }
  | { t: "window-action"; windowId: string; action: WindowWorkbenchAction }
  | { t: "app-list"; reqId: string }
  | { t: "app-list-result"; reqId: string; apps?: RemoteAppInfo[]; error?: string }
  | { t: "app-launch"; reqId: string; appId: string }
  | {
      t: "app-launch-result";
      reqId: string;
      appId: string;
      ok: boolean;
      windowId?: string;
      error?: string;
    }
  | { t: "capture-shot"; reqId: string }
  | {
      t: "capture-shot-result";
      reqId: string;
      width?: number;
      height?: number;
      totalChunks?: number;
      error?: string;
    }
  | { t: "fs-list"; reqId: string; path: string | null }
  | { t: "fs-list-result"; reqId: string; result?: FsListResult; error?: string }
  | { t: "fs-mkdir"; reqId: string; parent: string | null; name: string }
  | { t: "fs-mkdir-result"; reqId: string; path?: string; error?: string }
  | FileMsg
  | TermMsg
  | ScreenLockStateMsg
  | UnlockOsMsg
  | UnlockOsResultMsg
  | WakeDisplayMsg
  | HostAuthDialogStateMsg
  | HostAuthDialogActionMsg
  | HostAuthDialogActionResultMsg
  | { t: "ping"; ts: number }
  | { t: "pong"; ts: number }
  | { t: "notice"; level: "info" | "warn" | "error"; code: string; text: string }
  | { t: "hangup"; reason?: string };

export type DirectControlMsg = ControlMsg;

// ---------------------------------------------------------------------------
// Binary Wire Header Codecs (`0x03`, `0x04`, `0x05`)
// ---------------------------------------------------------------------------

export const VIDEO_FRAME_HEADER_LEN = 17;

export interface VideoFrameHeader {
  codec: number;
  frameSeq: number;
  width: number;
  height: number;
  timestampMs: number;
}

export function encodeVideoFrameHeader(hdr: VideoFrameHeader): Uint8Array {
  const out = new Uint8Array(VIDEO_FRAME_HEADER_LEN);
  const dv = new DataView(out.buffer);
  out[0] = hdr.codec & 0xff;
  dv.setUint32(1, hdr.frameSeq >>> 0, false);
  dv.setUint16(5, hdr.width & 0xffff, false);
  dv.setUint16(7, hdr.height & 0xffff, false);
  dv.setBigUint64(9, BigInt(Math.trunc(hdr.timestampMs)), false);
  return out;
}

export function encodeVideoFrame(hdr: VideoFrameHeader, imageBytes: Uint8Array): Uint8Array {
  const header = encodeVideoFrameHeader(hdr);
  const out = new Uint8Array(VIDEO_FRAME_HEADER_LEN + imageBytes.byteLength);
  out.set(header, 0);
  out.set(imageBytes, VIDEO_FRAME_HEADER_LEN);
  return out;
}

export function decodeVideoFrameHeader(buf: Uint8Array): VideoFrameHeader {
  if (buf.byteLength < VIDEO_FRAME_HEADER_LEN) {
    throw new Error("Video frame shorter than 17-byte header");
  }
  const codec = buf[0] ?? 0;
  if (
    codec !== VIDEO_CODEC_JPEG &&
    codec !== VIDEO_CODEC_PNG &&
    codec !== VIDEO_CODEC_TILED &&
    codec !== VIDEO_CODEC_H264
  ) {
    throw new Error(`Unsupported video codec: ${codec}`);
  }
  const dv = new DataView(buf.buffer, buf.byteOffset, VIDEO_FRAME_HEADER_LEN);
  const frameSeq = dv.getUint32(1, false);
  const width = dv.getUint16(5, false);
  const height = dv.getUint16(7, false);
  const timestampMs = Number(dv.getBigUint64(9, false));
  return { codec, frameSeq, width, height, timestampMs };
}

export function decodeVideoFrame(buf: Uint8Array): { header: VideoFrameHeader; bytes: Uint8Array } {
  const header = decodeVideoFrameHeader(buf);
  return {
    header,
    bytes: buf.subarray(VIDEO_FRAME_HEADER_LEN),
  };
}

export interface H264VideoPayload {
  readonly flags: number;
  readonly annexB: Uint8Array;
}

export function encodeH264VideoPayload(payload: H264VideoPayload): Uint8Array {
  const out = new Uint8Array(1 + payload.annexB.byteLength);
  out[0] = payload.flags & 0xff;
  out.set(payload.annexB, 1);
  return out;
}

export function scanAnnexBNalTypes(annexB: Uint8Array): number[] {
  const types: number[] = [];
  const len = annexB.byteLength;
  let i = 0;
  while (i + 3 < len) {
    if (annexB[i] === 0 && annexB[i + 1] === 0) {
      if (annexB[i + 2] === 1) {
        types.push((annexB[i + 3] ?? 0) & 0x1f);
        i += 4;
        continue;
      }
      if (i + 4 < len && annexB[i + 2] === 0 && annexB[i + 3] === 1) {
        types.push((annexB[i + 4] ?? 0) & 0x1f);
        i += 5;
        continue;
      }
    }
    i += 1;
  }
  return types;
}

export function decodeH264VideoPayload(buf: Uint8Array): H264VideoPayload {
  if (buf.byteLength < 5) {
    throw new Error("H.264 video payload too short");
  }
  const flags = buf[0] ?? 0;
  const annexB = buf.subarray(1);
  const startsWith4 =
    annexB[0] === 0 && annexB[1] === 0 && annexB[2] === 0 && annexB[3] === 1;
  const startsWith3 = annexB[0] === 0 && annexB[1] === 0 && annexB[2] === 1;
  if (!startsWith4 && !startsWith3) {
    throw new Error("H.264 payload must begin with Annex-B start code");
  }
  if ((flags & H264_FLAG_KEYFRAME) !== 0) {
    const nalTypes = scanAnnexBNalTypes(annexB);
    if (nalTypes.length === 0 || nalTypes.includes(0)) {
      throw new Error("H.264 payload contains no valid Annex-B NAL units");
    }
    const spsPos = nalTypes.indexOf(7);
    const ppsPos = nalTypes.indexOf(8);
    const idrPos = nalTypes.indexOf(5);
    if (spsPos < 0 || ppsPos < 0 || idrPos < 0 || spsPos >= idrPos || ppsPos >= idrPos) {
      throw new Error("H.264 keyframe must include SPS and PPS before IDR");
    }
  } else {
    // Cheap O(1) framing check for delta frames (avoid scanning every payload byte at 120 FPS).
    const nalHeaderOffset = startsWith4 ? 4 : 3;
    if (annexB.byteLength <= nalHeaderOffset) {
      throw new Error("H.264 payload contains no valid Annex-B NAL units");
    }
    const firstNalType = (annexB[nalHeaderOffset] ?? 0) & 0x1f;
    if (firstNalType === 0) {
      throw new Error("H.264 payload contains no valid Annex-B NAL units");
    }
  }
  return { flags, annexB };
}

const MAX_TILED_RECTS = 4096;
const TILED_RECT_HEADER_LEN = 13;

export function encodeTiledVideoPayload(payload: TiledVideoPayload): Uint8Array {
  if (payload.tiles.length > MAX_TILED_RECTS) {
    throw new Error(`Too many tiles: ${payload.tiles.length} > ${MAX_TILED_RECTS}`);
  }
  let totalLen = 3;
  for (const tile of payload.tiles) {
    if (tile.w <= 0 || tile.h <= 0) {
      throw new Error("Tile dimensions must be > 0");
    }
    totalLen += TILED_RECT_HEADER_LEN + tile.bytes.byteLength;
  }
  const out = new Uint8Array(totalLen);
  const dv = new DataView(out.buffer);
  out[0] = payload.flags & 0xff;
  dv.setUint16(1, payload.tiles.length, false);
  let off = 3;
  for (const tile of payload.tiles) {
    dv.setUint16(off, tile.x & 0xffff, false);
    dv.setUint16(off + 2, tile.y & 0xffff, false);
    dv.setUint16(off + 4, tile.w & 0xffff, false);
    dv.setUint16(off + 6, tile.h & 0xffff, false);
    out[off + 8] = tile.codec === "png" ? VIDEO_CODEC_PNG : VIDEO_CODEC_JPEG;
    dv.setUint32(off + 9, tile.bytes.byteLength >>> 0, false);
    off += TILED_RECT_HEADER_LEN;
    out.set(tile.bytes, off);
    off += tile.bytes.byteLength;
  }
  return out;
}

export function decodeTiledVideoPayload(
  buf: Uint8Array,
  frameW: number,
  frameH: number,
): TiledVideoPayload {
  if (buf.byteLength < 3) {
    throw new Error("Tiled video payload shorter than 3-byte header");
  }
  const flags = buf[0]!;
  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const rectCount = dv.getUint16(1, false);
  if (rectCount > MAX_TILED_RECTS) {
    throw new Error(`Tiled video rectCount exceeds maximum: ${rectCount}`);
  }
  let off = 3;
  const tiles: VideoTilePatch[] = [];
  for (let i = 0; i < rectCount; i++) {
    if (off + TILED_RECT_HEADER_LEN > buf.byteLength) {
      throw new Error("Truncated tiled video rect header");
    }
    const x = dv.getUint16(off, false);
    const y = dv.getUint16(off + 2, false);
    const w = dv.getUint16(off + 4, false);
    const h = dv.getUint16(off + 6, false);
    const rectCodec = buf[off + 8]!;
    const dataLen = dv.getUint32(off + 9, false);
    off += TILED_RECT_HEADER_LEN;
    if (w === 0 || h === 0 || x + w > frameW || y + h > frameH) {
      throw new Error("Tiled video rect out of frame bounds");
    }
    let codec: "jpeg" | "png";
    if (rectCodec === VIDEO_CODEC_JPEG) {
      codec = "jpeg";
    } else if (rectCodec === VIDEO_CODEC_PNG) {
      codec = "png";
    } else {
      throw new Error(`Unsupported tile codec: ${rectCodec}`);
    }
    if (off + dataLen > buf.byteLength) {
      throw new Error("Truncated tiled video rect bytes");
    }
    const bytes = buf.subarray(off, off + dataLen);
    off += dataLen;
    tiles.push({ x, y, w, h, codec, bytes });
  }
  if (off !== buf.byteLength) {
    throw new Error("Trailing bytes in tiled video payload");
  }
  return { flags, tiles };
}

const utf8Enc = new TextEncoder();
const utf8DecFatal = new TextDecoder("utf-8", { fatal: true });

export interface FileChunkHeader {
  id: string;
  offset: number;
}

export function encodeFileChunkHeader(hdr: FileChunkHeader): Uint8Array {
  const idBytes = utf8Enc.encode(hdr.id);
  if (idBytes.length === 0 || idBytes.length > 255) {
    throw new Error("File chunk id length must be 1..=255 UTF-8 bytes");
  }
  const out = new Uint8Array(1 + idBytes.length + 8);
  out[0] = idBytes.length;
  out.set(idBytes, 1);
  new DataView(out.buffer).setBigUint64(1 + idBytes.length, BigInt(Math.trunc(hdr.offset)), false);
  return out;
}

export function encodeFileChunk(hdr: FileChunkHeader, bytes: Uint8Array): Uint8Array {
  const header = encodeFileChunkHeader(hdr);
  const out = new Uint8Array(header.byteLength + bytes.byteLength);
  out.set(header, 0);
  out.set(bytes, header.byteLength);
  return out;
}

export function decodeFileChunk(buf: Uint8Array): { header: FileChunkHeader; bytes: Uint8Array } {
  if (buf.byteLength < 1) {
    throw new Error("Empty file chunk frame");
  }
  const idLen = buf[0]!;
  if (idLen === 0 || buf.byteLength < 1 + idLen + 8) {
    throw new Error("Truncated file chunk header");
  }
  const id = utf8DecFatal.decode(buf.subarray(1, 1 + idLen));
  const dv = new DataView(buf.buffer, buf.byteOffset + 1 + idLen, 8);
  const offset = Number(dv.getBigUint64(0, false));
  return {
    header: { id, offset },
    bytes: buf.subarray(1 + idLen + 8),
  };
}

export interface ScreenshotChunkHeader {
  reqId: string;
  chunkIdx: number;
  totalChunks: number;
  width: number;
  height: number;
}

export function encodeScreenshotChunkHeader(hdr: ScreenshotChunkHeader): Uint8Array {
  const idBytes = utf8Enc.encode(hdr.reqId);
  if (idBytes.length === 0 || idBytes.length > 255) {
    throw new Error("Screenshot reqId length must be 1..=255 UTF-8 bytes");
  }
  if (hdr.totalChunks <= 0 || hdr.chunkIdx < 0 || hdr.chunkIdx >= hdr.totalChunks) {
    throw new Error("Screenshot chunkIdx out of bounds for totalChunks");
  }
  const out = new Uint8Array(1 + idBytes.length + 8);
  out[0] = idBytes.length;
  out.set(idBytes, 1);
  const dv = new DataView(out.buffer, 1 + idBytes.length, 8);
  dv.setUint16(0, hdr.chunkIdx & 0xffff, false);
  dv.setUint16(2, hdr.totalChunks & 0xffff, false);
  dv.setUint16(4, hdr.width & 0xffff, false);
  dv.setUint16(6, hdr.height & 0xffff, false);
  return out;
}

export function encodeScreenshotChunk(hdr: ScreenshotChunkHeader, pngSlice: Uint8Array): Uint8Array {
  const header = encodeScreenshotChunkHeader(hdr);
  const out = new Uint8Array(header.byteLength + pngSlice.byteLength);
  out.set(header, 0);
  out.set(pngSlice, header.byteLength);
  return out;
}

export function decodeScreenshotChunk(buf: Uint8Array): {
  header: ScreenshotChunkHeader;
  bytes: Uint8Array;
} {
  if (buf.byteLength < 1) {
    throw new Error("Empty screenshot chunk frame");
  }
  const idLen = buf[0]!;
  if (idLen === 0 || buf.byteLength < 1 + idLen + 8) {
    throw new Error("Truncated screenshot chunk header");
  }
  const reqId = utf8DecFatal.decode(buf.subarray(1, 1 + idLen));
  const dv = new DataView(buf.buffer, buf.byteOffset + 1 + idLen, 8);
  const chunkIdx = dv.getUint16(0, false);
  const totalChunks = dv.getUint16(2, false);
  if (totalChunks === 0 || chunkIdx >= totalChunks) {
    throw new Error("Invalid screenshot chunk bounds");
  }
  const width = dv.getUint16(4, false);
  const height = dv.getUint16(6, false);
  return {
    header: { reqId, chunkIdx, totalChunks, width, height },
    bytes: buf.subarray(1 + idLen + 8),
  };
}

const CLIPBOARD_IMAGE_ID_REGEX = /^[A-Za-z0-9_-]{1,64}$/;

export interface ClipboardImageChunkHeader {
  readonly id: string;
  readonly chunkIndex: number;
  readonly totalChunks: number;
}

export function encodeClipboardImageChunk(
  hdr: ClipboardImageChunkHeader,
  slice: Uint8Array,
): Uint8Array {
  if (!CLIPBOARD_IMAGE_ID_REGEX.test(hdr.id)) {
    throw new Error("Clipboard image id must match /^[A-Za-z0-9_-]{1,64}$/");
  }
  if (
    !Number.isInteger(hdr.totalChunks) ||
    hdr.totalChunks < 1 ||
    hdr.totalChunks > CLIPBOARD_IMAGE_MAX_CHUNKS
  ) {
    throw new Error(`Clipboard image totalChunks must be 1..=${CLIPBOARD_IMAGE_MAX_CHUNKS}`);
  }
  if (!Number.isInteger(hdr.chunkIndex) || hdr.chunkIndex < 0 || hdr.chunkIndex >= hdr.totalChunks) {
    throw new Error("Clipboard image chunkIndex out of bounds for totalChunks");
  }
  if (slice.byteLength < 1 || slice.byteLength > CLIPBOARD_IMAGE_SLICE_BYTES) {
    throw new Error(`Clipboard image slice must be 1..=${CLIPBOARD_IMAGE_SLICE_BYTES} bytes`);
  }
  const idBytes = utf8Enc.encode(hdr.id);
  const out = new Uint8Array(1 + idBytes.length + 4 + slice.byteLength);
  out[0] = idBytes.length;
  out.set(idBytes, 1);
  const dv = new DataView(out.buffer, 1 + idBytes.length, 4);
  dv.setUint16(0, hdr.chunkIndex, false);
  dv.setUint16(2, hdr.totalChunks, false);
  out.set(slice, 1 + idBytes.length + 4);
  return out;
}

export function decodeClipboardImageChunk(
  buf: Uint8Array,
): { header: ClipboardImageChunkHeader; data: Uint8Array } | null {
  if (buf.byteLength < 1) return null;
  const idLen = buf[0];
  if (idLen === undefined || idLen < 1 || idLen > 64) return null;
  if (buf.byteLength < 1 + idLen + 4 + 1) return null;
  let id: string;
  try {
    id = utf8DecFatal.decode(buf.subarray(1, 1 + idLen));
  } catch {
    return null;
  }
  if (id.length !== idLen || !CLIPBOARD_IMAGE_ID_REGEX.test(id)) return null;
  const dv = new DataView(buf.buffer, buf.byteOffset + 1 + idLen, 4);
  const chunkIndex = dv.getUint16(0, false);
  const totalChunks = dv.getUint16(2, false);
  if (totalChunks < 1 || totalChunks > CLIPBOARD_IMAGE_MAX_CHUNKS) return null;
  if (chunkIndex >= totalChunks) return null;
  const data = buf.subarray(1 + idLen + 4);
  if (data.byteLength < 1 || data.byteLength > CLIPBOARD_IMAGE_SLICE_BYTES) return null;
  return {
    header: { id, chunkIndex, totalChunks },
    data,
  };
}

export interface TerminalDataHeader {
  id: string;
}

export function encodeTerminalDataHeader(hdr: TerminalDataHeader): Uint8Array {
  const idBytes = utf8Enc.encode(hdr.id);
  if (idBytes.length === 0 || idBytes.length > 255) {
    throw new Error("Terminal data id length must be 1..=255 UTF-8 bytes");
  }
  const out = new Uint8Array(1 + idBytes.length);
  out[0] = idBytes.length;
  out.set(idBytes, 1);
  return out;
}

export function encodeTerminalData(hdr: TerminalDataHeader | string, bytes: Uint8Array): Uint8Array {
  const header = encodeTerminalDataHeader(typeof hdr === "string" ? { id: hdr } : hdr);
  const out = new Uint8Array(header.byteLength + bytes.byteLength);
  out.set(header, 0);
  out.set(bytes, header.byteLength);
  return out;
}

export function decodeTerminalData(buf: Uint8Array): {
  header: TerminalDataHeader;
  bytes: Uint8Array;
} {
  if (buf.byteLength < 1) {
    throw new Error("Empty terminal data frame");
  }
  const idLen = buf[0]!;
  if (idLen === 0 || buf.byteLength < 1 + idLen) {
    throw new Error("Truncated terminal data header");
  }
  const id = utf8DecFatal.decode(buf.subarray(1, 1 + idLen));
  return {
    header: { id },
    bytes: buf.subarray(1 + idLen),
  };
}
