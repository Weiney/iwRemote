import { useCallback, useEffect, useRef, useState } from "react";
import type {
  HapticFeedbackKind,
  IControllerPeer,
  RemoteAppInfo,
  RemoteWindowInfo,
  WindowWorkbenchAction,
} from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { loadPinnedAppIds, savePinnedAppIds } from "./virtualDisplayPrefs";

const ACTION_REFRESH_DELAY_MS = 150;

export interface UseWorkbenchDataOptions {
  readonly open: boolean;
  readonly peer: IControllerPeer | null;
  readonly initialWindows?: readonly RemoteWindowInfo[];
  readonly onHaptic?: (kind: HapticFeedbackKind) => void;
  readonly onWindowSummoned?: () => void;
  readonly onActionExecuted?: (action: WindowWorkbenchAction) => void;
  readonly onClose: () => void;
}

export function useWorkbenchData({
  open,
  peer,
  initialWindows,
  onHaptic,
  onWindowSummoned,
  onActionExecuted,
  onClose,
}: UseWorkbenchDataOptions) {
  const t = useT();
  const [windows, setWindows] = useState<RemoteWindowInfo[]>([]);
  const [apps, setApps] = useState<RemoteAppInfo[]>([]);
  const [loadingWin, setLoadingWin] = useState(false);
  const [loadingApps, setLoadingApps] = useState(false);
  const [appsLoadedOnce, setAppsLoadedOnce] = useState(false);
  const [launchingAppId, setLaunchingAppId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const hostFingerprint = peer?.hostInfo?.fingerprint ?? "default";
  const [pinnedIds, setPinnedIds] = useState<string[]>(() => loadPinnedAppIds(hostFingerprint));

  const refreshTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const winSeqRef = useRef(0);
  const appSeqRef = useRef(0);
  const mountedRef = useRef(true);

  const supportsApps = Boolean(peer?.hostInfo?.capabilities?.appLauncher) || apps.length > 0;

  useEffect(() => {
    setPinnedIds(loadPinnedAppIds(hostFingerprint));
  }, [hostFingerprint]);

  const clearRefreshTimer = useCallback(() => {
    if (refreshTimerRef.current !== null) {
      clearTimeout(refreshTimerRef.current);
      refreshTimerRef.current = null;
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      winSeqRef.current += 1;
      appSeqRef.current += 1;
      clearRefreshTimer();
    };
  }, [clearRefreshTimer]);

  const refreshWindows = useCallback(async () => {
    if (!peer || peer.state === "closed") return;
    const seq = ++winSeqRef.current;
    setLoadingWin(true);
    setError(null);
    try {
      const list = await peer.listWindows();
      if (!mountedRef.current || winSeqRef.current !== seq) return;
      setWindows(list);
    } catch (err) {
      if (!mountedRef.current || winSeqRef.current !== seq) return;
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (mountedRef.current && winSeqRef.current === seq) setLoadingWin(false);
    }
  }, [peer]);

  const refreshApps = useCallback(async () => {
    if (!peer || peer.state === "closed" || typeof peer.listApps !== "function") return;
    const seq = ++appSeqRef.current;
    setLoadingApps(true);
    setError(null);
    try {
      const list = await peer.listApps();
      if (!mountedRef.current || appSeqRef.current !== seq) return;
      setApps(list);
      setAppsLoadedOnce(true);
      setError(null);
    } catch (err) {
      if (mountedRef.current && appSeqRef.current === seq) {
        setAppsLoadedOnce(true);
        const msg = err instanceof Error ? err.message : String(err);
        if (!/unsupported/i.test(msg)) setError(msg);
      }
    } finally {
      if (mountedRef.current && appSeqRef.current === seq) setLoadingApps(false);
    }
  }, [peer]);

  useEffect(() => {
    if (initialWindows && initialWindows.length > 0) setWindows([...initialWindows]);
  }, [initialWindows]);

  useEffect(() => {
    if (open && peer && peer.state !== "closed") {
      void refreshWindows();
      if (peer.hostInfo?.capabilities?.appLauncher && !appsLoadedOnce) void refreshApps();
    } else {
      winSeqRef.current += 1;
      appSeqRef.current += 1;
      clearRefreshTimer();
      setLoadingWin(false);
      setLoadingApps(false);
      setLaunchingAppId(null);
      if (!open) setAppsLoadedOnce(false);
    }
  }, [appsLoadedOnce, clearRefreshTimer, open, peer, peer?.state, refreshApps, refreshWindows]);

  const runAction = (win: RemoteWindowInfo, action: WindowWorkbenchAction) => {
    if (!peer || peer.state === "closed") return;
    peer.windowAction(win.id, action);
    onActionExecuted?.(action);
    if (action === "focus" || action === "snug-fit") {
      onHaptic?.("medium");
      clearRefreshTimer();
      onWindowSummoned?.();
      onClose();
      return;
    }
    clearRefreshTimer();
    refreshTimerRef.current = setTimeout(() => {
      refreshTimerRef.current = null;
      void refreshWindows();
    }, ACTION_REFRESH_DELAY_MS);
  };

  const handleLaunchApp = async (app: RemoteAppInfo) => {
    if (!peer || peer.state === "closed" || typeof peer.launchApp !== "function") return;
    setLaunchingAppId(app.id);
    setError(null);
    try {
      const res = await peer.launchApp(app.id);
      if (!mountedRef.current) return;
      if (res.ok) {
        onHaptic?.("medium");
        onWindowSummoned?.();
        onClose();
      } else {
        setError(t("viewer.workbench.launchFailed", { error: res.error ?? "unknown" }));
      }
    } catch (err) {
      if (!mountedRef.current) return;
      setError(t("viewer.workbench.launchFailed", { error: err instanceof Error ? err.message : String(err) }));
    } finally {
      if (mountedRef.current) setLaunchingAppId(null);
    }
  };

  const togglePin = (appId: string) => {
    setPinnedIds((prev) => {
      const next = prev.includes(appId) ? prev.filter((id) => id !== appId) : [...prev, appId];
      savePinnedAppIds(hostFingerprint, next);
      return next;
    });
  };

  return {
    windows,
    apps,
    supportsApps,
    appsLoadedOnce,
    loadingWin,
    loadingApps,
    launchingAppId,
    error,
    pinnedIds,
    refreshWindows,
    refreshApps,
    runAction,
    handleLaunchApp,
    togglePin,
  };
}
