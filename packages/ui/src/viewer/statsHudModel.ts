export const STATS_HUD_PREFS_KEY = "iwr:stats-hud-prefs:v1";
export const DEFAULT_HUD_OPACITY = 0.88;
export const MIN_HUD_OPACITY = 0.25;
export const MAX_HUD_OPACITY = 1.0;
export const HUD_OPACITY_PRESETS = [0.35, 0.65, 0.9] as const;
export const MAX_RTT_SAMPLES = 24;
export const HUD_VIEWPORT_MARGIN = 8;

export type RttTier = "good" | "fair" | "poor" | "unknown";

export interface StatsHudPrefs {
  readonly x: number | null;
  readonly y: number | null;
  readonly opacity: number;
  readonly expanded: boolean;
}

export interface HudPosition {
  readonly x: number;
  readonly y: number;
}

export interface HudSize {
  readonly width: number;
  readonly height: number;
}

export interface ViewportInsets {
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
  readonly left: number;
}

export const DEFAULT_STATS_HUD_PREFS: StatsHudPrefs = {
  x: null,
  y: null,
  opacity: DEFAULT_HUD_OPACITY,
  expanded: false,
};

const ZERO_INSETS: ViewportInsets = { top: 0, right: 0, bottom: 0, left: 0 };

function readField(record: object, key: string): unknown {
  return Object.getOwnPropertyDescriptor(record, key)?.value;
}

function parseNullableCoord(value: unknown): number | null {
  if (typeof value !== "number" || !Number.isFinite(value)) return null;
  return Math.round(value);
}

/** Clamp opacity into [0.25, 1.0] rounded to two decimals, falling back on non-finite values. */
export function clampHudOpacity(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_HUD_OPACITY;
  const clamped = Math.min(MAX_HUD_OPACITY, Math.max(MIN_HUD_OPACITY, value));
  return Math.round(clamped * 100) / 100;
}

/** Parse serialized HUD preferences from storage safely at the trust boundary. */
export function parseStatsHudPrefs(raw: string | null): StatsHudPrefs {
  if (!raw) return DEFAULT_STATS_HUD_PREFS;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch { // no-excuse-ok: catch
    return DEFAULT_STATS_HUD_PREFS;
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return DEFAULT_STATS_HUD_PREFS;
  }
  const rawOpacity = readField(parsed, "opacity");
  const rawExpanded = readField(parsed, "expanded");
  return {
    x: parseNullableCoord(readField(parsed, "x")),
    y: parseNullableCoord(readField(parsed, "y")),
    opacity: typeof rawOpacity === "number" ? clampHudOpacity(rawOpacity) : DEFAULT_HUD_OPACITY,
    expanded: typeof rawExpanded === "boolean" ? rawExpanded : false,
  };
}

/** Serialize HUD preferences for persistent storage. */
export function serializeStatsHudPrefs(prefs: StatsHudPrefs): string {
  return JSON.stringify({
    x: prefs.x === null ? null : Math.round(prefs.x),
    y: prefs.y === null ? null : Math.round(prefs.y),
    opacity: clampHudOpacity(prefs.opacity),
    expanded: prefs.expanded,
  });
}

/** Read HUD preferences from localStorage when available. */
export function loadStatsHudPrefs(): StatsHudPrefs {
  try {
    if (typeof window === "undefined" || !window.localStorage) {
      return DEFAULT_STATS_HUD_PREFS;
    }
    return parseStatsHudPrefs(window.localStorage.getItem(STATS_HUD_PREFS_KEY));
  } catch { // no-excuse-ok: catch
    return DEFAULT_STATS_HUD_PREFS;
  }
}

/** Persist HUD preferences to localStorage when available. */
export function saveStatsHudPrefs(prefs: StatsHudPrefs): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.setItem(STATS_HUD_PREFS_KEY, serializeStatsHudPrefs(prefs));
  } catch { // no-excuse-ok: catch
    return;
  }
}

