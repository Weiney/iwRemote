import { useContext, useEffect, useId, useRef, useState } from "react";
import { X } from "lucide-react";
import {
  APPROVAL_TIMEOUT_MS,
  type AuthFailReason,
  type AuthRequiredInfo,
  type ConnectionStats,
  type PeerState,
} from "@iwr/protocol";
import { BlinkyMark, BlinkyScene, type BlinkyMood } from "../shared/BrandMascot";
import { AdapterContext } from "../shared/context";
import { useT, type TFunction } from "../shared/i18n";
import { formatBitrate, formatNumber } from "./format";
import type { Notice } from "./useViewerSession";
import { primeRemoteAudioContext } from "./useRemoteAudio";

const KNOWN_REASONS = new Set([
  "bad_password",
  "locked",
  "rejected",
  "timeout",
  "disabled",
  "busy",
  "user_hangup",
  "peer_hangup",
  "host_disconnect",
  "session_preempted",
  "peer_gone",
  "bind_failed",
  "auth_failed",
  "fingerprint_mismatch",
  "reciprocal_control",
  "self_connection",
  "unreachable",
  "protocol_error",
  "error",
]);

export function formatCloseReason(t: TFunction, reason: string | null | undefined): string {
  if (reason && KNOWN_REASONS.has(reason)) {
    return t(`viewer.reason.${reason}`);
  }
  return t("viewer.reason.generic");
}

export function MissingParamsScreen({ onClose }: { onClose(): void }) {
  const t = useT();
  return (
    <div className="iwr-overlay">
      <div className="iwr-v-card">
        <BlinkyMark size={36} mood="dizzy" />
        <h2 className="iwr-v-card__title">{t("viewer.sessionExpired")}</h2>
        <p className="iwr-v-card__desc">{t("viewer.sessionExpiredHint")}</p>
        <div className="iwr-v-card__actions">
          <button type="button" className="iwr-v-btn iwr-v-btn--primary" onClick={onClose}>
            {t("common.close")}
          </button>
        </div>
      </div>
    </div>
  );
}

