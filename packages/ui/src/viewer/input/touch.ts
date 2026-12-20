/**
 * Touch gesture state machine (pure: no DOM). The viewer feeds it touch points in client
 * coordinates; it emits InputEvents and local zoom changes.
 *
 * touchpad mode (触控板模式): one finger moves the remote cursor relatively, tap = left click,
 *   two-finger tap = right click, two-finger pan = inertial wheel, long-press then move = drag,
 *   pinch = local zoom (two-finger pan pans the zoomed view),
 *   three-finger move (360°) = left-button selection/drag.
 * touch mode (直触透传模式): 1:1 direct touch — tap = mm + md(0) + mu(0) at the point,
 *   long-press or two-finger tap = right click at the point, one-finger drag = mm + md(0) + continuous mm + mu(0)
 *   (compatible with macOS Snug TouchTap native gestures), two-finger pan = inertial wheel,
 *   pinch = local zoom, 3+ fingers safely ignored (no-op).
 * inertial mode (灵动惯性模式): one-finger swipe = inertial scroll (momentum decays via scheduleFrame
 *   after finger lift and halts immediately on next touchstart/cancel/setMode/dispose),
 *   tap = click, double-tap = anchored double click, 350ms hold-then-move = left drag + light haptic,
 *   500ms stationary long-press or two-finger tap = right click + medium haptic,
 *   2-finger scroll = inertial wheel, 2-finger pinch/pan = stage zoom/pan,
 *   3+ fingers safely ignored (no-op).
 */
import type { HapticFeedbackKind, InputEvent, MouseButton, TouchMode } from "@iwr/protocol";
import type { Rect } from "./geometry";
import { createUnitAccumulator } from "./wheel";

export const LONG_PRESS_MS = 500;
export const INERTIAL_HOLD_DRAG_MS = 350;
export const DOUBLE_TAP_MS = 300;
export const DOUBLE_TAP_SLOP_PX = 24;
export const DOUBLE_TAP_DIST_PX = DOUBLE_TAP_SLOP_PX;
export const THREE_FINGER_SWIPE_PX = 60;
export const THREE_FINGER_SWIPE_UP_PX = 38;
export const THREE_FINGER_SWIPE_MAX_MS = 450;
/** Movement below this (px) still counts as a tap / long-press. */
export const TAP_SLOP_PX = 10;
/** Finger-distance change (px) that turns a two-finger gesture into a pinch. */
export const PINCH_SLOP_PX = 36;
/** Proportional finger-distance change relative to initial spacing for pinch entry. */
export const PINCH_SCALE_RATIO_SLOP = 0.22;
/** Opposing finger-distance change (px) required to enter pinch when fingers move apart/together. */
export const PINCH_OPPOSING_SLOP_PX = 30;
/** Grace window (ms) to promote/cancel staggered multi-finger touchdowns cleanly. */
export const MULTI_FINGER_STAGGER_MS = 75;
/** Zoom scales below this snap cleanly back to 1.0x (aligned with 1:1 reset button > 1.05x) so future 2-finger scrolls never trap in pan. */
export const ZOOM_SNAP_DEADBAND = 1.05;
const DIRECTION_MIN_MOVE_PX = 8;
const PINCH_OPPOSING_MIN_FINGER_PX = 10;
const PINCH_FAST_CONFIRM_PX = 60;
const PINCH_FAST_CONFIRM_RATIO = 0.25;
const PINCH_CONFIRM_FRAMES = 2;
export const TOUCHPAD_ACCEL = 1.5;
export const TOUCH_SCROLL_UNITS_PER_PX = 2;
export const MAX_ZOOM = 5;

const INERTIA_FRICTION = 0.92;
const MIN_INERTIA_START = 4;
const MIN_INERTIA_STOP = 0.75;
const MAX_INERTIA_VELOCITY = 240;
const INERTIA_STALE_MS = 100;
export const SCROLL_HAPTIC_STEP_PX = 36;
export const SCROLL_HAPTIC_MIN_INTERVAL_MS = 48;

export type TouchHapticKind = HapticFeedbackKind;

export interface TouchPoint {
  id: number;
  x: number;
  y: number;
}

/** CSS transform of the zoomed video: translate(tx,ty) scale(scale), origin top-left of the viewport. */
export interface ZoomState {
  scale: number;
  tx: number;
  ty: number;
}