/** Default non-occluding anchor offset below top-center banners. */
export function getDefaultHudPosition(isMobile: boolean): HudPosition {
  return isMobile ? { x: 12, y: 54 } : { x: 14, y: 62 };
}

/** Clamp floating HUD coordinates inside viewport bounds respecting margins and safe insets. */
export function clampHudPosition(
  pos: HudPosition,
  hudSize: HudSize,
  viewportSize: HudSize,
  insets?: Partial<ViewportInsets>,
): HudPosition {
  const topInset = insets?.top ?? ZERO_INSETS.top;
  const rightInset = insets?.right ?? ZERO_INSETS.right;
  const bottomInset = insets?.bottom ?? ZERO_INSETS.bottom;
  const leftInset = insets?.left ?? ZERO_INSETS.left;

  const minX = HUD_VIEWPORT_MARGIN + Math.max(0, leftInset);
  const minY = HUD_VIEWPORT_MARGIN + Math.max(0, topInset);
  const maxX = Math.max(minX, viewportSize.width - hudSize.width - HUD_VIEWPORT_MARGIN - Math.max(0, rightInset));
  const maxY = Math.max(minY, viewportSize.height - hudSize.height - HUD_VIEWPORT_MARGIN - Math.max(0, bottomInset));

  const safeX = Number.isFinite(pos.x) ? pos.x : minX;
  const safeY = Number.isFinite(pos.y) ? pos.y : minY;

  return {
    x: Math.round(Math.min(maxX, Math.max(minX, safeX))),
    y: Math.round(Math.min(maxY, Math.max(minY, safeY))),
  };
}

/** Classify RTT latency into visual health tier. */
export function getRttTier(rttMs: number | null): RttTier {
  if (rttMs === null || !Number.isFinite(rttMs)) return "unknown";
  if (rttMs < 50) return "good";
  if (rttMs < 120) return "fair";
  return "poor";
}

/** Append a finite non-negative RTT sample into an immutable bounded history ring. */
export function appendRttSample(
  history: readonly number[],
  rttMs: number | null,
  maxSamples = MAX_RTT_SAMPLES,
): readonly number[] {
  if (rttMs === null || !Number.isFinite(rttMs) || rttMs < 0) return history;
  const next = [...history, Math.round(rttMs)];
  return next.length > maxSamples ? next.slice(next.length - maxSamples) : next;
}

/** Compute mean absolute consecutive RTT delta (jitter) in milliseconds. */
export function computeRttJitter(history: readonly number[]): number | null {
  if (history.length < 2) return null;
  let totalDelta = 0;
  for (let i = 1; i < history.length; i++) {
    const prev = history[i - 1];
    const cur = history[i];
    if (prev !== undefined && cur !== undefined) {
      totalDelta += Math.abs(cur - prev);
    }
  }
  return Math.round((totalDelta / (history.length - 1)) * 10) / 10;
}

/** Generate normalized SVG polyline points for an RTT sparkline. */
export function buildSparklinePoints(
  history: readonly number[],
  width = 64,
  height = 18,
): string {
  if (history.length === 0) return "";
  const padY = 2;
  const innerH = Math.max(1, height - padY * 2);
  if (history.length === 1) {
    const midY = (height / 2).toFixed(1);
    return `0.0,${midY} ${width.toFixed(1)},${midY}`;
  }
  const minVal = Math.min(...history);
  const maxVal = Math.max(...history, minVal + 10);
  const span = Math.max(1, maxVal - minVal);
  const stepX = width / (history.length - 1);

  return history
    .map((sample, idx) => {
      const x = (idx * stepX).toFixed(1);
      const norm = (sample - minVal) / span;
      const y = (padY + (1 - norm) * innerH).toFixed(1);
      return `${x},${y}`;
    })
    .join(" ");
}

/** Cycle to the next quick ghost opacity preset (35% -> 65% -> 90%). */
export function nextOpacityPreset(currentOpacity: number): number {
  for (const preset of HUD_OPACITY_PRESETS) {
    if (preset > currentOpacity + 0.03) return preset;
  }
  return HUD_OPACITY_PRESETS[0];
}