export function ConnectingOverlay({
  targetName,
  peerState,
  hideCancel,
  suppressed,
  settling,
  leaving,
  onCancel,
}: {
  targetName: string;
  peerState: PeerState;
  hideCancel?: boolean;
  suppressed?: boolean;
  settling?: boolean;
  leaving?: boolean;
  onCancel(): void;
}) {
  const t = useT();
  const totalApprovalSec = Math.round(APPROVAL_TIMEOUT_MS / 1000);
  const [approvalRemainingSec, setApprovalRemainingSec] = useState(totalApprovalSec);

  useEffect(() => {
    if (peerState !== "awaiting-approval") return;
    const startedAt = Date.now();
    setApprovalRemainingSec(totalApprovalSec);
    const timer = window.setInterval(() => {
      const elapsedSec = Math.floor((Date.now() - startedAt) / 1000);
      setApprovalRemainingSec(Math.max(0, totalApprovalSec - elapsedSec));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [peerState, totalApprovalSec]);

  const activeStep =
    peerState === "awaiting-approval"
      ? "approval"
      : peerState === "authenticating"
        ? "auth"
        : "connect";

  const steps = [
    { id: "connect", label: t("viewer.step.connect") },
    { id: "auth", label: t("viewer.step.auth") },
    { id: "approval", label: t("viewer.step.approval") },
  ] as const;

  const activeIdx = steps.findIndex((s) => s.id === activeStep);
  const progressPct = activeIdx === 0 ? 33 : activeIdx === 1 ? 67 : 92;
  const isAwaitingApproval = peerState === "awaiting-approval";
  const overlayCls = [
    "iwr-overlay",
    "iwr-overlay--connecting",
    suppressed ? "iwr-overlay--suppressed" : "",
    settling ? "iwr-overlay--settling" : "",
    leaving ? "iwr-overlay--leaving" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={overlayCls} aria-hidden={suppressed || settling || leaving || undefined}>
      <div className="iwr-v-card">
        <div className="iwr-v-card__mascot" aria-hidden="true">
          <BlinkyScene kind={peerState === "awaiting-approval" ? "probing" : "connecting"} size="md" />
        </div>
        <h2 className="iwr-v-card__title">{t("viewer.connectingTo", { name: targetName })}</h2>
        <div className="iwr-steps-bar" aria-hidden="true">
          <div
            className={isAwaitingApproval ? "iwr-steps-bar__fill iwr-steps-bar__fill--waiting" : "iwr-steps-bar__fill"}
            style={{ width: `${progressPct}%` }}
          />
        </div>
        <ol className="iwr-steps">
          {steps.map((step, idx) => {
            const current = activeStep === step.id;
            const done = idx < activeIdx;
            return (
              <li
                key={step.id}
                className={`iwr-steps__item ${current ? "iwr-steps__item--active" : ""} ${done ? "iwr-steps__item--done" : ""}`}
                aria-current={current ? "step" : undefined}
              >
                {step.label}
              </li>
            );
          })}
        </ol>
        {isAwaitingApproval && (
          <div className="iwr-approval-status">
            <p className="iwr-v-card__meta iwr-v-card__countdown" role="status" aria-live="polite">
              <span className="iwr-approval-dot" aria-hidden="true" />
              <span>{t("viewer.approval.countdown", { sec: approvalRemainingSec })}</span>
            </p>
            <div className="iwr-approval-meter" aria-hidden="true">
              <div
                className="iwr-approval-meter__fill"
                style={{ animationDuration: `${APPROVAL_TIMEOUT_MS}ms` }}
              />
            </div>
          </div>
        )}
        {!hideCancel && (
          <div className="iwr-v-card__actions">
            <button type="button" className="iwr-v-btn" onClick={onCancel}>
              {t("common.cancel")}
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

export function AuthDialog({
  active = true,
  auth,
  remember: controlledRemember,
  onRememberChange,
  hasSavedPassword,
  unlockingSaved,
  savedPasswordError,
  onUseSavedPassword,
  onSubmitPassword,
  onRequestApproval,
  onCancel,
}: {
  active?: boolean;
  auth: AuthRequiredInfo;
  remember?: boolean;
  onRememberChange?(remember: boolean): void;
  hasSavedPassword?: boolean;
  unlockingSaved?: boolean;
  savedPasswordError?: string | null;
  onUseSavedPassword?(): void | Promise<void>;
  onSubmitPassword(pw: string, remember?: boolean): void;
  onRequestApproval(): void;
  onCancel(): void;
}) {
  const t = useT();
  const titleId = useId();
  const formRef = useRef<HTMLFormElement | null>(null);
  const onCancelRef = useRef(onCancel);
  onCancelRef.current = onCancel;
  const [password, setPassword] = useState("");
  const [pwFocused, setPwFocused] = useState(false);
  const [editedSincePrompt, setEditedSincePrompt] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [localRemember, setLocalRemember] = useState(controlledRemember ?? false);
  const remember = controlledRemember !== undefined ? controlledRemember : localRemember;
  const allowPassword = auth.methods.includes("password") || auth.methods.length === 0;
  const allowApprove = auth.methods.includes("approve");

  useEffect(() => {
    setSubmitting(false);
    setEditedSincePrompt(false);
    if (auth.reason !== "initial") {
      setPassword("");
    }
  }, [auth]);

  useEffect(() => {
    if (!active) return;
    const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const getFocusables = () => {
      const form = formRef.current;
      if (!form) return [];
      return Array.from(
        form.querySelectorAll<HTMLElement>(
          'button:not(:disabled), [href], input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])',
        ),
      ).filter((el) => el.getAttribute("aria-hidden") !== "true");
    };

    const form = formRef.current;
    if (form && !form.contains(document.activeElement)) {
      const focusables = getFocusables();
      const preferred = hasSavedPassword
        ? form.querySelector<HTMLElement>('[data-testid="auth-use-saved-password"]')
        : null;
      (preferred ?? focusables[0])?.focus();
    }

    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.key === "Escape" || e.code === "Escape") && !e.isComposing) {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        onCancelRef.current();
        return;
      }
      if (e.key !== "Tab") return;
      const focusables = getFocusables();
      if (focusables.length === 0) {
        e.preventDefault();
        return;
      }
      const first = focusables[0]!;
      const last = focusables[focusables.length - 1]!;
      const active = document.activeElement as HTMLElement | null;
      if (e.shiftKey) {
        if (!active || active === first || !formRef.current?.contains(active)) {
          e.preventDefault();
          last.focus();
        }
      } else if (!active || active === last || !formRef.current?.contains(active)) {
        e.preventDefault();
        first.focus();
      }
    };

    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      if (previousFocus && previousFocus.isConnected) {
        previousFocus.focus();
      }
    };
  }, [active]);

  const setRemember = (next: boolean) => {
    if (controlledRemember === undefined) {
      setLocalRemember(next);
    }
    onRememberChange?.(next);
  };

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!allowPassword || !password) return;
    primeRemoteAudioContext();
    setEditedSincePrompt(false);
    setSubmitting(true);
    onSubmitPassword(password, remember);
  };

  return (
    <div className="iwr-overlay iwr-overlay--modal">
      <form
        ref={formRef}
        className="iwr-v-card"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onSubmit={handleSubmit}
      >
        <div className="iwr-v-card__header">
          <BlinkyMark
            size={28}
            mood={
              submitting
                ? "connecting"
                : auth.reason !== "initial" && !editedSincePrompt
                  ? "error"
                  : pwFocused
                    ? "shy"
                    : "ready"
            }
          />
          <h2 id={titleId} className="iwr-v-card__title">
            {t("viewer.auth.title", { name: auth.host.name })}
          </h2>
        </div>
        {auth.reason !== "initial" && (
          <p className="iwr-v-alert iwr-v-alert--error" role="alert">
            {formatCloseReason(t, auth.reason)}
          </p>
        )}
        {savedPasswordError && (
          <p className="iwr-v-alert iwr-v-alert--error" role="alert">
            {savedPasswordError}
          </p>
        )}
        {auth.remaining !== undefined && (
          <p className="iwr-v-card__meta">{t("viewer.auth.remaining", { n: auth.remaining })}</p>
        )}
        {allowPassword && (
          <>
            <div className="iwr-v-field">
              <label className="iwr-v-field__label" htmlFor="iwr-viewer-auth-pw">
                {t("viewer.auth.password")}
              </label>
              <input
                id="iwr-viewer-auth-pw"
                className="iwr-v-input"
                type="password"
                autoFocus={!hasSavedPassword}
                value={password}
                onFocus={() => setPwFocused(true)}
                onBlur={() => setPwFocused(false)}
                onChange={(e) => {
                  setEditedSincePrompt(true);
                  setPassword(e.target.value);
                }}
                placeholder={t("viewer.auth.passwordPlaceholder")}
              />
            </div>
            <label className="iwr-v-check" htmlFor="iwr-viewer-auth-remember">
              <input
                id="iwr-viewer-auth-remember"
                type="checkbox"
                checked={remember}
                onChange={(e) => setRemember(e.target.checked)}
              />
              <span>{t("app.connect.remember")}</span>
            </label>
          </>
        )}
        <div className="iwr-v-card__actions">
          {allowPassword && hasSavedPassword && onUseSavedPassword && (
            <button
              type="button"
              className={!password ? "iwr-v-btn iwr-v-btn--primary" : "iwr-v-btn"}
              data-testid="auth-use-saved-password"
              disabled={unlockingSaved || submitting}
              onClick={() => {
                primeRemoteAudioContext();
                void onUseSavedPassword();
              }}
            >
              {unlockingSaved ? t("viewer.lock.authenticating") : t("viewer.auth.useSavedPassword")}
            </button>
          )}
          {allowPassword && (
            <button
              type="submit"
              className={password || !hasSavedPassword ? "iwr-v-btn iwr-v-btn--primary" : "iwr-v-btn"}
              disabled={!password}
            >
              {t("common.connect")}
            </button>
          )}
          {allowApprove && (
            <button
              type="button"
              className="iwr-v-btn"
              onClick={() => {
                primeRemoteAudioContext();
                onRequestApproval();
              }}
            >
              {t("viewer.auth.requestApproval")}
            </button>
          )}
          <button type="button" className="iwr-v-btn iwr-v-btn--ghost" onClick={onCancel}>
            {t("common.cancel")}
          </button>
        </div>
      </form>
    </div>
  );
}

export function ClosedOverlay({
  closedReason,
  authFail,
  reconnectError,
  onReconnect,
  onRetry,
  onClose,
}: {
  closedReason: string | null;
  authFail: AuthFailReason | null;
  reconnectError: string | null;
  onReconnect?(): void;
  onRetry?(): void;
  onClose(): void;
}) {
  const t = useT();
  const effectiveReason = authFail ?? closedReason;
  const reasonLabel = formatCloseReason(t, effectiveReason);
  const isSecurityAlert =
    effectiveReason === "fingerprint_mismatch" ||
    effectiveReason === "protocol_error" ||
    effectiveReason === "reciprocal_control" ||
    effectiveReason === "self_connection";
  const isCalmClose =
    !authFail &&
    !reconnectError &&
    (effectiveReason === null ||
      effectiveReason === "session_preempted" ||
      effectiveReason === "user_hangup" ||
      effectiveReason === "peer_hangup" ||
      effectiveReason === "host_disconnect");
  const isTransientWobble =
    !isSecurityAlert &&
    !authFail &&
    !reconnectError &&
    (effectiveReason === "peer_gone" ||
      effectiveReason === "timeout" ||
      effectiveReason === "unreachable" ||
      effectiveReason === "busy" ||
      effectiveReason === "locked");
  const closedMood: BlinkyMood = isCalmClose ? "paused" : isTransientWobble ? "dizzy" : "error";
  const handleRetry = onRetry ?? onReconnect;

  return (
    <div className="iwr-overlay">
      <div className="iwr-v-card">
        <BlinkyMark size={36} mood={closedMood} />
        <h2 className="iwr-v-card__title">{t("viewer.closed.title")}</h2>
        {isSecurityAlert ? (
          <p className="iwr-v-alert iwr-v-alert--error" role="alert">
            {reasonLabel}
          </p>
        ) : (
          <p className="iwr-v-card__desc">{reasonLabel}</p>
        )}
        {reconnectError && (
          <p className="iwr-v-alert iwr-v-alert--error" role="alert">
            {t("viewer.closed.reconnectFailed", { error: reconnectError })}
          </p>
        )}
        <div className="iwr-v-card__actions">
          {effectiveReason !== "fingerprint_mismatch" &&
            effectiveReason !== "self_connection" &&
            handleRetry && (
            <button
              type="button"
              className="iwr-v-btn iwr-v-btn--primary"
              onClick={() => {
                primeRemoteAudioContext();
                handleRetry();
              }}
            >
              {t("viewer.closed.reconnect")}
            </button>
          )}
          <button type="button" className="iwr-v-btn" onClick={onClose}>
            {t("common.close")}
          </button>
        </div>
      </div>
    </div>
  );
}

export const ErrorOverlay = ClosedOverlay;

export { StatsTelemetryHud as StatsOverlay } from "./StatsTelemetryHud";

function isInstantToastExit(): boolean {
  if (typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent)) {
    return true;
  }
  if (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  ) {
    return true;
  }
  return false;
}

