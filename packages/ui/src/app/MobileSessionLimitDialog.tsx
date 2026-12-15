import { useRef } from "react";
import { ArrowRightLeft, FolderOpen, SquareTerminal } from "lucide-react";
import { useT } from "../shared/i18n";
import { ModalPresence, usePresence } from "../shared/primitives";
import { Dialog, PlatformIcon } from "./components";
import { MAX_MOBILE_POOLED_SESSIONS, type MobilePooledSession } from "./mobileSessionTypes";

export interface MobileSessionLimitDialogProps {
  readonly open: boolean;
  readonly sessions: readonly MobilePooledSession[];
  readonly onReplace: (sessionId: string) => void;
  readonly onCancel: () => void;
}

export function MobileSessionLimitDialog({ open, sessions, onReplace, onCancel }: MobileSessionLimitDialogProps) {
  const t = useT();
  const { present } = usePresence(open, 170);
  const lastSessionsRef = useRef<readonly MobilePooledSession[]>(sessions);
  if (open && sessions.length > 0) {
    lastSessionsRef.current = sessions;
  }

  if (!present) return null;

  const visibleSessions = open ? sessions : lastSessionsRef.current;

  return (
    <ModalPresence open={open}>
      <Dialog
        title={t("app.sessions.limit.title", {
          count: visibleSessions.length,
          max: MAX_MOBILE_POOLED_SESSIONS,
        })}
        subtitle={t("app.sessions.limit.subtitle", { max: MAX_MOBILE_POOLED_SESSIONS })}
        width={420}
        onClose={onCancel}
      >
        <div className="iwr-session-limit" data-testid="mobile-session-limit-dialog">
          <ul className="iwr-session-limit__list">
            {visibleSessions.map((s) => (
              <li key={s.sessionId} className="iwr-session-limit__item">
                <div className="iwr-session-limit__meta">
                  <span className="iwr-device-avatar" aria-hidden="true">
                    {s.mode === "file" ? (
                      <FolderOpen size={15} />
                    ) : s.mode === "terminal" ? (
                      <SquareTerminal size={15} />
                    ) : (
                      <PlatformIcon platform={s.platform} size={15} />
                    )}
                  </span>
                  <div className="iwr-session-limit__text">
                    <span className="iwr-session-limit__title">{s.title}</span>
                    <span className="iwr-session-limit__sub">
                      <span className="iwr-session-limit__mode">{t(`app.mode.${s.mode}`)}</span>
                      {s.addr ? <span className="iwr-tabular">{s.addr}</span> : null}
                    </span>
                  </div>
                </div>
                <button
                  type="button"
                  className="iwr-btn iwr-btn--small iwr-btn--danger iwr-session-limit__replace"
                  data-testid={`mobile-limit-replace-${s.sessionId}`}
                  onClick={() => onReplace(s.sessionId)}
                >
                  <ArrowRightLeft size={13} aria-hidden />
                  <span>{t("app.sessions.limit.replace")}</span>
                </button>
              </li>
            ))}
          </ul>
          <div className="iwr-session-limit__footer">
            <button type="button" className="iwr-btn" onClick={onCancel}>
              {t("common.cancel")}
            </button>
          </div>
        </div>
      </Dialog>
    </ModalPresence>
  );
}
