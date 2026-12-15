import { useCallback, useEffect, useRef, useState } from "react";
import { AppWindow, Maximize2, RefreshCw, X } from "lucide-react";
import type { IControllerPeer, RemoteWindowInfo } from "@iwr/protocol";
import { BlinkyMark, emitBlinkyReaction } from "../shared/BrandMascot";
import { useT } from "../shared/i18n";

const SETTLE_RECHECK_DELAY_MS = 400;
const MAX_CANDIDATE_APPS = 3;

export interface VirtualWindowSummonCardProps {
  readonly active: boolean;
  readonly suppressed: boolean;
  readonly peer: IControllerPeer | null;
  readonly activeDisplayId: string | null;
  readonly dismissed: boolean;
  readonly onSummoned: () => void;
  readonly onDismiss: () => void;
  readonly onOpenWorkbench: () => void;
}

/**
 * Returns true only when the active virtual display has no un-minimized windows
 * (preserving backwards compatibility with legacy hosts that omit `onActiveDisplay`).
 */
export function shouldShowSummonCard(windows: readonly RemoteWindowInfo[]): boolean {
  if (windows.length === 0) return true;
  const reportsPerDisplay = windows.some((w) => w.onActiveDisplay !== undefined);
  if (!reportsPerDisplay) return false;
  return !windows.some((w) => w.onActiveDisplay === true && !w.minimized);
}

export function VirtualWindowSummonCard({
  active,
  suppressed,
  peer,
  activeDisplayId,
  dismissed,
  onSummoned,
  onDismiss,
  onOpenWorkbench,
}: VirtualWindowSummonCardProps) {
  const t = useT();
  const [windows, setWindows] = useState<readonly RemoteWindowInfo[]>([]);
  const [resolvedKey, setResolvedKey] = useState<string | null>(null);
  const [rechecking, setRechecking] = useState(false);
  const fetchEpochRef = useRef(0);

  const displayKey = activeDisplayId ?? "__virtual__";
  const canFetch = active && !suppressed && !dismissed && peer !== null;

  useEffect(() => {
    fetchEpochRef.current += 1;
    if (!canFetch) {
      setResolvedKey(null);
      setRechecking(false);
      return;
    }

    let cancelled = false;

    const runQuery = async () => {
      const reqId = ++fetchEpochRef.current;
      try {
        const list = await peer.listWindows();
        if (!cancelled && fetchEpochRef.current === reqId) {
          setWindows(list);
          setResolvedKey(displayKey);
        }
      } catch (err) {
        if (!cancelled && fetchEpochRef.current === reqId && err instanceof Error) {
          setResolvedKey(null);
        }
      }
    };

    void runQuery();
    const settleTimer = window.setTimeout(() => {
      void runQuery();
    }, SETTLE_RECHECK_DELAY_MS);

    return () => {
      cancelled = true;
      fetchEpochRef.current += 1;
      window.clearTimeout(settleTimer);
    };
  }, [canFetch, peer, displayKey]);

  const handleRecheck = useCallback(async () => {
    if (!peer || rechecking) return;
    const reqId = ++fetchEpochRef.current;
    setRechecking(true);
    try {
      const list = await peer.listWindows();
      if (fetchEpochRef.current === reqId) {
        setWindows(list);
        setResolvedKey(displayKey);
      }
    } catch (err) {
      if (fetchEpochRef.current === reqId && err instanceof Error) {
        setResolvedKey(null);
      }
    } finally {
      if (fetchEpochRef.current === reqId) {
        setRechecking(false);
      }
    }
  }, [displayKey, peer, rechecking]);

  const handleSummon = (win: RemoteWindowInfo) => {
    peer?.windowAction(win.id, "maximize");
    emitBlinkyReaction("happy", 700);
    onSummoned();
  };

  if (!canFetch || resolvedKey !== displayKey || !shouldShowSummonCard(windows)) {
    return null;
  }

  const candidates = windows
    .filter((w) => w.onActiveDisplay === false)
    .slice(0, MAX_CANDIDATE_APPS);

  return (
    <section
      className="iwr-summon-card"
      data-testid="virtual-window-summon"
      role="region"
      aria-label={t("viewer.summon.title")}
    >
      <div className="iwr-summon-card__header">
        <div className="iwr-summon-card__lead">
          <span className="iwr-summon-card__badge" aria-hidden="true">
            <BlinkyMark
              size={17}
              variant="glyph"
              mood={rechecking ? "connecting" : windows.length === 0 ? "peek" : "active"}
              calm
            />
          </span>
          <div className="iwr-summon-card__titles">
            <h2 className="iwr-summon-card__title">{t("viewer.summon.title")}</h2>
            {windows.length > 0 ? (
              <p className="iwr-summon-card__sub">{t("viewer.summon.subtitle")}</p>
            ) : null}
          </div>
        </div>
        <button
          type="button"
          className="iwr-summon-card__dismiss"
          aria-label={t("viewer.summon.dismiss")}
          title={t("viewer.summon.dismiss")}
          onClick={onDismiss}
        >
          <X size={16} aria-hidden="true" />
        </button>
      </div>

      {windows.length === 0 ? (
        <div className="iwr-summon-card__empty-body">
          <p className="iwr-summon-card__empty">{t("viewer.summon.emptyPc")}</p>
          <div className="iwr-summon-card__footer">
            <button
              type="button"
              className="iwr-summon-card__btn iwr-summon-card__btn--primary"
              disabled={rechecking}
              onClick={() => void handleRecheck()}
            >
              <RefreshCw
                size={14}
                className={rechecking ? "iwr-v-spin" : undefined}
                aria-hidden="true"
              />
              <span>{t("viewer.summon.recheck")}</span>
            </button>
          </div>
        </div>
      ) : (
        <>
          {candidates.length > 0 ? (
            <div className="iwr-summon-card__list" role="list">
              {candidates.map((win) => {
                const primaryLabel = win.title || win.appName;
                const secondaryLabel = win.title && win.title !== win.appName ? win.appName : null;
                return (
                  <div key={win.id} role="listitem" className="iwr-summon-card__item">
                    <button
                      type="button"
                      className="iwr-summon-card__row"
                      data-window-id={win.id}
                      onClick={() => handleSummon(win)}
                    >
                      <AppWindow size={16} className="iwr-summon-card__app-icon" aria-hidden="true" />
                      <span className="iwr-summon-card__info">
                        <span className="iwr-summon-card__win-title">{primaryLabel}</span>
                        {secondaryLabel ? (
                          <span className="iwr-summon-card__app-name">{secondaryLabel}</span>
                        ) : null}
                      </span>
                      <span className="iwr-summon-card__action">
                        <span>{t("viewer.workbench.summonFill")}</span>
                        <Maximize2 size={13} aria-hidden="true" />
                      </span>
                    </button>
                  </div>
                );
              })}
            </div>
          ) : null}

          <div className="iwr-summon-card__footer">
            <button
              type="button"
              className="iwr-summon-card__btn"
              onClick={onOpenWorkbench}
            >
              <span>{t("viewer.summon.viewAll", { count: windows.length })}</span>
            </button>
            {candidates.length === 0 ? (
              <button
                type="button"
                className="iwr-summon-card__btn"
                disabled={rechecking}
                onClick={() => void handleRecheck()}
              >
                <RefreshCw
                  size={14}
                  className={rechecking ? "iwr-v-spin" : undefined}
                  aria-hidden="true"
                />
                <span>{t("viewer.summon.recheck")}</span>
              </button>
            ) : null}
          </div>
        </>
      )}
    </section>
  );
}
