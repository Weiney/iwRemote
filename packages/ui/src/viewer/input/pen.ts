import type { InputEvent, PenPhase } from "@iwr/protocol";

export const DEFAULT_PEN_HOVER_INTERVAL_MS = 16;

export interface PenPoint {
  readonly x: number;
  readonly y: number;
}

export interface PenPointerSample {
  readonly pointerType: string;
  readonly pointerId: number;
  readonly clientX: number;
  readonly clientY: number;
  readonly button?: number;
  readonly buttons?: number;
  readonly pressure?: number;
  readonly tiltX?: number;
  readonly tiltY?: number;
  readonly twist?: number;
  readonly getCoalescedEvents?: () => readonly PenPointerSample[];
  readonly nativeEvent?: {
    readonly getCoalescedEvents?: () => readonly PenPointerSample[];
  };
}

export interface PenControllerOptions {
  readonly send: (evt: InputEvent) => void;
  readonly toNormalized: (clientX: number, clientY: number) => PenPoint | null;
  readonly toNormalizedClamped?: (clientX: number, clientY: number) => PenPoint | null;
  readonly hoverIntervalMs?: number;
  readonly now?: () => number;
}

export interface PenController {
  readonly down: (ev: PenPointerSample) => boolean;
  readonly move: (ev: PenPointerSample) => void;
  readonly up: (ev: PenPointerSample) => boolean;
  readonly cancel: (ev?: PenPointerSample) => boolean;
  readonly isActive: () => boolean;
  readonly activePointerId: () => number | null;
  readonly dispose: () => void;
}

const defaultNow = (): number =>
  typeof performance !== "undefined" ? performance.now() : Date.now();
const detectBarrel = (ev: PenPointerSample): boolean =>
  ((ev.buttons ?? 0) & 2) !== 0 || ev.button === 2;
const detectEraser = (ev: PenPointerSample): boolean =>
  ((ev.buttons ?? 0) & 32) !== 0 || ev.button === 5;

export function normalizePenTilt(raw: number | undefined): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) return 0;
  return Math.round(Math.min(90, Math.max(-90, raw))) || 0;
}

export function normalizePenTwist(raw: number | undefined): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) return 0;
  return (((Math.round(raw) % 360) + 360) % 360) || 0;
}

export function normalizePenPressure(phase: PenPhase, raw: number | undefined): number {
  switch (phase) {
    case "hover":
    case "up":
    case "cancel":
      return 0;
    case "down":
    case "move":
      if (typeof raw !== "number" || !Number.isFinite(raw) || raw <= 0) return 0.5;
      return Math.min(1, Math.max(0, raw));
  }
}

function readCoalescedSamples(ev: PenPointerSample): readonly PenPointerSample[] {
  const list =
    typeof ev.getCoalescedEvents === "function"
      ? ev.getCoalescedEvents()
      : typeof ev.nativeEvent?.getCoalescedEvents === "function"
        ? ev.nativeEvent.getCoalescedEvents()
        : undefined;
  return Array.isArray(list) && list.length > 0 ? list : [ev];
}

