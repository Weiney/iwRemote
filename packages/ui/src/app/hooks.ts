import { createContext, useCallback, useContext, useEffect, useMemo, useReducer, useState } from "react";
import {
  normalizeFingerprint,
  type ActiveHostSession,
  type AddressBookEntry,
  type HostListenStatus,
  type LanPeer,
  type RecentEntry,
  type SessionMode,
  type Settings,
  type ThemeSetting,
  type Unsubscribe,
} from "@iwr/protocol";
import { useAdapter } from "../shared/context";
import {
  checkLoopGuardBlock,
  getInboundDesktopControllerFingerprints,
  getPeerLoopGuardStatus,
  type LoopGuardBlockReason,
} from "./loopGuard";

/** Value loaded once, then kept fresh by a subscription (a pushed value wins over a late load). */
export function useLive<T>(
  load: (() => Promise<T>) | null,
  subscribe: ((cb: (v: T) => void) => Unsubscribe) | null,
): T | undefined {
  const [value, setValue] = useState<T>();
  useEffect(() => {
    if (!load || !subscribe) return;
    let alive = true;
    let pushed = false;
    const off = subscribe((v) => {
      pushed = true;
      if (alive) setValue(v);
    });
    load().then(
      (v) => {
        if (alive && !pushed) setValue(v);
      },
      () => {},
    );
    return () => {
      alive = false;
      off();
    };
  }, [load, subscribe]);
  return value;
}

export function useHostListenStatus(): HostListenStatus | undefined {
  const adapter = useAdapter();
  const hasListen = Boolean(adapter.getHostListenStatus && adapter.onHostListenStatus);
  const load = useCallback(() => adapter.getHostListenStatus!(), [adapter]);
  const sub = useCallback((cb: (s: HostListenStatus) => void) => adapter.onHostListenStatus!(cb), [adapter]);
  return useLive(hasListen ? load : null, hasListen ? sub : null);
}

export function useActiveHostSessions(): ActiveHostSession[] {
  const adapter = useAdapter();
  const host = adapter.host;
  const load = useCallback(async () => (host ? host.listSessions() : []), [host]);
  const sub = useCallback(
    (cb: (sessions: ActiveHostSession[]) => void) => (host ? host.onSessions(cb) : () => {}),
    [host],
  );
  return useLive(host ? load : null, host ? sub : null) ?? [];
}

export function useLoopGuard(): {
  localHostFingerprint: string | undefined;
  inboundDesktopControllers: ReadonlySet<string>;
  getBlockReason: (targetFingerprint: string | null | undefined, mode: SessionMode) => LoopGuardBlockReason | null;
  getPeerGuardStatus: (targetFingerprint: string | null | undefined) => LoopGuardBlockReason | null;
} {
  const adapter = useAdapter();
  const listenStatus = useHostListenStatus();
  const hostSessions = useActiveHostSessions();
  const localHostFingerprint =
    normalizeFingerprint(listenStatus?.fingerprint) ??
    normalizeFingerprint(adapter.getClientIdentity().hostFingerprint);
  const inboundDesktopControllers = useMemo(
    () => getInboundDesktopControllerFingerprints(hostSessions),
    [hostSessions],
  );
  const getBlockReason = useCallback(
    (targetFingerprint: string | null | undefined, mode: SessionMode) =>
      checkLoopGuardBlock({
        targetFingerprint,
        mode,
        localHostFingerprint,
        inboundDesktopControllers,
      }),
    [localHostFingerprint, inboundDesktopControllers],
  );
  const getPeerGuardStatus = useCallback(
    (targetFingerprint: string | null | undefined) =>
      getPeerLoopGuardStatus({
        targetFingerprint,
        localHostFingerprint,
        inboundDesktopControllers,
      }),
    [localHostFingerprint, inboundDesktopControllers],
  );
  return {
    localHostFingerprint,
    inboundDesktopControllers,
    getBlockReason,
    getPeerGuardStatus,
  };
}

export function useLanPeers(): { peers: LanPeer[]; probing: boolean; probe: () => Promise<void> } {
  const adapter = useAdapter();
  const [peers, setPeers] = useState<LanPeer[]>([]);
  const [probing, setProbing] = useState(false);

  useEffect(() => {
    if (!adapter.listLanPeers) {
      setPeers([]);
      return;
    }
    let alive = true;
    let pushed = false;
    const off = adapter.onLanPeers?.((next) => {
      pushed = true;
      if (alive) setPeers(next);
    });
    adapter.listLanPeers().then(
      (initial) => {
        if (alive && !pushed) setPeers(initial);
      },
      () => {},
    );
    return () => {
      alive = false;
      off?.();
    };
  }, [adapter]);

  const probe = useCallback(async () => {
    setProbing(true);
    try {
      await adapter.probeLanPeers?.();
      if (adapter.listLanPeers) {
        setPeers(await adapter.listLanPeers());
      }
    } catch {
      // Ignore probe failure on unsupported environments
    } finally {
      setProbing(false);
    }
  }, [adapter]);

  return { peers, probing, probe };
}

