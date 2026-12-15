import type { ScaleMode } from "@iwr/protocol";

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * Where the video picture lands inside its box (container-relative px).
 * fit = letterbox (contain), stretch = fill, original = native size (centred, or at 0,0 when it overflows and scrolls).
 * Empty rect while the video size is unknown, so no input is mapped before the first frame.
 */
export function computeContentRect(containerW: number, containerH: number, videoW: number, videoH: number, mode: ScaleMode): Rect {
  if (videoW <= 0 || videoH <= 0 || containerW <= 0 || containerH <= 0) return { x: 0, y: 0, width: 0, height: 0 };
  if (mode === "stretch") return { x: 0, y: 0, width: containerW, height: containerH };
  if (mode === "original") {
    return { x: Math.max(0, (containerW - videoW) / 2), y: Math.max(0, (containerH - videoH) / 2), width: videoW, height: videoH };
  }
  const s = Math.min(containerW / videoW, containerH / videoH);
  const width = videoW * s;
  const height = videoH * s;
  return { x: (containerW - width) / 2, y: (containerH - height) / 2, width, height };
}

/** Client point -> normalized [0,1] display coordinates; null outside the picture. */
export function toNormalized(clientX: number, clientY: number, rect: Rect): { x: number; y: number } | null {
  if (rect.width <= 0 || rect.height <= 0) return null;
  const x = (clientX - rect.x) / rect.width;
  const y = (clientY - rect.y) / rect.height;
  if (x < 0 || x > 1 || y < 0 || y > 1) return null;
  return { x, y };
}

/** Like toNormalized but clamps to the picture edge (used while a button is held and the pointer leaves the picture). */
export function toNormalizedClamped(clientX: number, clientY: number, rect: Rect): { x: number; y: number } | null {
  if (rect.width <= 0 || rect.height <= 0) return null;
  const clamp = (v: number) => Math.min(1, Math.max(0, v));
  return { x: clamp((clientX - rect.x) / rect.width), y: clamp((clientY - rect.y) / rect.height) };
}
