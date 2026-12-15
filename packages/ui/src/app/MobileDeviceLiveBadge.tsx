import { useT } from "../shared/i18n";
import type { MobilePooledSession } from "./mobileSessionTypes";

export function formatLiveSessionBadgeLabel(
  session: MobilePooledSession,
  t: (key: string, params?: Record<string, string | number>) => string,
): string {
  switch (session.mode) {
    case "control":
      return t("app.sessions.live.control");
    case "view":
      return t("app.sessions.live.view");
    case "terminal":
      return t("app.sessions.live.terminal");
    case "file": {
      if (session.transfer && session.transfer.activeCount > 0 && session.transfer.progressPct !== null) {
        return t("app.sessions.live.filePct", {
          pct: Math.max(0, Math.min(100, Math.round(session.transfer.progressPct))),
        });
      }
      return t("app.sessions.live.file");
    }
  }
}

export function MobileDeviceLiveBadge({ sessions }: { readonly sessions: readonly MobilePooledSession[] }) {
  const t = useT();
  const primary = sessions[0];
  if (!primary) return null;

  return (
    <span className="iwr-live-session-badge" data-testid={`mobile-live-badge-${primary.sessionId}`}>
      <span className="iwr-live-session-badge__dot" aria-hidden="true" />
      <span>{formatLiveSessionBadgeLabel(primary, t)}</span>
    </span>
  );
}

export function MobileDeviceResumeButton({
  session,
  onResume,
  disabled,
  className,
}: {
  readonly session: MobilePooledSession;
  readonly onResume: (sessionId: string) => void;
  readonly disabled?: boolean;
  readonly className?: string;
}) {
  const t = useT();

  return (
    <button
      type="button"
      className={["iwr-btn iwr-btn--small iwr-btn--compact iwr-live-resume-btn", className]
        .filter(Boolean)
        .join(" ")}
      data-testid={`mobile-device-resume-${session.sessionId}`}
      disabled={disabled}
      onClick={() => onResume(session.sessionId)}
    >
      {t("app.sessions.resume")}
    </button>
  );
}
