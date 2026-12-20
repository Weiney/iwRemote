import { afterEach, describe, expect, it, vi } from "vitest";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import {
  buildControllerPeerOptions,
  computeViewportAutoOutputScalePermille,
  LIFECYCLE_RESUME_COALESCE_MS,
  subscribeSessionLifecycle,
} from "../../src/viewer/sessionLifecycle";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("computeViewportAutoOutputScalePermille", () => {
  const host4k = { id: "0", name: "Built-in Retina Display", width: 3840, height: 2160, scaleFactor: 2, primary: true };
  const host5k = { id: "0", name: "Studio Display", width: 5120, height: 2880, scaleFactor: 2, primary: true };
  const host1080p = { id: "0", name: "FHD Monitor", width: 1920, height: 1080, scaleFactor: 1, primary: true };

  it("scales 4K/5K Retina hosts down to match a 1080p/2K desktop viewer window", () => {
    // 1280x720 CSS @ 1x viewing 3840x2160 -> ratio 0.333 -> clamped to 500‰
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host4k,
        viewport: { width: 1280, height: 720, scaleFactor: 1 },
      }),
    ).toBe(500);

    // 1440x900 CSS @ 2x (2880x1800 phys) viewing 5120x2880 -> ratio 0.5625 -> ceil to 600‰
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host5k,
        viewport: { width: 1440, height: 900, scaleFactor: 2 },
      }),
    ).toBe(600);

    // 1280x720 CSS @ 2x (2560x1440 phys) viewing 3840x2160 -> ratio 0.6667 -> ceil to 700‰
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host4k,
        viewport: { width: 1280, height: 720, scaleFactor: 2 },
      }),
    ).toBe(700);
  });

  it("keeps 1000‰ for <=1080p hosts, near-native viewports, original 1:1 mode, and Snug/virtual displays", () => {
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host1080p,
        viewport: { width: 1280, height: 720, scaleFactor: 1 },
      }),
    ).toBe(1000);

    // Full-screen 4K viewer (1920x1080 @ 2x = 3840x2160) -> ratio 1.0 -> 1000‰
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host4k,
        viewport: { width: 1920, height: 1080, scaleFactor: 2 },
      }),
    ).toBe(1000);

    // Original 1:1 scale mode always keeps 1000‰
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host5k,
        viewport: { width: 1280, height: 720, scaleFactor: 1 },
        scaleMode: "original",
      }),
    ).toBe(1000);

    // Virtual / Snug display always keeps 1000‰
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: { ...host4k, virtual: true },
        viewport: { width: 1280, height: 720, scaleFactor: 1 },
      }),
    ).toBe(1000);
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: { ...host4k, name: "iwRemote Snug Display" },
        viewport: { width: 1280, height: 720, scaleFactor: 1 },
      }),
    ).toBe(1000);
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host4k,
        viewport: { width: 1280, height: 720, scaleFactor: 1 },
        isVirtualDisplay: true,
      }),
    ).toBe(1000);
  });

  it("returns null when display or viewport dimensions are missing", () => {
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: null,
        viewport: { width: 1280, height: 720, scaleFactor: 1 },
      }),
    ).toBeNull();
    expect(
      computeViewportAutoOutputScalePermille({
        hostDisplay: host4k,
        viewport: { width: 0, height: 720, scaleFactor: 1 },
      }),
    ).toBeNull();
  });
});

describe("sessionLifecycle", () => {
  it("coalesces visibilitychange, online, and onAppResume within the leading-edge window", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const fired: number[] = [];

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => "visible",
    });

    const off = subscribeSessionLifecycle(adapter, () => {
      fired.push(Date.now());
    });

    // First trigger fires immediately (leading-edge)
    document.dispatchEvent(new Event("visibilitychange"));
    expect(fired).toHaveLength(1);

    // Duplicates within the coalesce window are dropped
    await vi.advanceTimersByTimeAsync(100);
    adapter.mock.triggerAppResume();
    window.dispatchEvent(new Event("online"));
    await vi.advanceTimersByTimeAsync(LIFECYCLE_RESUME_COALESCE_MS - 150);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(fired).toHaveLength(1);

    // Hidden visibilitychange is ignored and does not reset the window
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => "hidden",
    });
    await vi.advanceTimersByTimeAsync(100);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(fired).toHaveLength(1);

    // Next trigger after the coalesce window fires immediately
    window.dispatchEvent(new Event("online"));
    expect(fired).toHaveLength(2);

    off();
  });

  it("sets preferVirtualDisplay=false for normal desktop control and true when virtualDisplay is requested", async () => {
    const desktopAdapter = createMockAdapter({ kind: "desktop", platform: "macos" });
    const desktopSettings = await desktopAdapter.getSettings();

    const desktopDefault = buildControllerPeerOptions({
      sessionId: "sess-desktop-phys",
      params: { sessionId: "sess-desktop-phys", addr: "127.0.0.1:21120", mode: "control" },
      adapter: desktopAdapter,
      settings: desktopSettings,
      password: undefined,
      pinnedFingerprint: undefined,
      resumeToken: null,
    });
    expect(desktopDefault.preferVirtualDisplay).toBe(false);

    const desktopOptIn = buildControllerPeerOptions({
      sessionId: "sess-desktop-vd",
      params: {
        sessionId: "sess-desktop-vd",
        addr: "127.0.0.1:21120",
        mode: "control",
        virtualDisplay: "auto",
      },
      adapter: desktopAdapter,
      settings: desktopSettings,
      password: undefined,
      pinnedFingerprint: undefined,
      resumeToken: null,
    });
    expect(desktopOptIn.preferVirtualDisplay).toBe(true);

    const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const mobileSettings = await mobileAdapter.getSettings();
    const mobileAuto = buildControllerPeerOptions({
      sessionId: "sess-mobile-vd",
      params: {
        sessionId: "sess-mobile-vd",
        addr: "127.0.0.1:21120",
        mode: "control",
        virtualDisplay: "auto",
      },
      adapter: mobileAdapter,
      settings: mobileSettings,
      password: undefined,
      pinnedFingerprint: undefined,
      resumeToken: null,
    });
    expect(mobileAuto.preferVirtualDisplay).toBe(true);

    const viewOnly = buildControllerPeerOptions({
      sessionId: "sess-view",
      params: {
        sessionId: "sess-view",
        addr: "127.0.0.1:21120",
        mode: "view",
        virtualDisplay: "auto",
      },
      adapter: mobileAdapter,
      settings: mobileSettings,
      password: undefined,
      pinnedFingerprint: undefined,
      resumeToken: null,
    });
    expect(viewOnly.preferVirtualDisplay).toBe(false);
  });
});
