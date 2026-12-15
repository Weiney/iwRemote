import { useCallback, useEffect, useRef, useState, type PointerEvent, type SyntheticEvent } from "react";
import type { HapticFeedbackKind } from "@iwr/protocol";
import {
  GHOST_CLICK_GUARD_MS,
  GHOST_CLICK_RADIUS_PX,
  HORIZ_AXIS_RATIO,
  JITTER_CANCEL_PX,
  LONG_PRESS_BLOOM_MS,
  PRESS_CHARGE_MS,
  RESIDENT_MAX_DRAG_PX,
  SWIPE_ENGAGE_PX,
  SWIPE_UP_AXIS_RATIO,
  resolveHorizontalCommitDir,
  resolveRadialHubCenter,
  stepHorizontalSwipe,
  stepRadialDrag,
  stepVerticalSwipe,
  tryCapturePointer,
  tryReleasePointer,
  type ActiveGesture,
} from "./capsuleSwipeMath";
import type { RadialMenuItem, RadialSide } from "./mobileRadialModel";

interface GhostClickGuard {
  readonly startX: number;
  readonly startY: number;
  readonly liftX: number;
  readonly liftY: number;
  readonly targetEl: HTMLElement | null;
  readonly armedAt: number;
  timer: ReturnType<typeof setTimeout> | null;
  cleanup: () => void;
}

export interface UseCapsuleGestureOptions {
  readonly side: RadialSide;
  readonly disabled: boolean;
  readonly radialOpen: boolean;
  readonly longPressEnabled?: boolean;
  readonly horizontalEnabled?: boolean;
  readonly canCommitHorizontal?: boolean;
  readonly radialItems: readonly RadialMenuItem[];
  readonly onHaptic?: (kind: HapticFeedbackKind) => void;
  readonly onSwipeUpCommit: () => void;
  readonly onHorizontalCommit?: (dir: 1 | -1) => void;
  readonly onRadialOpen: (side: RadialSide) => void;
  readonly onRadialHoverChange: (index: number | null) => void;
  readonly onRadialClose: () => void;
}

