import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { BookUser, Minus, MonitorSmartphone, Moon, Settings as SettingsIcon, Square, Sun, X } from "lucide-react";
import type { ActiveHostSession, VirtualDisplayStatus } from "@iwr/protocol";
import { BlinkyMark, emitBlinkyReaction, useBlinkyReaction, type BlinkyMood } from "../shared/BrandMascot";
import { useAdapter } from "../shared/context";
import { useT } from "../shared/i18n";
import { StatusPill } from "../shared/primitives";
import { CloseConfirmModal } from "./CloseConfirmModal";
import { isActiveConnectedSession } from "./format";
import { useHostListenStatus, useLive, useResolvedTheme, useSettings } from "./hooks";
import { MobileSessionMiniDock } from "./MobileSessionMiniDock";
import { useMobileSessions } from "./mobileSessionTypes";
import type { ShellRoute } from "./router";

const NAV: { route: ShellRoute; href: string; key: string; Icon: typeof SettingsIcon }[] = [
  { route: "home", href: "#/", key: "app.nav.home", Icon: MonitorSmartphone },
  { route: "devices", href: "#/devices", key: "app.nav.devices", Icon: BookUser },
  { route: "settings", href: "#/settings", key: "app.nav.settings", Icon: SettingsIcon },
];

export function isInteractiveDragTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return Boolean(target.closest("button, a, input, select, textarea, [role='button'], [data-no-drag]"));
}

function isNonMaximizeTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return Boolean(
    target.closest(
      "button, a, input, select, textarea, .iwr-topnav, .iwr-titlebar__controls, [role='button'], [data-no-drag]",
    ),
  );
}

