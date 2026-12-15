import type { DisplayInfo, VirtualDisplayClarity, VirtualDisplayPreset } from "@iwr/protocol";

export const VIRTUAL_RESIZE_DEBOUNCE_MS = 150;

const FIXED_PRESET_DIMS: Record<
  VirtualDisplayClarity,
  Record<
    Exclude<VirtualDisplayPreset, "auto" | "custom">,
    { readonly width: number; readonly height: number; readonly scaleFactor: number }
  >
> = {
  readable: {
    phone: { width: 1080, height: 1900, scaleFactor: 2 },
    tablet: { width: 1920, height: 1440, scaleFactor: 2 },
    desktop: { width: 1920, height: 1080, scaleFactor: 1 },
  },
  sharpest: {
    phone: { width: 1320, height: 2322, scaleFactor: 2 },
    tablet: { width: 2360, height: 1640, scaleFactor: 2 },
    desktop: { width: 2560, height: 1440, scaleFactor: 1.5 },
  },
} as const;

function clampDim(v: number): number {
  return Math.round(Math.min(7680, Math.max(320, v)));
}

function roundEven(v: number): number {
  const r = Math.round(v);
  return r % 2 === 0 ? r : r + 1;
}

function clampEvenRange(v: number, min: number, max: number): number {
  const clamped = Math.min(max, Math.max(min, v));
  const even = Math.round(clamped / 2) * 2;
  return Math.min(max, Math.max(min, even));
}

function clampVddPhysical(
  rawPhysW: number,
  rawPhysH: number,
): { readonly width: number; readonly height: number } {
  const portrait = rawPhysH > rawPhysW;
  const minW = portrait ? 480 : 640;
  const maxW = portrait ? 2160 : 3840;
  const minH = portrait ? 640 : 480;
  const maxH = portrait ? 3840 : 2160;
  return {
    width: clampEvenRange(rawPhysW, minW, maxW),
    height: clampEvenRange(rawPhysH, minH, maxH),
  };
}

function clampScaleFactor(v: number): number {
  return Math.min(4, Math.max(1, Math.round(v * 100) / 100));
}

export function isSnugDisplay(display: Pick<DisplayInfo, "id" | "name">): boolean {
  return /snug/i.test(display.name) || /snug/i.test(display.id);
}

export interface SnugDisplayTarget {
  readonly width: number;
  readonly height: number;
  readonly scaleFactor?: number;
}

function clampMatchScale(raw: number | undefined, fallback: number): number {
  return typeof raw === "number" && Number.isFinite(raw) && raw > 0.25
    ? Math.min(4, Math.max(1, raw))
    : fallback;
}

function isPhoneFormFactorDisplay(d: DisplayInfo, dlW: number, dlH: number): boolean {
  const nameLower = (d.name ?? "").toLowerCase();
  if (nameLower.includes("ipad") || nameLower.includes("平板") || nameLower.includes("tablet")) {
    return false;
  }
  if (nameLower.includes("手机") || nameLower.includes("phone") || nameLower.includes("iphone")) {
    return true;
  }
  const minLogical = Math.min(dlW, dlH);
  const aspect = Math.max(dlW, dlH) / Math.max(1, minLogical);
  return minLogical < 580 && aspect > 1.58;
}

export function scoreSnugDisplayMatch(
  d: DisplayInfo,
  targetPhysW: number,
  targetPhysH: number,
  targetScale = 1,
): number {
  const safeTargetW = Math.max(1, targetPhysW);
  const safeTargetH = Math.max(1, targetPhysH);
  const tScale = clampMatchScale(targetScale, 1);
  const tlW = safeTargetW / tScale;
  const tlH = safeTargetH / tScale;
  const controllerIsPhone = Math.min(tlW, tlH) < 580;

  const safeDispW = Math.max(1, d.width);
  const safeDispH = Math.max(1, d.height);
  const dScale = clampMatchScale(d.scaleFactor, 2);
  const dlW = safeDispW / dScale;
  const dlH = safeDispH / dScale;
  const displayIsPhone = isPhoneFormFactorDisplay(d, dlW, dlH);

  const classPenalty = controllerIsPhone === displayIsPhone ? 0 : 20;
  const tIntrinsic = Math.max(tlW, tlH) / Math.max(1, Math.min(tlW, tlH));
  const dIntrinsic = Math.max(dlW, dlH) / Math.max(1, Math.min(dlW, dlH));
  const shapeErr = Math.abs(Math.log(dIntrinsic / tIntrinsic)) * 8;
  const physAreaErr = Math.abs(Math.log((safeDispW * safeDispH) / (safeTargetW * safeTargetH))) * 2.5;
  const logicalAreaErr = Math.abs(Math.log((dlW * dlH) / (Math.max(1, tlW) * Math.max(1, tlH)))) * 2.5;
  const orientPenalty = (safeDispW >= safeDispH) === (safeTargetW >= safeTargetH) ? 0 : 6;

  return classPenalty + shapeErr + physAreaErr + logicalAreaErr + orientPenalty;
}

