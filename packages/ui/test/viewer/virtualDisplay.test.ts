import { afterEach, describe, expect, it } from "vitest";
import type { DisplayInfo } from "@iwr/protocol";
import {
  findMatchingSnugDisplay,
  measureStageViewport,
  measureVirtualDisplayPhysical,
  resolveVirtualDisplaySpec,
  scoreSnugDisplayMatch,
  shouldEmitViewportUpdate,
} from "../../src/viewer/virtualDisplay";

const SNUG_PHONE: DisplayInfo = {
  id: "snug-phone",
  name: "Snug 手机屏",
  width: 1080,
  height: 1900,
  scaleFactor: 2,
  primary: false,
  virtual: true,
};

const SNUG_IPAD: DisplayInfo = {
  id: "snug-ipad",
  name: "Snug iPad Pro",
  width: 1952,
  height: 1346,
  scaleFactor: 2,
  primary: false,
  virtual: true,
};

const BUILTIN_DISPLAY: DisplayInfo = {
  id: "main",
  name: "Built-in Retina",
  width: 2560,
  height: 1600,
  scaleFactor: 2,
  primary: true,
};

describe("virtualDisplay Snug matching", () => {
  const displays: readonly DisplayInfo[] = [BUILTIN_DISPLAY, SNUG_PHONE, SNUG_IPAD];

  it.each([
    {
      label: "iPad landscape (2360x1640 @2x)",
      target: { width: 2360, height: 1640, scaleFactor: 2 },
      expectedId: "snug-ipad",
    },
    {
      label: "iPad portrait (1640x2360 @2x) still prefers Snug iPad Pro over Snug 手机屏",
      target: { width: 1640, height: 2360, scaleFactor: 2 },
      expectedId: "snug-ipad",
    },
    {
      label: "iPhone portrait (1179x2556 @3x)",
      target: { width: 1179, height: 2556, scaleFactor: 3 },
      expectedId: "snug-phone",
    },
  ])("selects $expectedId for $label", ({ target, expectedId }) => {
    const picked = findMatchingSnugDisplay(displays, target);
    expect(picked?.id).toBe(expectedId);
    if (!picked) throw new Error(`Expected ${expectedId} to be selected`);
    const other = expectedId === "snug-ipad" ? SNUG_PHONE : SNUG_IPAD;
    expect(
      scoreSnugDisplayMatch(picked, target.width, target.height, target.scaleFactor),
    ).toBeLessThan(scoreSnugDisplayMatch(other, target.width, target.height, target.scaleFactor));
  });

  it("supports legacy boolean orientation matching and returns null when no Snug display exists", () => {
    expect(findMatchingSnugDisplay(displays, true)?.id).toBe("snug-ipad");
    expect(findMatchingSnugDisplay(displays, false)?.id).toBe("snug-phone");
    expect(findMatchingSnugDisplay([BUILTIN_DISPLAY], { width: 2360, height: 1640, scaleFactor: 2 })).toBeNull();
  });
});

