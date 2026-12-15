import { useCallback, useContext, useMemo, useRef } from "react";
import { DEFAULT_DIRECT_PORT, normalizeHostAddr, type Platform, type PlatformAdapter } from "@iwr/protocol";
import { useAdapter } from "../shared/context";
import { findMatchingBookEntry, resolvePeerDisplayName } from "../shared/deviceIdentity";
import { ErrorBoundary } from "../shared/ErrorBoundary";
import { useT } from "../shared/i18n";
import { primeRemoteAudioContext } from "../viewer/useRemoteAudio";
import { ViewerCrashCard } from "../viewer/ViewerCrashCard";
import { ViewerPage, type QuickConnectDeviceItem } from "../viewer/ViewerPage";
import { SettingsContext, useAddressBook, useLanPeers, useRecents } from "./hooks";
import {
  isLiveMobileSession,
  matchesPooledSessionHost,
  useMobileSessions,
  type MobilePooledSession,
  type ViewerSessionLiveSnapshot,
} from "./mobileSessionTypes";
import type { ShellRoute } from "./router";
import { resolveSavedConnectionPassword } from "./savedPasswordAuth";
import { runMobileGatedConnect, useConnect } from "./useConnect";

interface QuickConnectTarget {
  readonly key: string;
  readonly addr: string;
  readonly altAddrs?: readonly string[];
  readonly fingerprint?: string;
  readonly name: string;
  readonly platform?: Platform;
}

function normalizeQuickAddr(raw: string | undefined): string | undefined {
  const trimmed = raw?.trim();
  if (!trimmed) return undefined;
  return normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT) ?? trimmed.toLowerCase();
}

export function isNativeMobileAdapter(adapter: PlatformAdapter): boolean {
  return adapter.kind === "mobile" && adapter.platform !== "web" && !adapter.isBrowser;
}

export function exitFullscreenSafely(adapter: PlatformAdapter): void {
  if (typeof document !== "undefined" && document.fullscreenElement) {
    void document.exitFullscreen?.().catch(() => undefined);
  }
  void adapter.setFullscreen(false).catch(() => undefined);
}

export function collectDeadSessionIds(
  snapshots: Readonly<Record<string, MobilePooledSession>>,
  currentViewId: string | null,
): string[] {
  const dead: string[] = [];
  for (const s of Object.values(snapshots)) {
    if (s.sessionId !== currentViewId && !isLiveMobileSession(s)) {
      dead.push(s.sessionId);
    }
  }
  return dead;
}

export function shellRouteToHash(route: ShellRoute): string {
  switch (route) {
    case "devices":
      return "#/devices";
    case "settings":
      return "#/settings";
    case "home":
      return "#/";
  }
}

export function seedPooledSession(sessionId: string): MobilePooledSession {
  return {
    sessionId,
    targetKey: sessionId,
    title: sessionId,
    addr: "",
    platform: "windows",
    mode: "control",
    peerState: "connecting",
    rttMs: null,
    displayLabel: null,
    resolutionLabel: null,
    virtualDisplayActive: false,
    thumbnailDataUrl: null,
    transfer: null,
    closedReason: null,
    lastActiveAt: Date.now(),
  };
}

export interface MobileSessionPoolStageProps {
  readonly sessionOrder: readonly string[];
  readonly activeForegroundSessionId: string | null;
  readonly liveSessions: readonly MobilePooledSession[];
  readonly onCollapseToShell: (route?: ShellRoute) => void;
  readonly onSelectSession: (sessionId: string) => void;
  readonly onSnapshot: (snapshot: ViewerSessionLiveSnapshot) => void;
  readonly onClosed: (sessionId: string) => void;
  readonly registerHangupHandler: (sessionId: string, hangup: (() => void) | null) => void;
}