export function createPenController(opts: PenControllerOptions): PenController {
  const hoverIntervalMs = Math.max(0, opts.hoverIntervalMs ?? DEFAULT_PEN_HOVER_INTERVAL_MS);
  const now = opts.now ?? defaultNow;
  const mapClamped = opts.toNormalizedClamped ?? opts.toNormalized;

  let activeId: number | null = null;
  let latchedBarrel = false;
  let latchedEraser = false;
  let lastNorm: PenPoint | null = null;
  let lastHoverAt = -Infinity;
  let lastHoverKey = "";

  const emitSample = (
    phase: PenPhase,
    norm: PenPoint,
    sample: PenPointerSample | undefined,
    barrel: boolean,
    eraser: boolean,
  ): void => {
    lastNorm = norm;
    opts.send({
      t: "pen",
      phase,
      x: norm.x,
      y: norm.y,
      pressure: normalizePenPressure(phase, sample?.pressure),
      tiltX: normalizePenTilt(sample?.tiltX),
      tiltY: normalizePenTilt(sample?.tiltY),
      twist: normalizePenTwist(sample?.twist),
      eraser,
      barrel,
    });
  };

  const down = (ev: PenPointerSample): boolean => {
    if (ev.pointerType !== "pen" || (activeId !== null && activeId !== ev.pointerId)) {
      return false;
    }
    const samples = readCoalescedSamples(ev);
    const first = samples[0] ?? ev;
    const firstNorm =
      opts.toNormalized(first.clientX, first.clientY) ??
      opts.toNormalized(ev.clientX, ev.clientY);
    if (!firstNorm) return false;

    activeId = ev.pointerId;
    latchedBarrel = detectBarrel(ev) || detectBarrel(first);
    latchedEraser = detectEraser(ev) || detectEraser(first);
    lastHoverKey = "";
    emitSample("down", firstNorm, first, latchedBarrel, latchedEraser);

    for (let i = 1; i < samples.length; i++) {
      const s = samples[i];
      const norm = s ? mapClamped(s.clientX, s.clientY) : null;
      if (s && norm) {
        emitSample("move", norm, s, latchedBarrel || detectBarrel(s), latchedEraser || detectEraser(s));
      }
    }
    return true;
  };

  const move = (ev: PenPointerSample): void => {
    if (ev.pointerType !== "pen") return;
    if (activeId === null) {
      if ((ev.buttons ?? 0) !== 0) return;
      const norm = opts.toNormalized(ev.clientX, ev.clientY);
      const ts = now();
      if (!norm || ts - lastHoverAt < hoverIntervalMs) return;
      const tiltX = normalizePenTilt(ev.tiltX);
      const tiltY = normalizePenTilt(ev.tiltY);
      const twist = normalizePenTwist(ev.twist);
      const barrel = detectBarrel(ev);
      const eraser = detectEraser(ev);
      const key = `${norm.x.toFixed(5)},${norm.y.toFixed(5)},${tiltX},${tiltY},${twist},${Number(eraser)},${Number(barrel)}`;
      if (key === lastHoverKey) return;
      lastHoverAt = ts;
      lastHoverKey = key;
      emitSample("hover", norm, ev, barrel, eraser);
      return;
    }
    if (ev.pointerId !== activeId) return;
    const parentBarrel = detectBarrel(ev);
    const parentEraser = detectEraser(ev);
    for (const s of readCoalescedSamples(ev)) {
      const norm = mapClamped(s.clientX, s.clientY);
      if (norm) {
        emitSample(
          "move",
          norm,
          s,
          latchedBarrel || parentBarrel || detectBarrel(s),
          latchedEraser || parentEraser || detectEraser(s),
        );
      }
    }
  };

  const up = (ev: PenPointerSample): boolean => {
    if (ev.pointerType !== "pen" || activeId === null || ev.pointerId !== activeId) return false;
    const norm = mapClamped(ev.clientX, ev.clientY) ?? lastNorm ?? { x: 0.5, y: 0.5 };
    const barrel = latchedBarrel || detectBarrel(ev);
    const eraser = latchedEraser || detectEraser(ev);
    activeId = null;
    latchedBarrel = false;
    latchedEraser = false;
    lastHoverKey = "";
    emitSample("up", norm, ev, barrel, eraser);
    return true;
  };

  const cancel = (ev?: PenPointerSample): boolean => {
    if (activeId === null) return false;
    if (ev !== undefined && (ev.pointerType !== "pen" || ev.pointerId !== activeId)) return false;
    const norm = (ev ? mapClamped(ev.clientX, ev.clientY) : null) ?? lastNorm ?? { x: 0.5, y: 0.5 };
    const barrel = latchedBarrel || (ev ? detectBarrel(ev) : false);
    const eraser = latchedEraser || (ev ? detectEraser(ev) : false);
    activeId = null;
    latchedBarrel = false;
    latchedEraser = false;
    lastHoverKey = "";
    emitSample("cancel", norm, ev, barrel, eraser);
    lastNorm = null;
    return true;
  };

  return {
    down,
    move,
    up,
    cancel,
    isActive: () => activeId !== null,
    activePointerId: () => activeId,
    dispose: () => void cancel(),
  };
}
