import "../shared/theme.css";
import "./app.css";
import "./windows/windows.css";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { defaultSettings, type ConnectLinkData, type PlatformAdapter, type Settings, type ThemeSetting } from "@iwr/protocol";
import { AdapterContext, PeerFactoryContext, useAdapter, type PeerFactory } from "../shared/context";
import { ErrorBoundary } from "../shared/ErrorBoundary";
import { LanguageContext, useT } from "../shared/i18n";
import { useMacosEditShortcuts } from "../shared/macosEditShortcuts";
import { ViewerCrashCard } from "../viewer/ViewerCrashCard";
import { ViewerPage } from "../viewer/ViewerPage";
import { SettingsContext, type SettingsContextValue } from "./hooks";
import { MobileSessionProvider } from "./MobileSessionManager";
import { DevicesPage } from "./pages/DevicesPage";
import { HomePage, type IncomingConnectEvent } from "./pages/home/HomePage";
import { SettingsPage } from "./pages/SettingsPage";
import { parseHash, useHashRoute, type Route, type ShellRoute } from "./router";
import { Shell } from "./Shell";
import { ApprovalWindow } from "./windows/ApprovalWindow";
import { ControlBar } from "./windows/ControlBar";
import { TrayPopover } from "./windows/TrayPopover";

function isAuxiliaryRoute(r: Route, kind: PlatformAdapter["kind"]): boolean {
  if (r.name === "approve" || r.name === "control-bar" || r.name === "tray") return true;
  return r.name === "view" && kind !== "mobile";
}

/** Root: providers (adapter, peer factory, settings, language), theme on <html>, deep-link + hash routing. */
export function App({ adapter, peerFactory }: { adapter: PlatformAdapter; peerFactory: PeerFactory }) {
  useMacosEditShortcuts();
  const [settings, setSettings] = useState<Settings | null>(null);

  useEffect(() => {
    let alive = true;
    let pushed = false;
    let settled = false;
    const bootFallbackTimer = window.setTimeout(() => {
      if (alive && !pushed && !settled) {
        setSettings((prev) => prev ?? defaultSettings("", { mobile: adapter.kind === "mobile" }));
      }
    }, 2500);
    const off = adapter.onSettings((s) => {
      pushed = true;
      if (alive) setSettings(s);
    });
    adapter.getSettings().then(
      (s) => {
        settled = true;
        window.clearTimeout(bootFallbackTimer);
        if (alive && !pushed) setSettings(s);
      },
      () => {
        settled = true;
        window.clearTimeout(bootFallbackTimer);
        if (alive && !pushed) setSettings(defaultSettings("", { mobile: adapter.kind === "mobile" }));
      },
    );
    return () => {
      alive = false;
      window.clearTimeout(bootFallbackTimer);
      off();
    };
  }, [adapter]);

  const route = useHashRoute();

  // Keep mobile shell routes locked to portrait; ViewerPage manages session orientation dynamically.
  useEffect(() => {
    if (route.name !== "view") {
      void adapter.setScreenOrientation?.("portrait");
    }
  }, [adapter, route.name]);

  const update = useCallback(
    async (patch: Partial<Settings>) => {
      setSettings(await adapter.updateSettings(patch));
    },
    [adapter],
  );
  const settingsValue = useMemo<SettingsContextValue | null>(() => (settings ? { settings, update } : null), [settings, update]);

  useTheme(settings?.theme);
  useEffect(() => {
    if (settings) document.documentElement.lang = settings.language;
  }, [settings?.language]);

  if (!settingsValue) return null;

  return (
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={peerFactory}>
        <LanguageContext.Provider value={settingsValue.settings.language}>
          <SettingsContext.Provider value={settingsValue}>
            <ErrorBoundary
              fallback={({ error, reset }) => (
                <ViewerCrashCard
                  error={error}
                  variant="root"
                  onRetry={reset}
                  onClose={() => {
                    window.location.hash = "#/";
                    window.dispatchEvent(new HashChangeEvent("hashchange"));
                    reset();
                  }}
                />
              )}
            >
              <MobileSessionProvider route={route}>
                <AppContent route={route} />
              </MobileSessionProvider>
            </ErrorBoundary>
          </SettingsContext.Provider>
        </LanguageContext.Provider>
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>
  );
}