describe("virtualDisplay mobile viewport snapping & steady-state gate", () => {
  const origInnerW = Object.getOwnPropertyDescriptor(window, "innerWidth");
  const origInnerH = Object.getOwnPropertyDescriptor(window, "innerHeight");
  const origDpr = Object.getOwnPropertyDescriptor(window, "devicePixelRatio");
  const origScreen = Object.getOwnPropertyDescriptor(window, "screen");

  afterEach(() => {
    if (origInnerW) Object.defineProperty(window, "innerWidth", origInnerW);
    if (origInnerH) Object.defineProperty(window, "innerHeight", origInnerH);
    if (origDpr) Object.defineProperty(window, "devicePixelRatio", origDpr);
    if (origScreen) Object.defineProperty(window, "screen", origScreen);
  });

  function mockStage(width: number, height: number): HTMLElement {
    return {
      getBoundingClientRect: () => ({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: width,
        bottom: height,
        width,
        height,
        toJSON: () => ({}),
      }),
    } as unknown as HTMLElement;
  }

  it("snaps full-screen mobile pre-fullscreen stageEl (393x793) and t=0 null stageEl to full hardware points (393x852) and respects preferLandscape", () => {
    Object.defineProperty(window, "screen", {
      configurable: true,
      value: { width: 393, height: 852 },
    });
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 793 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 3 });

    // Pre-fullscreen stageEl (status bar still visible) snaps immediately to 393x852 for reportViewport,
    // while virtual display specs use safe-area + Snug readable/sharpest clarity presets.
    const stagePreFs = mockStage(393, 793);
    expect(measureStageViewport(stagePreFs, { isMobileApp: true })).toEqual({
      width: 393,
      height: 852,
      scaleFactor: 3,
    });
    expect(measureVirtualDisplayPhysical(stagePreFs, { isMobileApp: true })).toEqual({
      width: 1080,
      height: 1842,
      scaleFactor: 2,
    });
    expect(resolveVirtualDisplaySpec("auto", stagePreFs, { isMobileApp: true })).toEqual({
      preset: "auto",
      clarity: "readable",
      width: 1080,
      height: 1842,
      scaleFactor: 2,
    });
    expect(resolveVirtualDisplaySpec("auto", stagePreFs, { isMobileApp: true, clarity: "sharpest" })).toEqual({
      preset: "auto",
      clarity: "sharpest",
      width: 1180,
      height: 2010,
      scaleFactor: 2,
    });

    // t=0ms before stageEl mounts (null) already returns settled 393x852
    expect(measureStageViewport(null, { isMobileApp: true })).toEqual({
      width: 393,
      height: 852,
      scaleFactor: 3,
    });

    // Explicit landscape toggle snaps to 852x393 even before DOM layout rotates
    expect(measureStageViewport(stagePreFs, { isMobileApp: true, preferLandscape: true })).toEqual({
      width: 852,
      height: 393,
      scaleFactor: 3,
    });
    expect(measureVirtualDisplayPhysical(stagePreFs, { isMobileApp: true, preferLandscape: true })).toEqual({
      width: 2538,
      height: 1080,
      scaleFactor: 2,
    });
  });

  it("resolves Snug-parity phone/tablet/desktop/auto presets across readable and sharpest clarity modes", () => {
    expect(resolveVirtualDisplaySpec("phone", null, { clarity: "readable" })).toEqual({
      preset: "phone",
      clarity: "readable",
      width: 1080,
      height: 1900,
      scaleFactor: 2,
    });
    expect(resolveVirtualDisplaySpec("phone", null, { clarity: "sharpest" })).toEqual({
      preset: "phone",
      clarity: "sharpest",
      width: 1320,
      height: 2322,
      scaleFactor: 2,
    });
    expect(resolveVirtualDisplaySpec("tablet", null, { clarity: "readable" })).toEqual({
      preset: "tablet",
      clarity: "readable",
      width: 1920,
      height: 1440,
      scaleFactor: 2,
    });
    expect(resolveVirtualDisplaySpec("tablet", null, { clarity: "sharpest" })).toEqual({
      preset: "tablet",
      clarity: "sharpest",
      width: 2360,
      height: 1640,
      scaleFactor: 2,
    });
    expect(resolveVirtualDisplaySpec("desktop", null, { clarity: "readable" })).toEqual({
      preset: "desktop",
      clarity: "readable",
      width: 1920,
      height: 1080,
      scaleFactor: 1,
    });
    expect(resolveVirtualDisplaySpec("desktop", null, { clarity: "sharpest" })).toEqual({
      preset: "desktop",
      clarity: "sharpest",
      width: 2560,
      height: 1440,
      scaleFactor: 1.5,
    });

    // iPhone Pro Max safe zone (440x956 @3x -> 440x774 safe -> 1080x1900 readable / 1320x2322 sharpest)
    Object.defineProperty(window, "screen", { configurable: true, value: { width: 440, height: 956 } });
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 440 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 956 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 3 });

    expect(resolveVirtualDisplaySpec("auto", null, { isMobileApp: true, clarity: "readable" })).toEqual({
      preset: "auto",
      clarity: "readable",
      width: 1080,
      height: 1900,
      scaleFactor: 2,
    });
    expect(resolveVirtualDisplaySpec("auto", null, { isMobileApp: true, clarity: "sharpest" })).toEqual({
      preset: "auto",
      clarity: "sharpest",
      width: 1320,
      height: 2322,
      scaleFactor: 2,
    });
  });

  it("preserves iPad Split View dimensions (500x1024 on 834x1194 screen) without snapping to full screen", () => {
    Object.defineProperty(window, "screen", {
      configurable: true,
      value: { width: 834, height: 1194 },
    });
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 500 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 1024 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const splitStage = mockStage(500, 1024);
    expect(measureStageViewport(splitStage, { isMobileApp: true })).toEqual({
      width: 500,
      height: 1024,
      scaleFactor: 2,
    });
    expect(measureVirtualDisplayPhysical(splitStage, { isMobileApp: true })).toEqual({
      width: 1000,
      height: 2048,
      scaleFactor: 2,
    });
  });

  it("matches pre-mount mobile web browser (isMobileApp: false, isTouchMobile: true) to settled 393x738 safe-virtual stage (1080x2028)", () => {
    Object.defineProperty(window, "screen", {
      configurable: true,
      value: { width: 393, height: 852 },
    });
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const preMountBrowserStage = mockStage(393, 852);
    expect(
      resolveVirtualDisplaySpec("auto", preMountBrowserStage, {
        isMobileApp: false,
        isTouchMobile: true,
        isMacSnugHost: false,
      }),
    ).toEqual({
      preset: "auto",
      clarity: "readable",
      width: 1080,
      height: 2028,
      scaleFactor: 2,
    });

    // When a portrait-locked phone browser rotates to 852x393, .iwr-stage--safe-virtual has top=8px, bottom=106px
    // (rect = 852x279). Restoring applied safe insets before swapping prevents double-subtracting (2492) and stays 1080x2028.
    const rotatedSafeStage = document.createElement("div");
    rotatedSafeStage.className = "iwr-stage iwr-stage--fit iwr-stage--safe-virtual";
    rotatedSafeStage.style.top = "8px";
    rotatedSafeStage.style.bottom = "106px";
    rotatedSafeStage.style.left = "0px";
    rotatedSafeStage.style.right = "0px";
    rotatedSafeStage.getBoundingClientRect = () => ({
      x: 0,
      y: 8,
      left: 0,
      top: 8,
      right: 852,
      bottom: 287,
      width: 852,
      height: 279,
      toJSON: () => ({}),
    });
    document.body.appendChild(rotatedSafeStage);
    try {
      expect(
        measureVirtualDisplayPhysical(rotatedSafeStage, {
          isMobileApp: false,
          isTouchMobile: true,
          preferLandscape: false,
          isMacSnugHost: false,
        }),
      ).toEqual({
        width: 1080,
        height: 2028,
        scaleFactor: 2,
      });
    } finally {
      rotatedSafeStage.remove();
    }
  });

  it("shouldEmitViewportUpdate suppresses status-bar, safe-area, keyboard, and browser-bar jitter while passing orientation flips, DPI changes, and Split View", () => {
    const base = { width: 393, height: 852, scaleFactor: 3 };

    // Initial emit passes
    expect(shouldEmitViewportUpdate(null, base, { lockSteadyState: true, keyboardOpen: false })).toBe(true);

    // Identical snapshot suppressed
    expect(shouldEmitViewportUpdate(base, { ...base }, { lockSteadyState: true, keyboardOpen: false })).toBe(false);

    // Status bar / home indicator / safe-area micro-shift (793 -> 852) suppressed under lockSteadyState
    expect(
      shouldEmitViewportUpdate(
        { width: 393, height: 793, scaleFactor: 3 },
        { width: 393, height: 852, scaleFactor: 3 },
        { lockSteadyState: true, keyboardOpen: false },
      ),
    ).toBe(false);

    // Mobile browser address-bar jitter (e.g. 852 -> 780) suppressed under lockSteadyState
    expect(
      shouldEmitViewportUpdate(
        base,
        { width: 393, height: 780, scaleFactor: 3 },
        { lockSteadyState: true, keyboardOpen: false },
      ),
    ).toBe(false);

    // Soft keyboard open suppresses height shrink even when delta >= 18% and >= 120px
    expect(
      shouldEmitViewportUpdate(
        base,
        { width: 393, height: 500, scaleFactor: 3 },
        { lockSteadyState: true, keyboardOpen: true },
      ),
    ).toBe(false);
    expect(
      shouldEmitViewportUpdate(
        base,
        { width: 393, height: 500, scaleFactor: 2 },
        { lockSteadyState: false, keyboardOpen: true },
      ),
    ).toBe(true); // DPI change (>= 0.05) still emits

    // Portrait <-> Landscape flip always passes immediately
    expect(
      shouldEmitViewportUpdate(
        base,
        { width: 852, height: 393, scaleFactor: 3 },
        { lockSteadyState: true, keyboardOpen: false },
      ),
    ).toBe(true);

    // Major window resize (iPad Split View 834 -> 500) passes under lockSteadyState
    expect(
      shouldEmitViewportUpdate(
        { width: 834, height: 1194, scaleFactor: 2 },
        { width: 500, height: 1194, scaleFactor: 2 },
        { lockSteadyState: true, keyboardOpen: false },
      ),
    ).toBe(true);

    // Unlocked steady state (e.g. desktop Windows host) emits normal resizes
    expect(
      shouldEmitViewportUpdate(
        { width: 1280, height: 720, scaleFactor: 1 },
        { width: 1320, height: 740, scaleFactor: 1 },
        { lockSteadyState: false, keyboardOpen: false },
      ),
    ).toBe(true);
  });
});