export function useCapsuleGesture(options: UseCapsuleGestureOptions) {
  const [swipeX, setSwipeX] = useState(0);
  const [swipeY, setSwipeY] = useState(0);
  const [isSwiping, setIsSwiping] = useState(false);
  const [verticalSwiping, setVerticalSwiping] = useState(false);
  const [swipeUpArmed, setSwipeUpArmed] = useState(false);
  const [isHorizontalArmed, setIsHorizontalArmed] = useState(false);
  const [isPressCharging, setIsPressCharging] = useState(false);

  const optsRef = useRef(options);
  optsRef.current = options;
  const stateRef = useRef<ActiveGesture | null>(null);
  const targetElRef = useRef<HTMLElement | null>(null);
  const chargeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const longPressTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const suppressClickRef = useRef(false);
  const suppressClickTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const ghostGuardRef = useRef<GhostClickGuard | null>(null);

  const clearPressTimers = useCallback(() => {
    if (chargeTimerRef.current !== null) { clearTimeout(chargeTimerRef.current); chargeTimerRef.current = null; }
    if (longPressTimerRef.current !== null) { clearTimeout(longPressTimerRef.current); longPressTimerRef.current = null; }
    setIsPressCharging(false);
  }, []);

  const disarmGhostClickGuard = useCallback(() => {
    const guard = ghostGuardRef.current;
    if (!guard) return;
    ghostGuardRef.current = null;
    if (guard.timer !== null) {
      clearTimeout(guard.timer);
      guard.timer = null;
    }
    guard.cleanup();
  }, []);

  const armGhostClickGuard = useCallback((
    startX: number,
    startY: number,
    liftX: number,
    liftY: number,
    targetEl: HTMLElement | null,
  ) => {
    disarmGhostClickGuard();
    if (typeof window === "undefined") return;
    const armedAt = Date.now();
    const onWindowClickCapture = (e: MouseEvent) => {
      const activeGuard = ghostGuardRef.current;
      if (!activeGuard) return;
      if (Date.now() - activeGuard.armedAt > GHOST_CLICK_GUARD_MS) {
        disarmGhostClickGuard();
        return;
      }
      const insideCapsule =
        activeGuard.targetEl !== null &&
        e.target instanceof Node &&
        activeGuard.targetEl.contains(e.target);
      const nearStart = Math.hypot(e.clientX - activeGuard.startX, e.clientY - activeGuard.startY) <= GHOST_CLICK_RADIUS_PX;
      const nearLift = Math.hypot(e.clientX - activeGuard.liftX, e.clientY - activeGuard.liftY) <= GHOST_CLICK_RADIUS_PX;
      if (!insideCapsule && !nearStart && !nearLift) {
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      if (suppressClickTimerRef.current !== null) {
        clearTimeout(suppressClickTimerRef.current);
        suppressClickTimerRef.current = null;
      }
      suppressClickRef.current = false;
      disarmGhostClickGuard();
    };
    const onWindowPointerDownCapture = () => {
      disarmGhostClickGuard();
    };
    window.addEventListener("click", onWindowClickCapture, true);
    window.addEventListener("pointerdown", onWindowPointerDownCapture, true);
    const cleanup = () => {
      window.removeEventListener("click", onWindowClickCapture, true);
      window.removeEventListener("pointerdown", onWindowPointerDownCapture, true);
    };
    const timer = setTimeout(disarmGhostClickGuard, GHOST_CLICK_GUARD_MS);
    ghostGuardRef.current = { startX, startY, liftX, liftY, targetEl, armedAt, timer, cleanup };
  }, [disarmGhostClickGuard]);

  const resetVisualState = useCallback(() => {
    setSwipeX(0); setSwipeY(0); setIsSwiping(false);
    setVerticalSwiping(false); setSwipeUpArmed(false);
    setIsHorizontalArmed(false); setIsPressCharging(false);
  }, []);

  const cancelActiveGesture = useCallback((closeRadial: boolean) => {
    const active = stateRef.current;
    const prevPhase = active?.phase;
    clearPressTimers();
    if (active) {
      tryReleasePointer(targetElRef.current, active.pointerId);
    }
    stateRef.current = null;
    suppressClickRef.current = false;
    if (suppressClickTimerRef.current !== null) {
      clearTimeout(suppressClickTimerRef.current);
      suppressClickTimerRef.current = null;
    }
    resetVisualState();
    if (closeRadial && prevPhase === "radial") {
      optsRef.current.onRadialClose();
    }
  }, [clearPressTimers, resetVisualState]);

  const longPressEnabled = options.longPressEnabled !== false;
  useEffect(() => {
    if (longPressEnabled) return;
    clearPressTimers();
  }, [longPressEnabled, clearPressTimers]);

  useEffect(() => {
    if (!options.disabled || !stateRef.current) return;
    cancelActiveGesture(true);
  }, [options.disabled, cancelActiveGesture]);

  useEffect(() => {
    if (typeof window === "undefined" || typeof document === "undefined") return;
    const onBlur = () => cancelActiveGesture(true);
    const onVisibility = () => {
      if (document.visibilityState === "hidden") cancelActiveGesture(true);
    };
    const onOrientationChange = () => cancelActiveGesture(true);
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("orientationchange", onOrientationChange);
    return () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("orientationchange", onOrientationChange);
    };
  }, [cancelActiveGesture]);

  useEffect(() => () => {
    clearPressTimers();
    disarmGhostClickGuard();
    const active = stateRef.current;
    stateRef.current = null;
    if (active) {
      tryReleasePointer(targetElRef.current, active.pointerId);
    }
    if (suppressClickTimerRef.current !== null) {
      clearTimeout(suppressClickTimerRef.current);
      suppressClickTimerRef.current = null;
    }
    suppressClickRef.current = false;
  }, [clearPressTimers, disarmGhostClickGuard]);

  const onPointerDown = useCallback((e: PointerEvent<HTMLDivElement>) => {
    const opts = optsRef.current;
    const pointerId = e.pointerId;
    if (opts.disabled || opts.radialOpen) return;
    if (e.button !== undefined && e.button !== 0 && e.button !== -1) return;
    clearPressTimers();
    if (suppressClickTimerRef.current !== null) { clearTimeout(suppressClickTimerRef.current); suppressClickTimerRef.current = null; }
    suppressClickRef.current = false;
    targetElRef.current = e.currentTarget;
    stateRef.current = {
      pointerId, startX: e.clientX, startY: e.clientY, lastX: e.clientX, lastY: e.clientY,
      bloomX: e.clientX, bloomY: e.clientY, maxDragAfterBloom: 0, phase: "pending",
      swipeUpArmed: false, horizArmed: false, horizDir: 0, hoveredIndex: null,
    };
    setIsHorizontalArmed(false);
    setSwipeUpArmed(false);
    if (opts.longPressEnabled !== false) {
      chargeTimerRef.current = setTimeout(() => {
        chargeTimerRef.current = null;
        const cur = stateRef.current;
        if (!cur || cur.pointerId !== pointerId || cur.phase !== "pending") return;
        if (optsRef.current.longPressEnabled === false) return;
        setIsPressCharging(true);
        optsRef.current.onHaptic?.("light");
      }, PRESS_CHARGE_MS);
      longPressTimerRef.current = setTimeout(() => {
        longPressTimerRef.current = null;
        const cur = stateRef.current;
        if (!cur || cur.pointerId !== pointerId || cur.phase !== "pending") return;
        if (optsRef.current.longPressEnabled === false) return;
        cur.phase = "radial";
        cur.bloomX = cur.lastX; cur.bloomY = cur.lastY; cur.maxDragAfterBloom = 0;
        suppressClickRef.current = true;
        setIsPressCharging(false);
        tryCapturePointer(targetElRef.current, pointerId);
        optsRef.current.onHaptic?.("rigid");
        optsRef.current.onRadialHoverChange(null);
        optsRef.current.onRadialOpen(optsRef.current.side);
      }, LONG_PRESS_BLOOM_MS);
    }
  }, [clearPressTimers]);

  const onPointerMove = useCallback((e: PointerEvent<HTMLDivElement>) => {
    const s = stateRef.current;
    if (!s || s.pointerId !== e.pointerId) return;
    s.lastX = e.clientX; s.lastY = e.clientY;
    const dx = e.clientX - s.startX;
    const dy = e.clientY - s.startY;
    const absDx = Math.abs(dx);
    const absDy = Math.abs(dy);
    const opts = optsRef.current;

    if (s.phase === "radial") {
      const hub = resolveRadialHubCenter(targetElRef.current ?? e.currentTarget, opts.side);
      stepRadialDrag(s, opts.side, e.clientX, e.clientY, hub, opts.radialItems.length, opts.onRadialHoverChange, opts.onHaptic);
      return;
    }
    if (s.phase === "pending") {
      if (opts.horizontalEnabled && absDx > SWIPE_ENGAGE_PX && absDx > absDy * HORIZ_AXIS_RATIO) {
        clearPressTimers(); s.phase = "horizontal"; suppressClickRef.current = true;
        setIsSwiping(true); tryCapturePointer(e.currentTarget, e.pointerId);
      } else if (dy < -SWIPE_ENGAGE_PX && absDy > absDx * SWIPE_UP_AXIS_RATIO) {
        clearPressTimers(); s.phase = "vertical"; suppressClickRef.current = true;
        setIsSwiping(true); setVerticalSwiping(true); tryCapturePointer(e.currentTarget, e.pointerId);
      } else if (Math.hypot(dx, dy) > JITTER_CANCEL_PX) {
        clearPressTimers();
      }
    }
    if (s.phase === "vertical") {
      setSwipeY(stepVerticalSwipe(s, dy, setSwipeUpArmed, opts.onHaptic));
    } else if (s.phase === "horizontal") {
      setSwipeX(stepHorizontalSwipe(s, dx, dy, Boolean(opts.canCommitHorizontal), setIsHorizontalArmed, opts.onHaptic));
    }
  }, [clearPressTimers]);

  const onPointerUp = useCallback((e: PointerEvent<HTMLDivElement>) => {
    const s = stateRef.current;
    if (!s || s.pointerId !== e.pointerId) return;
    stateRef.current = null;
    clearPressTimers();
    const opts = optsRef.current;
    if (s.phase !== "pending") {
      tryReleasePointer(e.currentTarget, e.pointerId);
      if (suppressClickTimerRef.current !== null) clearTimeout(suppressClickTimerRef.current);
      suppressClickTimerRef.current = setTimeout(() => { suppressClickTimerRef.current = null; suppressClickRef.current = false; }, 0);
      armGhostClickGuard(s.startX, s.startY, e.clientX, e.clientY, targetElRef.current);
    }
    if (s.phase === "radial") {
      const dragDist = Math.max(s.maxDragAfterBloom, Math.hypot(e.clientX - s.bloomX, e.clientY - s.bloomY));
      const hoverIdx = s.hoveredIndex;
      if (hoverIdx !== null) {
        const item = opts.radialItems[hoverIdx];
        if (item && !item.disabled) { opts.onHaptic?.("medium"); item.onSelect(); } else { opts.onHaptic?.("light"); }
        opts.onRadialClose();
      } else if (dragDist >= RESIDENT_MAX_DRAG_PX) {
        opts.onHaptic?.("light"); opts.onRadialClose();
      }
      return;
    }
    if (s.phase === "vertical") {
      const commit = s.swipeUpArmed;
      resetVisualState();
      if (commit) { opts.onHaptic?.("medium"); opts.onSwipeUpCommit(); }
      return;
    }
    if (s.phase === "horizontal") {
      const commitDir = resolveHorizontalCommitDir(s, e.clientX - s.startX, e.clientY - s.startY, Boolean(opts.canCommitHorizontal));
      resetVisualState();
      if (commitDir !== null) opts.onHorizontalCommit?.(commitDir);
      return;
    }
  }, [armGhostClickGuard, clearPressTimers, resetVisualState]);

  const onPointerCancel = useCallback(() => {
    cancelActiveGesture(true);
  }, [cancelActiveGesture]);

  const onLostPointerCapture = useCallback((e: PointerEvent<HTMLDivElement>) => {
    if (e.target !== e.currentTarget) return;
    if (stateRef.current && stateRef.current.pointerId === e.pointerId) {
      cancelActiveGesture(true);
    }
  }, [cancelActiveGesture]);

  const onClickCapture = useCallback((e: SyntheticEvent) => {
    if (!suppressClickRef.current) return;
    if (suppressClickTimerRef.current !== null) { clearTimeout(suppressClickTimerRef.current); suppressClickTimerRef.current = null; }
    suppressClickRef.current = false;
    disarmGhostClickGuard();
    e.preventDefault(); e.stopPropagation();
  }, [disarmGhostClickGuard]);

  return {
    swipeX, swipeY, isSwiping, verticalSwiping, swipeUpArmed, isHorizontalArmed, isPressCharging,
    handlers: { onPointerDown, onPointerMove, onPointerUp, onPointerCancel, onLostPointerCapture, onClickCapture },
  };
}