function AppContent({ route }: { readonly route: Route }) {
  const adapter = useAdapter();
  const [incomingLink, setIncomingLink] = useState<IncomingConnectEvent | null>(null);
  const seqRef = useRef(0);

  // Ingest #/connect?... hash routes and strip sensitive query params from location.hash
  useEffect(() => {
    if (route.name === "home" && route.connect) {
      setIncomingLink({ seq: ++seqRef.current, data: route.connect });
      window.history.replaceState(null, "", "#/");
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    } else if (/^#\/?connect(?:\?|$)/i.test(window.location.hash)) {
      window.history.replaceState(null, "", "#/");
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    }
  }, [route]);

  const consumeLink = useCallback((seq: number) => {
    setIncomingLink((cur) => (cur && cur.seq === seq ? null : cur));
  }, []);

  // Ingest platform cold-start & live deep links (iwr://); stays active on mobile even while viewing
  useEffect(() => {
    if (isAuxiliaryRoute(parseHash(window.location.hash), adapter.kind)) return;
    let alive = true;

    const deliver = (link: ConnectLinkData) => {
      if (!alive) return;
      setIncomingLink({ seq: ++seqRef.current, data: link });
      const cur = parseHash(window.location.hash);
      if (cur.name !== "home") {
        window.location.hash = "#/";
      }
    };

    adapter.consumeInitialDeepLink?.().then(
      (initial) => {
        if (initial) deliver(initial);
      },
      () => {},
    );
    const off = adapter.onDeepLink?.(deliver);

    return () => {
      alive = false;
      off?.();
    };
  }, [adapter]);

  return <RouteView route={route} incomingLink={incomingLink} onConsumeLink={consumeLink} />;
}

function renderShellPage(
  active: ShellRoute,
  incomingLink: IncomingConnectEvent | null,
  onConsumeLink: (seq: number) => void,
) {
  switch (active) {
    case "home":
      return <HomePage incomingLink={incomingLink} onConsumeLink={onConsumeLink} />;
    case "devices":
      return <DevicesPage />;
    case "settings":
      return <SettingsPage />;
  }
}

function RouteView({
  route,
  incomingLink,
  onConsumeLink,
}: {
  route: Route;
  incomingLink: IncomingConnectEvent | null;
  onConsumeLink: (seq: number) => void;
}) {
  const t = useT();
  const adapter = useAdapter();
  const isShell = route.name === "home" || route.name === "devices" || route.name === "settings";

  useEffect(() => {
    if (!isShell) return;
    const titleKey =
      route.name === "settings" ? "app.settings.title" : route.name === "devices" ? "app.devices.title" : "app.nav.home";
    document.title = `${t(titleKey)} — ${t("app.brand")}`;
  }, [isShell, route.name, t]);

  useEffect(() => {
    if (!isShell) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key === ",") {
        e.preventDefault();
        window.location.hash = "#/settings";
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isShell]);

  switch (route.name) {
    case "view":
      return adapter.kind === "mobile" ? null : (
        <ErrorBoundary
          resetKeys={[route.sessionId]}
          fallback={({ error, reset }) => (
            <ViewerCrashCard
              error={error}
              onRetry={reset}
              onClose={() => {
                adapter.closeViewer();
                window.location.hash = "#/";
                reset();
              }}
            />
          )}
        >
          <ViewerPage key={route.sessionId} sessionId={route.sessionId} />
        </ErrorBoundary>
      );
    case "approve":
      return <ApprovalWindow key={route.sessionId} sessionId={route.sessionId} />;
    case "control-bar":
      return <ControlBar />;
    case "tray":
      return <TrayPopover />;
    case "home":
    case "devices":
    case "settings":
      return (
        <Shell active={route.name}>
          <div key={route.name} className="iwr-route-stage">
            {renderShellPage(route.name, incomingLink, onConsumeLink)}
          </div>
        </Shell>
      );
  }
}

/** Sets data-theme="light|dark" on <html>; "system" follows prefers-color-scheme live. */
function useTheme(theme: ThemeSetting | undefined) {
  useEffect(() => {
    if (!theme) return;
    const root = document.documentElement;
    const setThemeAttr = (next: "light" | "dark") => {
      if (root.dataset.theme === next) return;
      root.setAttribute("data-theme-switching", "true");
      root.dataset.theme = next;
      void root.offsetHeight;
      root.removeAttribute("data-theme-switching");
    };
    if (theme !== "system") {
      setThemeAttr(theme);
      return;
    }
    const mq = typeof window.matchMedia === "function" ? window.matchMedia("(prefers-color-scheme: dark)") : null;
    const apply = (e?: MediaQueryListEvent) => setThemeAttr((e ? e.matches : mq?.matches) ? "dark" : "light");
    apply();
    if (mq && typeof mq.addEventListener === "function") {
      mq.addEventListener("change", apply);
      return () => mq.removeEventListener("change", apply);
    }
    if (mq && typeof mq.addListener === "function") {
      mq.addListener(apply);
      return () => mq.removeListener(apply);
    }
    return undefined;
  }, [theme]);
}
