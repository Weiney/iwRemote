import { useEffect, type RefObject } from "react";

const TOUCH_GAZE_HOLD_MS = 1200;
const IDLE_GLANCE_INTERVAL_MS = 5500;
const IDLE_GLANCE_DURATION_MS = 900;

const IDLE_GLANCE_OFFSETS = [
  { eyeX: 1.7, eyeY: -0.6, bodyX: 0.5 },
  { eyeX: -1.6, eyeY: -0.4, bodyX: -0.45 },
  { eyeX: 1.3, eyeY: 0.9, bodyX: 0.35 },
  { eyeX: -1.4, eyeY: 0.8, bodyX: -0.4 },
] as const;

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

function setGazeVars(svg: SVGSVGElement | null, eyeX: number, eyeY: number, bodyX: number): void {
  if (!svg) return;
  svg.style.setProperty("--blinky-eye-x", `${eyeX.toFixed(2)}px`);
  svg.style.setProperty("--blinky-eye-y", `${eyeY.toFixed(2)}px`);
  svg.style.setProperty("--blinky-body-x", `${bodyX.toFixed(2)}px`);
}

export function resetBlinkyGazeVars(svg: SVGSVGElement | null): void {
  if (!svg) return;
  svg.style.setProperty("--blinky-eye-x", "0px");
  svg.style.setProperty("--blinky-eye-y", "0px");
  svg.style.setProperty("--blinky-body-x", "0px");
}

function subscribeMediaQuery(mq: MediaQueryList | null, cb: () => void): (() => void) | undefined {
  if (!mq) return undefined;
  if (typeof mq.addEventListener === "function") {
    mq.addEventListener("change", cb);
    return () => mq.removeEventListener("change", cb);
  }
  if (typeof mq.addListener === "function") {
    mq.addListener(cb);
    return () => mq.removeListener(cb);
  }
  return undefined;
}

/**
 * Drives Blinky's eye & body parallax:
 * - Fine pointers: smooth rAF pointer tracking.
 * - Touch / coarse pointers: tap-directed touch gaze + autonomous idle micro-glances.
 */
export function useBlinkyGaze(svgRef: RefObject<SVGSVGElement | null>, trackPointer: boolean): void {
  useEffect(() => {
    const svg = svgRef.current;
    if (!trackPointer || typeof window === "undefined") {
      resetBlinkyGazeVars(svg);
      return;
    }

    const fineMq = window.matchMedia?.("(pointer: fine)") ?? null;
    const reduceMq = window.matchMedia?.("(prefers-reduced-motion: reduce)") ?? null;

    let rafId: number | null = null;
    let relaxTimer: ReturnType<typeof setTimeout> | null = null;
    let idleTimer: ReturnType<typeof setTimeout> | null = null;
    let glanceStep = 0;
    let lastX = 0;
    let lastY = 0;
    let mode: "off" | "fine" | "coarse" = "off";

    const clearTimer = (kind: "relax" | "idle") => {
      if (kind === "relax" && relaxTimer !== null) {
        clearTimeout(relaxTimer);
        relaxTimer = null;
      }
      if (kind === "idle" && idleTimer !== null) {
        clearTimeout(idleTimer);
        idleTimer = null;
      }
    };

    const applyClientPoint = (clientX: number, clientY: number) => {
      const el = svgRef.current;
      if (!el) return;
      const rect = el.getBoundingClientRect();
      const dx = clientX - (rect.left + rect.width / 2);
      const dy = clientY - (rect.top + rect.height / 2);
      setGazeVars(
        el,
        clamp((dx / 180) * 2.8, -2.8, 2.8),
        clamp((dy / 180) * 2.0, -2.0, 2.0),
        clamp((dx / 240) * 1.0, -1.0, 1.0),
      );
    };

    const flush = () => {
      rafId = null;
      applyClientPoint(lastX, lastY);
    };

    const reset = () => {
      if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
        rafId = null;
      }
      clearTimer("relax");
      resetBlinkyGazeVars(svgRef.current);
    };

    const scheduleIdleGlance = () => {
      clearTimer("idle");
      if (mode !== "coarse" || document.visibilityState !== "visible") return;
      idleTimer = setTimeout(() => {
        idleTimer = null;
        if (mode !== "coarse" || document.visibilityState !== "visible" || relaxTimer !== null) {
          scheduleIdleGlance();
          return;
        }
        const glance = IDLE_GLANCE_OFFSETS[glanceStep % IDLE_GLANCE_OFFSETS.length];
        glanceStep += 1;
        if (glance) {
          setGazeVars(svgRef.current, glance.eyeX, glance.eyeY, glance.bodyX);
        }
        relaxTimer = setTimeout(() => {
          relaxTimer = null;
          resetBlinkyGazeVars(svgRef.current);
          scheduleIdleGlance();
        }, IDLE_GLANCE_DURATION_MS);
      }, IDLE_GLANCE_INTERVAL_MS);
    };

    const onPointerMove = (e: PointerEvent) => {
      lastX = e.clientX;
      lastY = e.clientY;
      if (rafId === null) {
        rafId = window.requestAnimationFrame(flush);
      }
    };

    const onPointerDown = (e: PointerEvent) => {
      if (mode === "fine" && e.pointerType !== "touch" && e.pointerType !== "pen") return;
      applyClientPoint(e.clientX, e.clientY);
      clearTimer("relax");
      relaxTimer = setTimeout(() => {
        relaxTimer = null;
        resetBlinkyGazeVars(svgRef.current);
        if (mode === "coarse") scheduleIdleGlance();
      }, TOUCH_GAZE_HOLD_MS);
    };

    const onMouseOut = (e: globalThis.MouseEvent) => {
      if (!e.relatedTarget) reset();
    };

    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        scheduleIdleGlance();
      } else {
        clearTimer("idle");
        reset();
      }
    };

    const detach = () => {
      if (mode === "fine") {
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("mouseout", onMouseOut);
      }
      if (mode !== "off") {
        window.removeEventListener("pointerdown", onPointerDown);
        window.removeEventListener("blur", reset);
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
      mode = "off";
      clearTimer("idle");
      reset();
    };

    const sync = () => {
      const reducedMotion = Boolean(reduceMq?.matches);
      if (reducedMotion) {
        detach();
        return;
      }
      const nextMode = fineMq?.matches ? "fine" : "coarse";
      if (nextMode === mode) return;
      detach();
      mode = nextMode;
      window.addEventListener("pointerdown", onPointerDown, { passive: true });
      window.addEventListener("blur", reset);
      if (mode === "fine") {
        window.addEventListener("pointermove", onPointerMove, { passive: true });
        window.addEventListener("mouseout", onMouseOut);
      } else {
        document.addEventListener("visibilitychange", onVisibilityChange);
        scheduleIdleGlance();
      }
    };

    sync();
    const offFine = subscribeMediaQuery(fineMq, sync);
    const offReduce = subscribeMediaQuery(reduceMq, sync);

    return () => {
      offFine?.();
      offReduce?.();
      detach();
    };
  }, [svgRef, trackPointer]);
}
