import { useMemo, useSyncExternalStore } from "react";
import { parseConnectLink, type ConnectLinkData } from "@iwr/protocol";

export type Route =
  | { name: "home"; connect?: ConnectLinkData; rawHash?: string }
  | { name: "devices" }
  | { name: "settings" }
  | { name: "tray" }
  | { name: "view"; sessionId: string }
  | { name: "approve"; sessionId: string }
  | { name: "control-bar" };

export type ShellRoute = Extract<Route, { name: "home" | "devices" | "settings" }>["name"];

export function parseHash(hash: string): Route {
  const clean = hash.replace(/^#/, "").split("?")[0] ?? "";
  const path = clean.replace(/^\/+/, "");
  const [head = "", arg] = path.split("/");
  const id = arg ? safeDecode(arg) : "";
  switch (head) {
    case "connect": {
      const normalized = hash.startsWith("#") ? hash : `#${hash}`;
      const connect = parseConnectLink(normalized) ?? undefined;
      return { name: "home", connect, rawHash: normalized };
    }
    case "devices":
      return { name: "devices" };
    case "settings":
      return { name: "settings" };
    case "tray":
      return { name: "tray" };
    case "control-bar":
      return { name: "control-bar" };
    case "view":
      return id ? { name: "view", sessionId: id } : { name: "home" };
    case "approve":
      return id ? { name: "approve", sessionId: id } : { name: "home" };
    default:
      return { name: "home" };
  }
}

function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

function subscribe(cb: () => void) {
  window.addEventListener("hashchange", cb);
  return () => window.removeEventListener("hashchange", cb);
}

export function useHashRoute(): Route {
  const hash = useSyncExternalStore(subscribe, () => window.location.hash);
  return useMemo(() => parseHash(hash), [hash]);
}
