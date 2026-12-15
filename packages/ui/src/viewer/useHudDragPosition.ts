import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  clampHudPosition,
  getDefaultHudPosition,
  type HudPosition,
  type HudSize,
  type ViewportInsets,
} from "./statsHudModel";

interface DragSession {
  readonly pointerId: number;
  readonly startClientX: number;
  readonly startClientY: number;
  readonly originX: number;
  readonly originY: number;
  moved: boolean;
}

export interface UseHudDragPositionOptions {
  readonly x: number | null;
  readonly y: number | null;
  readonly expanded: boolean;
  readonly isMobile: boolean;
  readonly onCommitPosition: (pos: HudPosition) => void;
  readonly onTapCompact: () => void;
}

const DRAG_THRESHOLD_PX = 5;
const ZERO_INSETS: ViewportInsets = { top: 0, right: 0, bottom: 0, left: 0 };
let cachedEnvInsets: { w: number; h: number; insets: ViewportInsets } | null = null;

function parseCssPx(value: string): number {
  const n = Number.parseFloat(value);
  return Number.isFinite(n) && n > 0 ? n : 0;
}

function readEnvSafeInsets(): ViewportInsets {
  if (typeof window === "undefined" || typeof document === "undefined" || !document.documentElement) {
    return ZERO_INSETS;
  }
  const w = window.innerWidth || 0;
  const h = window.innerHeight || 0;
  if (cachedEnvInsets && cachedEnvInsets.w === w && cachedEnvInsets.h === h) {
    return cachedEnvInsets.insets;
  }
  const probe = document.createElement("div");
  probe.setAttribute("aria-hidden", "true");
  probe.style.cssText =
    "position:fixed;top:0;left:0;width:0;height:0;visibility:hidden;pointer-events:none;" +
    "padding:env(safe-area-inset-top,0px) env(safe-area-inset-right,0px) env(safe-area-inset-bottom,0px) env(safe-area-inset-left,0px);";
  document.documentElement.appendChild(probe);
  const cs = window.getComputedStyle(probe);
  const insets: ViewportInsets = {
    top: parseCssPx(cs.paddingTop),
    right: parseCssPx(cs.paddingRight),
    bottom: parseCssPx(cs.paddingBottom),
    left: parseCssPx(cs.paddingLeft),
  };
  probe.remove();
  cachedEnvInsets = { w, h, insets };
  return insets;
}

function measureSafeInsets(el: HTMLElement | null): ViewportInsets {
  if (typeof window === "undefined" || typeof window.getComputedStyle !== "function") {
    return ZERO_INSETS;
  }
  const env = readEnvSafeInsets();
  const target =
    (typeof el?.closest === "function" ? el.closest(".iwr-viewer") : null) ??
    el?.parentElement ??
    (typeof document !== "undefined" ? document.documentElement : null);
  if (!target) return env;
  const cs = window.getComputedStyle(target);
  return {
    top: Math.max(env.top, parseCssPx(cs.getPropertyValue("--iwr-sim-safe-top"))),
    right: Math.max(env.right, parseCssPx(cs.getPropertyValue("--iwr-sim-safe-right"))),
    bottom: Math.max(env.bottom, parseCssPx(cs.getPropertyValue("--iwr-sim-safe-bottom"))),
    left: Math.max(env.left, parseCssPx(cs.getPropertyValue("--iwr-sim-safe-left"))),
  };
}

function measureViewportSize(el: HTMLElement | null): HudSize {
  const parent = el?.parentElement;
  if (parent) {
    const rect = parent.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      return { width: rect.width, height: rect.height };
    }
  }
  if (typeof window !== "undefined" && window.innerWidth > 0 && window.innerHeight > 0) {
    return { width: window.innerWidth, height: window.innerHeight };
  }
  return { width: 1024, height: 768 };
}

function measureHudSize(el: HTMLElement | null, expanded: boolean): HudSize {
  if (el) {
    const rect = el.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      return { width: rect.width, height: rect.height };
    }
  }
  return expanded ? { width: 296, height: 236 } : { width: 256, height: 32 };
}

function isNoDragTarget(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest("button, input, a, [data-stats-no-drag='true']"));
}