export function useRecents(): [RecentEntry[], () => Promise<void>] {
  const adapter = useAdapter();
  const [list, setList] = useState<RecentEntry[]>([]);
  const reload = useCallback(async () => {
    try {
      setList(await adapter.listRecents());
    } catch {
      // Ignore transient read errors
    }
  }, [adapter]);

  useEffect(() => {
    let alive = true;
    let pushed = false;
    const off = adapter.onRecents?.((entries) => {
      pushed = true;
      if (alive) setList(entries);
    });
    adapter.listRecents().then(
      (entries) => {
        if (alive && !pushed) setList(entries);
      },
      () => {},
    );
    const onFocus = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      adapter.listRecents().then(
        (entries) => {
          if (alive) setList(entries);
        },
        () => {},
      );
    };
    window.addEventListener("focus", onFocus);
    return () => {
      alive = false;
      off?.();
      window.removeEventListener("focus", onFocus);
    };
  }, [adapter]);

  return [list, reload];
}

export function useAddressBook(): [AddressBookEntry[], () => Promise<void>] {
  const adapter = useAdapter();
  const [list, setList] = useState<AddressBookEntry[]>([]);
  const reload = useCallback(async () => {
    try {
      setList(await adapter.listAddressBook());
    } catch {
      // Ignore transient read errors
    }
  }, [adapter]);

  useEffect(() => {
    let alive = true;
    let pushed = false;
    const off = adapter.onAddressBook?.((entries) => {
      pushed = true;
      if (alive) setList(entries);
    });
    adapter.listAddressBook().then(
      (entries) => {
        if (alive && !pushed) setList(entries);
      },
      () => {},
    );
    const onFocus = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      adapter.listAddressBook().then(
        (entries) => {
          if (alive) setList(entries);
        },
        () => {},
      );
    };
    window.addEventListener("focus", onFocus);
    return () => {
      alive = false;
      off?.();
      window.removeEventListener("focus", onFocus);
    };
  }, [adapter]);

  return [list, reload];
}

/** Resolves "system" theme live against prefers-color-scheme media query changes. */
export function useResolvedTheme(theme: ThemeSetting | undefined): "light" | "dark" {
  const [systemDark, setSystemDark] = useState<boolean>(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
    return Boolean(window.matchMedia("(prefers-color-scheme: dark)")?.matches);
  });

  useEffect(() => {
    if (theme !== "system") return;
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    if (!mq) return;
    setSystemDark(Boolean(mq.matches));
    const onChange = (e: MediaQueryListEvent) => setSystemDark(Boolean(e.matches));
    if (typeof mq.addEventListener === "function") {
      mq.addEventListener("change", onChange);
      return () => mq.removeEventListener("change", onChange);
    }
    if (typeof mq.addListener === "function") {
      mq.addListener(onChange);
      return () => mq.removeListener(onChange);
    }
    return undefined;
  }, [theme]);

  if (theme === "dark") return "dark";
  if (theme === "light") return "light";
  return systemDark ? "dark" : "light";
}

/** Re-renders every `ms` while `active`; returns the current time. */
export function useNow(active: boolean, ms = 1000): number {
  const [, tick] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    if (!active) return;
    const iv = setInterval(tick, ms);
    return () => clearInterval(iv);
  }, [active, ms]);
  return Date.now();
}

/** Shows a "copied" state for a moment after copying through the platform clipboard. */
export function useCopy(): [string | null, (key: string, text: string) => void] {
  const adapter = useAdapter();
  const [copied, setCopied] = useState<string | null>(null);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(null), 1500);
    return () => clearTimeout(t);
  }, [copied]);
  const copy = useCallback(
    (key: string, text: string) => {
      adapter.writeClipboard(text).then(() => setCopied(key), () => {});
    },
    [adapter],
  );
  return [copied, copy];
}

export interface SettingsContextValue {
  settings: Settings;
  update(patch: Partial<Settings>): Promise<void>;
}

export const SettingsContext = createContext<SettingsContextValue | null>(null);

export function useSettings(): SettingsContextValue {
  const v = useContext(SettingsContext);
  if (!v) throw new Error("SettingsContext missing");
  return v;
}