export function findMatchingSnugDisplay(
  displays: readonly DisplayInfo[],
  wantLandscapeOrTarget: boolean | SnugDisplayTarget,
): DisplayInfo | null {
  const snugDisplays = displays.filter(isSnugDisplay);
  if (snugDisplays.length === 0) return null;
  if (typeof wantLandscapeOrTarget === "boolean") {
    return (
      snugDisplays.find((d) => (d.width >= d.height) === wantLandscapeOrTarget) ??
      snugDisplays[0] ??
      null
    );
  }
  if (wantLandscapeOrTarget.width <= 0 || wantLandscapeOrTarget.height <= 0) {
    return snugDisplays[0] ?? null;
  }
  const targetScale = wantLandscapeOrTarget.scaleFactor ?? 1;
  let best: DisplayInfo | null = null;
  let bestScore = Number.POSITIVE_INFINITY;
  for (const d of snugDisplays) {
    const score = scoreSnugDisplayMatch(d, wantLandscapeOrTarget.width, wantLandscapeOrTarget.height, targetScale);
    if (score < bestScore) {
      bestScore = score;
      best = d;
    }
  }
  return best;
}

export interface MeasureViewportOptions {
  readonly isMobileApp?: boolean;
  readonly isTouchMobile?: boolean;
  readonly preferLandscape?: boolean;
  readonly clarity?: VirtualDisplayClarity;
  readonly isMacSnugHost?: boolean;
  readonly customSize?: {
    readonly width: number;
    readonly height: number;
    readonly scaleFactor?: number;
  };
}

export interface ViewportSnapshot {
  readonly width: number;
  readonly height: number;
  readonly scaleFactor: number;
}

function getDevicePixelRatio(): number {
  return typeof window !== "undefined" &&
    Number.isFinite(window.devicePixelRatio) &&
    window.devicePixelRatio > 0
    ? window.devicePixelRatio
    : 1;
}

function readAppliedSafeInsets(stageEl: HTMLElement | null): {
  readonly applied: boolean;
  readonly top: number;
  readonly bottom: number;
  readonly left: number;
  readonly right: number;
} {
  if (!stageEl || !stageEl.classList?.contains("iwr-stage--safe-virtual")) {
    return { applied: false, top: 0, bottom: 0, left: 0, right: 0 };
  }
  if (typeof window === "undefined" || typeof window.getComputedStyle !== "function") {
    return { applied: false, top: 0, bottom: 0, left: 0, right: 0 };
  }
  const cs = window.getComputedStyle(stageEl);
  const top = Math.max(0, Number.parseFloat(cs.top) || 0);
  const bottom = Math.max(0, Number.parseFloat(cs.bottom) || 0);
  const left = Math.max(0, Number.parseFloat(cs.left) || 0);
  const right = Math.max(0, Number.parseFloat(cs.right) || 0);
  return {
    applied: top > 0 || bottom > 0 || left > 0 || right > 0,
    top,
    bottom,
    left,
    right,
  };
}

function isPhoneViewport(rawW: number, rawH: number): boolean {
  const screenShort =
    typeof window !== "undefined" && window.screen?.width > 0 && window.screen?.height > 0
      ? Math.min(window.screen.width, window.screen.height)
      : Math.min(rawW, rawH);
  return screenShort < 600 && Math.min(rawW, rawH) < 600;
}

