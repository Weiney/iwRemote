import type {
  ControlMsg,
  RemoteAppInfo,
  RemoteAppSource,
  RemoteWindowInfo,
} from "./datachannel.js";

type Obj = Record<string, unknown>;

const MAX_ICON_DATA_URL_LEN = 65_536;
const MAX_APPS_PER_LIST = 1024;
const ICON_DATA_URL_REGEX = /^data:image\/(?:png|jpeg|webp);base64,[A-Za-z0-9+/]+={0,2}$/;
const APP_SOURCES: readonly RemoteAppSource[] = ["system", "start-menu"] as const;

const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
const isBool = (v: unknown): v is boolean => typeof v === "boolean";
const isStr = (v: unknown, max: number): v is string => typeof v === "string" && v.length <= max;
const oneOf = <T extends string>(v: unknown, values: readonly T[]): v is T =>
  typeof v === "string" && (values as readonly string[]).includes(v);

export function isIconDataUrl(v: unknown): v is string {
  return typeof v === "string" && v.length <= MAX_ICON_DATA_URL_LEN && ICON_DATA_URL_REGEX.test(v);
}

export function parseRemoteWindowInfo(w: unknown): RemoteWindowInfo | null {
  if (
    !isObj(w) ||
    typeof w.id !== "string" ||
    w.id.length === 0 ||
    w.id.length > 256 ||
    typeof w.title !== "string" ||
    typeof w.appName !== "string" ||
    !isBool(w.minimized)
  ) {
    return null;
  }

  let iconDataUrl: string | undefined;
  if (w.iconDataUrl !== undefined && w.iconDataUrl !== null) {
    if (!isIconDataUrl(w.iconDataUrl)) return null;
    iconDataUrl = w.iconDataUrl;
  }

  let canRestore: boolean | undefined;
  if (w.canRestore !== undefined && w.canRestore !== null) {
    if (!isBool(w.canRestore)) return null;
    canRestore = w.canRestore;
  }

  let executable: string | undefined;
  if (w.executable !== undefined && w.executable !== null) {
    if (typeof w.executable !== "string") return null;
    executable = w.executable.slice(0, 512);
  }

  return {
    id: w.id,
    title: w.title.slice(0, 512),
    appName: w.appName.slice(0, 256),
    minimized: w.minimized,
    ...(typeof w.onActiveDisplay === "boolean" ? { onActiveDisplay: w.onActiveDisplay } : {}),
    ...(iconDataUrl !== undefined ? { iconDataUrl } : {}),
    ...(canRestore !== undefined ? { canRestore } : {}),
    ...(executable !== undefined ? { executable } : {}),
  };
}

export function parseRemoteAppInfo(a: unknown): RemoteAppInfo | null {
  if (
    !isObj(a) ||
    typeof a.id !== "string" ||
    a.id.length === 0 ||
    a.id.length > 512 ||
    typeof a.name !== "string" ||
    a.name.length === 0
  ) {
    return null;
  }

  let iconDataUrl: string | undefined;
  if (a.iconDataUrl !== undefined && a.iconDataUrl !== null) {
    if (!isIconDataUrl(a.iconDataUrl)) return null;
    iconDataUrl = a.iconDataUrl;
  }

  let source: RemoteAppSource | undefined;
  if (a.source !== undefined && a.source !== null) {
    if (!oneOf(a.source, APP_SOURCES)) return null;
    source = a.source;
  }

  return {
    id: a.id,
    name: a.name.slice(0, 256),
    ...(iconDataUrl !== undefined ? { iconDataUrl } : {}),
    ...(source !== undefined ? { source } : {}),
  };
}

export function parseAppListResult(
  v: Obj,
): Extract<ControlMsg, { t: "app-list-result" }> | null {
  if (!isStr(v.reqId, 64) || v.reqId.length === 0) return null;

  let apps: RemoteAppInfo[] | undefined;
  if (v.apps !== undefined && v.apps !== null) {
    if (!Array.isArray(v.apps)) return null;
    apps = [];
    for (const rawApp of v.apps.slice(0, MAX_APPS_PER_LIST)) {
      const parsed = parseRemoteAppInfo(rawApp);
      if (!parsed) return null;
      apps.push(parsed);
    }
  }

  let error: string | undefined;
  if (v.error !== undefined && v.error !== null) {
    if (!isStr(v.error, 1024)) return null;
    error = v.error;
  }

  if (apps === undefined && error === undefined) return null;

  return {
    t: "app-list-result",
    reqId: v.reqId,
    ...(apps !== undefined ? { apps } : {}),
    ...(error !== undefined ? { error } : {}),
  };
}

export function parseAppLaunchResult(
  v: Obj,
): Extract<ControlMsg, { t: "app-launch-result" }> | null {
  if (
    !isStr(v.reqId, 64) ||
    v.reqId.length === 0 ||
    !isStr(v.appId, 512) ||
    v.appId.length === 0 ||
    !isBool(v.ok)
  ) {
    return null;
  }

  let windowId: string | undefined;
  if (v.windowId !== undefined && v.windowId !== null) {
    if (!isStr(v.windowId, 256) || v.windowId.length === 0) return null;
    windowId = v.windowId;
  }

  let error: string | undefined;
  if (v.error !== undefined && v.error !== null) {
    if (!isStr(v.error, 1024)) return null;
    error = v.error;
  }

  return {
    t: "app-launch-result",
    reqId: v.reqId,
    appId: v.appId,
    ok: v.ok,
    ...(windowId !== undefined ? { windowId } : {}),
    ...(error !== undefined ? { error } : {}),
  };
}
