import { useCallback, useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import { ShieldCheck } from "lucide-react";
import { APPROVAL_TIMEOUT_MS, type ActiveHostSession, type IncomingRequest } from "@iwr/protocol";
import { BlinkyMark } from "../../shared/BrandMascot";
import { useAdapter } from "../../shared/context";
import { useT } from "../../shared/i18n";
import { PlatformIcon } from "../components";
import { formatPeerHost } from "../format";
import { useNow } from "../hooks";
import { isInteractiveDragTarget } from "../Shell";

function computeApprovalProgress(expiresAt: number, now: number, totalMs: number): number {
  return Math.min(1, Math.max(0, (expiresAt - now) / totalMs));
}

/** Lightweight desktop approval toast (#/approve/:sessionId, 360×184px): top progress bar + Accept / Reject. */
export function ApprovalWindow({ sessionId }: { sessionId: string }) {
  const t = useT();
  const adapter = useAdapter();
  const host = adapter.host;
  const [req, setReq] = useState<IncomingRequest | null | undefined>(undefined);
  const [answer, setAnswer] = useState<boolean | null>(null);
  const answered = useRef(false);
  const seenInSessionsRef = useRef(false);
  const closedRef = useRef(false);
  const startedAtRef = useRef<number>(Date.now());
  const totalMsRef = useRef<number>(APPROVAL_TIMEOUT_MS);
  const fillRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!host) {
      setReq(null);
      return;
    }
    let alive = true;
    host.getIncoming(sessionId).then(
      (r) => {
        if (!alive) return;
        if (r) {
          const arrivalNow = Date.now();
          startedAtRef.current = arrivalNow;
          totalMsRef.current = Math.max(APPROVAL_TIMEOUT_MS, r.expiresAt - arrivalNow);
        }
        setReq(r);
      },
      () => alive && setReq(null),
    );
    return () => {
      alive = false;
    };
  }, [host, sessionId]);

  useEffect(() => {
    if (!host) return;
    let alive = true;
    seenInSessionsRef.current = false;
    closedRef.current = false;

    const closeOnce = () => {
      if (closedRef.current) return;
      closedRef.current = true;
      adapter.windowControls?.close();
    };

    const handleSessions = (sessions: ActiveHostSession[]) => {
      if (!alive) return;
      const match = sessions.find((s) => s.sessionId === sessionId);
      if (match) {
        seenInSessionsRef.current = true;
        if (match.state === "connected") {
          closeOnce();
        }
      } else if (seenInSessionsRef.current) {
        closeOnce();
      }
    };

    const off = host.onSessions(handleSessions);
    host.listSessions().then(handleSessions, () => {});
    return () => {
      alive = false;
      off();
    };
  }, [adapter, host, sessionId]);

  const respond = useCallback(
    (accept: boolean) => {
      if (!host || answered.current) return;
      answered.current = true;
      setAnswer(accept);
      void host.respondIncoming(sessionId, accept);
    },
    [host, sessionId],
  );

  const pending = !!req && answer === null;
  const now = useNow(pending, 200);
  const remainingMs = req ? Math.max(0, req.expiresAt - now) : 0;
  const remaining = req ? Math.max(0, Math.ceil(remainingMs / 1000)) : 0;
  const isUrgent = pending && remainingMs < 8000;

  useLayoutEffect(() => {
    if (!fillRef.current) return;
    if (!req || answer !== null) {
      fillRef.current.style.transform = "scaleX(0)";
      return;
    }
    const p = computeApprovalProgress(req.expiresAt, Date.now(), totalMsRef.current);
    fillRef.current.style.transform = `scaleX(${p})`;
  }, [req, answer, now]);

  useEffect(() => {
    if (!pending || !req || typeof requestAnimationFrame !== "function") return;
    let rafId = 0;
    const tick = () => {
      if (fillRef.current) {
        const p = computeApprovalProgress(req.expiresAt, Date.now(), totalMsRef.current);
        fillRef.current.style.transform = `scaleX(${p})`;
      }
      rafId = requestAnimationFrame(tick);
    };
    rafId = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(rafId);
  }, [pending, req]);

  useEffect(() => {
    if (pending && remaining === 0) respond(false);
  }, [pending, remaining, respond]);

  useEffect(() => {
    if (!pending || !req) return;
    const delay = Math.max(0, req.expiresAt - Date.now());
    const timer = setTimeout(() => respond(false), delay);
    return () => clearTimeout(timer);
  }, [pending, req, respond]);

  if (req === undefined) {
    return (
      <div className="iwr-window iwr-approve iwr-approve--loading" aria-busy="true">
        <div className="iwr-approve__progress-track" aria-hidden>
          <div className="iwr-approve__progress-fill" style={{ transform: "scaleX(1)" }} />
        </div>
        <div className="iwr-approve__content">
          <div className="iwr-approve__top">
            <span className="iwr-skeleton iwr-skeleton--pill" />
            <span className="iwr-skeleton iwr-skeleton--short" />
          </div>
          <div className="iwr-approve__body iwr-approve__body--skeleton">
            <span className="iwr-skeleton iwr-skeleton--avatar" />
            <div className="iwr-approve__who-meta">
              <span className="iwr-skeleton iwr-skeleton--title" />
              <span className="iwr-skeleton iwr-skeleton--sub" />
            </div>
          </div>
          <div className="iwr-approve__footer">
            <span className="iwr-skeleton iwr-skeleton--btn" />
            <span className="iwr-skeleton iwr-skeleton--btn iwr-skeleton--btn-primary" />
          </div>
        </div>
      </div>
    );
  }
  if (req === null) {
    return (
      <div className="iwr-window iwr-approve">
        <div className="iwr-approve__content">
          <p className="iwr-approve__expired">{t("app.approve.expired")}</p>
          <div className="iwr-approve__footer iwr-approve__footer--done">
            <button
              type="button"
              className="iwr-btn iwr-approve__reject"
              onClick={() => adapter.windowControls?.close()}
            >
              {t("common.close")}
            </button>
          </div>
        </div>
      </div>
    );
  }

  const onTopMouseDown = (e: MouseEvent<HTMLDivElement>) => {
    if (e.button !== 0 || isInteractiveDragTarget(e.target)) return;
    adapter.windowControls?.startDrag?.();
  };

  const peerHost = formatPeerHost(req.remoteAddr, req.from.id);

  return (
    <div className="iwr-window iwr-approve">
      <div className="iwr-approve__progress-track" aria-hidden>
        <div
          ref={fillRef}
          className={isUrgent ? "iwr-approve__progress-fill iwr-approve__progress-fill--urgent" : "iwr-approve__progress-fill"}
        />
      </div>

      <div className="iwr-approve__content">
        <div className="iwr-approve__top" onMouseDown={onTopMouseDown}>
          <div className="iwr-approve__badge">
            <BlinkyMark size={18} mood={answer === false ? "paused" : answer === true ? "active" : "connecting"} />
            <span className="iwr-approve__badge-dot" aria-hidden />
            <h1 className="iwr-approve__title">{t("app.approve.title")}</h1>
          </div>
          {answer === null ? (
            <span className={isUrgent ? "iwr-approve__countdown iwr-approve__countdown--urgent iwr-tabular" : "iwr-approve__countdown iwr-tabular"}>
              {t("app.approve.countdown", { n: remaining })}
            </span>
          ) : (
            <span className={answer ? "iwr-approve__result iwr-approve__result--ok" : "iwr-approve__result"}>
              {answer ? t("app.approve.accepted") : t("app.approve.rejected")}
            </span>
          )}
        </div>

        <div className="iwr-approve__body">
          <span className="iwr-approve__avatar">
            <PlatformIcon platform={req.from.platform} size={18} />
          </span>
          <div className="iwr-approve__who-meta">
            <span className="iwr-approve__name" title={req.from.name}>
              {req.from.name}
            </span>
            <div className="iwr-approve__meta-row">
              <span className="iwr-approve__meta-ip iwr-mono iwr-tabular">{peerHost}</span>
              <span className="iwr-approve__meta-dot" aria-hidden>
                ·
              </span>
              <span className="iwr-approve__meta-chip">{t(`app.platform.${req.from.platform}`)}</span>
              <span className="iwr-approve__meta-chip iwr-approve__meta-chip--mode">
                {t(`app.mode.${req.mode}`)}
              </span>
            </div>
          </div>
        </div>

        {answer === null ? (
          <div className="iwr-approve__footer">
            <button
              type="button"
              className="iwr-btn iwr-approve__reject"
              onClick={() => respond(false)}
            >
              {t("app.approve.reject")}
            </button>
            <button
              type="button"
              className="iwr-btn iwr-btn--primary iwr-approve__accept"
              onClick={() => respond(true)}
            >
              <ShieldCheck size={14} aria-hidden />
              {t("app.approve.accept")}
            </button>
          </div>
        ) : (
          <div className="iwr-approve__footer iwr-approve__footer--done">
            <span className="iwr-approve__done-text">
              {answer ? t("app.approve.accepted") : t("app.approve.rejected")}
            </span>
          </div>
        )}
      </div>
    </div>
  );
}