function measureRawViewport(
  stageEl: HTMLElement | null,
  opts?: MeasureViewportOptions,
): ViewportSnapshot {
  const rect = stageEl?.getBoundingClientRect();
  const safeInsets = readAppliedSafeInsets(stageEl);
  let rawW =
    rect && rect.width > 0
      ? rect.width + safeInsets.left + safeInsets.right
      : typeof window !== "undefined" && window.innerWidth > 0
        ? window.innerWidth
        : 1280;
  let rawH =
    rect && rect.height > 0
      ? rect.height + safeInsets.top + safeInsets.bottom
      : typeof window !== "undefined" && window.innerHeight > 0
        ? window.innerHeight
        : 720;

  if (
    opts?.isMobileApp === true &&
    typeof window !== "undefined" &&
    window.screen?.width > 0 &&
    window.screen?.height > 0
  ) {
    const screenShort = Math.min(window.screen.width, window.screen.height);
    const screenLong = Math.max(window.screen.width, window.screen.height);
    const rawShort = Math.min(rawW, rawH);
    const rawLong = Math.max(rawW, rawH);
    const isFullScreenMobile = rawShort >= screenShort - 32 && rawLong >= screenLong - 128;
    if (isFullScreenMobile) {
      const isLand = typeof opts.preferLandscape === "boolean" ? opts.preferLandscape : rawW > rawH;
      rawW = isLand ? screenLong : screenShort;
      rawH = isLand ? screenShort : screenLong;
    }
  }

  return {
    width: rawW,
    height: rawH,
    scaleFactor: clampScaleFactor(getDevicePixelRatio()),
  };
}

export function measureStageViewport(
  stageEl: HTMLElement | null,
  opts?: MeasureViewportOptions,
): ViewportSnapshot {
  const raw = measureRawViewport(stageEl, opts);
  return {
    width: clampDim(raw.width),
    height: clampDim(raw.height),
    scaleFactor: raw.scaleFactor,
  };
}

function readSimulatedSafeInsets(stageEl: HTMLElement | null): {
  readonly top: number;
  readonly bottom: number;
  readonly left: number;
  readonly right: number;
} {
  if (typeof window === "undefined" || typeof window.getComputedStyle !== "function") {
    return { top: 0, bottom: 0, left: 0, right: 0 };
  }
  const target =
    (typeof stageEl?.closest === "function" ? stageEl.closest(".iwr-viewer") : null) ??
    document.documentElement;
  if (!target) return { top: 0, bottom: 0, left: 0, right: 0 };
  const cs = window.getComputedStyle(target);
  return {
    top: Math.max(0, Number.parseFloat(cs.getPropertyValue("--iwr-sim-safe-top")) || 0),
    bottom: Math.max(0, Number.parseFloat(cs.getPropertyValue("--iwr-sim-safe-bottom")) || 0),
    left: Math.max(0, Number.parseFloat(cs.getPropertyValue("--iwr-sim-safe-left")) || 0),
    right: Math.max(0, Number.parseFloat(cs.getPropertyValue("--iwr-sim-safe-right")) || 0),
  };
}

function measureSafeVirtualCssSize(
  stageEl: HTMLElement | null,
  opts?: MeasureViewportOptions,
): { readonly cssW: number; readonly cssH: number; readonly dpr: number; readonly isPhone: boolean } {
  const dpr = getDevicePixelRatio();
  const rect = stageEl?.getBoundingClientRect();
  const safeInsets = readAppliedSafeInsets(stageEl);
  if (
    safeInsets.applied &&
    rect &&
    rect.width > 0 &&
    rect.height > 0 &&
    (typeof opts?.preferLandscape !== "boolean" || (rect.width > rect.height) === opts.preferLandscape)
  ) {
    return {
      cssW: rect.width,
      cssH: rect.height,
      dpr,
      isPhone: isPhoneViewport(rect.width, rect.height),
    };
  }

  const raw = measureRawViewport(stageEl, opts);
  let cssW = raw.width;
  let cssH = raw.height;
  if (typeof opts?.preferLandscape === "boolean" && (cssW > cssH) !== opts.preferLandscape) {
    const tmp = cssW;
    cssW = cssH;
    cssH = tmp;
  }

  const isPhone = isPhoneViewport(cssW, cssH);
  if (isPhone && (opts?.isMobileApp || opts?.isTouchMobile || isPhone)) {
    const sim = readSimulatedSafeInsets(stageEl);
    const hasSimSafe = sim.top > 0 || sim.bottom > 0 || sim.left > 0 || sim.right > 0;
    const isLandscape = cssW > cssH;
    const longEdge = Math.max(cssW, cssH);
    if (opts?.isMobileApp === true && !hasSimSafe) {
      if (isLandscape) {
        const sideInset = longEdge >= 780 ? 112 : 16;
        const vertInset = 78;
        cssW = Math.max(320, cssW - sideInset);
        cssH = Math.max(240, cssH - vertInset);
      } else {
        const topInset = longEdge >= 780 ? 67 : 28;
        const bottomInset = opts?.isMacSnugHost ? 84 : 115;
        cssH = Math.max(360, cssH - topInset - bottomInset);
      }
    } else if (isLandscape) {
      const topInset = Math.max(6, sim.top);
      const bottomInset = Math.max(10, sim.bottom) + 62;
      const sideInset = sim.left + sim.right + 16;
      cssW = Math.max(320, cssW - sideInset);
      cssH = Math.max(240, cssH - topInset - bottomInset);
    } else {
      const topInset = sim.top + 8;
      const bottomInset = Math.max(10, sim.bottom) + 60 + (opts?.isMacSnugHost ? 0 : 36);
      const sideInset = sim.left + sim.right;
      cssW = Math.max(320, cssW - sideInset);
      cssH = Math.max(360, cssH - topInset - bottomInset);
    }
  }

  return { cssW, cssH, dpr, isPhone };
}

