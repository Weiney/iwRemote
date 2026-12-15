import {
  randomId,
  type AppLaunchResult,
  type ControlMsg,
  type RemoteAppInfo,
} from "@iwr/protocol";

export const APP_LIST_TIMEOUT_MS = 15_000;
export const APP_LAUNCH_TIMEOUT_MS = 15_000;

export interface PendingAppList {
  readonly resolve: (apps: RemoteAppInfo[]) => void;
  readonly reject: (err: Error) => void;
  readonly timer: ReturnType<typeof setTimeout>;
}

export interface PendingAppLaunch {
  readonly resolve: (res: AppLaunchResult) => void;
  readonly reject: (err: Error) => void;
  readonly timer: ReturnType<typeof setTimeout>;
}

export interface AppLauncherTransport<T> {
  readonly isConnected: boolean;
  readonly hasControlPermission: boolean;
  readonly appLauncherSupported: boolean | undefined;
  readonly pending: Map<string, T>;
  readonly sendControl: (msg: ControlMsg) => void;
}

export function requestAppList(
  transport: AppLauncherTransport<PendingAppList>,
): Promise<RemoteAppInfo[]> {
  if (!transport.isConnected || !transport.hasControlPermission) {
    return Promise.reject(new Error("Control permission required"));
  }
  if (transport.appLauncherSupported === false) {
    return Promise.resolve([]);
  }
  const reqId = randomId(8);
  return new Promise<RemoteAppInfo[]>((resolve, reject) => {
    const timer = setTimeout(() => {
      transport.pending.delete(reqId);
      reject(new Error("app-list timed out"));
    }, APP_LIST_TIMEOUT_MS);
    transport.pending.set(reqId, { resolve, reject, timer });
    transport.sendControl({ t: "app-list", reqId });
  });
}

export function handleAppListResult(
  pending: Map<string, PendingAppList>,
  msg: Extract<ControlMsg, { t: "app-list-result" }>,
): void {
  const entry = pending.get(msg.reqId);
  if (!entry) return;
  clearTimeout(entry.timer);
  pending.delete(msg.reqId);
  if (msg.apps !== undefined && msg.error === undefined) {
    entry.resolve(msg.apps);
  } else {
    entry.reject(new Error(msg.error ?? "app-list failed"));
  }
}

export function requestAppLaunch(
  transport: AppLauncherTransport<PendingAppLaunch>,
  appId: string,
): Promise<AppLaunchResult> {
  if (!transport.isConnected) {
    return Promise.reject(new Error("Session is not connected"));
  }
  if (!transport.hasControlPermission) {
    return Promise.reject(new Error("Control permission required"));
  }
  if (transport.appLauncherSupported === false) {
    return Promise.resolve({ ok: false, error: "unsupported" });
  }
  if (typeof appId !== "string" || appId.length === 0 || appId.length > 512) {
    return Promise.reject(new Error("Invalid appId"));
  }
  const reqId = randomId(8);
  return new Promise<AppLaunchResult>((resolve, reject) => {
    const timer = setTimeout(() => {
      transport.pending.delete(reqId);
      reject(new Error("app-launch timed out"));
    }, APP_LAUNCH_TIMEOUT_MS);
    transport.pending.set(reqId, { resolve, reject, timer });
    transport.sendControl({ t: "app-launch", reqId, appId });
  });
}

export function handleAppLaunchResult(
  pending: Map<string, PendingAppLaunch>,
  msg: Extract<ControlMsg, { t: "app-launch-result" }>,
): void {
  const entry = pending.get(msg.reqId);
  if (!entry) return;
  clearTimeout(entry.timer);
  pending.delete(msg.reqId);
  entry.resolve({
    ok: msg.ok,
    ...(msg.windowId !== undefined ? { windowId: msg.windowId } : {}),
    ...(msg.error !== undefined ? { error: msg.error } : {}),
  });
}

export function rejectPendingAppRequests(
  pendingLists: Map<string, PendingAppList>,
  pendingLaunches: Map<string, PendingAppLaunch>,
  reason: string,
): void {
  for (const [, entry] of pendingLists) {
    clearTimeout(entry.timer);
    entry.reject(new Error(`Session closed: ${reason}`));
  }
  pendingLists.clear();

  for (const [, entry] of pendingLaunches) {
    clearTimeout(entry.timer);
    entry.reject(new Error(`Session closed: ${reason}`));
  }
  pendingLaunches.clear();
}