export function useHudDragPosition({
  x,
  y,
  expanded,
  isMobile,
  onCommitPosition,
  onTapCompact,
}: UseHudDragPositionOptions) {
  const hudRef = useRef<HTMLDivElement | null>(null);
  const dragRef = useRef<DragSession | null>(null);
  const suppressTapClickRef = useRef(false);
  const suppressTapTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [dragging, setDragging] = useState(false);
  const [livePos, setLivePos] = useState<HudPosition | null>(null);
  const [bounds, setBounds] = useState<{
    readonly hud: HudSize;
    readonly viewport: HudSize;
    readonly insets: ViewportInsets;
  }>(() => ({
    hud: measureHudSize(null, expanded),
    viewport: measureViewportSize(null),
    insets: measureSafeInsets(null),
  }));

  const clearSuppressTapTimer = useCallback(() => {
    if (suppressTapTimerRef.current !== null) {
      clearTimeout(suppressTapTimerRef.current);
      suppressTapTimerRef.current = null;
    }
  }, []);

  const abortActiveDrag = useCallback(() => {
    const drag = dragRef.current;
    dragRef.current = null;
    setDragging(false);
    setLivePos(null);
    clearSuppressTapTimer();
    suppressTapClickRef.current = false;
    if (drag) {
      try {
        hudRef.current?.releasePointerCapture?.(drag.pointerId);
      } catch { // no-excuse-ok: catch
        // Ignore inactive pointer capture or cross-realm DOMException.
      }
    }
  }, [clearSuppressTapTimer]);

  useEffect(() => {
    const syncBounds = () => {
      const el = hudRef.current;
      setBounds({
        hud: measureHudSize(el, expanded),
        viewport: measureViewportSize(el),
        insets: measureSafeInsets(el),
      });
    };
    const onResize = () => {
      cachedEnvInsets = null;
      syncBounds();
    };
    const onOrientationChange = () => {
      abortActiveDrag();
      cachedEnvInsets = null;
      syncBounds();
    };
    const onBlur = () => {
      abortActiveDrag();
    };
    const onVisibilityChange = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        abortActiveDrag();
      }
    };
    syncBounds();
    window.addEventListener("resize", onResize);
    window.addEventListener("orientationchange", onOrientationChange);
    window.addEventListener("blur", onBlur);
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibilityChange);
    }
    let ro: ResizeObserver | null = null;
    const el = hudRef.current;
    if (typeof ResizeObserver !== "undefined" && el) {
      ro = new ResizeObserver(syncBounds);
      ro.observe(el);
      if (el.parentElement) ro.observe(el.parentElement);
    }
    return () => {
      window.removeEventListener("resize", onResize);
      window.removeEventListener("orientationchange", onOrientationChange);
      window.removeEventListener("blur", onBlur);
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
      ro?.disconnect();
    };
  }, [expanded, abortActiveDrag]);

  useEffect(() => () => clearSuppressTapTimer(), [clearSuppressTapTimer]);

  const basePos = livePos ?? (x !== null && y !== null ? { x, y } : getDefaultHudPosition(isMobile));
  const pos = clampHudPosition(basePos, bounds.hud, bounds.viewport, bounds.insets);

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.pointerType === "mouse" && e.button !== 0) return;
    if (isNoDragTarget(e.target)) return;
    clearSuppressTapTimer();
    suppressTapClickRef.current = false;
    dragRef.current = {
      pointerId: e.pointerId,
      startClientX: e.clientX,
      startClientY: e.clientY,
      originX: pos.x,
      originY: pos.y,
      moved: false,
    };
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId);
    } catch { // no-excuse-ok: catch
      // Ignore synthetic events or cross-realm DOMException.
    }
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    const dx = e.clientX - drag.startClientX;
    const dy = e.clientY - drag.startClientY;
    if (!drag.moved && Math.hypot(dx, dy) < DRAG_THRESHOLD_PX) return;
    if (!drag.moved) {
      drag.moved = true;
      suppressTapClickRef.current = true;
      setDragging(true);
    }
    setLivePos(
      clampHudPosition(
        { x: drag.originX + dx, y: drag.originY + dy },
        measureHudSize(hudRef.current, expanded),
        measureViewportSize(hudRef.current),
        measureSafeInsets(hudRef.current),
      ),
    );
  };

  const finishPointer = (e: ReactPointerEvent<HTMLDivElement>, cancelled: boolean) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    dragRef.current = null;
    setDragging(false);
    setLivePos(null);
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch { // no-excuse-ok: catch
      // Ignore inactive pointer capture or cross-realm DOMException.
    }
    if (drag.moved || cancelled) {
      suppressTapClickRef.current = true;
      clearSuppressTapTimer();
      suppressTapTimerRef.current = setTimeout(() => {
        suppressTapTimerRef.current = null;
        suppressTapClickRef.current = false;
      }, 0);
    }
    if (drag.moved && !cancelled) {
      const finalPos = clampHudPosition(
        { x: drag.originX + (e.clientX - drag.startClientX), y: drag.originY + (e.clientY - drag.startClientY) },
        measureHudSize(hudRef.current, expanded),
        measureViewportSize(hudRef.current),
        measureSafeInsets(hudRef.current),
      );
      onCommitPosition(finalPos);
    }
  };

  const onLostPointerCapture = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.target === e.currentTarget && dragRef.current?.pointerId === e.pointerId) {
      abortActiveDrag();
    }
  };

  const onClick = (e: ReactMouseEvent<HTMLDivElement>) => {
    if (suppressTapClickRef.current) {
      clearSuppressTapTimer();
      suppressTapClickRef.current = false;
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    if (expanded || isNoDragTarget(e.target)) return;
    onTapCompact();
  };

  return {
    hudRef,
    pos,
    dragging,
    onPointerDown,
    onPointerMove,
    onPointerUp: (e: ReactPointerEvent<HTMLDivElement>) => finishPointer(e, false),
    onPointerCancel: (e: ReactPointerEvent<HTMLDivElement>) => finishPointer(e, true),
    onLostPointerCapture,
    onClick,
  };
}
