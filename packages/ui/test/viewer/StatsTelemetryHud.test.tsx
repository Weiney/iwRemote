import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ConnectionStats, ViewerParams } from "@iwr/protocol";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { StatsTelemetryHud } from "../../src/viewer/StatsTelemetryHud";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { createVideoPipeline, type ClientRenderTelemetry } from "../../src/viewer/videoPipeline";
import { DEFAULT_HUD_OPACITY, STATS_HUD_PREFS_KEY, parseStatsHudPrefs } from "../../src/viewer/statsHudModel";

function makeStats(patch: Partial<ConnectionStats> = {}): ConnectionStats {
  return {
    rttMs: 14,
    fps: 60,
    bitrateKbps: 12400,
    width: 1920,
    height: 1080,
    codec: "JPEG",
    route: "direct",
    packetLossPct: 0.2,
    framesDropped: 1,
    jitterBufferMs: 4,
    ...patch,
  };
}

function installMemoryStorage(): void {
  const store = new Map<string, string>();
  const storage: Storage = {
    get length() { return store.size; },
    clear: () => store.clear(),
    getItem: (key) => store.get(key) ?? null,
    key: (index) => Array.from(store.keys())[index] ?? null,
    removeItem: (key) => { store.delete(key); },
    setItem: (key, value) => { store.set(key, String(value)); },
  };
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
}

beforeEach(() => {
  installMemoryStorage();
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 800 });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 600 });
});

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  window.localStorage?.clear?.();
  vi.restoreAllMocks();
});