export function measureVirtualDisplayPhysical(
  stageEl: HTMLElement | null,
  opts?: MeasureViewportOptions,
): ViewportSnapshot {
  const clarity: VirtualDisplayClarity = opts?.clarity ?? "readable";
  const { cssW, cssH, dpr, isPhone } = measureSafeVirtualCssSize(stageEl, opts);

  if (clarity === "readable" && isPhone) {
    const portrait = cssH >= cssW;
    if (portrait) {
      const height = clampEvenRange(Math.round((1080 * cssH) / Math.max(1, cssW)), 640, 3840);
      return { width: 1080, height, scaleFactor: 2 };
    }
    const width = clampEvenRange(Math.round((1080 * cssW) / Math.max(1, cssH)), 640, 3840);
    return { width, height: 1080, scaleFactor: 2 };
  }

  const clamped = clampVddPhysical(roundEven(cssW * dpr), roundEven(cssH * dpr));
  return {
    width: clamped.width,
    height: clamped.height,
    scaleFactor: dpr >= 2 ? 2 : clampScaleFactor(dpr),
  };
}

export function resolveVirtualDisplaySpec(
  preset: VirtualDisplayPreset,
  stageEl: HTMLElement | null,
  opts?: MeasureViewportOptions,
): {
  readonly preset: VirtualDisplayPreset;
  readonly clarity: VirtualDisplayClarity;
  readonly width: number;
  readonly height: number;
  readonly scaleFactor: number;
} {
  const clarity: VirtualDisplayClarity = opts?.clarity ?? "readable";
  if (preset === "phone" || preset === "tablet" || preset === "desktop") {
    return { preset, clarity, ...FIXED_PRESET_DIMS[clarity][preset] };
  }
  if (preset === "custom" && opts?.customSize) {
    const clamped = clampVddPhysical(roundEven(opts.customSize.width), roundEven(opts.customSize.height));
    const scaleFactor =
      opts.customSize.scaleFactor ?? (Math.min(clamped.width, clamped.height) <= 1440 && clarity === "readable" ? 2 : 1);
    return {
      preset: "custom",
      clarity,
      width: clamped.width,
      height: clamped.height,
      scaleFactor: clampScaleFactor(scaleFactor),
    };
  }
  const phys = measureVirtualDisplayPhysical(stageEl, opts);
  return { preset, clarity, ...phys };
}

export function shouldEmitViewportUpdate(
  prev: ViewportSnapshot | null,
  next: ViewportSnapshot,
  opts: {
    readonly lockSteadyState: boolean;
    readonly keyboardOpen: boolean;
  },
): boolean {
  if (!prev) return true;
  if (
    prev.width === next.width &&
    prev.height === next.height &&
    prev.scaleFactor === next.scaleFactor
  ) {
    return false;
  }
  const prevLandscape = prev.width > prev.height;
  const nextLandscape = next.width > next.height;
  if (prevLandscape !== nextLandscape || Math.abs(prev.scaleFactor - next.scaleFactor) >= 0.05) {
    return true;
  }
  if (opts.keyboardOpen) {
    return false;
  }
  if (opts.lockSteadyState) {
    const relW = Math.abs(next.width - prev.width) / Math.max(1, prev.width);
    const relH = Math.abs(next.height - prev.height) / Math.max(1, prev.height);
    const absW = Math.abs(next.width - prev.width);
    const absH = Math.abs(next.height - prev.height);
    return (relW >= 0.18 && absW >= 120) || (relH >= 0.18 && absH >= 120);
  }
  return true;
}
