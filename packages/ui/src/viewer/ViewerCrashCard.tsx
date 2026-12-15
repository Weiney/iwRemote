import { useT } from "../shared/i18n";

export interface ViewerCrashCardProps {
  readonly error: Error;
  readonly variant?: "viewer" | "root";
  readonly onRetry: () => void;
  readonly onClose: () => void;
  readonly closeLabel?: string;
}

/** Self-contained dark/themed recovery card rendered when a viewer slot or root shell boundary catches an error. */
export function ViewerCrashCard({
  error,
  variant = "viewer",
  onRetry,
  onClose,
  closeLabel,
}: ViewerCrashCardProps) {
  const t = useT();
  const isRoot = variant === "root";
  const title = isRoot ? t("viewer.crash.rootTitle") : t("viewer.crash.title");
  const desc = isRoot ? t("viewer.crash.rootDesc") : t("viewer.crash.desc");
  const secondaryLabel = closeLabel ?? (isRoot ? t("viewer.crash.returnHome") : t("viewer.crash.closeAndReturn"));

  return (
    <div
      className={isRoot ? "iwr-crash-overlay iwr-crash-overlay--root" : "iwr-crash-overlay"}
      data-testid={isRoot ? "root-crash-recovery" : "viewer-crash-recovery"}
      role="alertdialog"
      aria-modal="true"
      aria-label={title}
    >
      <div className="iwr-crash-card">
        <div className="iwr-crash-card__icon" aria-hidden="true">
          <svg
            width="22"
            height="22"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.9"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0Z" />
            <path d="M12 9v4" />
            <path d="M12 17h.01" />
          </svg>
        </div>
        <h2 className="iwr-crash-card__title">{title}</h2>
        <p className="iwr-crash-card__desc">{desc}</p>
        {error.message ? (
          <p className="iwr-crash-card__detail" title={error.message}>
            {error.message}
          </p>
        ) : null}
        <div className="iwr-crash-card__actions">
          <button type="button" className="iwr-crash-card__btn iwr-crash-card__btn--primary" onClick={onRetry}>
            {t("viewer.crash.retry")}
          </button>
          <button type="button" className="iwr-crash-card__btn" onClick={onClose}>
            {secondaryLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