export function ToastStack({ notices, onDismiss }: { notices: Notice[]; onDismiss(id: number): void }) {
  const t = useT();
  const adapter = useContext(AdapterContext);
  const instant = isInstantToastExit();
  const [rendered, setRendered] = useState<Array<{ notice: Notice; closing: boolean }>>(() =>
    notices.map((notice) => ({ notice, closing: false })),
  );
  const dismissTimersRef = useRef<Map<number, number>>(new Map());
  const exitTimersRef = useRef<Map<number, number>>(new Map());
  const seenNoticeIdsRef = useRef<Set<number>>(new Set());
  const onDismissRef = useRef(onDismiss);
  onDismissRef.current = onDismiss;

  useEffect(() => {
    const activeIds = new Set(notices.map((n) => n.id));
    let shouldTriggerInfoHaptic = false;
    for (const id of seenNoticeIdsRef.current) {
      if (!activeIds.has(id)) {
        seenNoticeIdsRef.current.delete(id);
      }
    }
    for (const n of notices) {
      if (!seenNoticeIdsRef.current.has(n.id)) {
        seenNoticeIdsRef.current.add(n.id);
        if (n.level === "info" && n.code !== "display_switched") {
          shouldTriggerInfoHaptic = true;
        }
      }
    }
    if (shouldTriggerInfoHaptic && adapter?.kind === "mobile") {
      adapter.triggerHaptic?.("light");
    }
    for (const [id, timer] of dismissTimersRef.current.entries()) {
      if (!activeIds.has(id)) {
        window.clearTimeout(timer);
        dismissTimersRef.current.delete(id);
      }
    }
    for (const n of notices) {
      if (!dismissTimersRef.current.has(n.id)) {
        const id = n.id;
        const timer = window.setTimeout(
          () => {
            dismissTimersRef.current.delete(id);
            onDismissRef.current(id);
          },
          n.action ? 5500 : 2800,
        );
        dismissTimersRef.current.set(id, timer);
      }
    }
  }, [notices]);

  useEffect(() => {
    if (instant) {
      for (const timer of exitTimersRef.current.values()) window.clearTimeout(timer);
      exitTimersRef.current.clear();
      setRendered(notices.map((notice) => ({ notice, closing: false })));
      return;
    }

    const activeById = new Map(notices.map((n) => [n.id, n]));
    const activeByCode = new Map<string, Notice>();
    for (const n of notices) {
      if (n.code) activeByCode.set(n.code, n);
    }
    for (const [id, timer] of exitTimersRef.current.entries()) {
      if (activeById.has(id)) {
        window.clearTimeout(timer);
        exitTimersRef.current.delete(id);
      }
    }

    setRendered((prev) => {
      const next: Array<{ notice: Notice; closing: boolean }> = [];
      const seen = new Set<number>();

      for (const item of prev) {
        const live = activeById.get(item.notice.id);
        if (live) {
          next.push({ notice: live, closing: false });
          seen.add(live.id);
        } else {
          const liveByCode = item.notice.code ? activeByCode.get(item.notice.code) : undefined;
          if (liveByCode && !seen.has(liveByCode.id)) {
            next.push({ notice: liveByCode, closing: false });
            seen.add(liveByCode.id);
            continue;
          }
          next.push({ notice: item.notice, closing: true });
          seen.add(item.notice.id);
          if (!exitTimersRef.current.has(item.notice.id)) {
            const id = item.notice.id;
            const timer = window.setTimeout(() => {
              exitTimersRef.current.delete(id);
              setRendered((cur) => cur.filter((entry) => entry.notice.id !== id));
            }, 165);
            exitTimersRef.current.set(id, timer);
          }
        }
      }

      for (const live of notices) {
        if (!seen.has(live.id)) {
          next.push({ notice: live, closing: false });
        }
      }
      return next;
    });
  }, [notices, instant]);

  useEffect(() => {
    return () => {
      for (const timer of dismissTimersRef.current.values()) window.clearTimeout(timer);
      dismissTimersRef.current.clear();
      for (const timer of exitTimersRef.current.values()) window.clearTimeout(timer);
      exitTimersRef.current.clear();
    };
  }, []);

  const items = instant ? notices.map((notice) => ({ notice, closing: false })) : rendered;
  if (items.length === 0) return null;

  return (
    <div className="iwr-toasts" aria-live="polite">
      {items.map(({ notice: n, closing }) => (
        <div
          key={n.id}
          className={`iwr-toast iwr-toast--${n.level}${closing ? " iwr-toast--closing" : ""}`}
          role="status"
          aria-hidden={closing || undefined}
          onClick={() => onDismiss(n.id)}
        >
          <BlinkyMark
            size={16}
            variant="glyph"
            mood={n.level === "error" ? "error" : n.level === "warn" ? "dizzy" : "happy"}
            calm
            className="iwr-toast__mascot"
          />
          <span className="iwr-toast__text">{n.text}</span>
          {n.action && (
            <button
              type="button"
              className="iwr-toast__action"
              onClick={(e) => {
                e.stopPropagation();
                n.action?.onClick();
                onDismiss(n.id);
              }}
            >
              {n.action.label}
            </button>
          )}
          <button
            type="button"
            className="iwr-toast__close"
            onClick={(e) => {
              e.stopPropagation();
              onDismiss(n.id);
            }}
            aria-label={t("common.close")}
            title={t("common.close")}
          >
            <X size={14} />
          </button>
        </div>
      ))}
    </div>
  );
}
