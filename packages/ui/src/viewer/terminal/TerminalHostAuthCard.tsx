import { useEffect, useRef, useState } from "react";
import type { HostAuthDialogOp } from "@iwr/protocol";
import { BlinkyMark } from "../../shared/BrandMascot";
import { useT } from "../../shared/i18n";
import type { TerminalHostAuthProps } from "./TerminalHostAuthBanner";

export { TerminalHostAuthBanner, type TerminalHostAuthProps } from "./TerminalHostAuthBanner";

const QUICK_KEYS = [
  { key: "enter", testId: "terminal-host-auth-enter-btn", labelKey: "viewer.terminal.authDialog.keyEnter" },
  { key: "tab", testId: "terminal-host-auth-tab-btn", labelKey: "viewer.terminal.authDialog.keyTab" },
  { key: "escape", testId: "terminal-host-auth-card-esc-btn", labelKey: "viewer.terminal.authDialog.keyEsc" },
] as const;

export function TerminalHostAuthCard({
  dialog,
  expanded,
  onToggleExpanded,
  onAction,
}: TerminalHostAuthProps) {
  const t = useT();
  const [password, setPassword] = useState("");
  const [pwFocused, setPwFocused] = useState(false);
  const [editedSinceError, setEditedSinceError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tapRing, setTapRing] = useState<{ readonly nx: number; readonly ny: number } | null>(null);
  const imgRef = useRef<HTMLImageElement | null>(null);
  const tapTimerRef = useRef<number | null>(null);
  const dialogId = dialog?.dialogId;
  const active = Boolean(dialog?.active);

  useEffect(() => {
    setPassword("");
    setPwFocused(false);
    setEditedSinceError(false);
    setError(null);
    setTapRing(null);
  }, [active, dialogId]);

  useEffect(() => {
    if (!expanded) setPwFocused(false);
  }, [expanded]);

  useEffect(() => {
    return () => {
      if (tapTimerRef.current !== null) {
        window.clearTimeout(tapTimerRef.current);
      }
    };
  }, []);

  if (!dialog?.active || !expanded) return null;

  const runAction = async (op: HostAuthDialogOp) => {
    if (!dialog.canInteract || busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await onAction(op, dialog.dialogId);
      if (!res.ok) {
        setEditedSinceError(false);
        setError(
          res.error
            ? t("viewer.terminal.authDialog.actionFailed", { error: res.error })
            : t("viewer.terminal.authDialog.actionErrorGeneric"),
        );
      } else if (op.kind === "submitText") {
        setPassword("");
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : "";
      setEditedSinceError(false);
      setError(
        msg
          ? t("viewer.terminal.authDialog.actionFailed", { error: msg })
          : t("viewer.terminal.authDialog.actionErrorGeneric"),
      );
    } finally {
      setBusy(false);
    }
  };

  const handleImageClick = (e: React.MouseEvent<HTMLImageElement>) => {
    if (!dialog.canInteract || busy || !imgRef.current) return;
    const rect = imgRef.current.getBoundingClientRect();
    const nx = Math.min(1, Math.max(0, (e.clientX - rect.left) / Math.max(1, rect.width)));
    const ny = Math.min(1, Math.max(0, (e.clientY - rect.top) / Math.max(1, rect.height)));
    if (tapTimerRef.current !== null) window.clearTimeout(tapTimerRef.current);
    setTapRing({ nx, ny });
    tapTimerRef.current = window.setTimeout(() => {
      tapTimerRef.current = null;
      setTapRing(null);
    }, 450);
    void runAction({ kind: "click", nx, ny });
  };

  const handleSubmit = (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!password || busy || !dialog.canInteract) return;
    void runAction({ kind: "submitText", text: password, pressEnter: true });
  };

  return (
    <div className="iwr-term-auth-layer">
      <div
        className="iwr-term-auth-card"
        data-testid="terminal-host-auth-card"
        role="region"
        aria-label={t("viewer.terminal.authDialog.cardLabel")}
      >
        <div className="iwr-term-auth-card__preview">
          {dialog.imageJpegBase64 ? (
            <>
              <div className="iwr-term-auth-card__img-wrap">
                <img
                  ref={imgRef}
                  data-testid="terminal-host-auth-image"
                  className="iwr-term-auth-card__img"
                  src={`data:image/jpeg;base64,${dialog.imageJpegBase64}`}
                  alt={t("viewer.terminal.authDialog.imageAlt")}
                  draggable={false}
                  onClick={handleImageClick}
                />
                {tapRing ? (
                  <span
                    className="iwr-term-auth-card__tap-ring"
                    style={{ left: `${tapRing.nx * 100}%`, top: `${tapRing.ny * 100}%` }}
                    aria-hidden="true"
                  >
                    <svg width="28" height="28" viewBox="0 0 28 28" fill="none">
                      <circle cx="14" cy="14" r="11" stroke="#f59e0b" strokeWidth="2" />
                    </svg>
                  </span>
                ) : null}
              </div>
              <p className="iwr-term-auth-card__hint">{t("viewer.terminal.authDialog.tapHint")}</p>
            </>
          ) : dialog.screenRecordingPermitted === false ? (
            <div className="iwr-term-auth-card__no-preview" data-testid="terminal-host-auth-no-preview">
              {t("viewer.terminal.authDialog.noPreview")}
            </div>
          ) : (
            <div className="iwr-term-auth-card__no-preview" data-testid="terminal-host-auth-loading-preview">
              {t("viewer.terminal.authDialog.loadingPreview")}
            </div>
          )}
        </div>

        {!dialog.canInteract ? (
          <p className="iwr-term-auth-card__readonly" data-testid="terminal-host-auth-readonly">
            {t("viewer.terminal.authDialog.readOnly")}
          </p>
        ) : (
          <>
            {error ? (
              <p className="iwr-term-auth-card__error" role="alert" data-testid="terminal-host-auth-error">
                {error}
              </p>
            ) : null}
            <form className="iwr-term-auth-card__form" onSubmit={handleSubmit}>
              <BlinkyMark
                size={20}
                variant="glyph"
                mood={busy ? "connecting" : error && !editedSinceError ? "error" : pwFocused ? "shy" : "ready"}
                calm
                className="iwr-term-auth-card__mascot"
              />
              <input
                type="password"
                className="iwr-v-input iwr-term-auth-card__input"
                data-testid="terminal-host-auth-password-input"
                aria-label={t("viewer.terminal.authDialog.passwordLabel")}
                placeholder={t("viewer.terminal.authDialog.passwordPlaceholder")}
                autoComplete="off"
                value={password}
                onFocus={() => setPwFocused(true)}
                onBlur={() => setPwFocused(false)}
                onChange={(e) => {
                  setEditedSinceError(true);
                  setPassword(e.target.value);
                }}
                onKeyDown={(e) => {
                  e.stopPropagation();
                }}
              />
              <button
                type="submit"
                className="iwr-v-btn iwr-v-btn--primary iwr-term-auth-card__submit"
                data-testid="terminal-host-auth-submit-btn"
                disabled={!password || busy}
              >
                <span className="iwr-term-auth-card__btn-stack">
                  <span className={busy ? "iwr-term-auth-card__btn-label--hidden" : undefined}>
                    {t("viewer.terminal.authDialog.submit")}
                  </span>
                  {busy ? (
                    <span className="iwr-term-auth-card__btn-busy" aria-hidden="true">
                      {t("viewer.terminal.authDialog.submitting")}
                    </span>
                  ) : null}
                </span>
              </button>
            </form>
            <div className="iwr-term-auth-card__keys">
              {QUICK_KEYS.map(({ key, testId, labelKey }) => (
                <button
                  key={key}
                  type="button"
                  className="iwr-v-btn iwr-v-btn--sm iwr-term-auth-card__key-btn"
                  data-testid={testId}
                  disabled={busy}
                  onClick={() => void runAction({ kind: "key", key })}
                >
                  {t(labelKey)}
                </button>
              ))}
            </div>
          </>
        )}
      </div>
    </div>
  );
}
