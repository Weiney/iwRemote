import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent,
  type MouseEvent,
  type ReactNode,
} from "react";
import { GripVertical, MonitorSmartphone, Shield } from "lucide-react";
import type { ActiveHostSession, VirtualDisplayStatus } from "@iwr/protocol";
import { BlinkyMark } from "../../shared/BrandMascot";
import { useAdapter } from "../../shared/context";
import { useT } from "../../shared/i18n";
import { formatDuration, formatPeerHost, isActiveConnectedSession } from "../format";
import { useLive, useNow } from "../hooks";
import { isInteractiveDragTarget } from "../Shell";

const INITIAL_COLLAPSE_MS = 2300;
const LEAVE_COLLAPSE_MS = 460;
const BLUR_COLLAPSE_MS = 140;
const NATIVE_SHRINK_DELAY_MS = 280;

function IslandSlot({
  expanded,
  outerClassName,
  innerClassName,
  children,
}: {
  expanded: boolean;
  outerClassName: string;
  innerClassName: string;
  children: ReactNode;
}) {
  const innerRef = useRef<HTMLSpanElement | null>(null);
  const [contentWidth, setContentWidth] = useState<number | null>(null);

  useLayoutEffect(() => {
    const el = innerRef.current;
    if (!el) return;
    const measure = () => {
      const w = el.offsetWidth || Math.ceil(el.scrollWidth || 0);
      if (w > 0) {
        setContentWidth((prev) => (prev === w ? prev : w));
      }
    };
    measure();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(measure);
      ro.observe(el);
      return () => ro.disconnect();
    }
    return undefined;
  }, []);

  useLayoutEffect(() => {
    const el = innerRef.current;
    if (!el) return;
    const w = el.offsetWidth || Math.ceil(el.scrollWidth || 0);
    if (w > 0) {
      setContentWidth((prev) => (prev === w ? prev : w));
    }
  });

  const style = expanded
    ? contentWidth !== null
      ? { width: `${contentWidth}px` }
      : undefined
    : { width: "0px" };

  return (
    <span className={outerClassName} style={style} aria-hidden={!expanded || undefined}>
      <span ref={innerRef} className={innerClassName}>
        {children}
      </span>
    </span>
  );
}

/**
 * Hover-Morphing Session Micro-Capsule (#/control-bar):
 * Quiet micro-pill <-> Expanded full action capsule on a padded transparent stage.
 * CSS collapse finishes over 250ms before the native OS window shrinks at +280ms.
 * All semantic nodes stay mounted in DOM so tests and screen readers work in both states.
 */