export function MobileSessionPoolStage({
  sessionOrder,
  activeForegroundSessionId,
  liveSessions,
  onCollapseToShell,
  onSelectSession,
  onSnapshot,
  onClosed,
  registerHangupHandler,
}: MobileSessionPoolStageProps) {
  const adapter = useAdapter();
  const t = useT();
  const settings = useContext(SettingsContext)?.settings;
  const mobilePool = useMobileSessions();
  const { peers: lanPeers } = useLanPeers();
  const [recents, reloadRecents] = useRecents();
  const [book] = useAddressBook();
  const { connect } = useConnect();
  const connectingRef = useRef(false);

  const { quickConnectDevices, quickConnectTargets } = useMemo(() => {
    const items: QuickConnectDeviceItem[] = [];
    const targets = new Map<string, QuickConnectTarget>();
    const seenFps = new Set<string>();
    const seenAddrs = new Set<string>();

    const tryPush = (candidate: {
      readonly addr: string;
      readonly altAddrs?: readonly string[];
      readonly fingerprint?: string;
      readonly fallbackName?: string;
      readonly platform?: Platform;
      readonly online: boolean;
    }) => {
      if (items.length >= 3) return;
      const primary = normalizeQuickAddr(candidate.addr) ?? candidate.addr.trim();
      if (!primary) return;
      const alts = (candidate.altAddrs ?? [])
        .map((a) => normalizeQuickAddr(a) ?? a.trim())
        .filter((a) => Boolean(a) && a !== primary);
      const fp = candidate.fingerprint?.trim().toLowerCase() || undefined;
      if (
        liveSessions.some((s) =>
          matchesPooledSessionHost(s, { addr: primary, altAddrs: alts, fingerprint: fp }),
        )
      ) {
        return;
      }
      if (fp && seenFps.has(fp)) return;
      const allAddrs = [primary, ...alts];
      if (!fp && allAddrs.some((a) => seenAddrs.has(a))) return;
      if (fp && allAddrs.some((a) => seenAddrs.has(a)) && seenFps.size > 0) {
        // Skip duplicate entry for the same address when already added
        const matchedExisting = Array.from(targets.values()).some(
          (tItem) =>
            (!tItem.fingerprint || tItem.fingerprint === fp) &&
            [tItem.addr, ...(tItem.altAddrs ?? [])].some((a) => allAddrs.includes(a)),
        );
        if (matchedExisting) return;
      }

      if (fp) seenFps.add(fp);
      for (const a of allAddrs) seenAddrs.add(a);

      const { displayName, matchedBook } = resolvePeerDisplayName(book, {
        fingerprint: fp,
        addr: primary,
        altAddrs: alts,
        fallbackName: candidate.fallbackName,
      });
      const resolvedPlatform = matchedBook?.platform ?? candidate.platform;
      const title = displayName || primary;
      const key = fp ? `fp:${fp}` : `addr:${primary}`;
      items.push({
        key,
        title,
        subtitle: primary,
        platform: resolvedPlatform,
        online: candidate.online,
      });
      targets.set(key, {
        key,
        addr: primary,
        ...(alts.length > 0 ? { altAddrs: alts } : {}),
        ...(fp ? { fingerprint: fp } : {}),
        name: title,
        platform: resolvedPlatform,
      });
    };

    for (const p of lanPeers) {
      const primary = p.addrs[0] ?? `127.0.0.1:${p.port}`;
      const matched = findMatchingBookEntry(book, { fingerprint: p.fingerprint, addrs: p.addrs });
      tryPush({
        addr: primary,
        altAddrs: p.addrs.slice(1),
        fingerprint: p.fingerprint,
        fallbackName: p.name,
        platform: matched?.platform ?? p.platform,
        online: true,
      });
    }
    for (const entry of book) {
      tryPush({
        addr: entry.addr,
        altAddrs: entry.altAddrs,
        fingerprint: entry.fingerprint,
        fallbackName: entry.alias,
        platform: entry.platform,
        online: false,
      });
    }
    for (const recent of recents) {
      tryPush({
        addr: recent.addr,
        altAddrs: recent.altAddrs,
        fingerprint: recent.fingerprint,
        fallbackName: recent.name,
        platform: recent.platform,
        online: false,
      });
    }
    return { quickConnectDevices: items, quickConnectTargets: targets };
  }, [book, lanPeers, liveSessions, recents]);

  const handleQuickConnectDevice = useCallback(
    (key: string) => {
      const target = quickConnectTargets.get(key);
      if (!target || connectingRef.current) return;
      if (mobilePool.enabled) {
        const existing = mobilePool.findMatchingSession({
          addr: target.addr,
          altAddrs: target.altAddrs,
          expectedFingerprint: target.fingerprint,
          mode: "control",
        });
        if (existing) {
          mobilePool.activateSession(existing.sessionId);
          return;
        }
      }
      connectingRef.current = true;
      primeRemoteAudioContext();
      void runMobileGatedConnect(mobilePool, true, async (skipCapacityCheck) => {
        const res = await resolveSavedConnectionPassword(
          adapter,
          settings,
          [target.addr, target.fingerprint],
          t("app.connect.authReasonSavedPassword"),
        );
        if (res.status === "canceled" || res.status === "error") return false;
        const ok = await connect({
          sessionId: res.status === "ok" ? res.sessionId : undefined,
          addr: target.addr,
          altAddrs: target.altAddrs ? [...target.altAddrs] : undefined,
          expectedFingerprint: target.fingerprint,
          targetName: target.name,
          targetPlatform: target.platform,
          mode: "control",
          password: res.status === "ok" ? res.password : undefined,
          virtualDisplay: "auto",
          ...(skipCapacityCheck ? { skipCapacityCheck: true } : {}),
        });
        if (ok) await reloadRecents();
        return ok;
      }).finally(() => {
        connectingRef.current = false;
      });
    },
    [adapter, connect, mobilePool, quickConnectTargets, reloadRecents, settings, t],
  );

  if (sessionOrder.length === 0) return null;

  const hasForeground =
    activeForegroundSessionId !== null && sessionOrder.includes(activeForegroundSessionId);

  return (
    <div
      className={
        hasForeground
          ? "iwr-mobile-session-pool iwr-mobile-session-pool--active"
          : "iwr-mobile-session-pool"
      }
      data-testid="mobile-session-pool"
      aria-hidden={!hasForeground || undefined}
      inert={!hasForeground || undefined}
    >
      {sessionOrder.map((sid) => {
        const isActive = activeForegroundSessionId === sid;
        return (
          <div
            key={sid}
            className={
              isActive
                ? "iwr-mobile-session-slot iwr-mobile-session-slot--active"
                : "iwr-mobile-session-slot"
            }
            aria-hidden={!isActive || undefined}
            inert={!isActive || undefined}
          >
            <ErrorBoundary
              resetKeys={[sid]}
              fallback={({ error, reset }) => (
                <ViewerCrashCard
                  error={error}
                  onRetry={reset}
                  onClose={() => {
                    mobilePool.terminateSession(sid);
                    onClosed(sid);
                    onCollapseToShell();
                  }}
                />
              )}
            >
              <ViewerPage
                sessionId={sid}
                isActiveForeground={isActive}
                pooledSessions={liveSessions}
                quickConnectDevices={quickConnectDevices}
                onCollapseToHome={() => onCollapseToShell()}
                onSelectPooledSession={onSelectSession}
                onQuickConnectDevice={handleQuickConnectDevice}
                onStartNewConnection={() => onCollapseToShell("home")}
                onLiveSnapshotChange={onSnapshot}
                onPooledSessionClosed={onClosed}
                registerHangupHandler={registerHangupHandler}
              />
            </ErrorBoundary>
          </div>
        );
      })}
    </div>
  );
}