export interface ViewportRect extends Rect {
  readonly occludedBottom?: number;
  readonly contentBottom?: number;
}

export interface TouchControllerOptions {
  mode: TouchMode;
  send(evt: InputEvent): void;
  /** Client point -> normalized display coordinates (null outside the picture). Used by touch/inertial mode. */
  toNormalized(clientX: number, clientY: number): { x: number; y: number } | null;
  /** Optional clamped fallback used to sync cursor position when a scroll gesture starts in letterbox padding. */
  toNormalizedClamped?(clientX: number, clientY: number): { x: number; y: number } | null;
  /** Client rect of the zoomable viewport. */
  viewport(): ViewportRect;
  onZoom?(zoom: ZoomState): void;
  scheduleFrame?(cb: (ts: number) => void): number;
  cancelFrame?(id: number): void;
  onHaptic?(kind: TouchHapticKind): void;
  onThreeFingerSwipeUp?(): void;
  onLocalTap?(normPt: { x: number; y: number } | null): void;
}

export interface TouchController {
  readonly mode: TouchMode;
  readonly zoom: ZoomState;
  /** touchstart: the touches that were added (and optionally all currently active touches for ghost pruning). */
  start(changed: ArrayLike<TouchPoint>, activeTouches?: ArrayLike<TouchPoint>): void;
  /** touchmove: the touches that moved. */
  move(changed: ArrayLike<TouchPoint>): void;
  /** touchend/touchcancel: the touches that were lifted (and optionally remaining active touches). */
  end(changed: ArrayLike<TouchPoint>, activeTouches?: ArrayLike<TouchPoint>): void;
  /** touchcancel / mode switch / teardown: aborts the gesture, releasing any held button. */
  cancel(): void;
  setMode(mode: TouchMode): void;
  setZoom(z: ZoomState): void;
  resetZoom(): void;
  dispose(): void;
}

type Phase =
  | "idle"
  | "press"
  | "cursor"
  | "drag"
  | "inertial-scroll"
  | "two"
  | "scroll"
  | "pinch"
  | "pan"
  | "three"
  | "three-drag"
  | "done";

interface Pt {
  x: number;
  y: number;
}

const IDENTITY: ZoomState = { scale: 1, tx: 0, ty: 0 };

const defaultScheduleFrame = (cb: (ts: number) => void): number =>
  typeof globalThis.requestAnimationFrame === "function"
    ? globalThis.requestAnimationFrame(cb)
    : Number(setTimeout(() => cb(Date.now()), 16));

const defaultCancelFrame = (id: number): void => {
  if (typeof globalThis.cancelAnimationFrame === "function") {
    globalThis.cancelAnimationFrame(id);
  } else {
    clearTimeout(id);
  }
};

const nowMs = (): number => Date.now();

