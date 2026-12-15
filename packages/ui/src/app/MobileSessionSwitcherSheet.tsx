import { FolderOpen, Plus, SquareTerminal, X } from "lucide-react";
import { useT } from "../shared/i18n";
import { BottomSheet } from "../shared/primitives";
import { PlatformIcon } from "./components";
import { MAX_MOBILE_POOLED_SESSIONS, type MobilePooledSession } from "./mobileSessionTypes";

export interface MobileSessionSwitcherSheetProps {
  readonly open: boolean;
  readonly sessions: readonly MobilePooledSession[];
  readonly onClose: () => void;
  readonly onSelect: (sessionId: string) => void;
  readonly onTerminate: (sessionId: string) => void;
  readonly onTerminateAll: () => void;
  readonly onConnectOther: () => void;
}

function SessionStatusMeta({ session }: { readonly session: MobilePooledSession }) {
  const t = useT();
  const modeLabel = t(`app.mode.${session.mode}`);

  if (session.mode === "file" && session.transfer && session.transfer.activeCount > 0 && session.transfer.progressPct !== null) {
    const pct = Math.max(0, Math.min(100, Math.round(session.transfer.progressPct)));
    return (
      <div className="iwr-session-switcher__meta-col">
        <span className="iwr-session-switcher__meta">
          {t("app.sessions.minidock.fileTransfer", { pct })}
        </span>
        <span className="iwr-session-progress" aria-hidden="true">
          <span className="iwr-session-progress__fill" style={{ width: `${pct}%` }} />
        </span>
      </div>
    );
  }

  const isScreenMode = session.mode === "control" || session.mode === "view";
  const connectedLabel = isScreenMode
    ? t("app.sessions.switcher.standby")
    : t("app.sessions.switcher.keepAlive");
  const stateLabel =
    session.peerState === "reconnecting"
      ? t("app.sessions.switcher.reconnecting")
      : session.peerState === "connected"
        ? connectedLabel
        : t("app.sessions.switcher.connecting");
  return (
    <span className="iwr-session-switcher__meta">
      <span>
        {modeLabel} · {stateLabel}
      </span>
      {session.rttMs !== null ? (
        <span className="iwr-session-switcher__rtt iwr-tabular">{Math.round(session.rttMs)}ms</span>
      ) : null}
    </span>
  );
}

export function MobileSessionSwitcherSheet({
  open,
  sessions,
  onClose,
  onSelect,
  onTerminate,
  onTerminateAll,
  onConnectOther,
}: MobileSessionSwitcherSheetProps) {
  const t = useT();

  const disconnectAllButton = (
    <button
      type="button"
      className="iwr-btn iwr-btn--small iwr-btn--danger"
      data-testid="mobile-switcher-disconnect-all"
      onClick={() => {
        onClose();
        onTerminateAll();
      }}
    >
      {t("app.sessions.switcher.disconnectAll")}
    </button>
  );

  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title={t("app.sessions.switcher.title", {
        count: sessions.length,
        max: MAX_MOBILE_POOLED_SESSIONS,
      })}
      headerExtra={disconnectAllButton}
      className="iwr-session-switcher-sheet"
    >
      <div className="iwr-session-switcher" data-testid="mobile-session-switcher-sheet">
        <ul className="iwr-session-switcher__list">
          {sessions.map((s) => {
            const dotClass =
              s.peerState === "reconnecting"
                ? "iwr-minidock__dot iwr-minidock__dot--reconnecting"
                : "iwr-minidock__dot";
            const isScreenMode = s.mode === "control" || s.mode === "view";
            const previewLabel = isScreenMode ? (s.displayLabel || s.resolutionLabel) : null;
            const hasVideoThumb = isScreenMode && Boolean(s.thumbnailDataUrl);
            return (
              <li
                key={s.sessionId}
                className="iwr-session-switcher__card"
                data-testid={`mobile-switcher-card-${s.sessionId}`}
              >
                <div className="iwr-session-switcher__thumb" aria-hidden="true">
                  {hasVideoThumb && s.thumbnailDataUrl ? (
                    <img src={s.thumbnailDataUrl} alt="" />
                  ) : (
                    <div className="iwr-session-switcher__thumb-placeholder">
                      {s.mode === "file" ? (
                        <FolderOpen size={18} />
                      ) : s.mode === "terminal" ? (
                        <SquareTerminal size={18} />
                      ) : (
                        <PlatformIcon platform={s.platform} size={18} />
                      )}
                      {previewLabel ? (
                        <span className="iwr-session-switcher__thumb-label">{previewLabel}</span>
                      ) : null}
                    </div>
                  )}
                </div>

                <div className="iwr-session-switcher__body">
                  <div className="iwr-session-switcher__title-row">
                    <span className={dotClass} aria-hidden="true" />
                    <span className="iwr-session-switcher__title">{s.title}</span>
                  </div>
                  <SessionStatusMeta session={s} />
                </div>

                <div className="iwr-session-switcher__actions">
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--primary iwr-session-switcher__enter"
                    data-testid={`mobile-switcher-enter-${s.sessionId}`}
                    onClick={() => {
                      onClose();
                      onSelect(s.sessionId);
                    }}
                  >
                    {s.mode === "view" ? t("app.sessions.switcher.view") : t("app.sessions.switcher.enter")}
                  </button>
                  <button
                    type="button"
                    className="iwr-icon-btn iwr-icon-btn--danger iwr-session-switcher__kill"
                    data-testid={`mobile-switcher-kill-${s.sessionId}`}
                    aria-label={t("common.disconnect")}
                    title={t("common.disconnect")}
                    onClick={() => onTerminate(s.sessionId)}
                  >
                    <X size={16} aria-hidden />
                  </button>
                </div>
              </li>
            );
          })}
        </ul>

        <button
          type="button"
          className="iwr-btn iwr-session-switcher__add"
          onClick={() => {
            onClose();
            onConnectOther();
          }}
        >
          <Plus size={15} aria-hidden />
          <span>{t("app.sessions.switcher.connectOther")}</span>
        </button>
      </div>
    </BottomSheet>
  );
}
