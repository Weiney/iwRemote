import type { ZoomState } from "./touch";

export interface IndirectScrollDetail {
  readonly deltaX: number;
  readonly deltaY: number;
  readonly clientX: number;
  readonly clientY: number;
}

export interface NormalizedPoint {
  readonly x: number;
  readonly y: number;
}

export const MAX_WHEEL_ZOOM = 5;
export const INDIRECT_SCROLL_DEDUP_MS = 80;
const POINTER_SYNC_EPSILON = 1e-4;

export function parseIndirectScrollDetail(ev: Event): IndirectScrollDetail | null {
  if (!("detail" in ev)) return null;
  const raw: unknown = Reflect.get(ev, "detail");
  if (typeof raw !== "object" || raw === null) return null;
  const deltaX = Reflect.get(raw, "deltaX");
  const deltaY = Reflect.get(raw, "deltaY");
  if (
    typeof deltaX !== "number" ||
    !Number.isFinite(deltaX) ||
    typeof deltaY !== "number" ||
    !Number.isFinite(deltaY)
  ) {
    return null;
  }
  const rawX = Reflect.get(raw, "clientX");
  const rawY = Reflect.get(raw, "clientY");
  return {
    deltaX,
    deltaY,
    clientX: typeof rawX === "number" && Number.isFinite(rawX) ? rawX : 0,
    clientY: typeof rawY === "number" && Number.isFinite(rawY) ? rawY : 0,
  };
}

export function readGestureEventProps(ev: Event): {
  readonly scale: number;
  readonly clientX: number | null;
  readonly clientY: number | null;
} {
  const rawScale = Reflect.get(ev, "scale");
  const rawX = Reflect.get(ev, "clientX");
  const rawY = Reflect.get(ev, "clientY");
  return {
    scale: typeof rawScale === "number" && Number.isFinite(rawScale) ? rawScale : 1,
    clientX: typeof rawX === "number" && Number.isFinite(rawX) ? rawX : null,
    clientY: typeof rawY === "number" && Number.isFinite(rawY) ? rawY : null,
  };
}

function isScrollableOverflow(value: string): boolean {
  return value === "auto" || value === "scroll";
}

export function scrollOverlayAncestor(hit: Element, deltaX: number, deltaY: number): void {
  let cur: Element | null = hit;
  while (cur) {
    const style = window.getComputedStyle(cur);
    const canScrollY = cur.scrollHeight > cur.clientHeight && isScrollableOverflow(style.overflowY);
    const canScrollX = cur.scrollWidth > cur.clientWidth && isScrollableOverflow(style.overflowX);
    if (canScrollY || canScrollX) {
      if (canScrollY) cur.scrollTop += deltaY;
      if (canScrollX) cur.scrollLeft += deltaX;
      return;
    }
    cur = cur.parentElement;
  }
}

export function computeAnchoredZoom(
  base: ZoomState,
  rect: Pick<DOMRect, "left" | "top" | "width" | "height"> & {
    readonly occludedBottom?: number;
    readonly contentBottom?: number;
  },
  clientX: number,
  clientY: number,
  targetScale: number,
): ZoomState {
  const scale = Math.min(MAX_WHEEL_ZOOM, Math.max(1, targetScale));
  const px = (clientX - rect.left - base.tx) / base.scale;
  const py = (clientY - rect.top - base.ty) / base.scale;
  const occluded = Math.max(0, rect.occludedBottom ?? 0);
  const visibleH = occluded > 0 ? Math.max(80, rect.height - occluded) : rect.height;
  const effectiveBottom =
    occluded > 0 && rect.contentBottom !== undefined && rect.contentBottom > 0
      ? Math.min(rect.height, rect.contentBottom)
      : rect.height;
  const clampT = (t: number, minT: number) => Math.min(0, Math.max(minT, t)) || 0;
  return {
    scale,
    tx: clampT(clientX - rect.left - scale * px, rect.width - rect.width * scale),
    ty: clampT(clientY - rect.top - scale * py, Math.min(0, visibleH - effectiveBottom * scale)),
  };
}

export function shouldSyncPointer(
  prev: NormalizedPoint | null,
  next: NormalizedPoint,
): boolean {
  return (
    prev === null ||
    Math.abs(next.x - prev.x) > POINTER_SYNC_EPSILON ||
    Math.abs(next.y - prev.y) > POINTER_SYNC_EPSILON
  );
}
