import { parseConnectLink, type ConnectLinkData, type Unsubscribe } from "@iwr/protocol";

export interface CapacitorAppPluginLike {
  readonly getLaunchUrl?: () => Promise<{ url?: string } | undefined>;
  readonly addListener?: (
    eventName: "appUrlOpen" | "appStateChange",
    listenerFunc: (data: { url?: string; isActive?: boolean }) => void,
  ) => Promise<{ remove: () => Promise<void> | void }> | { remove: () => Promise<void> | void };
}

export interface CapacitorAppBridge {
  onDeepLink(cb: (link: ConnectLinkData) => void): Unsubscribe;
  onAppResume(cb: () => void): Unsubscribe;
  consumeBufferedDeepLink(): ConnectLinkData | null;
  dispose(): void;
}

export function createCapacitorAppBridge(
  appPlugin: CapacitorAppPluginLike | undefined,
  baseOnDeepLink?: (cb: (link: ConnectLinkData) => void) => Unsubscribe,
): CapacitorAppBridge {
  const deepLinkListeners = new Set<(link: ConnectLinkData) => void>();
  const appResumeListeners = new Set<() => void>();
  let bufferedPluginLink: ConnectLinkData | null = null;
  const pluginRemovers: Array<() => void> = [];
  let disposed = false;

  const baseOffDeepLink = baseOnDeepLink?.((link) => {
    for (const cb of [...deepLinkListeners]) cb(link);
  });

  const attachListener = (
    eventName: "appUrlOpen" | "appStateChange",
    handler: (data: { url?: string; isActive?: boolean }) => void,
  ): void => {
    if (!appPlugin?.addListener) return;
    try {
      Promise.resolve(appPlugin.addListener(eventName, handler))
        .then((handle) => {
          if (handle && typeof handle.remove === "function") {
            if (disposed) {
              void Promise.resolve(handle.remove()).catch(() => {});
              return;
            }
            pluginRemovers.push(() => {
              void Promise.resolve(handle.remove()).catch(() => {});
            });
          }
        })
        .catch(() => {
          // Plugin unavailable or event unsupported; fall back to visibilitychange
        });
    } catch {
      // Plugin unavailable; fall back to visibilitychange
    }
  };

  attachListener("appUrlOpen", (event) => {
    if (typeof event?.url !== "string") return;
    const parsed = parseConnectLink(event.url);
    if (!parsed) return;
    if (deepLinkListeners.size > 0) {
      for (const cb of [...deepLinkListeners]) cb(parsed);
    } else {
      bufferedPluginLink = parsed;
    }
  });

  attachListener("appStateChange", (event) => {
    if (event?.isActive !== true) return;
    for (const cb of [...appResumeListeners]) cb();
  });

  return {
    onDeepLink(cb) {
      deepLinkListeners.add(cb);
      return () => {
        deepLinkListeners.delete(cb);
      };
    },
    onAppResume(cb) {
      appResumeListeners.add(cb);
      return () => {
        appResumeListeners.delete(cb);
      };
    },
    consumeBufferedDeepLink() {
      const next = bufferedPluginLink;
      bufferedPluginLink = null;
      return next;
    },
    dispose() {
      disposed = true;
      baseOffDeepLink?.();
      for (const remove of pluginRemovers.splice(0)) {
        remove();
      }
      deepLinkListeners.clear();
      appResumeListeners.clear();
    },
  };
}
