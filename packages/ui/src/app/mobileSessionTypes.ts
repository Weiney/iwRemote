import { createContext, useContext } from "react";
import {
  DEFAULT_DIRECT_PORT,
  normalizeHostAddr,
  type PeerState,
  type Platform,
  type SessionMode,
} from "@iwr/protocol";
import type { ShellRoute } from "./router";

export const MAX_MOBILE_POOLED_SESSIONS = 4;

export interface ViewerSessionTransferBrief {
  readonly activeCount: number;
  readonly progressPct: number | null;
  readonly primaryFileName: string | null;
}

export interface ViewerPooledSessionItem {
  readonly sessionId: string;
  readonly targetKey: string;
  readonly title: string;
  readonly addr: string;
  readonly fingerprint?: string;
  readonly platform: Platform;
  readonly mode: SessionMode;
  readonly peerState: PeerState;
  readonly rttMs: number | null;
  readonly displayLabel: string | null;
  readonly resolutionLabel: string | null;
  readonly virtualDisplayActive: boolean;
  readonly thumbnailDataUrl: string | null;
  readonly transfer: ViewerSessionTransferBrief | null;
}

export interface ViewerSessionLiveSnapshot extends ViewerPooledSessionItem {
  readonly closedReason: string | null;
}

export interface MobilePooledSession extends ViewerSessionLiveSnapshot {
  readonly lastActiveAt: number;
}

export interface MobileSessionMatchQuery {
  readonly addr?: string;
  readonly altAddrs?: readonly string[];
  readonly fingerprint?: string;
  readonly expectedFingerprint?: string;
  readonly mode?: SessionMode;
}

export interface MobileSessionContextValue {
  readonly enabled: boolean;
  readonly sessions: readonly MobilePooledSession[];
  readonly activeForegroundSessionId: string | null;
  readonly lastShellRoute: ShellRoute;
  findMatchingSession(query: {
    readonly addr: string;
    readonly altAddrs?: readonly string[];
    readonly expectedFingerprint?: string;
    readonly mode: SessionMode;
  }): MobilePooledSession | null;
  findDeviceSessions(query: {
    readonly addr?: string;
    readonly altAddrs?: readonly string[];
    readonly fingerprint?: string;
  }): readonly MobilePooledSession[];
  activateSession(sessionId: string): void;
  collapseToShell(route?: ShellRoute): void;
  terminateSession(sessionId: string): void;
  terminateAllSessions(): void;
  ensureCapacityBeforeConnect(onReady: () => Promise<boolean>): Promise<boolean>;
}

function normalizeAddrKey(raw: string | undefined): string | undefined {
  const trimmed = raw?.trim();
  if (!trimmed) return undefined;
  return normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT) ?? trimmed.toLowerCase();
}

export function isLiveMobileSession(session: ViewerSessionLiveSnapshot): boolean {
  return session.peerState !== "closed" && session.closedReason === null;
}

export function matchesPooledSessionHost(
  session: MobilePooledSession,
  query: MobileSessionMatchQuery,
): boolean {
  const qFp = (query.expectedFingerprint ?? query.fingerprint)?.trim().toLowerCase() || undefined;
  const sFp = session.fingerprint?.trim().toLowerCase() || undefined;
  if (qFp && sFp) {
    return qFp === sFp;
  }
  const sAddr = normalizeAddrKey(session.addr);
  if (!sAddr) return false;
  for (const raw of [query.addr, ...(query.altAddrs ?? [])]) {
    if (normalizeAddrKey(raw) === sAddr) {
      return true;
    }
  }
  return false;
}

const DEFAULT_MOBILE_SESSION_CONTEXT: MobileSessionContextValue = {
  enabled: false,
  sessions: [],
  activeForegroundSessionId: null,
  lastShellRoute: "home",
  findMatchingSession: () => null,
  findDeviceSessions: () => [],
  activateSession: () => {},
  collapseToShell: () => {},
  terminateSession: () => {},
  terminateAllSessions: () => {},
  ensureCapacityBeforeConnect: (onReady) => onReady(),
};

export const MobileSessionContext = createContext<MobileSessionContextValue>(DEFAULT_MOBILE_SESSION_CONTEXT);

export function useMobileSessions(): MobileSessionContextValue {
  return useContext(MobileSessionContext);
}
