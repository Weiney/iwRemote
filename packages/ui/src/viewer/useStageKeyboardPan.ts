import { useCallback, useEffect, useRef } from "react";
import type { InputEvent, ScaleMode } from "@iwr/protocol";
import { computeContentRect, type ZoomState } from "./input";
import type { NormalizedPoint } from "./input/stageGestures";

export interface StageKeyboardPanOptions {
  readonly stageRef: React.RefObject<HTMLDivElement | null>;
  readonly zoom: ZoomState;
  readonly zoomRef: React.RefObject<ZoomState>;
  readonly applyZoom: (next: ZoomState) => void;
  readonly scaleMode: ScaleMode;
  readonly contentSize: { readonly width: number; readonly height: number };
  readonly occludedBottom: number;
  readonly focusCaretTarget?: { readonly x: number; readonly y: number; readonly seq: number } | null;
  readonly onStageLiftedChange?: (lifted: boolean) => void;
  readonly liftToggleRef?: React.MutableRefObject<(() => void) | null>;
}

export interface StageKeyboardPanHandle {
  readonly trackPointerEvent: (evt: InputEvent) => void;
  readonly setTrackedNorm: (pt: NormalizedPoint | null) => void;
  readonly resetTrackedNorm: () => void;
}

function clamp01(v: number): number {
  return Math.min(1, Math.max(0, v));
}

export function resolveStageOccludedBottom(
  rawOccludedBottom: number,
  stageRect: Pick<DOMRect, "bottom" | "height"> | null | undefined,
): number {
  if (rawOccludedBottom <= 0) return 0;
  if (!stageRect || stageRect.height <= 0 || stageRect.bottom <= 0) return rawOccludedBottom;
  const winH = typeof window !== "undefined" && window.innerHeight > 0 ? window.innerHeight : 0;
  if (winH <= 0 || stageRect.bottom > winH) return rawOccludedBottom;
  const stageBottomInset = Math.max(0, winH - stageRect.bottom);
  return Math.max(0, rawOccludedBottom - stageBottomInset);
}

function getDevicePixelRatio(): number {
  return typeof window !== "undefined" &&
    Number.isFinite(window.devicePixelRatio) &&
    window.devicePixelRatio > 0
    ? window.devicePixelRatio
    : 1;
}

