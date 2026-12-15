import { useEffect, useState } from "react";
import { ChevronUp, FolderOpen, SquareTerminal, X } from "lucide-react";
import { useT } from "../shared/i18n";
import { PlatformIcon } from "./components";
import { useMobileSessions } from "./mobileSessionTypes";
import { MobileSessionSwitcherSheet } from "./MobileSessionSwitcherSheet";

export function MobileSessionMiniDock() {
  const t = useT();
  const {
    enabled,
    sessions,
    activateSession,
    collapseToShell,
    terminateSession,
    terminateAllSessions,
  } = useMobileSessions();
  const [switcherOpen, setSwitcherOpen] = useState(false);

  useEffect(() => {
    if (sessions.length === 0 && switcherOpen) {
      setSwitcherOpen(false);
    }
  }, [sessions.length, switcherOpen]);

  const primary = sessions[0];
  if (!enabled || !primary) return null;

  const isTransferActive =
    primary.mode === "file" &&
    primary.transfer !== null &&
    primary.transfer.activeCount > 0 &&
    primary.transfer.progressPct !== null;
  const transferPct = isTransferActive
    ? Math.max(0, Math.min(100, Math.round(primary.transfer?.progressPct ?? 0)))
    : null;
  const modeLabel = t(`app.mode.${primary.mode}`);
  const subtitle =
    primary.peerState === "reconnecting"
      ? t("app.sessions.minidock.reconnecting", { mode: modeLabel })
      : transferPct !== null
        ? t("app.sessions.minidock.fileTransfer", { pct: transferPct })
        : primary.mode === "file"
          ? t("app.sessions.minidock.fileIdle")
          : primary.mode === "terminal"
            ? t("app.sessions.minidock.terminalIdle")
            : primary.rttMs !== null
              ? t("app.sessions.minidock.screenIdleRtt", {
                  mode: modeLabel,
                  rtt: Math.round(primary.rttMs),
                })
              : t("app.sessions.minidock.screenIdle", { mode: modeLabel });

  const hasVideoThumb =
    (primary.mode === "control" || primary.mode === "view") && Boolean(primary.thumbnailDataUrl);

  const dotClass =
    primary.peerState === "reconnecting"
      ? "iwr-minidock__dot iwr-minidock__dot--reconnecting"
      : "iwr-minidock__dot";

  return (
    <>
      <section
        className="iwr-session-minidock"
        data-testid="mobile-session-mini-dock"
        aria-label={t("app.sessions.minidock.region")}
      >
        <button
          type="button"
          className="iwr-minidock__main"
          data-testid="mobile-minidock-resume"
          onClick={() => activateSession(primary.sessionId)}
        >
          <span className="iwr-minidock__thumb" aria-hidden="true">
            {hasVideoThumb && primary.thumbnailDataUrl ? (
              <img src={primary.thumbnailDataUrl} alt="" />
            ) : primary.mode === "file" ? (
              <FolderOpen size={16} />
            ) : primary.mode === "terminal" ? (
              <SquareTerminal size={16} />
            ) : (
              <PlatformIcon platform={primary.platform} size={16} />
            )}
          </span>
          <span className="iwr-minidock__info">
            <span className="iwr-minidock__title-row">
              <span className={dotClass} aria-hidden="true" />
              <span className="iwr-minidock__title">{primary.title}</span>
            </span>
            <span className="iwr-minidock__sub">{subtitle}</span>
            {transferPct !== null ? (
              <span className="iwr-session-progress" aria-hidden="true">
                <span className="iwr-session-progress__fill" style={{ width: `${transferPct}%` }} />
              </span>
            ) : null}
          </span>
        </button>

        <div className="iwr-minidock__actions">
          <button
            type="button"
            className={sessions.length >= 2 ? "iwr-minidock__expand iwr-minidock__expand--count" : "iwr-minidock__expand"}
            data-testid="mobile-minidock-expand"
            aria-label={t("app.sessions.minidock.expand", { n: sessions.length })}
            title={t("app.sessions.minidock.expand", { n: sessions.length })}
            onClick={() => setSwitcherOpen(true)}
          >
            {sessions.length >= 2 ? (
              <span className="iwr-tabular">{t("app.sessions.minidock.countBadge", { n: sessions.length })}</span>
            ) : null}
            <ChevronUp size={15} aria-hidden />
          </button>
          <button
            type="button"
            className="iwr-icon-btn iwr-icon-btn--danger iwr-minidock__hangup"
            data-testid="mobile-minidock-hangup"
            aria-label={t("common.disconnect")}
            title={t("common.disconnect")}
            onClick={() => terminateSession(primary.sessionId)}
          >
            <X size={16} aria-hidden />
          </button>
        </div>
      </section>

      <MobileSessionSwitcherSheet
        open={switcherOpen && sessions.length > 0}
        sessions={sessions}
        onClose={() => setSwitcherOpen(false)}
        onSelect={activateSession}
        onTerminate={terminateSession}
        onTerminateAll={terminateAllSessions}
        onConnectOther={() => collapseToShell("home")}
      />
    </>
  );
}