/** Paper & Pebble app chrome: unified desktop/web topbar with centered sliding nav, or clean mobile header + hairline bottom tabs. */
export function Shell({ active, children }: { active: ShellRoute; children: ReactNode }) {
  const t = useT();
  const adapter = useAdapter();
  const listenStatus = useHostListenStatus();
  const { settings, update } = useSettings();
  const mobilePool = useMobileSessions();

  const isMobile = adapter.kind === "mobile";
  const mobilePoolCount = isMobile && mobilePool.enabled ? mobilePool.sessions.length : 0;
  const isDesktop = adapter.kind === "desktop";
  const isMacDesktop = isDesktop && adapter.platform === "macos";
  const layout = isMobile ? "tabs" : "topbar";
  const canHost = adapter.canHost && !isMobile;

  const [closeModalOpen, setCloseModalOpen] = useState(false);
  const [closeModalKey, setCloseModalKey] = useState(0);
  const closeBehaviorRef = useRef(settings.closeBehavior);
  closeBehaviorRef.current = settings.closeBehavior;
  const contentRef = useRef<HTMLElement | null>(null);

  const prevActiveRef = useRef(active);
  useEffect(() => {
    if (contentRef.current) {
      contentRef.current.scrollTop = 0;
    }
    if (isMobile && prevActiveRef.current !== active) {
      emitBlinkyReaction("peek", 520);
    }
    prevActiveRef.current = active;
  }, [active, isMobile]);

  useEffect(() => {
    if (!isDesktop || !adapter.windowControls?.onCloseRequested) return;
    return adapter.windowControls.onCloseRequested(() => {
      const behavior = closeBehaviorRef.current ?? "ask";
      switch (behavior) {
        case "minimize":
          adapter.windowControls?.hideToTray?.();
          break;
        case "quit":
          adapter.windowControls?.quitApp?.();
          break;
        case "ask":
          setCloseModalKey((n) => n + 1);
          setCloseModalOpen(true);
          break;
      }
    });
  }, [adapter.windowControls, isDesktop]);

  const isDark = useResolvedTheme(settings.theme) === "dark";
  const [isOnline, setIsOnline] = useState(() => (typeof navigator !== "undefined" ? navigator.onLine !== false : true));

  useEffect(() => {
    if (canHost || typeof window === "undefined") return;
    const sync = () => setIsOnline(navigator.onLine !== false);
    sync();
    window.addEventListener("online", sync);
    window.addEventListener("offline", sync);
    return () => {
      window.removeEventListener("online", sync);
      window.removeEventListener("offline", sync);
    };
  }, [canHost]);

  const toggleTheme = () => {
    if (isMobile) emitBlinkyReaction("happy", 800);
    void update({ theme: isDark ? "light" : "dark" });
  };

  const host = canHost ? adapter.host : undefined;
  const loadSessions = useCallback(async () => (host ? host.listSessions() : []), [host]);
  const subSessions = useCallback(
    (cb: (sessions: ActiveHostSession[]) => void) => (host ? host.onSessions(cb) : () => {}),
    [host],
  );
  const rawSessions = useLive(host ? loadSessions : null, host ? subSessions : null);
  const activeSessionCount = useMemo(
    () => (rawSessions ?? []).filter(isActiveConnectedSession).length,
    [rawSessions],
  );

  const hasVdd = Boolean(host?.getVirtualDisplayState && host?.onVirtualDisplayState);
  const loadVdd = useCallback(() => host!.getVirtualDisplayState!(), [host]);
  const subVdd = useCallback(
    (cb: (s: VirtualDisplayStatus) => void) => host!.onVirtualDisplayState!(cb),
    [host],
  );
  const vdState = useLive(hasVdd ? loadVdd : null, hasVdd ? subVdd : null);
  const privacyCurtain = Boolean(vdState?.privacyCurtain);
  const reactionMood = useBlinkyReaction();

  const clientOffline = !canHost && !isOnline;
  const hasPortError = canHost && Boolean(listenStatus?.error);
  const incomingPaused = canHost && !settings.allowIncoming;
  const baseMood: BlinkyMood = hasPortError
    ? "error"
    : incomingPaused || clientOffline
      ? "paused"
      : privacyCurtain
        ? "privacy"
        : activeSessionCount > 0 || mobilePoolCount > 0
          ? "active"
          : "ready";
  const effectiveMood: BlinkyMood = reactionMood ?? baseMood;

  const statusTone = hasPortError ? "danger" : incomingPaused || clientOffline ? "neutral" : "online";
  const statusShort = hasPortError
    ? t("app.shell.portError")
    : incomingPaused || clientOffline
      ? t("common.offline")
      : t("common.online");
  const listenPort = listenStatus?.port ?? settings.listenPort;
  const statusLong = hasPortError
    ? listenStatus?.error ?? t("app.shell.portError")
    : incomingPaused
      ? t("app.shell.paused")
      : clientOffline
        ? t("common.offline")
        : canHost && (listenStatus?.listening ?? false)
          ? t("app.shell.listening", { port: listenPort })
          : t("app.shell.directReady");

  const activeIdx = Math.max(0, NAV.findIndex((item) => item.route === active));

  const onTitlebarMouseDown = (e: MouseEvent<HTMLElement>) => {
    if (e.button !== 0 || e.detail >= 2 || isInteractiveDragTarget(e.target)) return;
    adapter.windowControls?.startDrag?.();
  };

  const onTitlebarDoubleClick = (e: MouseEvent<HTMLElement>) => {
    if (e.button !== 0 || isNonMaximizeTarget(e.target)) return;
    adapter.windowControls?.toggleMaximize();
  };

  const themeButton = (
    <button
      type="button"
      className="iwr-icon-btn iwr-shell__theme-btn"
      aria-label={t("app.shell.toggleTheme")}
      title={t("app.shell.toggleTheme")}
      onClick={toggleTheme}
    >
      {isDark ? <Sun size={isMobile ? 18 : 14} aria-hidden /> : <Moon size={isMobile ? 18 : 14} aria-hidden />}
    </button>
  );

  return (
    <div
      className={[
        "iwr-shell",
        `iwr-shell--${layout}`,
        isDesktop ? "iwr-shell--desktop" : "",
        isMacDesktop ? "iwr-shell--mac" : "",
        isMobile && mobilePoolCount > 0 ? "iwr-shell--has-minidock" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      {!isMobile ? (
        <header
          className={isMacDesktop ? "iwr-titlebar iwr-titlebar--mac" : "iwr-titlebar"}
          data-testid="desktop-titlebar"
          onMouseDown={onTitlebarMouseDown}
          onDoubleClick={onTitlebarDoubleClick}
        >
          <div className="iwr-titlebar__brand">
            <BlinkyMark size={24} mood={effectiveMood} interactive trackPointer pokeLabel={t("app.brand.poke")} />
            <span className="iwr-titlebar__title">{t("app.brand")}</span>
            <StatusPill className="iwr-titlebar__status" tone={statusTone} dot pulse={activeSessionCount > 0}>
              {statusLong}
            </StatusPill>
          </div>

          <nav className="iwr-topnav" data-layout="topbar" aria-label={t("app.nav.label")}>
            <div
              className="iwr-topnav__track"
              style={{ gridTemplateColumns: `repeat(${NAV.length}, minmax(0, 1fr))` }}
            >
              <span
                className="iwr-topnav__thumb"
                aria-hidden="true"
                style={{
                  width: `calc((100% - 6px) / ${NAV.length})`,
                  transform: `translateX(${activeIdx * 100}%)`,
                }}
              />
              {NAV.map(({ route, href, key }) => (
                <a
                  key={route}
                  href={href}
                  className={route === active ? "iwr-topnav__item iwr-topnav__item--active" : "iwr-topnav__item"}
                  aria-current={route === active ? "page" : undefined}
                >
                  <span>{t(key)}</span>
                </a>
              ))}
            </div>
            <span className="iwr-sr-only">{statusLong}</span>
          </nav>

          <div className="iwr-titlebar__controls">
            {isDesktop && (adapter.platform === "windows" || adapter.platform === "macos") && adapter.windowControls?.hideToTray ? (
              <button
                type="button"
                className="iwr-tray-hide-btn"
                aria-label={t("app.window.hideToTray")}
                title={t("app.window.hideToTray")}
                onClick={() => adapter.windowControls?.hideToTray?.()}
              >
                <span>{t("app.window.hideToTray")}</span>
              </button>
            ) : null}
            {themeButton}
            {adapter.windowControls && !isMacDesktop ? (
              <div className="iwr-window-controls">
                <button
                  type="button"
                  className="iwr-window-btn"
                  aria-label={t("app.window.minimize")}
                  title={t("app.window.minimize")}
                  onClick={() => adapter.windowControls?.minimize()}
                >
                  <Minus size={14} aria-hidden />
                </button>
                <button
                  type="button"
                  className="iwr-window-btn"
                  aria-label={t("app.window.maximize")}
                  title={t("app.window.maximize")}
                  onClick={() => adapter.windowControls?.toggleMaximize()}
                >
                  <Square size={11} aria-hidden />
                </button>
                <button
                  type="button"
                  className="iwr-window-btn iwr-window-btn--close"
                  aria-label={t("app.window.close")}
                  title={t("app.window.close")}
                  onClick={() => adapter.windowControls?.close()}
                >
                  <X size={15} aria-hidden />
                </button>
              </div>
            ) : null}
          </div>
        </header>
      ) : (
        <header className="iwr-mobile-header">
          <div className="iwr-nav__brand iwr-nav__brand--mobile">
            <BlinkyMark
              size={26}
              mood={effectiveMood}
              interactive
              trackPointer
              pokeLabel={t("app.brand.poke")}
              onPoke={(combo) => {
                adapter.triggerHaptic?.(combo >= 3 ? "medium" : "light");
              }}
            />
            <span className="iwr-nav__brand-text">{t("app.brand")}</span>
          </div>
          <div className="iwr-mobile-header__actions">
            <StatusPill tone={statusTone} dot pulse={activeSessionCount > 0 || mobilePoolCount > 0}>
              {mobilePoolCount > 0
                ? `${statusShort} · ${t("app.sessions.mobileCount", { n: mobilePoolCount })}`
                : statusShort}
            </StatusPill>
            {themeButton}
          </div>
        </header>
      )}

      <div className="iwr-shell__body">
        <main ref={contentRef} className="iwr-content">{children}</main>

        {isMobile ? <MobileSessionMiniDock /> : null}

        {isMobile ? (
          <nav className="iwr-nav" data-layout="tabs" aria-label={t("app.nav.label")}>
            <div
              className="iwr-nav__links"
              style={{ gridTemplateColumns: `repeat(${NAV.length}, minmax(0, 1fr))` }}
            >
              <span
                className="iwr-nav__thumb"
                aria-hidden="true"
                style={{
                  width: `calc(100% / ${NAV.length})`,
                  transform: `translateX(${activeIdx * 100}%)`,
                }}
              />
              {NAV.map(({ route, href, key, Icon }) => (
                <a
                  key={route}
                  href={href}
                  className={route === active ? "iwr-nav__item iwr-nav__item--active" : "iwr-nav__item"}
                  aria-current={route === active ? "page" : undefined}
                >
                  <Icon size={20} aria-hidden />
                  <span>{t(key)}</span>
                </a>
              ))}
            </div>
          </nav>
        ) : null}
      </div>

      {isDesktop ? <CloseConfirmModal open={closeModalOpen} resetKey={closeModalKey} onClose={() => setCloseModalOpen(false)} /> : null}
    </div>
  );
}
