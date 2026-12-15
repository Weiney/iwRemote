import { useCallback, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { AlertTriangle } from "lucide-react";
import type { ActiveHostSession } from "@iwr/protocol";
import { BlinkyMark } from "../shared/BrandMascot";
import { useAdapter } from "../shared/context";
import { useT } from "../shared/i18n";
import { ModalPresence } from "../shared/primitives";
import { Dialog } from "./components";
import { isActiveConnectedSession } from "./format";
import { useLive, useSettings } from "./hooks";

export type CloseActionChoice = "minimize" | "quit";

export interface CloseConfirmModalProps {
  readonly open: boolean;
  readonly resetKey: number;
  readonly onClose: () => void;
}

export function CloseConfirmModal({ open, resetKey, onClose }: CloseConfirmModalProps) {
  const t = useT();
  const adapter = useAdapter();
  const { update } = useSettings();
  const radioName = useId();

  const [choice, setChoice] = useState<CloseActionChoice>("minimize");
  const [remember, setRemember] = useState(false);
  const [seenKey, setSeenKey] = useState(resetKey);

  if (seenKey !== resetKey) {
    setSeenKey(resetKey);
    setChoice("minimize");
    setRemember(false);
  }

  const minimizeRef = useRef<HTMLInputElement | null>(null);
  const quitRef = useRef<HTMLInputElement | null>(null);
  const confirmingRef = useRef(false);

  const host = adapter.canHost ? adapter.host : undefined;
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

  const handleRadioKeyDown = (e: KeyboardEvent<HTMLInputElement>, current: CloseActionChoice) => {
    if (e.key === "ArrowDown" || e.key === "ArrowRight" || e.key === "ArrowUp" || e.key === "ArrowLeft") {
      e.preventDefault();
      const next: CloseActionChoice = current === "minimize" ? "quit" : "minimize";
      setChoice(next);
      const target = next === "minimize" ? minimizeRef.current : quitRef.current;
      target?.focus();
    }
  };

  const handleConfirm = async () => {
    if (confirmingRef.current) return;
    confirmingRef.current = true;
    const selectedChoice = choice;
    const shouldRemember = remember;
    try {
      onClose();
      if (shouldRemember) {
        try {
          await update({ closeBehavior: selectedChoice });
        } catch { // no-excuse-ok: catch
          // Proceed with the user's chosen close action even if persistence fails
        }
      }
      if (selectedChoice === "minimize") {
        adapter.windowControls?.hideToTray?.();
      } else {
        adapter.windowControls?.quitApp?.();
      }
    } finally {
      confirmingRef.current = false;
    }
  };

  return (
    <ModalPresence open={open}>
      <Dialog
        title={t("app.closeModal.title")}
        subtitle={t("app.closeModal.subtitle")}
        headerIcon={
          <BlinkyMark
            size={26}
            mood={choice === "quit" ? (activeSessionCount > 0 ? "error" : "paused") : "ready"}
          />
        }
        width={420}
        onClose={onClose}
      >
        <form
          className="iwr-close-dialog"
          onSubmit={(e) => {
            e.preventDefault();
            if (choice === "minimize") void handleConfirm();
          }}
        >
          {activeSessionCount > 0 ? (
            <div className="iwr-banner iwr-banner--warning" role="status">
              <AlertTriangle size={14} aria-hidden />
              <span className="iwr-banner__text">
                {t("app.closeModal.activeWarning", { count: activeSessionCount })}
              </span>
            </div>
          ) : null}

          <div className="iwr-close-options" role="radiogroup" aria-label={t("app.closeModal.title")}>
            <label
              className={
                choice === "minimize" ? "iwr-close-option iwr-close-option--active" : "iwr-close-option"
              }
            >
              <input
                ref={minimizeRef}
                type="radio"
                className="iwr-close-option__radio"
                name={radioName}
                value="minimize"
                checked={choice === "minimize"}
                onChange={() => setChoice("minimize")}
                onKeyDown={(e) => handleRadioKeyDown(e, "minimize")}
              />
              <span className="iwr-close-option__body">
                <span className="iwr-close-option__head">
                  <span className="iwr-close-option__title">{t("app.closeModal.minimize.title")}</span>
                  <span className="iwr-close-option__badge">{t("app.closeModal.minimize.badge")}</span>
                </span>
                <span className="iwr-close-option__desc">{t("app.closeModal.minimize.desc")}</span>
              </span>
            </label>

            <label
              className={
                choice === "quit" ? "iwr-close-option iwr-close-option--active" : "iwr-close-option"
              }
            >
              <input
                ref={quitRef}
                type="radio"
                className="iwr-close-option__radio"
                name={radioName}
                value="quit"
                checked={choice === "quit"}
                onChange={() => setChoice("quit")}
                onKeyDown={(e) => handleRadioKeyDown(e, "quit")}
              />
              <span className="iwr-close-option__body">
                <span className="iwr-close-option__head">
                  <span className="iwr-close-option__title">{t("app.closeModal.quit.title")}</span>
                </span>
                <span className="iwr-close-option__desc">{t("app.closeModal.quit.desc")}</span>
              </span>
            </label>
          </div>

          <div className="iwr-close-dialog__footer">
            <label className="iwr-check">
              <input
                type="checkbox"
                checked={remember}
                onChange={(e) => setRemember(e.target.checked)}
              />
              <span>{t("app.closeModal.remember")}</span>
            </label>

            <div className="iwr-close-dialog__actions">
              <button type="button" className="iwr-btn" onClick={onClose}>
                {t("common.cancel")}
              </button>
              <button
                type={choice === "minimize" ? "submit" : "button"}
                className={choice === "quit" ? "iwr-btn iwr-btn--danger" : "iwr-btn iwr-btn--primary"}
                onClick={choice === "quit" ? () => void handleConfirm() : undefined}
              >
                {choice === "quit" ? t("app.closeModal.confirmQuit") : t("app.closeModal.confirmMinimize")}
              </button>
            </div>
          </div>
        </form>
      </Dialog>
    </ModalPresence>
  );
}
