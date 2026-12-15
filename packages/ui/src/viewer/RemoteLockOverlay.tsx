import { useCallback, useEffect, useId, useRef, useState } from "react";
import { Check, Maximize2, Minimize2, Monitor, X } from "lucide-react";
import type { IControllerPeer, ScreenLockStatePayload, SessionMode } from "@iwr/protocol";
import { BlinkyMark, type BlinkyMood } from "../shared/BrandMascot";
import { useT } from "../shared/i18n";
import { useRemoteUnlock } from "./useRemoteUnlock";
import { primeRemoteAudioContext } from "./useRemoteAudio";

export type LockOverlayMode = "card" | "pill" | "hidden";

const PILL_AUTO_HIDE_MS = 3500;

export interface RemoteLockOverlayProps {
  active?: boolean;
  peer: IControllerPeer | null;
  screenLockState: ScreenLockStatePayload;
  sessionMode: SessionMode;
  hostFingerprint?: string | null;
  sessionScopeId?: string;
  mode?: LockOverlayMode;
  allowDismiss?: boolean;
  onModeChange?: (mode: LockOverlayMode) => void;
  onMinimizedChange?: (minimized: boolean) => void;
  onWakeDisplay?: () => void;
  onWakeAndDirectInput?: () => void;
  onDisconnect?: () => void;
}

function LockSwitch({
  label,
  checked,
  disabled,
  onToggle,
}: {
  label: string;
  checked: boolean;
  disabled?: boolean;
  onToggle: () => void;
}) {
  return (
    <div className="iwr-lock-switch-row">
      <span className="iwr-v-field__label">{label}</span>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        aria-label={label}
        disabled={disabled}
        className="iwr-lock-switch"
        onClick={onToggle}
      >
        <span className="iwr-lock-switch__track" aria-hidden="true">
          <span className="iwr-lock-switch__thumb" />
        </span>
      </button>
    </div>
  );
}