export function ControlBar() {
  const t = useT();
  const adapter = useAdapter();
  const host = adapter.host;

  const [expanded, setExpanded] = useState(true);
  const hoveredRef = useRef(false);
  const focusWithinRef = useRef(false);
  const nativeExpandedRef = useRef(true);
  const collapseTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const shrinkTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const barRef = useRef<HTMLDivElement | null>(null);

  const sessions = useLive(
    useCallback(async () => (host ? host.listSessions() : []), [host]),
    useCallback((cb: (s: ActiveHostSession[]) => void) => (host ? host.onSessions(cb) : () => {}), [host]),
  );

  const loadVdd = useCallback(() => host!.getVirtualDisplayState!(), [host]);
  const subVdd = useCallback((cb: (s: VirtualDisplayStatus) => void) => host!.onVirtualDisplayState!(cb), [host]);
  const hasVdd = Boolean(host?.getVirtualDisplayState && host?.onVirtualDisplayState);
  const vdState = useLive(hasVdd ? loadVdd : null, hasVdd ? subVdd : null);

  const list = (sessions ?? []).filter(isActiveConnectedSession).sort((a, b) => a.startedAt - b.startedAt);
  const first = list[0];
  const hasSession = Boolean(first);
  const now = useNow(hasSession);
  const peerHost = first ? formatPeerHost(first.remoteAddr, first.controller.id) : "";
  const modeLabel =
    first?.mode === "view"
      ? t("app.bar.viewing")
      : first?.mode === "terminal"
        ? t("app.bar.terminal")
        : first?.mode === "file"
          ? t("app.mode.file")
          : t("app.bar.controlling");

  const clearCollapseTimer = useCallback(() => {
    if (collapseTimerRef.current !== null) {
      clearTimeout(collapseTimerRef.current);
      collapseTimerRef.current = null;
    }
  }, []);

  const clearShrinkTimer = useCallback(() => {
    if (shrinkTimerRef.current !== null) {
      clearTimeout(shrinkTimerRef.current);
      shrinkTimerRef.current = null;
    }
  }, []);

  const clearAllTimers = useCallback(() => {
    clearCollapseTimer();
    clearShrinkTimer();
  }, [clearCollapseTimer, clearShrinkTimer]);

  const expandBar = useCallback(() => {
    clearAllTimers();
    setExpanded(true);
    if (!nativeExpandedRef.current) {
      nativeExpandedRef.current = true;
      adapter.windowControls?.setBarExpanded?.(true);
    }
  }, [adapter, clearAllTimers]);

  const collapseNow = useCallback(() => {
    clearAllTimers();
    if (hoveredRef.current || focusWithinRef.current) return;
    setExpanded(false);
    shrinkTimerRef.current = setTimeout(() => {
      shrinkTimerRef.current = null;
      if (!hoveredRef.current && !focusWithinRef.current && nativeExpandedRef.current) {
        nativeExpandedRef.current = false;
        adapter.windowControls?.setBarExpanded?.(false);
      }
    }, NATIVE_SHRINK_DELAY_MS);
  }, [adapter, clearAllTimers]);

  const scheduleCollapse = useCallback(
    (delayMs: number) => {
      clearCollapseTimer();
      collapseTimerRef.current = setTimeout(() => {
        collapseTimerRef.current = null;
        collapseNow();
      }, delayMs);
    },
    [clearCollapseTimer, collapseNow],
  );

  useEffect(() => {
    if (!hasSession) {
      expandBar();
      return clearAllTimers;
    }
    if (!hoveredRef.current && !focusWithinRef.current) {
      scheduleCollapse(INITIAL_COLLAPSE_MS);
    }
    return clearAllTimers;
  }, [hasSession, expandBar, scheduleCollapse, clearAllTimers]);

  useEffect(() => {
    const handleWindowBlur = () => {
      hoveredRef.current = false;
      focusWithinRef.current = false;
      const active = document.activeElement;
      if (active instanceof HTMLElement && barRef.current?.contains(active)) {
        active.blur();
      }
      if (hasSession) {
        scheduleCollapse(BLUR_COLLAPSE_MS);
      }
    };

    const handleVisibilityChange = () => {
      if (document.hidden) {
        handleWindowBlur();
      }
    };

    window.addEventListener("blur", handleWindowBlur);
    window.addEventListener("pointercancel", handleWindowBlur);
    document.addEventListener("visibilitychange", handleVisibilityChange);

    const nativeBridge = (
      window as unknown as {
        __IWR_NATIVE__?: {
          onEvent?: (cb: (evt: { event: string; payload: unknown }) => void) => () => void;
        };
      }
    ).__IWR_NATIVE__;
    const offNativeBlur = nativeBridge?.onEvent?.((evt) => {
      if (evt.event === "window:blurred") {
        handleWindowBlur();
      }
    });

    return () => {
      window.removeEventListener("blur", handleWindowBlur);
      window.removeEventListener("pointercancel", handleWindowBlur);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
      offNativeBlur?.();
    };
  }, [hasSession, scheduleCollapse]);

  const onBarMouseEnter = () => {
    hoveredRef.current = true;
    expandBar();
  };

  const onBarMouseLeave = () => {
    hoveredRef.current = false;
    if (hasSession && !focusWithinRef.current) {
      scheduleCollapse(LEAVE_COLLAPSE_MS);
    }
  };

  const onBarFocusCapture = () => {
    if (typeof document !== "undefined" && !document.hasFocus()) return;
    focusWithinRef.current = true;
    expandBar();
  };

  const onBarBlurCapture = (e: FocusEvent<HTMLDivElement>) => {
    const nextFocused = e.relatedTarget;
    if (nextFocused instanceof Node && e.currentTarget.contains(nextFocused)) {
      return;
    }
    focusWithinRef.current = false;
    if (hasSession && !hoveredRef.current) {
      scheduleCollapse(LEAVE_COLLAPSE_MS);
    }
  };

  const onBarMouseDown = (e: MouseEvent<HTMLDivElement>) => {
    if (e.button !== 0 || isInteractiveDragTarget(e.target)) return;
    adapter.windowControls?.startDrag?.();
  };

  const isExpanded = !hasSession || expanded;
  const barClass = isExpanded ? "iwr-bar iwr-bar--expanded" : "iwr-bar iwr-bar--quiet";

  return (
    <div className="iwr-bar-root">
      <div
        ref={barRef}
        className={barClass}
        data-expanded={isExpanded ? "true" : "false"}
        onMouseDown={onBarMouseDown}
        onMouseEnter={onBarMouseEnter}
        onMouseLeave={onBarMouseLeave}
        onFocusCapture={onBarFocusCapture}
        onBlurCapture={onBarBlurCapture}
      >
        <IslandSlot
          expanded={isExpanded}
          outerClassName="iwr-bar__grip-wrap"
          innerClassName="iwr-bar__slot-inner iwr-bar__slot-inner--grip"
        >
          <GripVertical size={13} className="iwr-bar__grip" aria-hidden />
        </IslandSlot>
        {first ? (
          <>
            <BlinkyMark size={16} variant="glyph" mood={vdState?.privacyCurtain ? "privacy" : "active"} />
            <span className="iwr-bar__dot" aria-hidden />
            <IslandSlot
              expanded={isExpanded}
              outerClassName="iwr-bar__extra"
              innerClassName="iwr-bar__slot-inner"
            >
              <span className="iwr-bar__status">{modeLabel}</span>
            </IslandSlot>
            <span
              className="iwr-bar__name"
              title={peerHost ? `${first.controller.name} (${peerHost})` : first.controller.name}
            >
              {first.controller.name}
            </span>
            {peerHost ? (
              <IslandSlot
                expanded={isExpanded}
                outerClassName="iwr-bar__extra"
                innerClassName="iwr-bar__slot-inner"
              >
                <span className="iwr-bar__ip iwr-mono iwr-tabular">{peerHost}</span>
              </IslandSlot>
            ) : null}
            <span className="iwr-bar__time iwr-tabular">{formatDuration(now - first.startedAt)}</span>
            {list.length > 1 ? <span className="iwr-bar__more iwr-tabular">+{list.length - 1}</span> : null}
            <IslandSlot
              expanded={isExpanded}
              outerClassName="iwr-bar__extra iwr-bar__extra--tail"
              innerClassName="iwr-bar__slot-inner iwr-bar__slot-inner--tail"
            >
              {vdState && vdState.displays.length > 0 ? (
                <span className="iwr-bar__badge iwr-bar__badge--snug" title={t("app.bar.vdd")}>
                  <MonitorSmartphone size={11} aria-hidden />
                  {t("app.bar.vdd")}
                </span>
              ) : null}
              {vdState?.privacyCurtain ? (
                <span className="iwr-bar__badge" title={t("app.bar.privacy")}>
                  <Shield size={11} aria-hidden />
                  {t("app.bar.privacy")}
                </span>
              ) : null}
              <button
                type="button"
                className="iwr-btn iwr-btn--small iwr-btn--danger iwr-bar__btn"
                tabIndex={isExpanded ? 0 : -1}
                onClick={() => void host?.disconnectAll()}
              >
                {list.length > 1 ? t("app.bar.disconnectAll") : t("common.disconnect")}
              </button>
            </IslandSlot>
          </>
        ) : (
          <>
            <BlinkyMark size={16} variant="glyph" mood="ready" />
            <span className="iwr-bar__text">{t("app.bar.none")}</span>
          </>
        )}
      </div>
    </div>
  );
}