export function createTouchController(opts: TouchControllerOptions): TouchController {
  let mode = opts.mode;
  let phase: Phase = "idle";
  let zoom: ZoomState = { ...IDENTITY };
  const touches = new Map<number, Pt>();
  let pressStart: Pt = { x: 0, y: 0 };
  let last: Pt = { x: 0, y: 0 };
  let gestureStartAt = 0;
  let preGestureZoom: ZoomState = { ...IDENTITY };
  let timer: ReturnType<typeof setTimeout> | null = null;
  let holdTimer: ReturnType<typeof setTimeout> | null = null;
  let inertialHoldReady = false;

  // Double-tap tracking (inertial mode)
  let lastTapAt = 0;
  let lastTapPt: Pt = { x: 0, y: 0 };

  // Inertial scroll velocity & rAF loop
  let vx = 0;
  let vy = 0;
  let lastMoveTime = 0;
  let inertiaFrame: number | null = null;
  let inertiaToken = 0;
  let scrollHapticCarryPx = 0;
  let lastScrollHapticAt = -Infinity;

  // Two-finger gesture
  let twoIdA: number | null = null;
  let twoIdB: number | null = null;
  let a0: Pt = { x: 0, y: 0 };
  let b0: Pt = { x: 0, y: 0 };
  let c0: Pt = { x: 0, y: 0 };
  let d0 = 0;
  let zoom0: ZoomState = { ...IDENTITY };
  let twoStartAt = 0;
  let lastCentroid: Pt = { x: 0, y: 0 };
  let twoTapExpired = false;
  let pinchConfirmCount = 0;
  let pinchConfirmSign = 0;

  // Three-finger gesture
  let threeStart: Pt = { x: 0, y: 0 };
  let lastThree: Pt = { x: 0, y: 0 };
  let threeStartAt = 0;
  let threeSwipeFired = false;

  const rel = createUnitAccumulator();
  const wheel = createUnitAccumulator();
  const inertiaWheel = createUnitAccumulator();

  const send = opts.send;
  const scheduleFrame = opts.scheduleFrame ?? defaultScheduleFrame;
  const cancelFrame = opts.cancelFrame ?? defaultCancelFrame;

  const clearTimers = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
    if (holdTimer !== null) clearTimeout(holdTimer);
    holdTimer = null;
  };

  const startTimer = (fn: () => void, ms = LONG_PRESS_MS) => {
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      fn();
    }, ms);
  };

  const stopInertia = () => {
    inertiaToken++;
    if (inertiaFrame !== null) {
      const id = inertiaFrame;
      inertiaFrame = null;
      cancelFrame(id);
    }
    vx = 0;
    vy = 0;
    inertiaWheel.reset();
  };

  const startInertia = () => {
    if (nowMs() - lastMoveTime > INERTIA_STALE_MS) {
      vx = 0;
      vy = 0;
      return;
    }
    if (Math.hypot(vx, vy) < MIN_INERTIA_START) {
      vx = 0;
      vy = 0;
      return;
    }
    const token = ++inertiaToken;
    inertiaWheel.reset();
    let prevFrameTs: number | null = null;

    const step = (ts: number) => {
      if (token !== inertiaToken) return;
      inertiaFrame = null;
      const dt = prevFrameTs !== null && ts > prevFrameTs ? Math.min(64, Math.max(8, ts - prevFrameTs)) : 16;
      prevFrameTs = ts;
      const decay = Math.pow(INERTIA_FRICTION, dt / 16);
      vx *= decay;
      vy *= decay;
      const w = inertiaWheel.push(vx, vy);
      if (w) send({ t: "wh", dx: w.dx, dy: w.dy });
      if (token !== inertiaToken) return;
      if (Math.hypot(vx, vy) >= MIN_INERTIA_STOP) {
        inertiaFrame = scheduleFrame(step);
      } else {
        vx = 0;
        vy = 0;
        inertiaWheel.reset();
      }
    };

    inertiaFrame = scheduleFrame(step);
  };

  const pushInertialScroll = (dxPx: number, dyPx: number) => {
    const ux = -dxPx * TOUCH_SCROLL_UNITS_PER_PX;
    const uy = dyPx * TOUCH_SCROLL_UNITS_PER_PX;
    const w = wheel.push(ux, uy);
    if (w) send({ t: "wh", dx: w.dx, dy: w.dy });

    const now = nowMs();
    const rawDt = now - lastMoveTime;
    lastMoveTime = now;
    const scale = rawDt > 0 ? 16 / Math.min(64, Math.max(8, rawDt)) : 1;
    const clampV = (v: number) => Math.max(-MAX_INERTIA_VELOCITY, Math.min(MAX_INERTIA_VELOCITY, v));
    const svx = clampV(ux * scale);
    const svy = clampV(uy * scale);
    vx = vx === 0 ? svx : clampV(vx * 0.35 + svx * 0.65);
    vy = vy === 0 ? svy : clampV(vy * 0.35 + svy * 0.65);
  };

  const click = (b: MouseButton) => {
    send({ t: "md", b });
    send({ t: "mu", b });
  };
  const moveTo = (p: Pt): boolean => {
    const n = opts.toNormalized(p.x, p.y);
    if (!n) return false;
    send({ t: "mm", x: n.x, y: n.y });
    return true;
  };
  const moveToClamped = (p: Pt): boolean => {
    if (moveTo(p)) return true;
    const clamped = opts.toNormalizedClamped?.(p.x, p.y);
    if (!clamped) return false;
    send({ t: "mm", x: clamped.x, y: clamped.y });
    return true;
  };
  const syncCursorForScroll = (pt: Pt): void => {
    if (moveToClamped(pt)) return;
    const vp = opts.viewport();
    if (vp.width > 0 && vp.height > 0) {
      const cx = Math.min(vp.x + vp.width - 1, Math.max(vp.x, pt.x));
      const cy = Math.min(vp.y + vp.height - 1, Math.max(vp.y, pt.y));
      moveTo({ x: cx, y: cy });
    }
  };
  const maybeEmitScrollHaptic = (fingerDx: number, fingerDy: number): void => {
    scrollHapticCarryPx += Math.hypot(fingerDx, fingerDy);
    if (scrollHapticCarryPx < SCROLL_HAPTIC_STEP_PX) return;
    scrollHapticCarryPx %= SCROLL_HAPTIC_STEP_PX;
    const t = nowMs();
    if (t - lastScrollHapticAt >= SCROLL_HAPTIC_MIN_INTERVAL_MS) {
      lastScrollHapticAt = t;
      opts.onHaptic?.("selection");
    }
  };
  const relMove = (dx: number, dy: number) => {
    const d = rel.push(dx * TOUCHPAD_ACCEL, dy * TOUCHPAD_ACCEL);
    if (d) send({ t: "mr", dx: d.dx, dy: d.dy });
  };
  const only = (): Pt => touches.values().next().value ?? pressStart;
  const firstTwo = (): [Pt, Pt] | null => {
    if (twoIdA !== null && twoIdB !== null) {
      const a = touches.get(twoIdA);
      const b = touches.get(twoIdB);
      if (a && b) return [a, b];
    }
    const it = touches.values();
    const a = it.next().value;
    const b = it.next().value;
    return a && b ? [a, b] : null;
  };
  const avgTouch = (): Pt => {
    let sx = 0;
    let sy = 0;
    let n = 0;
    for (const p of touches.values()) {
      sx += p.x;
      sy += p.y;
      n++;
    }
    return n > 0 ? { x: sx / n, y: sy / n } : { x: 0, y: 0 };
  };
  const centroid = (a: Pt, b: Pt): Pt => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
  const dist = (a: Pt, b: Pt) => Math.hypot(a.x - b.x, a.y - b.y);
  const zoomEquals = (a: ZoomState, b: ZoomState) => a.scale === b.scale && a.tx === b.tx && a.ty === b.ty;

  const setZoom = (z: ZoomState) => {
    const vp = opts.viewport();
    const clampedScale = Math.min(MAX_ZOOM, Math.max(1, z.scale));
    const scale = clampedScale < ZOOM_SNAP_DEADBAND ? 1 : clampedScale;
    const occluded = Math.max(0, vp.occludedBottom ?? 0);
    const visibleH = occluded > 0 ? Math.max(80, vp.height - occluded) : vp.height;
    const effectiveBottom =
      occluded > 0 && vp.contentBottom !== undefined && vp.contentBottom > 0
        ? Math.min(vp.height, vp.contentBottom)
        : vp.height;
    const minTx = Math.min(0, vp.width - vp.width * scale);
    const minTy = Math.min(0, visibleH - effectiveBottom * scale);
    zoom = {
      scale,
      tx: scale === 1 ? 0 : Math.min(0, Math.max(minTx, z.tx)) || 0,
      ty: Math.min(0, Math.max(minTy, z.ty)) || 0,
    };
    opts.onZoom?.(zoom);
  };

  const beginTwo = () => {
    const entries = [...touches.entries()];
    const first = entries[0];
    const second = entries[1];
    if (!first || !second) return;
    clearTimers();
    inertialHoldReady = false;
    phase = "two";
    twoIdA = first[0];
    twoIdB = second[0];
    a0 = { x: first[1].x, y: first[1].y };
    b0 = { x: second[1].x, y: second[1].y };
    c0 = centroid(a0, b0);
    lastCentroid = c0;
    d0 = dist(a0, b0);
    zoom0 = { ...zoom };
    twoStartAt = nowMs();
    twoTapExpired = false;
    pinchConfirmCount = 0;
    pinchConfirmSign = 0;
    vx = 0;
    vy = 0;
    lastMoveTime = twoStartAt;
    wheel.reset();
    startTimer(() => {
      twoTapExpired = true;
    });
  };

  const beginThree = () => {
    stopInertia();
    clearTimers();
    inertialHoldReady = false;
    phase = "three";
    threeStart = avgTouch();
    lastThree = threeStart;
    threeStartAt = nowMs();
    threeSwipeFired = false;
  };

  const enterThreeDrag = (cur: Pt): void => {
    clearTimers();
    send({ t: "md", b: 0 });
    opts.onHaptic?.("light");
    phase = "three-drag";
    relMove(cur.x - threeStart.x, cur.y - threeStart.y);
    lastThree = cur;
  };

  const onLongPress = () => {
    if (phase !== "press") return;
    if (mode === "touchpad") {
      send({ t: "md", b: 0 });
      phase = "drag";
      last = only();
    } else if (mode === "inertial") {
      inertialHoldReady = false;
      lastTapAt = 0;
      if (moveTo(pressStart)) {
        click(2);
        opts.onHaptic?.("medium");
      }
      phase = "done";
    } else {
      lastTapAt = 0;
      if (moveTo(pressStart)) click(2);
      phase = "done";
    }
  };

  const toIdle = () => {
    clearTimers();
    inertialHoldReady = false;
    twoIdA = null;
    twoIdB = null;
    pinchConfirmCount = 0;
    pinchConfirmSign = 0;
    scrollHapticCarryPx = 0;
    phase = "idle";
    rel.reset();
    wheel.reset();
  };

  const releaseDragIfHeld = () => {
    if (phase === "drag" || phase === "three-drag") send({ t: "mu", b: 0 });
  };

  const twoFingerMove = () => {
    const pts = firstTwo();
    if (!pts) return;
    const [a, b] = pts;
    const c = centroid(a, b);
    const d = dist(a, b);
    const ux = a.x - a0.x;
    const uy = a.y - a0.y;
    const vx2 = b.x - b0.x;
    const vy2 = b.y - b0.y;
    const lenA = Math.hypot(ux, uy);
    const lenB = Math.hypot(vx2, vy2);
    const minFingerMove = Math.min(lenA, lenB);
    const pinchDelta = Math.abs(d - d0);
    const panDelta = dist(c, c0);
    const cosTheta =
      lenA >= DIRECTION_MIN_MOVE_PX && lenB >= DIRECTION_MIN_MOVE_PX
        ? (ux * vx2 + uy * vy2) / (lenA * lenB)
        : null;

    if (phase === "two") {
      const pinchThreshold = Math.min(60, Math.max(PINCH_SLOP_PX, d0 * PINCH_SCALE_RATIO_SLOP));
      const opposingThreshold = Math.max(PINCH_OPPOSING_SLOP_PX, d0 * 0.2);
      const isParallel = cosTheta !== null && cosTheta > 0.25;
      const isOpposing =
        cosTheta !== null &&
        cosTheta < -0.35 &&
        minFingerMove >= PINCH_OPPOSING_MIN_FINGER_PX;
      const sameDirY =
        uy * vy2 > 0 &&
        Math.min(Math.abs(uy), Math.abs(vy2)) >= 6 &&
        Math.abs(c.y - c0.y) >= TAP_SLOP_PX;
      const sameDirX =
        ux * vx2 > 0 &&
        Math.min(Math.abs(ux), Math.abs(vx2)) >= 6 &&
        Math.abs(c.x - c0.x) >= TAP_SLOP_PX;
      const sameDirScroll = sameDirY || sameDirX;
      const extremeSpread = pinchDelta > Math.max(72, panDelta * 2.5, d0 * 0.45);
      const shouldPinch =
        (isOpposing && pinchDelta > opposingThreshold && pinchDelta > panDelta * 1.5) ||
        (!isParallel &&
          !sameDirScroll &&
          pinchDelta > pinchThreshold &&
          pinchDelta > panDelta * 1.6) ||
        (isParallel && !sameDirScroll && extremeSpread);

      const enterScrollOrPan = () => {
        pinchConfirmCount = 0;
        pinchConfirmSign = 0;
        const vp = opts.viewport();
        const hasOcclusion = (vp.occludedBottom ?? 0) > 0;
        phase = zoom.scale > 1 || (hasOcclusion && mode !== "touchpad") ? "pan" : "scroll";
        if (phase === "scroll") {
          scrollHapticCarryPx = 0;
          if (mode !== "touchpad") syncCursorForScroll(c0);
        }
      };

      if ((isParallel || sameDirScroll) && !extremeSpread) {
        pinchConfirmCount = 0;
        pinchConfirmSign = 0;
        if (panDelta <= TAP_SLOP_PX) return;
        enterScrollOrPan();
      } else if (shouldPinch) {
        const sign = d >= d0 ? 1 : -1;
        const fastConfirm =
          pinchDelta >= PINCH_FAST_CONFIRM_PX &&
          (d0 <= 0 || pinchDelta >= d0 * PINCH_FAST_CONFIRM_RATIO) &&
          pinchDelta >= panDelta * 1.8;
        if (fastConfirm) {
          phase = "pinch";
        } else {
          if (pinchConfirmSign === sign) {
            pinchConfirmCount += 1;
          } else {
            pinchConfirmSign = sign;
            pinchConfirmCount = 1;
          }
          if (pinchConfirmCount < PINCH_CONFIRM_FRAMES) return;
          phase = "pinch";
        }
      } else if (panDelta > TAP_SLOP_PX) {
        enterScrollOrPan();
      } else {
        pinchConfirmCount = 0;
        pinchConfirmSign = 0;
        return;
      }
      clearTimers();
    }
    if (
      phase === "pinch" ||
      (phase === "pan" &&
        zoom.scale > 1 &&
        cosTheta !== null &&
        cosTheta < -0.45 &&
        minFingerMove >= 12 &&
        pinchDelta > Math.max(64, panDelta * 1.8))
    ) {
      phase = "pinch";
      const vp = opts.viewport();
      const rawScale = zoom0.scale * (d0 > 0 ? d / d0 : 1);
      const targetScale = zoom0.scale > 1 && rawScale <= ZOOM_SNAP_DEADBAND ? 1 : rawScale;
      const scale = Math.min(MAX_ZOOM, Math.max(1, targetScale));
      // Keep the content point that was under the initial centroid under the current centroid.
      const px = (c0.x - vp.x - zoom0.tx) / zoom0.scale;
      const py = (c0.y - vp.y - zoom0.ty) / zoom0.scale;
      setZoom({ scale, tx: c.x - vp.x - scale * px, ty: c.y - vp.y - scale * py });
    } else if (phase === "pan") {
      setZoom({ scale: zoom0.scale, tx: zoom0.tx + (c.x - c0.x), ty: zoom0.ty + (c.y - c0.y) });
    } else if (phase === "scroll") {
      const fingerDx = c.x - lastCentroid.x;
      const fingerDy = c.y - lastCentroid.y;
      maybeEmitScrollHaptic(fingerDx, fingerDy);
      pushInertialScroll(fingerDx, fingerDy);
      lastCentroid = c;
    }
  };

  const cancel = () => {
    stopInertia();
    lastTapAt = 0;
    releaseDragIfHeld();
    touches.clear();
    toIdle();
  };

  const pruneTouchesToActive = (activeTouches: ArrayLike<TouchPoint>): boolean => {
    const activeIds = new Set<number>();
    for (let i = 0; i < activeTouches.length; i++) {
      const t = activeTouches[i];
      if (t) activeIds.add(t.id);
    }
    let pruned = false;
    for (const id of [...touches.keys()]) {
      if (!activeIds.has(id)) {
        touches.delete(id);
        pruned = true;
      }
    }
    return pruned;
  };

  return {
    get mode() {
      return mode;
    },
    get zoom() {
      return zoom;
    },
    start(changed, activeTouches) {
      stopInertia();
      if (activeTouches) {
        pruneTouchesToActive(activeTouches);
        for (let i = 0; i < activeTouches.length; i++) {
          const t = activeTouches[i];
          if (t && touches.has(t.id)) touches.set(t.id, { x: t.x, y: t.y });
        }
        if (touches.size === 0 && phase !== "idle") {
          releaseDragIfHeld();
          toIdle();
        }
      }
      for (let i = 0; i < changed.length; i++) {
        const t = changed[i];
        if (t) touches.set(t.id, { x: t.x, y: t.y });
      }
      const count = touches.size;
      if (phase === "three-drag" || phase === "done") return;
      if (phase === "idle") {
        gestureStartAt = nowMs();
        preGestureZoom = { ...zoom };
      }

      if (count >= 3) {
        if (phase === "drag" && (mode === "touchpad" || nowMs() - gestureStartAt > MULTI_FINGER_STAGGER_MS)) {
          return;
        }
        if (count === 3) {
          const canPromoteToThree =
            phase === "idle" ||
            phase === "press" ||
            phase === "two" ||
            ((phase === "cursor" || phase === "drag" || phase === "inertial-scroll") &&
              nowMs() - gestureStartAt <= MULTI_FINGER_STAGGER_MS) ||
            ((phase === "scroll" || phase === "pan" || phase === "pinch") &&
              nowMs() - twoStartAt <= MULTI_FINGER_STAGGER_MS &&
              (phase !== "pinch" ||
                (mode === "touchpad"
                  ? Math.abs(zoom.scale - zoom0.scale) < 0.35
                  : nowMs() - gestureStartAt <= MULTI_FINGER_STAGGER_MS)));
          if (canPromoteToThree) {
            if (phase === "drag") {
              send({ t: "mu", b: 0 });
            } else if ((phase === "pinch" || phase === "pan") && !zoomEquals(zoom, preGestureZoom)) {
              setZoom(preGestureZoom);
            }
            beginThree();
            return;
          }
          if (mode !== "touchpad") {
            stopInertia();
            clearTimers();
            inertialHoldReady = false;
            phase = "done";
          }
          return;
        }
        stopInertia();
        clearTimers();
        inertialHoldReady = false;
        phase = "done";
        return;
      }

      if (phase === "drag") {
        if (
          count === 2 &&
          mode === "touch" &&
          nowMs() - gestureStartAt <= MULTI_FINGER_STAGGER_MS &&
          dist(last, pressStart) < 28
        ) {
          send({ t: "mu", b: 0 });
          beginTwo();
        }
        return;
      }

      if (count === 1 && phase === "idle") {
        phase = "press";
        pressStart = only();
        last = pressStart;
        inertialHoldReady = false;
        vx = 0;
        vy = 0;
        lastMoveTime = nowMs();
        if (mode === "inertial") {
          holdTimer = setTimeout(() => {
            holdTimer = null;
            if (phase === "press") inertialHoldReady = true;
          }, INERTIAL_HOLD_DRAG_MS);
        }
        startTimer(onLongPress, LONG_PRESS_MS);
      } else if (
        count === 2 &&
        (phase === "idle" ||
          phase === "press" ||
          phase === "cursor" ||
          phase === "inertial-scroll" ||
          phase === "two" ||
          phase === "scroll")
      ) {
        beginTwo();
      }
    },
    move(changed) {
      for (let i = 0; i < changed.length; i++) {
        const t = changed[i];
        if (t && touches.has(t.id)) touches.set(t.id, { x: t.x, y: t.y });
      }
      switch (phase) {
        case "press": {
          const p = only();
          if (dist(p, pressStart) <= TAP_SLOP_PX) return;
          clearTimers();
          if (mode === "touchpad") {
            phase = "cursor";
            relMove(p.x - pressStart.x, p.y - pressStart.y);
          } else if (mode === "inertial") {
            lastTapAt = 0;
            if (inertialHoldReady) {
              inertialHoldReady = false;
              if (!moveTo(pressStart)) {
                phase = "done";
                return;
              }
              send({ t: "md", b: 0 });
              opts.onHaptic?.("light");
              phase = "drag";
              moveTo(p);
            } else {
              phase = "inertial-scroll";
              scrollHapticCarryPx = 0;
              wheel.reset();
              vx = 0;
              vy = 0;
              syncCursorForScroll(pressStart);
              const fingerDx = p.x - pressStart.x;
              const fingerDy = p.y - pressStart.y;
              maybeEmitScrollHaptic(fingerDx, fingerDy);
              pushInertialScroll(fingerDx, fingerDy);
            }
          } else {
            lastTapAt = 0;
            if (!moveTo(pressStart)) {
              phase = "done";
              return;
            }
            send({ t: "md", b: 0 });
            phase = "drag";
            moveTo(p);
          }
          last = p;
          return;
        }
        case "inertial-scroll": {
          const p = only();
          const fingerDx = p.x - last.x;
          const fingerDy = p.y - last.y;
          maybeEmitScrollHaptic(fingerDx, fingerDy);
          pushInertialScroll(fingerDx, fingerDy);
          last = p;
          return;
        }
        case "cursor":
        case "drag": {
          const p = only();
          if (mode === "touchpad") relMove(p.x - last.x, p.y - last.y);
          else moveTo(p);
          last = p;
          return;
        }
        case "two":
        case "scroll":
        case "pinch":
        case "pan":
          twoFingerMove();
          return;
        case "three": {
          if (touches.size !== 3) return;
          const cur = avgTouch();
          const dx = cur.x - threeStart.x;
          const dy = cur.y - threeStart.y;
          const dt = nowMs() - threeStartAt;
          if (
            !threeSwipeFired &&
            dy <= -THREE_FINGER_SWIPE_UP_PX &&
            dt <= THREE_FINGER_SWIPE_MAX_MS &&
            Math.abs(dy) > Math.abs(dx) * 1.25
          ) {
            threeSwipeFired = true;
            phase = "done";
            opts.onThreeFingerSwipeUp?.();
            return;
          }
          if (mode !== "touchpad") return;
          const couldStillBeSwipeUp =
            dt <= THREE_FINGER_SWIPE_MAX_MS &&
            dy < 0 &&
            Math.abs(dy) > Math.abs(dx) * 1.25;
          if (couldStillBeSwipeUp) return;
          if (dist(cur, threeStart) <= TAP_SLOP_PX) return;
          enterThreeDrag(cur);
          return;
        }
        case "three-drag": {
          if (touches.size < 3) return;
          const cur = avgTouch();
          relMove(cur.x - lastThree.x, cur.y - lastThree.y);
          lastThree = cur;
          return;
        }
        default:
          return;
      }
    },
    end(changed, activeTouches) {
      for (let i = 0; i < changed.length; i++) {
        const t = changed[i];
        if (t) touches.delete(t.id);
      }
      if (activeTouches) {
        const prunedGhost = pruneTouchesToActive(activeTouches);
        if (activeTouches.length === 0 && prunedGhost) {
          releaseDragIfHeld();
          toIdle();
          return;
        }
      }
      const remaining = touches.size;
      if (phase === "press") {
        clearTimers();
        if (mode === "touchpad") {
          click(0);
          opts.onLocalTap?.(opts.toNormalized(pressStart.x, pressStart.y));
        } else {
          const now = nowMs();
          if (lastTapAt > 0 && now - lastTapAt <= DOUBLE_TAP_MS && dist(pressStart, lastTapPt) <= DOUBLE_TAP_SLOP_PX) {
            const norm = opts.toNormalized(lastTapPt.x, lastTapPt.y);
            if (norm) {
              send({ t: "mm", x: norm.x, y: norm.y });
              click(0);
              opts.onLocalTap?.(norm);
            }
            lastTapAt = 0;
          } else {
            const norm = opts.toNormalized(pressStart.x, pressStart.y);
            if (norm) {
              send({ t: "mm", x: norm.x, y: norm.y });
              click(0);
              opts.onLocalTap?.(norm);
              lastTapAt = now;
              lastTapPt = pressStart;
            }
          }
        }
        phase = remaining === 0 ? "idle" : "done";
      } else if (phase === "inertial-scroll") {
        if (remaining === 0) {
          startInertia();
        } else {
          stopInertia();
          phase = "done";
        }
      } else if (phase === "scroll") {
        if (remaining === 0) startInertia();
      } else if (phase === "drag" || phase === "three-drag") {
        if (remaining === 0) send({ t: "mu", b: 0 });
      } else if (phase === "two") {
        if (remaining === 0 && !twoTapExpired) {
          lastTapAt = 0;
          if (mode === "touchpad") {
            click(2);
            opts.onHaptic?.("medium");
          } else if (moveTo(c0)) {
            click(2);
            opts.onHaptic?.("medium");
          }
        }
      } else if (phase === "pinch" || phase === "pan" || phase === "three") {
        if (remaining > 0) phase = "done";
      }
      if (remaining === 0) toIdle();
    },
    cancel,
    setMode(m) {
      cancel();
      mode = m;
    },
    setZoom(z) {
      setZoom(z);
    },
    resetZoom() {
      setZoom({ ...IDENTITY });
    },
    dispose() {
      cancel();
    },
  };
}
