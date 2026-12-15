import { useEffect } from "react";
import type { PlatformAdapter } from "@iwr/protocol";

interface WakeLockSentinelLike {
  readonly release?: () => Promise<void>;
  readonly addEventListener?: (type: "release", listener: () => void) => void;
  readonly removeEventListener?: (type: "release", listener: () => void) => void;
}

interface WakeLockApiLike {
  readonly request?: (type: "screen") => Promise<WakeLockSentinelLike | undefined>;
}

interface WakeLockCoordinator {
  acquireLease(token: symbol): () => void;
}

const coordinators = new WeakMap<PlatformAdapter, WakeLockCoordinator>();

function isDocumentVisible(): boolean {
  return typeof document === "undefined" || document.visibilityState !== "hidden";
}

function createWakeLockCoordinator(adapter: PlatformAdapter): WakeLockCoordinator {
  const leases = new Set<symbol>();
  let effectiveActive = false;
  let sentinel: WakeLockSentinelLike | null = null;
  let sentinelReleaseHandler: (() => void) | null = null;
  let requestInFlight = false;
  let detachListeners: (() => void) | null = null;

  const isEffectivelyActive = (): boolean => leases.size > 0 && isDocumentVisible();

  const setNativeKeepAwake = (enabled: boolean): void => {
    void Promise.resolve(adapter.setKeepAwake?.(enabled)).catch(() => undefined);
  };

  const releaseWebWakeLock = (): void => {
    if (!sentinel) return;
    const current = sentinel;
    const handler = sentinelReleaseHandler;
    sentinel = null;
    sentinelReleaseHandler = null;
    if (handler) {
      current.removeEventListener?.("release", handler);
    }
    void Promise.resolve(current.release?.()).catch(() => undefined);
  };

  const acquireWebWakeLock = (): void => {
    if (sentinel !== null || requestInFlight || !isEffectivelyActive()) return;
    const wakeLock: WakeLockApiLike | undefined =
      typeof navigator !== "undefined" ? navigator.wakeLock : undefined;
    if (typeof wakeLock?.request !== "function") return;

    requestInFlight = true;
    void Promise.resolve(wakeLock.request("screen"))
      .then((nextSentinel) => {
        requestInFlight = false;
        if (!nextSentinel) return;
        if (!isEffectivelyActive()) {
          void Promise.resolve(nextSentinel.release?.()).catch(() => undefined);
          return;
        }
        if (sentinel) {
          releaseWebWakeLock();
        }
        const onRelease = () => {
          if (sentinel === nextSentinel) {
            sentinel = null;
            sentinelReleaseHandler = null;
          }
        };
        sentinel = nextSentinel;
        sentinelReleaseHandler = onRelease;
        nextSentinel.addEventListener?.("release", onRelease);
      })
      .catch(() => {
        requestInFlight = false;
      });
  };

  const syncWakeState = (): void => {
    const nextActive = isEffectivelyActive();
    if (nextActive === effectiveActive) return;
    effectiveActive = nextActive;
    if (nextActive) {
      setNativeKeepAwake(true);
      acquireWebWakeLock();
    } else {
      setNativeKeepAwake(false);
      releaseWebWakeLock();
    }
  };

  const handleAppBecomeActive = (): void => {
    if (!isEffectivelyActive()) return;
    effectiveActive = true;
    setNativeKeepAwake(true);
    acquireWebWakeLock();
  };

  const ensureListenersAttached = (): void => {
    if (detachListeners) return;
    const hasDoc = typeof document !== "undefined";
    const hasWin = typeof window !== "undefined";
    if (hasDoc) {
      document.addEventListener("visibilitychange", syncWakeState);
    }
    if (hasWin) {
      window.addEventListener("iwr:app-did-become-active", handleAppBecomeActive);
    }
    const offAppResume = adapter.onAppResume?.(handleAppBecomeActive);
    detachListeners = () => {
      if (hasDoc) {
        document.removeEventListener("visibilitychange", syncWakeState);
      }
      if (hasWin) {
        window.removeEventListener("iwr:app-did-become-active", handleAppBecomeActive);
      }
      offAppResume?.();
    };
  };

  const teardownListenersIfIdle = (): void => {
    if (leases.size > 0 || !detachListeners) return;
    const detach = detachListeners;
    detachListeners = null;
    detach();
  };

  return {
    acquireLease(token: symbol): () => void {
      leases.add(token);
      ensureListenersAttached();
      syncWakeState();
      return () => {
        if (!leases.delete(token)) return;
        syncWakeState();
        teardownListenersIfIdle();
      };
    },
  };
}

function getCoordinator(adapter: PlatformAdapter): WakeLockCoordinator {
  const existing = coordinators.get(adapter);
  if (existing) return existing;
  const created = createWakeLockCoordinator(adapter);
  coordinators.set(adapter, created);
  return created;
}

export function useScreenWakeLock(adapter: PlatformAdapter, enabled: boolean): void {
  useEffect(() => {
    if (!enabled) return;
    const leaseToken = Symbol("screen-wake-lock");
    return getCoordinator(adapter).acquireLease(leaseToken);
  }, [adapter, enabled]);
}