export function useStageKeyboardPan(opts: StageKeyboardPanOptions): StageKeyboardPanHandle {
  const lastSentNormRef = useRef<NormalizedPoint | null>(null);
  const prevOccludedRef = useRef(0);
  const optsRef = useRef(opts);
  optsRef.current = opts;

  const measureStageMetrics = useCallback(() => {
    const cur = optsRef.current;
    const stageEl = cur.stageRef.current;
    if (!stageEl) return null;
    const sr = stageEl.getBoundingClientRect();
    if (sr.width <= 0 || sr.height <= 0) return null;
    const dpr = getDevicePixelRatio();
    const rawW = cur.contentSize.width;
    const rawH = cur.contentSize.height;
    const contentW = cur.scaleMode === "original" && dpr > 1 ? rawW / dpr : rawW;
    const contentH = cur.scaleMode === "original" && dpr > 1 ? rawH / dpr : rawH;
    const base = computeContentRect(sr.width, sr.height, contentW, contentH, cur.scaleMode);
    return { sr, base };
  }, []);

  const stageLifted = opts.zoom.ty < -8;
  useEffect(() => {
    optsRef.current.onStageLiftedChange?.(stageLifted);
  }, [stageLifted]);

  const toggleLift = useCallback(() => {
    const cur = optsRef.current;
    const curZoom = cur.zoomRef.current;
    if (curZoom.ty < -8) {
      cur.applyZoom({ ...curZoom, ty: 0 });
      return;
    }
    if (cur.occludedBottom <= 0) return;
    const metrics = measureStageMetrics();
    const effectiveOccluded = resolveStageOccludedBottom(cur.occludedBottom, metrics?.sr);
    if (effectiveOccluded <= 0) return;
    if (!metrics) {
      cur.applyZoom({ ...curZoom, ty: -effectiveOccluded });
      return;
    }
    const visibleH = Math.max(80, metrics.sr.height - effectiveOccluded);
    const targetTy =
      metrics.base.height > 0
        ? Math.min(0, Math.round(visibleH - (metrics.base.y + metrics.base.height) * curZoom.scale))
        : -effectiveOccluded;
    if (metrics.base.height > 0 && targetTy >= -8) return;
    cur.applyZoom({ ...curZoom, ty: targetTy });
  }, [measureStageMetrics]);

  useEffect(() => {
    const ref = opts.liftToggleRef;
    if (!ref) return;
    ref.current = toggleLift;
    return () => {
      ref.current = null;
    };
  }, [opts.liftToggleRef, toggleLift]);

  const evaluateLiftForNorm = useCallback(
    (norm: NormalizedPoint, occluded: number) => {
      if (occluded <= 0) return;
      const metrics = measureStageMetrics();
      if (!metrics || metrics.base.height <= 0) return;
      const effectiveOccluded = resolveStageOccludedBottom(occluded, metrics.sr);
      if (effectiveOccluded <= 0) return;

      const curZoom = optsRef.current.zoomRef.current;
      const visibleH = Math.max(80, metrics.sr.height - effectiveOccluded);
      const stageY0 = metrics.base.y + norm.y * metrics.base.height;
      const screenY = curZoom.ty + stageY0 * curZoom.scale;
      if (screenY > visibleH - 36) {
        const targetY = Math.min(visibleH - 48, Math.max(48, Math.round(visibleH * 0.62)));
        optsRef.current.applyZoom({ ...curZoom, ty: targetY - stageY0 * curZoom.scale });
      } else if (screenY < 24) {
        optsRef.current.applyZoom({ ...curZoom, ty: curZoom.ty + (24 - screenY) });
      }
    },
    [measureStageMetrics],
  );

  useEffect(() => {
    const target = opts.focusCaretTarget;
    if (!target) return;
    const norm = { x: clamp01(target.x), y: clamp01(target.y) };
    lastSentNormRef.current = norm;
    if (optsRef.current.occludedBottom > 0) {
      evaluateLiftForNorm(norm, optsRef.current.occludedBottom);
    }
  }, [evaluateLiftForNorm, opts.focusCaretTarget]);

  useEffect(() => {
    const prev = prevOccludedRef.current;
    prevOccludedRef.current = opts.occludedBottom;
    const curZoom = optsRef.current.zoomRef.current;

    if (opts.occludedBottom <= 0) {
      if (prev > 0) {
        optsRef.current.applyZoom(curZoom.scale === 1 ? { ...curZoom, ty: 0 } : curZoom);
      }
      return;
    }

    if (opts.occludedBottom < prev) {
      optsRef.current.applyZoom(curZoom);
      return;
    }
    if (opts.occludedBottom === prev) return;
    const norm = lastSentNormRef.current;
    const metrics = measureStageMetrics();
    if (!norm || !metrics || metrics.base.height <= 0) return;
    const effectiveOccluded = resolveStageOccludedBottom(opts.occludedBottom, metrics.sr);
    if (effectiveOccluded <= 0) return;

    const visibleH = Math.max(80, metrics.sr.height - effectiveOccluded);
    const stageY0 = metrics.base.y + norm.y * metrics.base.height;
    const screenY = curZoom.ty + stageY0 * curZoom.scale;
    if (screenY > visibleH - 36) {
      const targetY = Math.min(visibleH - 48, Math.max(48, Math.round(visibleH * 0.62)));
      optsRef.current.applyZoom({ ...curZoom, ty: targetY - stageY0 * curZoom.scale });
    }
  }, [measureStageMetrics, opts.occludedBottom]);

  const setTrackedNorm = useCallback((pt: NormalizedPoint | null) => {
    lastSentNormRef.current = pt;
  }, []);

  const resetTrackedNorm = useCallback(() => {
    lastSentNormRef.current = null;
  }, []);

  const trackPointerEvent = useCallback(
    (evt: InputEvent) => {
      if (evt.t === "mm" || evt.t === "pen") {
        lastSentNormRef.current = { x: evt.x, y: evt.y };
      } else if (evt.t === "mr") {
        const curSize = optsRef.current.contentSize;
        const w = curSize.width > 0 ? curSize.width : 1280;
        const h = curSize.height > 0 ? curSize.height : 720;
        const prev = lastSentNormRef.current ?? { x: 0.5, y: 0.5 };
        lastSentNormRef.current = {
          x: clamp01(prev.x + evt.dx / w),
          y: clamp01(prev.y + evt.dy / h),
        };
      } else {
        return;
      }

      const occluded = optsRef.current.occludedBottom;
      const norm = lastSentNormRef.current;
      if (occluded <= 0 || !norm) return;
      const metrics = measureStageMetrics();
      if (!metrics || metrics.base.height <= 0) return;
      const effectiveOccluded = resolveStageOccludedBottom(occluded, metrics.sr);
      if (effectiveOccluded <= 0) return;

      const curZoom = optsRef.current.zoomRef.current;
      const visibleH = Math.max(80, metrics.sr.height - effectiveOccluded);
      const stageY0 = metrics.base.y + norm.y * metrics.base.height;
      const screenY = curZoom.ty + stageY0 * curZoom.scale;
      if (screenY > visibleH - 28) {
        optsRef.current.applyZoom({ ...curZoom, ty: curZoom.ty + (visibleH - 28 - screenY) });
      } else if (screenY < 24) {
        optsRef.current.applyZoom({ ...curZoom, ty: curZoom.ty + (24 - screenY) });
      }
    },
    [measureStageMetrics],
  );

  return { trackPointerEvent, setTrackedNorm, resetTrackedNorm };
}