export function RemoteLockOverlay({
  active = true,
  peer,
  screenLockState,
  sessionMode,
  hostFingerprint,
  sessionScopeId,
  mode,
  allowDismiss,
  onModeChange,
  onMinimizedChange,
  onWakeDisplay,
  onWakeAndDirectInput,
  onDisconnect,
}: RemoteLockOverlayProps) {
  const t = useT();
  const titleId = useId();
  const pwId = useId();
  const pwInputRef = useRef<HTMLInputElement | null>(null);
  const [uncontrolledMode, setUncontrolledMode] = useState<LockOverlayMode>("card");
  const [pillHovered, setPillHovered] = useState(false);
  const [pwFocused, setPwFocused] = useState(false);
  const [editedSinceError, setEditedSinceError] = useState(false);
  const canDismiss = allowDismiss ?? (sessionMode === "control" || sessionMode === "view");
  const activeMode: LockOverlayMode = canDismiss ? (mode ?? uncontrolledMode) : "card";
  const blurPasswordInput = useCallback(() => {
    pwInputRef.current?.blur();
    if (typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
  }, []);
  const setActiveMode = useCallback(
    (next: LockOverlayMode) => {
      if (!canDismiss) return;
      if (next !== "card") {
        blurPasswordInput();
      }
      if (mode === undefined) setUncontrolledMode(next);
      onModeChange?.(next);
    },
    [blurPasswordInput, canDismiss, mode, onModeChange],
  );
  const canAttemptUnlock = sessionMode !== "view" && screenLockState.canUnlock;
  const u = useRemoteUnlock({ active, peer, canAttemptUnlock, screenLockState, hostFingerprint, sessionScopeId });
  const lockedOut = u.remainingAttempts === 0;
  const showSavedCard =
    canAttemptUnlock &&
    !u.autoUnlocking &&
    u.savedMeta.hasSaved &&
    !u.editingPassword &&
    !u.autoUnlockHalted;

  useEffect(() => {
    setEditedSinceError(false);
  }, [u.error]);

  useEffect(() => {
    if (activeMode !== "card" || !canAttemptUnlock || u.autoUnlocking || showSavedCard) {
      setPwFocused(false);
    }
  }, [activeMode, canAttemptUnlock, u.autoUnlocking, showSavedCard]);

  useEffect(() => {
    onMinimizedChange?.(activeMode !== "card");
  }, [activeMode, onMinimizedChange]);

  useEffect(() => {
    if (!active || activeMode !== "card" || !canDismiss) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.key !== "Escape" && e.code !== "Escape") || e.isComposing) return;
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      setActiveMode("pill");
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [active, activeMode, canDismiss, setActiveMode]);

  useEffect(() => {
    if (activeMode !== "pill") {
      setPillHovered(false);
      return;
    }
    if (pillHovered) return;
    const timer = window.setTimeout(() => {
      setActiveMode("hidden");
    }, PILL_AUTO_HIDE_MS);
    return () => window.clearTimeout(timer);
  }, [activeMode, pillHovered, setActiveMode]);

  const wakeOnly = useCallback(() => {
    if (onWakeDisplay) {
      onWakeDisplay();
    } else {
      peer?.wakeDisplay?.();
    }
  }, [onWakeDisplay, peer]);

  if (activeMode === "hidden") {
    return null;
  }

  if (activeMode === "pill") {
    return (
      <div
        className="iwr-lock-pill"
        data-testid="remote-lock-pill"
        role="status"
        onPointerEnter={() => setPillHovered(true)}
        onPointerLeave={() => setPillHovered(false)}
      >
        <BlinkyMark
          size={16}
          variant="glyph"
          mood={u.busy || u.authenticating ? "connecting" : sessionMode === "view" ? "peek" : "privacy"}
          calm
        />
        <span className="iwr-lock-pill__title">{t("viewer.lock.pillTitle")}</span>
        <button
          type="button"
          className="iwr-v-btn iwr-v-btn--ghost iwr-v-btn--sm"
          data-testid="remote-lock-pill-wake"
          onClick={wakeOnly}
        >
          <Monitor size={13} aria-hidden="true" />
          <span>{t("viewer.lock.wakeShort")}</span>
        </button>
        <button
          type="button"
          className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm"
          data-testid="remote-lock-expand"
          onClick={() => setActiveMode("card")}
        >
          <Maximize2 size={13} aria-hidden="true" />
          <span>{t("viewer.lock.expand")}</span>
        </button>
        <button
          type="button"
          className="iwr-v-iconbtn iwr-lock-pill__close"
          data-testid="remote-lock-dismiss"
          aria-label={t("viewer.lock.hidePill")}
          title={t("viewer.lock.hidePill")}
          onClick={() => setActiveMode("hidden")}
        >
          <X size={14} aria-hidden="true" />
        </button>
      </div>
    );
  }

  const requiresServiceBanner =
    sessionMode !== "view" && Boolean(screenLockState.requiresService) && !screenLockState.canUnlock;
  const readonlyMsg =
    sessionMode === "view"
      ? t("viewer.lock.viewOnly")
      : requiresServiceBanner
        ? t("viewer.lock.requiresService")
        : !screenLockState.canUnlock
          ? t("viewer.lock.unavailable")
          : null;
  const lockCardMood: BlinkyMood =
    u.busy || u.authenticating || u.autoUnlocking
      ? "connecting"
      : (Boolean(u.error) && !editedSinceError) || lockedOut
        ? "error"
        : !canAttemptUnlock
          ? sessionMode === "view"
            ? "peek"
            : "paused"
          : pwFocused
            ? "shy"
            : "privacy";

  return (
    <div
      className={canDismiss ? "iwr-overlay iwr-overlay--lock" : "iwr-overlay iwr-overlay--lock iwr-overlay--lock-strict"}
      data-testid="remote-lock-overlay"
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) {
          blurPasswordInput();
        }
      }}
    >
      <div
        className="iwr-v-card iwr-lock-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onPointerDown={(e) => {
          if (
            !(
              e.target instanceof HTMLElement &&
              e.target.closest("input, textarea, button, a, label, [role='switch'], [role='checkbox']")
            )
          ) {
            blurPasswordInput();
          }
        }}
      >
        <div className="iwr-lock-card__top">
          <div className="iwr-v-card__header">
            <span className="iwr-lock-card__badge" aria-hidden="true">
              <BlinkyMark size={26} mood={lockCardMood} calm />
            </span>
            <h2 id={titleId} className="iwr-v-card__title">{t("viewer.lock.title")}</h2>
          </div>
          {canDismiss && (
            <button
              type="button"
              className="iwr-v-iconbtn iwr-lock-card__min"
              aria-label={t("viewer.lock.minimize")}
              title={t("viewer.lock.minimize")}
              onClick={() => setActiveMode("pill")}
            >
              <Minimize2 size={15} aria-hidden="true" />
            </button>
          )}
        </div>

        {readonlyMsg ? (
          requiresServiceBanner ? (
            <p
              className="iwr-v-alert iwr-v-alert--error"
              role="alert"
              data-testid="remote-lock-service-banner"
            >
              {readonlyMsg}
            </p>
          ) : (
            <p className="iwr-v-card__desc">{readonlyMsg}</p>
          )
        ) : u.autoUnlocking ? (
          <p className="iwr-v-card__desc" role="status">
            {u.authenticating ? t("viewer.lock.authenticating") : t("viewer.lock.autoUnlocking")}
          </p>
        ) : (
          <>
            {u.error ? <p className="iwr-v-alert iwr-v-alert--error" role="alert">{u.error}</p> : null}
            {u.authHint ? <p className="iwr-v-card__meta" role="status">{u.authHint}</p> : null}
            {u.remainingAttempts !== undefined ? (
              <p className="iwr-v-card__meta">
                {lockedOut ? t("viewer.lock.lockedOut") : t("viewer.lock.remainingAttempts", { n: u.remainingAttempts })}
              </p>
            ) : null}

            {showSavedCard ? (
              <div className="iwr-lock-saved">
                <button
                  type="button"
                  className="iwr-v-btn iwr-v-btn--primary iwr-lock-card__cta"
                  data-testid="remote-lock-quick-unlock"
                  disabled={u.busy || u.authenticating || lockedOut}
                  onClick={() => {
                    primeRemoteAudioContext();
                    void u.unlockWithSaved(false);
                  }}
                >
                  {u.authenticating
                    ? t("viewer.lock.authenticating")
                    : u.busy
                      ? t("viewer.lock.unlocking")
                      : t("viewer.lock.quickUnlock")}
                </button>
                <LockSwitch
                  label={t("viewer.lock.autoUnlockToggle")}
                  checked={u.savedMeta.autoUnlock}
                  disabled={u.authenticating || u.busy}
                  onToggle={() => {
                    primeRemoteAudioContext();
                    void u.toggleSavedAutoUnlock();
                  }}
                />
                <div className="iwr-lock-links">
                  <button
                    type="button"
                    className="iwr-v-btn iwr-v-btn--ghost iwr-v-btn--sm"
                    disabled={u.authenticating || u.busy}
                    onClick={u.startEditing}
                  >
                    {t("viewer.lock.changePassword")}
                  </button>
                  <button
                    type="button"
                    className="iwr-v-btn iwr-v-btn--ghost iwr-v-btn--sm iwr-lock-links__danger"
                    disabled={u.authenticating || u.busy}
                    onClick={() => {
                      primeRemoteAudioContext();
                      void u.clearSaved();
                    }}
                  >
                    {t("viewer.lock.clearSaved")}
                  </button>
                </div>
              </div>
            ) : (
              <form
                className="iwr-lock-form"
                onSubmit={(e) => {
                  setEditedSinceError(false);
                  primeRemoteAudioContext();
                  u.submitManual(e);
                }}
              >
                <div className="iwr-v-field">
                  <div className="iwr-lock-field__head">
                    <label className="iwr-v-field__label" htmlFor={pwId}>{t("viewer.lock.passwordLabel")}</label>
                    {pwFocused ? (
                      <button
                        type="button"
                        className="iwr-lock-field__hide-kb"
                        data-testid="remote-lock-hide-keyboard"
                        onPointerDown={(e) => {
                          e.preventDefault();
                          blurPasswordInput();
                        }}
                        onClick={blurPasswordInput}
                      >
                        {t("viewer.lock.hideKeyboard")}
                      </button>
                    ) : null}
                  </div>
                  <input
                    ref={pwInputRef}
                    id={pwId}
                    className="iwr-v-input iwr-lock-card__input"
                    type="password"
                    autoComplete="off"
                    autoFocus
                    value={u.password}
                    onFocus={() => setPwFocused(true)}
                    onBlur={() => setPwFocused(false)}
                    onChange={(e) => {
                      setEditedSinceError(true);
                      u.setPassword(e.target.value);
                    }}
                    placeholder={t("viewer.lock.passwordPlaceholder")}
                  />
                </div>
                <button
                  type="button"
                  role="checkbox"
                  aria-checked={u.saveChecked}
                  disabled={!u.validFp}
                  className="iwr-lock-check-btn"
                  onClick={() => {
                    const next = !u.saveChecked;
                    u.setSaveChecked(next);
                    if (!next) u.setAutoUnlockChecked(false);
                  }}
                >
                  <span
                    className={
                      u.saveChecked ? "iwr-lock-check-box iwr-lock-check-box--checked" : "iwr-lock-check-box"
                    }
                    aria-hidden="true"
                  >
                    {u.saveChecked ? <Check size={12} strokeWidth={3} /> : null}
                  </span>
                  <span>{t("viewer.lock.saveCred")}</span>
                </button>
                {u.validFp && u.saveChecked ? (
                  <LockSwitch
                    label={t("viewer.lock.autoUnlockNext")}
                    checked={u.autoUnlockChecked}
                    onToggle={() => u.setAutoUnlockChecked((v) => !v)}
                  />
                ) : null}
                <div className="iwr-v-card__actions">
                  <button
                    type="submit"
                    className="iwr-v-btn iwr-v-btn--primary iwr-lock-card__cta"
                    disabled={!u.password || u.busy || lockedOut}
                  >
                    {u.busy ? t("viewer.lock.unlocking") : t("viewer.lock.unlockBtn")}
                  </button>
                  {u.savedMeta.hasSaved && !u.autoUnlockHalted ? (
                    <button type="button" className="iwr-v-btn iwr-v-btn--ghost" onClick={() => u.setEditingPassword(false)}>
                      {t("viewer.lock.cancelEdit")}
                    </button>
                  ) : null}
                </div>
              </form>
            )}
          </>
        )}

        {canDismiss && (
          sessionMode === "control" ? (
            <button
              type="button"
              className="iwr-v-btn iwr-v-btn--ghost iwr-lock-card__secondary"
              data-testid="remote-lock-wake-direct"
              onClick={() => {
                blurPasswordInput();
                if (onWakeAndDirectInput) {
                  onWakeAndDirectInput();
                } else {
                  wakeOnly();
                  setActiveMode("pill");
                }
              }}
            >
              <Monitor size={15} aria-hidden="true" />
              <span>{t("viewer.lock.wakeAndDirectInput")}</span>
            </button>
          ) : (
            <button
              type="button"
              className="iwr-v-btn iwr-v-btn--ghost iwr-lock-card__secondary"
              data-testid="remote-lock-wake-display"
              onClick={() => {
                blurPasswordInput();
                wakeOnly();
                setActiveMode("pill");
              }}
            >
              <Monitor size={15} aria-hidden="true" />
              <span>{t("viewer.lock.wakeDisplay")}</span>
            </button>
          )
        )}
        {onDisconnect && (
          <button
            type="button"
            className={
              canDismiss
                ? "iwr-v-btn iwr-v-btn--ghost iwr-lock-card__disconnect"
                : "iwr-v-btn iwr-v-btn--ghost iwr-lock-card__secondary"
            }
            data-testid="remote-lock-disconnect"
            onClick={() => {
              blurPasswordInput();
              onDisconnect();
            }}
          >
            <span>{t("common.disconnect")}</span>
          </button>
        )}
      </div>
    </div>
  );
}
