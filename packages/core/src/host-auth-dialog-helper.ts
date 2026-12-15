import type {
  HostAuthDialogActionResultMsg,
  HostAuthDialogActionResultPayload,
  HostAuthDialogStateMsg,
  HostAuthDialogStatePayload,
  Permissions,
  SessionMode,
} from "@iwr/protocol";

export interface PendingAuthDialogAction {
  readonly resolve: (res: HostAuthDialogActionResultPayload) => void;
  readonly reject: (err: Error) => void;
  readonly timer: ReturnType<typeof setTimeout>;
}

export function canPerformHostAuthDialogAction(
  mode: SessionMode,
  permissions: Permissions | undefined,
): boolean {
  if (!permissions) return false;
  switch (mode) {
    case "control":
      return permissions.control || permissions.terminal;
    case "terminal":
      return permissions.terminal;
    case "view":
    case "file":
      return false;
  }
}

export function mergeHostAuthDialogState(
  prev: HostAuthDialogStatePayload,
  msg: HostAuthDialogStateMsg,
): HostAuthDialogStatePayload {
  if (!msg.active) {
    return {
      active: false,
      canInteract: msg.canInteract,
      ...(msg.screenRecordingPermitted !== undefined
        ? { screenRecordingPermitted: msg.screenRecordingPermitted }
        : {}),
    };
  }
  const sameActiveDialog =
    prev.active &&
    prev.dialogId !== undefined &&
    msg.dialogId !== undefined &&
    prev.dialogId === msg.dialogId;
  const cachedImage =
    msg.imageJpegBase64 === undefined && sameActiveDialog ? prev.imageJpegBase64 : msg.imageJpegBase64;
  const screenRecordingPermitted =
    msg.screenRecordingPermitted !== undefined
      ? msg.screenRecordingPermitted
      : sameActiveDialog
        ? prev.screenRecordingPermitted
        : undefined;
  return {
    active: true,
    canInteract: msg.canInteract,
    ...(msg.dialogId !== undefined ? { dialogId: msg.dialogId } : {}),
    ...(msg.owner !== undefined ? { owner: msg.owner } : {}),
    ...(msg.width !== undefined ? { width: msg.width } : {}),
    ...(msg.height !== undefined ? { height: msg.height } : {}),
    ...(cachedImage !== undefined ? { imageJpegBase64: cachedImage } : {}),
    ...(screenRecordingPermitted !== undefined ? { screenRecordingPermitted } : {}),
  };
}

export function buildHostAuthDialogActionResult(
  msg: HostAuthDialogActionResultMsg,
): HostAuthDialogActionResultPayload {
  return {
    reqId: msg.reqId,
    ok: msg.ok,
    active: msg.active,
    ...(msg.error !== undefined ? { error: msg.error } : {}),
  };
}
