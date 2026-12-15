import { useCallback, useEffect, useRef, useState } from "react";
import type { HapticFeedbackKind, IControllerPeer, RemoteWindowInfo, WindowWorkbenchAction } from "@iwr/protocol";
import { shouldShowSummonCard } from "./VirtualWindowSummonCard";

const SETTLE_RECHECK_DELAY_MS = 400;
const ACTION_RECHECK_DELAY_MS = 180;

export interface UseSnugVirtualConsoleOptions {
  readonly enabled: boolean;
  readonly peer: IControllerPeer | null;
  readonly displayKey: string;
  readonly workbenchOpen: boolean;
  readonly otherOverlayBlocking: boolean;
  readonly onAutoOpenWorkbench: () => void;
  readonly onNotifyWindowSwitch?: (win: RemoteWindowInfo) => void;
  readonly onHaptic?: (kind: HapticFeedbackKind) => void;
}

export interface SnugVirtualConsoleHandle {
  readonly windows: RemoteWindowInfo[];
  readonly activeWindowLabel: string | null;
  readonly isEmptyVirtualDisplay: boolean;
  readonly refreshWindows: () => Promise<RemoteWindowInfo[]>;
  readonly dismissEmptyDesktop: () => void;
  readonly markWindowSummoned: () => void;
  readonly scheduleActionRefresh: (action?: WindowWorkbenchAction) => void;
  readonly cycleWindow: (dir: 1 | -1) => void;
}

export function useSnugVirtualConsole({
  enabled,
  peer,
  displayKey,
  workbenchOpen,
  otherOverlayBlocking,
  onAutoOpenWorkbench,
  onNotifyWindowSwitch,
  onHaptic,
}: UseSnugVirtualConsoleOptions): SnugVirtualConsoleHandle {
  const [windows, setWindows] = useState<RemoteWindowInfo[]>([]);
  const [resolvedKey, setResolvedKey] = useState<string | null>(null);
  const [dismissedKey, setDismissedKey] = useState<string | null>(null);
  const fetchEpochRef = useRef(0);
  const actionTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const summonHoldUntilRef = useRef(0);
  const onAutoOpenRef = useRef(onAutoOpenWorkbench);
  onAutoOpenRef.current = onAutoOpenWorkbench;
  const onNotifyRef = useRef(onNotifyWindowSwitch);
  onNotifyRef.current = onNotifyWindowSwitch;
  const onHapticRef = useRef(onHaptic);
  onHapticRef.current = onHaptic;

  const clearActionTimer = useCallback(() => {
    if (actionTimerRef.current !== null) {
      clearTimeout(actionTimerRef.current);
      actionTimerRef.current = null;
    }
  }, []);

  const refreshWindows = useCallback(async (): Promise<RemoteWindowInfo[]> => {
    if (!peer || peer.state === "closed") return [];
    const reqId = ++fetchEpochRef.current;
    try {
      const list = await peer.listWindows();
      if (fetchEpochRef.current === reqId) {
        setWindows(list);
        setResolvedKey(displayKey);
      }
      return list;
    } catch {
      if (fetchEpochRef.current === reqId) {
        setResolvedKey(null);
      }
      return [];
    }
  }, [displayKey, peer]);

  useEffect(() => {
    fetchEpochRef.current += 1;
    clearActionTimer();
    if (!enabled || !peer || peer.state === "closed") {
      setResolvedKey(null);
      setDismissedKey(null);
      setWindows([]);
      return;
    }

    let cancelled = false;
    const runQuery = async () => {
      const reqId = ++fetchEpochRef.current;
      try {
        const list = await peer.listWindows();
        if (!cancelled && fetchEpochRef.current === reqId) {
          setWindows(list);
          setResolvedKey(displayKey);
        }
      } catch {
        if (!cancelled && fetchEpochRef.current === reqId) {
          setResolvedKey(null);
        }
      }
    };

    void runQuery();
    const settleTimer = window.setTimeout(() => {
      void runQuery();
    }, SETTLE_RECHECK_DELAY_MS);

    return () => {
      cancelled = true;
      fetchEpochRef.current += 1;
      window.clearTimeout(settleTimer);
    };
  }, [clearActionTimer, displayKey, enabled, peer, peer?.state]);

  useEffect(() => () => clearActionTimer(), [clearActionTimer]);

  const isEmptyVirtualDisplay = enabled && resolvedKey === displayKey && shouldShowSummonCard(windows);

  useEffect(() => {
    if (!enabled || resolvedKey !== displayKey || otherOverlayBlocking || workbenchOpen) return;
    if (dismissedKey === displayKey) return;
    if (Date.now() < summonHoldUntilRef.current) return;
    if (shouldShowSummonCard(windows)) {
      onAutoOpenRef.current();
    }
  }, [displayKey, dismissedKey, enabled, otherOverlayBlocking, resolvedKey, windows, workbenchOpen]);

  const dismissEmptyDesktop = useCallback(() => {
    setDismissedKey(displayKey);
  }, [displayKey]);

  const scheduleActionRefresh = useCallback(
    (action?: WindowWorkbenchAction) => {
      clearActionTimer();
      if (action === "snug-fit" || action === "focus" || action === "maximize") {
        summonHoldUntilRef.current = Date.now() + 600;
      }
      actionTimerRef.current = setTimeout(() => {
        actionTimerRef.current = null;
        void refreshWindows();
      }, ACTION_RECHECK_DELAY_MS);
    },
    [clearActionTimer, refreshWindows],
  );

  const markWindowSummoned = useCallback(() => {
    summonHoldUntilRef.current = Date.now() + 600;
    scheduleActionRefresh("snug-fit");
  }, [scheduleActionRefresh]);

  const cycleWindow = useCallback(
    (dir: 1 | -1) => {
      if (!peer || peer.state === "closed" || windows.length === 0) return;
      const curIdx = windows.findIndex((w) => w.onActiveDisplay === true && !w.minimized);
      const base = curIdx >= 0 ? curIdx : 0;
      const targetIdx =
        windows.length === 1 && curIdx < 0
          ? 0
          : (base + dir + windows.length) % windows.length;
      const target = windows[targetIdx];
      if (!target) return;
      peer.windowAction(target.id, "snug-fit");
      onHapticRef.current?.("rigid");
      onNotifyRef.current?.(target);
      summonHoldUntilRef.current = Date.now() + 600;
      scheduleActionRefresh("snug-fit");
    },
    [peer, scheduleActionRefresh, windows],
  );

  const activeWin =
    windows.find((w) => w.onActiveDisplay === true && !w.minimized) ?? null;
  const activeWindowLabel = activeWin ? activeWin.appName || activeWin.title || null : null;

  return {
    windows,
    activeWindowLabel,
    isEmptyVirtualDisplay,
    refreshWindows,
    dismissEmptyDesktop,
    markWindowSummoned,
    scheduleActionRefresh,
    cycleWindow,
  };
}
