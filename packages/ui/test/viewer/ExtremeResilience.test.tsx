import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import type { InputEvent, ViewerParams } from "@iwr/protocol";
import { MobileSessionPoolStage } from "../../src/app/MobileSessionPoolStage";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createTouchController } from "../../src/viewer/input/touch";
import { DEFAULT_STATS_HUD_PREFS, loadStatsHudPrefs, parseStatsHudPrefs, saveStatsHudPrefs } from "../../src/viewer/statsHudModel";
import { useCapsuleGesture } from "../../src/viewer/useCapsuleGesture";
import { useHudDragPosition } from "../../src/viewer/useHudDragPosition";
import { decodeTiledAssets } from "../../src/viewer/videoDecode";

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

afterEach(() => { cleanup(); vi.useRealTimers(); vi.restoreAllMocks(); });

describe("ExtremeResilience", () => {
  it("isolates a crashing pooled ViewerPage slot without affecting sibling sessions and recovers on retry or close", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { factory } = createFakePeerFactory();
    let shouldCrash = true;
    const crashParams: ViewerParams = {
      sessionId: "s-crash", addr: "192.168.1.20:21120", expectedFingerprint: "aaaa111122223333",
      targetPlatform: "windows", mode: "control",
      get targetName() { if (shouldCrash) throw new Error("Simulated slot crash"); return "Recovered-Host"; },
    };
    await adapter.openViewer({
      sessionId: "s-good", addr: "192.168.1.10:21120", expectedFingerprint: "bbbb111122223333",
      targetName: "Good-Host", targetPlatform: "windows", mode: "control",
    });
    await adapter.openViewer(crashParams);

    const onClosed = vi.fn();
    const onCollapseToShell = vi.fn();
    const renderStage = (sessionOrder: readonly string[]) =>
      render(
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>
            <MobileSessionPoolStage
              sessionOrder={sessionOrder} activeForegroundSessionId="s-crash" liveSessions={[]}
              onCollapseToShell={onCollapseToShell} onSelectSession={vi.fn()}
              onSnapshot={vi.fn()} onClosed={onClosed} registerHangupHandler={vi.fn()}
            />
          </PeerFactoryContext.Provider>
        </AdapterContext.Provider>,
      );

    renderStage(["s-good", "s-crash"]);
    const recovery = await screen.findByTestId("viewer-crash-recovery");
    const slots = screen.getByTestId("mobile-session-pool").querySelectorAll(".iwr-mobile-session-slot");
    expect(slots).toHaveLength(2);
    if (!(slots[0] instanceof HTMLElement)) throw new Error("Expected first session slot");
    expect(within(slots[0]).getByTestId("viewer-root")).toBeInTheDocument();

    shouldCrash = false;
    fireEvent.click(within(recovery).getByRole("button", { name: "重试恢复" }));
    await waitFor(() => expect(screen.queryByTestId("viewer-crash-recovery")).toBeNull());

    shouldCrash = true;
    await adapter.openViewer(crashParams);
    cleanup();
    renderStage(["s-crash"]);
    fireEvent.click(within(await screen.findByTestId("viewer-crash-recovery")).getByRole("button", { name: "关闭异常会话 / 返回主界面" }));
    expect(onClosed).toHaveBeenCalledWith("s-crash");
    expect(onCollapseToShell).toHaveBeenCalledTimes(1);
  });

  it("closes late-resolving ImageBitmaps in decodeTiledAssets after a sibling tile rejects", async () => {
    const desc = Object.getOwnPropertyDescriptor(globalThis, "createImageBitmap");
    const close1 = vi.fn();
    const close3 = vi.fn();
    const deferred3 = createDeferred<{ width: number; height: number; close: () => void }>();
    Object.defineProperty(globalThis, "createImageBitmap", {
      configurable: true, writable: true,
      value: vi.fn()
        .mockResolvedValueOnce({ width: 64, height: 64, close: close1 })
        .mockRejectedValueOnce(new Error("corrupt tile"))
        .mockImplementationOnce(() => deferred3.promise),
    });
    try {
      const tiles = [0, 1, 2].map((i) => ({ x: i * 64, y: 0, w: 64, h: 64, codec: "jpeg" as const, bytes: new Uint8Array([i + 1]) }));
      await expect(decodeTiledAssets(tiles, new Set())).rejects.toThrow("corrupt tile");
      expect(close1).toHaveBeenCalledTimes(1);
      expect(close3).not.toHaveBeenCalled();
      deferred3.resolve({ width: 64, height: 64, close: close3 });
      await vi.waitFor(() => expect(close3).toHaveBeenCalledTimes(1));
    } finally {
      if (desc) Object.defineProperty(globalThis, "createImageBitmap", desc);
      else Reflect.deleteProperty(globalThis, "createImageBitmap");
    }
  });

  it("prunes ghost touches in touch.ts when activeTouches has fewer fingers than tracked touches", () => {
    const sent: InputEvent[] = [];
    const ctl = createTouchController({
      mode: "touch", send: (evt) => sent.push(evt),
      toNormalized: (x, y) => ({ x: x / 400, y: y / 800 }), viewport: () => ({ x: 0, y: 0, width: 400, height: 800 }),
    });
    ctl.start([{ id: 1, x: 100, y: 100 }], [{ id: 1, x: 100, y: 100 }]);
    ctl.start([{ id: 2, x: 150, y: 100 }], [{ id: 1, x: 100, y: 100 }, { id: 2, x: 150, y: 100 }]);
    ctl.start([{ id: 3, x: 200, y: 100 }], [{ id: 1, x: 100, y: 100 }, { id: 2, x: 150, y: 100 }, { id: 3, x: 200, y: 100 }]);
    ctl.end([{ id: 3, x: 200, y: 100 }], [{ id: 1, x: 100, y: 100 }]);
    ctl.end([{ id: 1, x: 100, y: 100 }], []);
    sent.length = 0;
    ctl.start([{ id: 4, x: 120, y: 160 }], [{ id: 4, x: 120, y: 160 }]);
    ctl.end([{ id: 4, x: 120, y: 160 }], []);
    expect(sent).toEqual([{ t: "mm", x: 120 / 400, y: 160 / 800 }, { t: "md", b: 0 }, { t: "mu", b: 0 }]);
    ctl.dispose();
  });

  it("aborts active useCapsuleGesture and useHudDragPosition gestures cleanly on blur / visibilitychange", () => {
    vi.useFakeTimers();
    const onRadialOpen = vi.fn();
    const capsule = renderHook(() =>
      useCapsuleGesture({
        side: "right", disabled: false, radialOpen: false, radialItems: [],
        onSwipeUpCommit: vi.fn(), onRadialOpen, onRadialHoverChange: vi.fn(), onRadialClose: vi.fn(),
      }),
    );
    const onCommitPosition = vi.fn();
    const hud = renderHook(() =>
      useHudDragPosition({ x: 20, y: 60, expanded: false, isMobile: true, onCommitPosition, onTapCompact: vi.fn() }),
    );
    render(
      <>
        <div data-testid="capsule-target" {...capsule.result.current.handlers} />
        <div
          ref={hud.result.current.hudRef} data-testid="hud-target"
          onPointerDown={hud.result.current.onPointerDown} onPointerMove={hud.result.current.onPointerMove}
          onPointerUp={hud.result.current.onPointerUp} onPointerCancel={hud.result.current.onPointerCancel}
          onLostPointerCapture={hud.result.current.onLostPointerCapture}
        />
      </>,
    );

    const capsuleEl = screen.getByTestId("capsule-target");
    const releaseCapsule = vi.fn();
    capsuleEl.setPointerCapture = vi.fn();
    capsuleEl.releasePointerCapture = releaseCapsule;
    fireEvent.pointerDown(capsuleEl, { pointerId: 7, button: 0, clientX: 200, clientY: 780 });
    fireEvent.pointerMove(capsuleEl, { pointerId: 7, clientX: 200, clientY: 740 });
    expect(capsule.result.current.isSwiping).toBe(true);

    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    act(() => { document.dispatchEvent(new Event("visibilitychange")); vi.advanceTimersByTime(500); });
    expect(releaseCapsule).toHaveBeenCalledWith(7);
    expect(capsule.result.current.isSwiping).toBe(false);
    expect(onRadialOpen).not.toHaveBeenCalled();

    const hudEl = screen.getByTestId("hud-target");
    const releaseHud = vi.fn();
    hudEl.setPointerCapture = vi.fn();
    hudEl.releasePointerCapture = releaseHud;
    fireEvent.pointerDown(hudEl, { pointerType: "touch", button: 0, pointerId: 9, clientX: 20, clientY: 60 });
    fireEvent.pointerMove(hudEl, { pointerId: 9, clientX: 60, clientY: 90 });
    expect(hud.result.current.dragging).toBe(true);
    act(() => { window.dispatchEvent(new Event("blur")); });
    expect(hud.result.current.dragging).toBe(false);
    expect(releaseHud).toHaveBeenCalledWith(9);
    expect(onCommitPosition).not.toHaveBeenCalled();
  });

  it("survives DOMException and non-Error throws from localStorage in statsHudModel", () => {
    const origStorage = window.localStorage;
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: {
        getItem: () => { throw new DOMException("blocked", "SecurityError"); },
        setItem: () => { throw { code: 22, name: "QuotaExceededError" }; },
      },
    });
    try {
      expect(loadStatsHudPrefs()).toEqual(DEFAULT_STATS_HUD_PREFS);
      expect(() => saveStatsHudPrefs({ x: 10, y: 20, opacity: 0.9, expanded: true })).not.toThrow();
      expect(parseStatsHudPrefs("{not-json")).toEqual(DEFAULT_STATS_HUD_PREFS);
    } finally {
      Object.defineProperty(window, "localStorage", { configurable: true, value: origStorage });
    }
  });
});
