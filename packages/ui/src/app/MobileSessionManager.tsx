import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useAdapter } from "../shared/context";
import { MobileSessionLimitDialog } from "./MobileSessionLimitDialog";
import {
  MobileSessionPoolStage,
  collectDeadSessionIds,
  exitFullscreenSafely,
  isNativeMobileAdapter,
  seedPooledSession,
  shellRouteToHash,
} from "./MobileSessionPoolStage";
import {
  MAX_MOBILE_POOLED_SESSIONS,
  MobileSessionContext,
  isLiveMobileSession,
  matchesPooledSessionHost,
  type MobilePooledSession,
  type MobileSessionContextValue,
  type ViewerSessionLiveSnapshot,
} from "./mobileSessionTypes";
import type { Route, ShellRoute } from "./router";

interface LimitPromptState {
  readonly onReady: () => Promise<boolean>;
  readonly resolve: (ok: boolean) => void;
}

export function MobileSessionProvider({ route, children }: { readonly route: Route; readonly children: ReactNode }) {
  const adapter = useAdapter();
  const enabled = adapter.kind === "mobile";

  const [sessionOrder, setSessionOrder] = useState<string[]>(() =>
    enabled && route.name === "view" ? [route.sessionId] : [],
  );
  const [snapshots, setSnapshots] = useState<Record<string, MobilePooledSession>>(() =>
    enabled && route.name === "view" ? { [route.sessionId]: seedPooledSession(route.sessionId) } : {},
  );
  const [lastShellRoute, setLastShellRoute] = useState<ShellRoute>(() =>
    route.name === "devices" || route.name === "settings" ? route.name : "home",
  );
  const [limitPrompt, setLimitPrompt] = useState<LimitPromptState | null>(null);

  const hangupHandlersRef = useRef(new Map<string, () => void>());
  const handledLimitPromptsRef = useRef(new WeakSet<LimitPromptState>());
  const sessionOrderRef = useRef(sessionOrder);
  sessionOrderRef.current = sessionOrder;
  const snapshotsRef = useRef(snapshots);
  snapshotsRef.current = snapshots;
  const activeForegroundSessionId = enabled && route.name === "view" ? route.sessionId : null;
  const activeForegroundRef = useRef<string | null>(activeForegroundSessionId);
  activeForegroundRef.current = activeForegroundSessionId;
  const lastShellRouteRef = useRef<ShellRoute>(lastShellRoute);
  lastShellRouteRef.current = lastShellRoute;
  const lastActivatedViewRef = useRef<string | null>(activeForegroundSessionId);
  const wasForegroundViewRef = useRef(false);

  useLayoutEffect(() => {
    if (!enabled) return;
    const currentViewId = route.name === "view" ? route.sessionId : null;
    const deadIds = collectDeadSessionIds(snapshotsRef.current, currentViewId);
    if (deadIds.length > 0) {
      const deadSet = new Set(deadIds);
      for (const id of deadIds) hangupHandlersRef.current.delete(id);
      setSessionOrder((prev) => prev.filter((id) => !deadSet.has(id)));
      setSnapshots((prev) => {
        const next = { ...prev };
        let changed = false;
        for (const id of deadIds) {
          if (id in next) {
            delete next[id];
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    }
    if (route.name === "home" || route.name === "devices" || route.name === "settings") {
      lastActivatedViewRef.current = null;
      wasForegroundViewRef.current = false;
      setLastShellRoute(route.name);
      exitFullscreenSafely(adapter);
      void adapter.setScreenOrientation?.("portrait");
      return;
    }
    if (route.name === "view") {
      const sid = route.sessionId;
      if (!wasForegroundViewRef.current) {
        wasForegroundViewRef.current = true;
        if (isNativeMobileAdapter(adapter)) void adapter.setFullscreen(true).catch(() => undefined);
      }
      const enteredNewView = lastActivatedViewRef.current !== sid;
      lastActivatedViewRef.current = sid;
      const deadSet = new Set(deadIds);
      const survivingIds = sessionOrderRef.current.filter((id) => !deadSet.has(id));
      const evictedIds: string[] = [];
      if (!survivingIds.includes(sid) && survivingIds.length >= MAX_MOBILE_POOLED_SESSIONS) {
        const sortedByAge = [...survivingIds].sort((a, b) => {
          const atA = snapshotsRef.current[a]?.lastActiveAt ?? 0;
          const atB = snapshotsRef.current[b]?.lastActiveAt ?? 0;
          return atA - atB;
        });
        while (survivingIds.length - evictedIds.length >= MAX_MOBILE_POOLED_SESSIONS && sortedByAge.length > 0) {
          const evictId = sortedByAge.shift();
          if (evictId) {
            evictedIds.push(evictId);
            hangupHandlersRef.current.get(evictId)?.();
            hangupHandlersRef.current.delete(evictId);
          }
        }
      }
      const evictSet = new Set(evictedIds);
      setSessionOrder((prev) => {
        const cleaned = prev.filter((id) => !deadSet.has(id) && !evictSet.has(id));
        if (cleaned.includes(sid)) return cleaned.slice(-MAX_MOBILE_POOLED_SESSIONS);
        return [...cleaned, sid].slice(-MAX_MOBILE_POOLED_SESSIONS);
      });
      setSnapshots((prev) => {
        const cur = prev[sid];
        let next: Record<string, MobilePooledSession> | null = null;
        for (const evictId of evictedIds) {
          if (evictId in prev) {
            next ??= { ...prev };
            delete next[evictId];
          }
        }
        const base = next ?? prev;
        if (!cur) return { ...base, [sid]: seedPooledSession(sid) };
        if (enteredNewView) return { ...base, [sid]: { ...cur, lastActiveAt: Date.now() } };
        return next ?? prev;
      });
    }
  }, [adapter, enabled, route]);

  const liveSessions = useMemo(
    () =>
      sessionOrder
        .map((id) => snapshots[id])
        .filter((s): s is MobilePooledSession => Boolean(s && isLiveMobileSession(s)))
        .sort((a, b) => b.lastActiveAt - a.lastActiveAt),
    [sessionOrder, snapshots],
  );
  const liveSessionsRef = useRef(liveSessions);
  liveSessionsRef.current = liveSessions;

  useEffect(() => {
    if (!limitPrompt || liveSessions.length >= MAX_MOBILE_POOLED_SESSIONS) return;
    if (handledLimitPromptsRef.current.has(limitPrompt)) return;
    handledLimitPromptsRef.current.add(limitPrompt);
    setLimitPrompt(null);
    void limitPrompt.onReady().then(limitPrompt.resolve, () => limitPrompt.resolve(false));
  }, [limitPrompt, liveSessions.length]);

  const activateSession = useCallback((sessionId: string) => {
    setSnapshots((prev) => {
      const cur = prev[sessionId];
      return cur ? { ...prev, [sessionId]: { ...cur, lastActiveAt: Date.now() } } : prev;
    });
    const targetHash = `#/view/${encodeURIComponent(sessionId)}`;
    if (window.location.hash !== targetHash) window.location.hash = targetHash;
  }, []);

  const collapseToShell = useCallback((target?: ShellRoute) => {
    const hash = shellRouteToHash(target ?? lastShellRouteRef.current);
    if (window.location.hash !== hash) window.location.hash = hash;
  }, []);

  const removeFromPool = useCallback((sessionId: string) => {
    hangupHandlersRef.current.delete(sessionId);
    setSessionOrder((prev) => prev.filter((id) => id !== sessionId));
    setSnapshots((prev) => {
      if (!(sessionId in prev)) return prev;
      const next = { ...prev };
      delete next[sessionId];
      return next;
    });
  }, []);

  const terminateSession = useCallback(
    (sessionId: string) => {
      hangupHandlersRef.current.get(sessionId)?.();
      removeFromPool(sessionId);
      if (activeForegroundRef.current === sessionId) {
        exitFullscreenSafely(adapter);
        const targetHash = shellRouteToHash(lastShellRouteRef.current);
        if (window.location.hash !== targetHash) window.location.hash = targetHash;
      }
    },
    [adapter, removeFromPool],
  );

  const terminateAllSessions = useCallback(() => {
    for (const hangup of hangupHandlersRef.current.values()) hangup();
    hangupHandlersRef.current.clear();
    setSessionOrder([]);
    setSnapshots({});
    if (activeForegroundRef.current !== null) {
      exitFullscreenSafely(adapter);
      if (window.location.hash !== "#/") window.location.hash = "#/";
    }
  }, [adapter]);

  const ensureCapacityBeforeConnect = useCallback((onReady: () => Promise<boolean>): Promise<boolean> => {
    if (liveSessionsRef.current.length < MAX_MOBILE_POOLED_SESSIONS) return onReady();
    return new Promise<boolean>((resolve) => {
      setLimitPrompt((prev) => {
        prev?.resolve(false);
        return { onReady, resolve };
      });
    });
  }, []);

  const handleSnapshot = useCallback(
    (snapshot: ViewerSessionLiveSnapshot) => {
      if (!isLiveMobileSession(snapshot) && activeForegroundRef.current !== snapshot.sessionId) {
        removeFromPool(snapshot.sessionId);
        return;
      }
      setSnapshots((prev) => ({
        ...prev,
        [snapshot.sessionId]: { ...snapshot, lastActiveAt: prev[snapshot.sessionId]?.lastActiveAt ?? Date.now() },
      }));
    },
    [removeFromPool],
  );

  const registerHangup = useCallback((sessionId: string, hangup: (() => void) | null) => {
    if (hangup) hangupHandlersRef.current.set(sessionId, hangup);
    else hangupHandlersRef.current.delete(sessionId);
  }, []);

  const findMatchingSession = useCallback<MobileSessionContextValue["findMatchingSession"]>(
    (query) => liveSessions.find((s) => s.mode === query.mode && matchesPooledSessionHost(s, query)) ?? null,
    [liveSessions],
  );
  const findDeviceSessions = useCallback<MobileSessionContextValue["findDeviceSessions"]>(
    (query) => liveSessions.filter((s) => matchesPooledSessionHost(s, query)),
    [liveSessions],
  );

  const value = useMemo<MobileSessionContextValue>(
    () => ({
      enabled, sessions: liveSessions, activeForegroundSessionId, lastShellRoute,
      findMatchingSession, findDeviceSessions, activateSession,
      collapseToShell, terminateSession, terminateAllSessions, ensureCapacityBeforeConnect,
    }),
    [
      enabled, liveSessions, activeForegroundSessionId, lastShellRoute,
      findMatchingSession, findDeviceSessions, activateSession,
      collapseToShell, terminateSession, terminateAllSessions, ensureCapacityBeforeConnect,
    ],
  );

  if (!enabled) return <>{children}</>;

  return (
    <MobileSessionContext.Provider value={value}>
      {children}
      <MobileSessionPoolStage
        sessionOrder={sessionOrder}
        activeForegroundSessionId={activeForegroundSessionId}
        liveSessions={liveSessions}
        onCollapseToShell={collapseToShell}
        onSelectSession={activateSession}
        onSnapshot={handleSnapshot}
        onClosed={removeFromPool}
        registerHangupHandler={registerHangup}
      />
      <MobileSessionLimitDialog
        open={Boolean(limitPrompt)}
        sessions={liveSessions}
        onReplace={(sid) => {
          const cur = limitPrompt;
          if (!cur || handledLimitPromptsRef.current.has(cur)) return;
          handledLimitPromptsRef.current.add(cur);
          setLimitPrompt(null);
          terminateSession(sid);
          void cur.onReady().then(cur.resolve, () => cur.resolve(false));
        }}
        onCancel={() => {
          setLimitPrompt((prev) => {
            if (prev && !handledLimitPromptsRef.current.has(prev)) {
              handledLimitPromptsRef.current.add(prev);
              prev.resolve(false);
            }
            return null;
          });
        }}
      />
    </MobileSessionContext.Provider>
  );
}
