import { Minimize2, Plus } from "lucide-react";
import { useT } from "../shared/i18n";
import type { ViewerPooledSessionItem } from "./sessionPoolTypes";

export interface ViewerSessionStripProps {
  readonly currentSessionId?: string;
  readonly pooledSessions?: readonly ViewerPooledSessionItem[];
  readonly onCollapseToHome: () => void;
  readonly onStartNewConnection: () => void;
  readonly onSelectSession?: (sessionId: string) => void;
}

export function ViewerSessionStrip({
  currentSessionId,
  pooledSessions,
  onCollapseToHome,
  onStartNewConnection,
  onSelectSession,
}: ViewerSessionStripProps) {
  const t = useT();
  const sessions = pooledSessions ?? [];

  const formatSubLabel = (item: ViewerPooledSessionItem): string => {
    if (item.peerState === "closed") return t("viewer.session.closed");
    if (item.peerState === "reconnecting") return t("viewer.session.reconnecting");
    if (item.transfer && item.transfer.activeCount > 0) {
      return item.transfer.progressPct !== null
        ? t("viewer.session.transferringPct", { pct: item.transfer.progressPct })
        : t("viewer.session.transferring");
    }
    if (item.mode === "terminal") return t("viewer.toolbar.terminal");
    if (item.mode === "file") return t("viewer.toolbar.files");
    if (item.sessionId === currentSessionId) {
      return item.rttMs !== null
        ? `${t("viewer.session.currentControl")} · ${Math.round(item.rttMs)}ms`
        : t("viewer.session.currentControl");
    }
    return t("viewer.session.standby");
  };

  return (
    <div className="iwr-session-strip" data-testid="cc-session-strip">
      <div className="iwr-session-strip__actions">
        <button
          type="button"
          className="iwr-session-strip__action"
          data-testid="cc-collapse-home"
          onClick={(e) => {
            e.currentTarget.blur();
            onCollapseToHome();
          }}
        >
          <Minimize2 size={14} aria-hidden="true" />
          <span>{t("viewer.session.collapseToHome")}</span>
        </button>
        <button
          type="button"
          className="iwr-session-strip__action"
          data-testid="cc-new-connection"
          onClick={(e) => {
            e.currentTarget.blur();
            onStartNewConnection();
          }}
        >
          <Plus size={14} aria-hidden="true" />
          <span>{t("viewer.session.newConnection")}</span>
        </button>
      </div>

      {sessions.length >= 1 ? (
        <ul
          className="iwr-session-strip__pills"
          aria-label={t("viewer.session.activeInstances")}
        >
          {sessions.map((item) => {
            const isCurrent = item.sessionId === currentSessionId;
            const dotCls =
              item.peerState === "connected"
                ? "iwr-session-pill__dot iwr-session-pill__dot--connected"
                : item.peerState === "reconnecting"
                  ? "iwr-session-pill__dot iwr-session-pill__dot--reconnecting"
                  : "iwr-session-pill__dot";
            return (
              <li key={item.sessionId} className="iwr-session-strip__pill-item">
                <button
                  type="button"
                  data-testid={`cc-session-pill-${item.sessionId}`}
                  aria-current={isCurrent ? "true" : undefined}
                  className={
                    isCurrent
                      ? "iwr-session-pill iwr-session-pill--active"
                      : "iwr-session-pill"
                  }
                  onClick={(e) => {
                    e.currentTarget.blur();
                    onSelectSession?.(item.sessionId);
                  }}
                >
                  <span className={dotCls} aria-hidden="true" />
                  <span className="iwr-session-pill__meta">
                    <span className="iwr-session-pill__title">{item.title}</span>
                    <span className="iwr-session-pill__sub iwr-tabular">
                      {formatSubLabel(item)}
                    </span>
                  </span>
                </button>
              </li>
            );
          })}
        </ul>
      ) : null}
    </div>
  );
}
