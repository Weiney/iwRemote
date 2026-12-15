import type { HapticFeedbackKind } from "@iwr/protocol";
import { resolveDraggedRadialIndex, type RadialSide } from "./mobileRadialModel";

export const PRESS_CHARGE_MS = 140;
export const LONG_PRESS_BLOOM_MS = 320;
export const JITTER_CANCEL_PX = 10;
export const SWIPE_ENGAGE_PX = 8;
export const SWIPE_UP_ARM_PX = -28;
export const SWIPE_UP_DISARM_PX = -18;
export const SWIPE_UP_AXIS_RATIO = 1.35;
export const HORIZ_ARM_PX = 32;
export const HORIZ_DISARM_PX = 22;
export const HORIZ_AXIS_RATIO = 1.15;
export const HORIZ_HOLD_AXIS_RATIO = 1.0;
export const RADIAL_DRAG_ENGAGE_PX = 20;
export const RESIDENT_MAX_DRAG_PX = 26;
export const GHOST_CLICK_GUARD_MS = 500;
export const GHOST_CLICK_RADIUS_PX = 30;

export interface RadialHubPoint {
  readonly x: number;
  readonly y: number;
}

export type GesturePhase = "pending" | "vertical" | "horizontal" | "radial";

export interface ActiveGesture {
  readonly pointerId: number;
  readonly startX: number;
  readonly startY: number;
  lastX: number;
  lastY: number;
  bloomX: number;
  bloomY: number;
  maxDragAfterBloom: number;
  phase: GesturePhase;
  swipeUpArmed: boolean;
  horizArmed: boolean;
  horizDir: -1 | 0 | 1;
  hoveredIndex: number | null;
}

export function tryCapturePointer(el: HTMLElement | null, pointerId: number): void {
  try { el?.setPointerCapture?.(pointerId); } catch { /* Synthetic events may lack pointerId */ }
}

export function tryReleasePointer(el: HTMLElement | null, pointerId: number): void {
  try { el?.releasePointerCapture?.(pointerId); } catch { /* Ignore inactive pointer capture */ }
}

export function resolveRadialHubCenter(target: HTMLElement | null, side: RadialSide): RadialHubPoint {
  const viewerEl = target?.closest?.(".iwr-viewer");
  const hubEl = viewerEl?.querySelector<HTMLElement>(`[data-testid="mobile-radial-hub-${side}"]`) ?? null;
  const hubRect = hubEl?.getBoundingClientRect();
  if (hubRect && hubRect.width > 0) {
    return {
      x: hubRect.left + hubRect.width / 2,
      y: hubRect.top + hubRect.height / 2,
    };
  }
  const rawRect = viewerEl?.getBoundingClientRect();
  const viewerRect = rawRect && rawRect.width > 0 && rawRect.height > 0
    ? rawRect
    : {
        left: 0,
        right: typeof window !== "undefined" ? window.innerWidth : 393,
        bottom: typeof window !== "undefined" ? window.innerHeight : 852,
      };
  return {
    x: side === "left" ? viewerRect.left + 39 : viewerRect.right - 39,
    y: viewerRect.bottom - 37,
  };
}

export function stepRadialDrag(
  state: ActiveGesture,
  side: RadialSide,
  clientX: number,
  clientY: number,
  hub: RadialHubPoint,
  itemCount: number,
  onHoverChange: (idx: number | null) => void,
  onHaptic?: (kind: HapticFeedbackKind) => void,
): void {
  state.maxDragAfterBloom = Math.max(state.maxDragAfterBloom, Math.hypot(clientX - state.bloomX, clientY - state.bloomY));
  const nextHover =
    state.maxDragAfterBloom >= RADIAL_DRAG_ENGAGE_PX
      ? resolveDraggedRadialIndex(side, clientX - hub.x, clientY - hub.y, itemCount, state.hoveredIndex)
      : null;
  if (nextHover === state.hoveredIndex) return;
  const prevHover = state.hoveredIndex;
  state.hoveredIndex = nextHover;
  onHoverChange(nextHover);
  if (nextHover !== null) onHaptic?.("selection");
  else if (prevHover !== null) onHaptic?.("light");
}

export function stepVerticalSwipe(
  state: ActiveGesture,
  dy: number,
  onArmedChange: (armed: boolean) => void,
  onHaptic?: (kind: HapticFeedbackKind) => void,
): number {
  const swipeY = Math.max(-16, Math.min(0, Math.round(dy * 0.36)));
  if (!state.swipeUpArmed && dy <= SWIPE_UP_ARM_PX) {
    state.swipeUpArmed = true;
    onArmedChange(true);
    onHaptic?.("rigid");
  } else if (state.swipeUpArmed && dy > SWIPE_UP_DISARM_PX) {
    state.swipeUpArmed = false;
    onArmedChange(false);
    onHaptic?.("selection");
  }
  return swipeY;
}

export function stepHorizontalSwipe(
  state: ActiveGesture,
  dx: number,
  dy: number,
  canCommitHorizontal: boolean,
  onArmedChange: (armed: boolean) => void,
  onHaptic?: (kind: HapticFeedbackKind) => void,
): number {
  const swipeX = Math.max(-20, Math.min(20, Math.round(dx * 0.35)));
  if (!canCommitHorizontal) return swipeX;
  const absDx = Math.abs(dx);
  const absDy = Math.abs(dy);
  const nextDir: 1 | -1 = dx < 0 ? 1 : -1;
  if (!state.horizArmed) {
    if (absDx >= HORIZ_ARM_PX && absDx > absDy * HORIZ_AXIS_RATIO) {
      state.horizArmed = true;
      state.horizDir = nextDir;
      onArmedChange(true);
      onHaptic?.("rigid");
    }
  } else if (absDx < HORIZ_DISARM_PX || absDx <= absDy * HORIZ_HOLD_AXIS_RATIO) {
    state.horizArmed = false;
    state.horizDir = 0;
    onArmedChange(false);
    onHaptic?.("selection");
  } else if (nextDir !== state.horizDir) {
    if (absDx >= HORIZ_ARM_PX && absDx > absDy * HORIZ_AXIS_RATIO) {
      state.horizDir = nextDir;
      onHaptic?.("rigid");
    } else {
      state.horizArmed = false;
      state.horizDir = 0;
      onArmedChange(false);
      onHaptic?.("selection");
    }
  }
  return swipeX;
}

export function resolveHorizontalCommitDir(
  state: ActiveGesture, dx: number, dy: number, canCommitHorizontal: boolean,
): 1 | -1 | null {
  if (!canCommitHorizontal) return null;
  const absDx = Math.abs(dx);
  const absDy = Math.abs(dy);
  const releaseDir: 1 | -1 = dx < 0 ? 1 : -1;
  if (state.horizArmed && releaseDir === state.horizDir && absDx >= HORIZ_DISARM_PX && absDx > absDy * HORIZ_HOLD_AXIS_RATIO) {
    return state.horizDir || releaseDir;
  }
  if (absDx >= HORIZ_ARM_PX && absDx > absDy * HORIZ_AXIS_RATIO) return releaseDir;
  return null;
}
