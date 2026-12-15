import { HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN } from "./constants.js";
import type {
  HostAuthDialogActionMsg,
  HostAuthDialogActionResultMsg,
  HostAuthDialogKey,
  HostAuthDialogOp,
  HostAuthDialogStateMsg,
} from "./datachannel.js";

type Obj = Record<string, unknown>;

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const isBool = (v: unknown): v is boolean => typeof v === "boolean";
const isNum = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const isInt = (v: unknown): v is number => isNum(v) && Number.isInteger(v);
const isStr = (v: unknown, max: number): v is string => typeof v === "string" && v.length <= max;
const oneOf = <T extends string>(v: unknown, values: readonly T[]): v is T =>
  typeof v === "string" && (values as readonly string[]).includes(v);

const DIALOG_KEYS: readonly HostAuthDialogKey[] = [
  "enter",
  "escape",
  "tab",
  "backspace",
  "space",
] as const;

function parseDialogId(raw: unknown): number | undefined | null {
  if (raw === undefined || raw === null) return undefined;
  if (!isInt(raw) || raw < 0 || raw > 0xffff_ffff) return null;
  return raw;
}

export function parseHostAuthDialogOp(v: unknown): HostAuthDialogOp | null {
  if (!isObj(v) || typeof v.kind !== "string") return null;
  switch (v.kind) {
    case "click": {
      if (!isNum(v.nx) || v.nx < 0 || v.nx > 1 || !isNum(v.ny) || v.ny < 0 || v.ny > 1) {
        return null;
      }
      return { kind: "click", nx: v.nx, ny: v.ny };
    }
    case "submitText": {
      if (typeof v.text !== "string" || v.text.length < 1 || v.text.length > 256) {
        return null;
      }
      if (v.pressEnter !== undefined && !isBool(v.pressEnter)) {
        return null;
      }
      return v.pressEnter !== undefined
        ? { kind: "submitText", text: v.text, pressEnter: v.pressEnter }
        : { kind: "submitText", text: v.text };
    }
    case "key": {
      if (!oneOf(v.key, DIALOG_KEYS)) return null;
      return { kind: "key", key: v.key };
    }
    default:
      return null;
  }
}

export function parseHostAuthDialogState(v: Obj): HostAuthDialogStateMsg | null {
  if (!isBool(v.active) || !isBool(v.canInteract)) return null;

  const dialogId = parseDialogId(v.dialogId);
  if (dialogId === null) return null;

  let owner: string | undefined;
  if (v.owner !== undefined && v.owner !== null) {
    if (!isStr(v.owner, 128)) return null;
    owner = v.owner;
  }

  let width: number | undefined;
  if (v.width !== undefined && v.width !== null) {
    if (!isInt(v.width) || v.width < 1 || v.width > 16384) return null;
    width = v.width;
  }

  let height: number | undefined;
  if (v.height !== undefined && v.height !== null) {
    if (!isInt(v.height) || v.height < 1 || v.height > 16384) return null;
    height = v.height;
  }

  let imageJpegBase64: string | undefined;
  if (v.imageJpegBase64 !== undefined && v.imageJpegBase64 !== null) {
    if (
      typeof v.imageJpegBase64 !== "string" ||
      v.imageJpegBase64.length === 0 ||
      v.imageJpegBase64.length > HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN
    ) {
      return null;
    }
    imageJpegBase64 = v.imageJpegBase64;
  }

  let screenRecordingPermitted: boolean | undefined;
  if (v.screenRecordingPermitted !== undefined && v.screenRecordingPermitted !== null) {
    if (!isBool(v.screenRecordingPermitted)) return null;
    screenRecordingPermitted = v.screenRecordingPermitted;
  }

  return {
    t: "host-auth-dialog-state",
    active: v.active,
    canInteract: v.canInteract,
    ...(dialogId !== undefined ? { dialogId } : {}),
    ...(owner !== undefined ? { owner } : {}),
    ...(width !== undefined ? { width } : {}),
    ...(height !== undefined ? { height } : {}),
    ...(imageJpegBase64 !== undefined ? { imageJpegBase64 } : {}),
    ...(screenRecordingPermitted !== undefined ? { screenRecordingPermitted } : {}),
  };
}

export function parseHostAuthDialogAction(v: Obj): HostAuthDialogActionMsg | null {
  if (!isStr(v.reqId, 128) || v.reqId.length === 0) return null;
  const dialogId = parseDialogId(v.dialogId);
  if (dialogId === null) return null;
  const op = parseHostAuthDialogOp(v.op);
  if (!op) return null;
  return {
    t: "host-auth-dialog-action",
    reqId: v.reqId,
    op,
    ...(dialogId !== undefined ? { dialogId } : {}),
  };
}

export function parseHostAuthDialogActionResult(v: Obj): HostAuthDialogActionResultMsg | null {
  if (!isStr(v.reqId, 128) || v.reqId.length === 0 || !isBool(v.ok) || !isBool(v.active)) {
    return null;
  }
  let error: string | undefined;
  if (v.error !== undefined && v.error !== null) {
    if (!isStr(v.error, 1024)) return null;
    error = v.error;
  }
  return {
    t: "host-auth-dialog-action-result",
    reqId: v.reqId,
    ok: v.ok,
    active: v.active,
    ...(error !== undefined ? { error } : {}),
  };
}