describe("StatsTelemetryHud", () => {
  it("toggles compact and expanded views with jitter, decode, drop, codec & zoom fields", () => {
    const onClose = vi.fn();
    const sharedProps = {
      clientTelemetry: { decodeMs: 4.2, droppedFrames: 2, frameBytes: 10240 },
      quality: { preset: "hd" as const, codec: "jpeg" as const },
      scaleMode: "fit" as const,
      zoomScale: 1.5,
      activeDisplayLabel: "Display 1",
      connectedAddr: "192.168.1.50:21120",
      audioEnabled: true,
      virtualDisplayActive: true,
      onClose,
    };
    const { rerender } = render(<StatsTelemetryHud stats={makeStats({ rttMs: 12 })} {...sharedProps} />);

    const hud = screen.getByTestId("viewer-stats");
    expect(hud).toHaveAttribute("data-expanded", "false");
    expect(hud).toHaveAttribute("data-rtt", "good");
    expect(hud.querySelector(".iwr-stats__compact-metrics")).toHaveTextContent("12ms · 60fps · 12.4M · 1920×1080");

    fireEvent.click(screen.getByTestId("stats-expand-btn"));
    expect(hud).toHaveAttribute("data-expanded", "true");
    expect(hud).toHaveTextContent("抖动 –");
    expect(hud).not.toHaveTextContent("±–");

    rerender(<StatsTelemetryHud stats={makeStats({ rttMs: 22 })} {...sharedProps} />);

    expect(hud).toHaveAttribute("data-expanded", "true");
    expect(hud).toHaveTextContent("P2P直连 · 192.168.1.50:21120");
    expect(hud).toHaveTextContent("抖动 ±10.0 ms");
    expect(hud).toHaveTextContent("4.2 ms");
    expect(hud).toHaveTextContent("跳帧 3");
    expect(hud).toHaveTextContent("10.0 KB/帧");
    expect(hud).toHaveTextContent("JPEG · Display 1");
    expect(hud).toHaveTextContent("150%");
    expect(hud).toHaveTextContent("丢包 0.2%");
    expect(JSON.parse(window.localStorage.getItem(STATS_HUD_PREFS_KEY) ?? "{}").expanded).toBe(true);

    fireEvent.click(screen.getByTestId("stats-collapse-btn"));
    expect(hud).toHaveAttribute("data-expanded", "false");

    fireEvent.click(screen.getByTestId("stats-expand-btn"));
    fireEvent.click(screen.getByTestId("stats-close-btn"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("updates and persists opacity via slider and preset button without moving HUD", () => {
    window.localStorage.setItem(
      STATS_HUD_PREFS_KEY,
      JSON.stringify({ x: 40, y: 80, opacity: 0.88, expanded: true }),
    );
    render(<StatsTelemetryHud stats={makeStats()} />);

    const hud = screen.getByTestId("viewer-stats");
    const slider = screen.getByTestId("stats-opacity-slider") as HTMLInputElement;
    expect(hud.style.left).toBe("40px");
    expect(hud.style.top).toBe("80px");

    fireEvent.pointerDown(slider, { pointerId: 1, clientX: 50, clientY: 200 });
    fireEvent.pointerMove(slider, { pointerId: 1, clientX: 110, clientY: 230 });
    fireEvent.change(slider, { target: { value: "35" } });
    fireEvent.pointerUp(slider, { pointerId: 1, clientX: 110, clientY: 230 });

    expect(hud.style.getPropertyValue("--iwr-stats-opacity")).toBe("0.35");
    expect(hud.style.left).toBe("40px");
    expect(hud.style.top).toBe("80px");
    expect(JSON.parse(window.localStorage.getItem(STATS_HUD_PREFS_KEY) ?? "{}").opacity).toBe(0.35);

    fireEvent.click(screen.getByTestId("stats-opacity-preset"));
    expect(hud.style.getPropertyValue("--iwr-stats-opacity")).toBe("0.65");
  });

  it("drags HUD cleanly, clamps inside viewport bounds, and parses malformed prefs safely", () => {
    expect(parseStatsHudPrefs("not-json")).toEqual({
      x: null,
      y: null,
      opacity: DEFAULT_HUD_OPACITY,
      expanded: false,
    });
    expect(parseStatsHudPrefs(JSON.stringify({ x: "bad", y: Number.NaN, opacity: 5, expanded: "yes" }))).toEqual({
      x: null,
      y: null,
      opacity: 1,
      expanded: false,
    });

    render(<StatsTelemetryHud stats={makeStats()} />);
    const hud = screen.getByTestId("viewer-stats");

    fireEvent.pointerDown(hud, { pointerId: 7, button: 0, clientX: 20, clientY: 70 });
    fireEvent.pointerMove(hud, { pointerId: 7, clientX: 1500, clientY: 1200 });
    fireEvent.pointerUp(hud, { pointerId: 7, clientX: 1500, clientY: 1200 });
    fireEvent.click(hud);

    expect(hud).toHaveAttribute("data-expanded", "false");
    expect(hud.style.left).toBe("536px");
    expect(hud.style.top).toBe("560px");
    const saved = JSON.parse(window.localStorage.getItem(STATS_HUD_PREFS_KEY) ?? "{}");
    expect(saved.x).toBe(536);
    expect(saved.y).toBe(560);

    // Tapping compact pill expands on click (not prematurely on pointerUp)
    fireEvent.pointerDown(hud, { pointerId: 10, button: 0, clientX: 550, clientY: 570 });
    fireEvent.pointerUp(hud, { pointerId: 10, button: 0, clientX: 550, clientY: 570 });
    expect(hud).toHaveAttribute("data-expanded", "false");
    fireEvent.click(hud);
    expect(hud).toHaveAttribute("data-expanded", "true");
  });

  it("clamps dragged HUD position within simulated safe-area insets on .iwr-viewer", () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    const { container } = render(
      <div
        className="iwr-viewer"
        style={
          {
            "--iwr-sim-safe-top": "48px",
            "--iwr-sim-safe-right": "20px",
            "--iwr-sim-safe-bottom": "34px",
            "--iwr-sim-safe-left": "16px",
          } as React.CSSProperties
        }
      >
        <StatsTelemetryHud stats={makeStats()} isMobile />
      </div>,
    );
    const viewer = container.querySelector(".iwr-viewer") as HTMLElement;
    vi.spyOn(viewer, "getBoundingClientRect").mockReturnValue({
      x: 0, y: 0, left: 0, top: 0, right: 393, bottom: 852, width: 393, height: 852,
      toJSON: () => ({}),
    });
    const hud = screen.getByTestId("viewer-stats");

    // Drag up-left into the notch & left inset
    fireEvent.pointerDown(hud, { pointerId: 8, button: 0, clientX: 60, clientY: 80 });
    fireEvent.pointerMove(hud, { pointerId: 8, clientX: -100, clientY: -100 });
    fireEvent.pointerUp(hud, { pointerId: 8, clientX: -100, clientY: -100 });

    // minX = 8 + 16 = 24, minY = 8 + 48 = 56
    expect(hud.style.left).toBe("24px");
    expect(hud.style.top).toBe("56px");

    // Drag down-right into the home indicator & right inset
    fireEvent.pointerDown(hud, { pointerId: 9, button: 0, clientX: 40, clientY: 70 });
    fireEvent.pointerMove(hud, { pointerId: 9, clientX: 500, clientY: 1000 });
    fireEvent.pointerUp(hud, { pointerId: 9, clientX: 500, clientY: 1000 });

    // maxX = 393 - 256 - 8 - 20 = 109, maxY = 852 - 32 - 8 - 34 = 778
    expect(hud.style.left).toBe("109px");
    expect(hud.style.top).toBe("778px");
  });

  it("stacks mobile reconnecting banner and screen-switch toast simultaneously inside viewer-top-stack", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const params: ViewerParams = {
      sessionId: "s-stack",
      addr: "192.168.1.88:21120",
      expectedFingerprint: "fp-stack",
      targetName: "Desk-PC",
      targetPlatform: "windows",
      mode: "control",
    };
    await adapter.openViewer(params);
    const { factory, peers } = createFakePeerFactory();

    render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-stack" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );

    await waitFor(() => expect(peers.length).toBeGreaterThan(0));
    const peer = peers[0];
    if (!peer) throw new Error("Expected peer instance");

    act(() => {
      void peer.connect({
        displays: [
          { id: "d1", name: "Display 1", width: 1920, height: 1080, scaleFactor: 1, primary: true },
          { id: "d2", name: "Display 2", width: 2560, height: 1440, scaleFactor: 1, primary: false },
        ],
        activeDisplayId: "d1",
      });
    });

    fireEvent.click(await screen.findByRole("button", { name: "控制中心" }));
    fireEvent.click(await screen.findByTestId("cc-switch-display"));
    act(() => peer.emit("state", "reconnecting"));

    const stack = await screen.findByTestId("viewer-top-stack");
    const banner = within(stack).getByTestId("viewer-reconnecting-banner");
    const toastText = within(stack).getByText("已切换至 Display 2 (2/2)");
    expect(banner).toBeVisible();
    expect(toastText).toBeVisible();
    expect(banner.compareDocumentPosition(toastText) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("reports client decodeMs, frameBytes, and droppedFrames from videoPipeline", async () => {
    vi.useFakeTimers();
    const telemetrySnapshots: ClientRenderTelemetry[] = [];
    const canvas = document.createElement("canvas");
    Reflect.set(canvas, "getContext", () => ({ drawImage: vi.fn() }));

    const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    let resolveSlow!: (bmp: { width: number; height: number; close: () => void }) => void;
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
      .fn()
      .mockImplementationOnce(
        () => new Promise<{ width: number; height: number; close: () => void }>((res) => { resolveSlow = res; }),
      )
      .mockResolvedValue({ width: 1280, height: 720, close: vi.fn() });

    const pipeline = createVideoPipeline({
      getCanvas: () => canvas,
      ackFrame: vi.fn(),
      onDimensions: vi.fn(),
      onFirstFrame: vi.fn(),
      onTelemetry: (snapshot) => telemetrySnapshots.push(snapshot),
      maxInflight: 1,
    });

    try {
      pipeline.enqueue({ codec: "jpeg", seq: 1, width: 1280, height: 720, timestampMs: 1, bytes: new Uint8Array([1, 2, 3]) }, true);
      pipeline.enqueue({ codec: "jpeg", seq: 2, width: 1280, height: 720, timestampMs: 2, bytes: new Uint8Array([1, 2, 3, 4, 5]) }, true);
      resolveSlow({ width: 1280, height: 720, close: vi.fn() });
      await act(async () => { await vi.advanceTimersByTimeAsync(900); });
      const latest = telemetrySnapshots[telemetrySnapshots.length - 1];
      expect(latest?.droppedFrames).toBe(1);
      expect(latest?.frameBytes).toBe(5);
      expect(latest?.decodeMs).not.toBeNull();
    } finally {
      pipeline.dispose();
      (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
    }
  });
});
