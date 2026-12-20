import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ViewerParams } from "@iwr/protocol";
import { resolveKeyCode } from "../../src/viewer/useKeyboardCapture";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-kb",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Mac-Studio",
    targetPlatform: "macos",
    mode: "control",
    ...patch,
  };
}

async function renderConnected(opts: {
  params?: ViewerParams;
  adapter?: MockAdapter;
  hostPatch?: Parameters<FakePeer["connect"]>[0];
} = {}) {
  const adapter = opts.adapter ?? createMockAdapter({ kind: "mobile", canHost: false });
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? buildParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-kb" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0]!;
  act(() => void peer.connect({ platform: "macos", ...opts.hostPatch }));
  return { adapter, peer, ...utils };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("resolveKeyCode iPadOS Magic Keyboard & Safari fallbacks", () => {
  it("resolves standard e.code directly and falls back to e.key + location when e.code is empty or Unidentified", () => {
    expect(resolveKeyCode({ code: "KeyA", key: "a", location: 0 })).toBe("KeyA");
    expect(resolveKeyCode({ code: "", key: "c", location: 0 })).toBe("KeyC");
    expect(resolveKeyCode({ code: "Unidentified", key: "Z", location: 0 })).toBe("KeyZ");
    expect(resolveKeyCode({ code: "", key: "5", location: 0 })).toBe("Digit5");
    expect(resolveKeyCode({ code: "", key: "!", location: 0 })).toBe("Digit1");
    expect(resolveKeyCode({ code: "", key: ")", location: 0 })).toBe("Digit0");
    expect(resolveKeyCode({ code: "", key: "UIKeyInputEscape", location: 0 })).toBe("Escape");
    expect(resolveKeyCode({ code: "", key: "UIKeyInputUpArrow", location: 0 })).toBe("ArrowUp");
    expect(resolveKeyCode({ code: "", key: "UIKeyInputDownArrow", location: 0 })).toBe("ArrowDown");
    expect(resolveKeyCode({ code: "", key: "UIKeyInputLeftArrow", location: 0 })).toBe("ArrowLeft");
    expect(resolveKeyCode({ code: "", key: "UIKeyInputRightArrow", location: 0 })).toBe("ArrowRight");
    expect(resolveKeyCode({ code: "", key: "Meta", location: 1 })).toBe("MetaLeft");
    expect(resolveKeyCode({ code: "", key: "Meta", location: 2 })).toBe("MetaRight");
    expect(resolveKeyCode({ code: "", key: "Control", location: 2 })).toBe("ControlRight");
    expect(resolveKeyCode({ code: "", key: "Alt", location: 2 })).toBe("AltRight");
    expect(resolveKeyCode({ code: "", key: "Shift", location: 2 })).toBe("ShiftRight");
    expect(resolveKeyCode({ code: "", key: "F11", location: 0 })).toBe("F11");
    expect(resolveKeyCode({ code: "", key: "~", location: 0 })).toBe("Backquote");
    expect(resolveKeyCode({ code: "", key: "?", location: 0 })).toBe("Slash");
  });
});

describe("WebKit Meta stuck-key fix, swapCmdCtrl, button focus trap, keysink & iPad trackpad", () => {
  it("releases swallowed non-modifier keys when Meta keyup fires, and re-emits ku before kd for repeated Meta chords", async () => {
    const { peer } = await renderConnected();

    // 1. User holds MetaLeft + C, WebKit swallows C keyup, then MetaLeft releases -> must emit ku KeyC + ku MetaLeft!
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyC", key: "c", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });

    expect(peer.inputs).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "KeyC" },
      { t: "ku", code: "MetaLeft" },
      { t: "ku", code: "KeyC" },
    ]);

    // 2. User holds MetaLeft and presses C twice (C keyup swallowed between presses) -> second press emits ku KeyC before kd KeyC
    peer.inputs.length = 0;
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyC", key: "c", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyC", key: "c", metaKey: true, repeat: false });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });

    expect(peer.inputs).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "KeyC" },
      { t: "ku", code: "KeyC" },
      { t: "kd", code: "KeyC" },
      { t: "ku", code: "MetaLeft" },
      { t: "ku", code: "KeyC" },
    ]);
  });

  it("toggles ⌘↔Ctrl swap consistently on keydown & keyup and avoids button focus trap", async () => {
    const { peer, container } = await renderConnected();

    // On mobile, keysink is NOT auto-focused so iPadOS virtual keyboard never pops up
    const keysink = container.querySelector('[data-iwr-keysink="true"]') as HTMLInputElement;
    expect(document.activeElement).not.toBe(keysink);

    // Focusing a dock button and pressing KeyA on window must still forward KeyA (not trapped!)
    const dockBar = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    const keyboardBtn = within(dockBar).getByRole("button", { name: "键盘" });
    keyboardBtn.focus();
    fireEvent.keyDown(window, { code: "KeyA", key: "a" });
    fireEvent.keyUp(window, { code: "KeyA", key: "a" });
    expect(peer.inputs).toEqual([
      { t: "kd", code: "KeyA" },
      { t: "ku", code: "KeyA" },
    ]);

    // Open Control Center and enable ⌘↔Ctrl swap
    peer.inputs.length = 0;
    const island = screen.getByTestId("mobile-dynamic-island");
    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    const swapTile = within(sheet).getByRole("button", { name: "⌘↔Ctrl 互换" });
    fireEvent.click(swapTile);
    expect(swapTile).toHaveAttribute("aria-pressed", "true");
    // Close Control Center
    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));

    // Physical MetaLeft + C now maps to ControlLeft + KeyC cleanly (and releases swallowed KeyC on Meta release!)
    fireEvent.keyDown(window, { code: "", key: "Meta", location: 1, metaKey: true });
    fireEvent.keyDown(window, { code: "", key: "c", metaKey: true });
    fireEvent.keyUp(window, { code: "", key: "Meta", location: 1, metaKey: false });
    expect(peer.inputs).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "kd", code: "KeyC" },
      { t: "ku", code: "ControlLeft" },
      { t: "ku", code: "KeyC" },
    ]);
  });

  it("SoftKeyboardBar forwards hardware Magic Keyboard shortcuts (⌘C / standalone modifiers) when focused", async () => {
    const { peer } = await renderConnected();
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));
    const softInput = await screen.findByTestId("viewer-soft-input");

    fireEvent.keyDown(softInput, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(softInput, { code: "KeyC", key: "c", metaKey: true });
    fireEvent.keyUp(softInput, { code: "MetaLeft", key: "Meta", metaKey: false });

    expect(peer.inputs).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "KeyC" },
      { t: "ku", code: "MetaLeft" },
      { t: "ku", code: "KeyC" },
    ]);
  });

  it("handles iPad trackpad mouse pointers, routes Apple Pencil pen pointer events as pen packets, releases multi-button capture only when all released, and zooms on Ctrl+wheel", async () => {
    const { peer, container } = await renderConnected();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });
    const releaseSpy = vi.fn();
    stage.releasePointerCapture = releaseSpy;
    stage.setPointerCapture = vi.fn();

    // Apple Pencil ("pen") routes through the stylus controller (never mouse mm/md)
    fireEvent.pointerDown(stage, { clientX: 500, clientY: 400, button: 0, pointerType: "pen", pointerId: 1 });
    fireEvent.pointerUp(stage, { clientX: 500, clientY: 400, button: 0, pointerType: "pen", pointerId: 1 });
    expect(peer.inputs.map((i) => i.t)).toEqual(["pen", "pen"]);
    peer.inputs.length = 0;
    releaseSpy.mockClear();

    // Magic Keyboard trackpad ("mouse") works natively and does NOT focus keysink on mobile
    const keysink = container.querySelector('[data-iwr-keysink="true"]') as HTMLInputElement;
    fireEvent.pointerDown(stage, { clientX: 500, clientY: 400, button: 0, pointerType: "mouse", pointerId: 2 });
    fireEvent.pointerDown(stage, { clientX: 500, clientY: 400, button: 2, pointerType: "mouse", pointerId: 2 });
    fireEvent.pointerUp(stage, { clientX: 500, clientY: 400, button: 0, pointerType: "mouse", pointerId: 2 });
    expect(releaseSpy).not.toHaveBeenCalled();
    fireEvent.pointerUp(stage, { clientX: 500, clientY: 400, button: 2, pointerType: "mouse", pointerId: 2 });
    expect(releaseSpy).toHaveBeenCalledTimes(1);
    expect(document.activeElement).not.toBe(keysink);

    // pointercancel releases only held mouse buttons (NOT { t: "reset" })
    peer.inputs.length = 0;
    fireEvent.pointerDown(stage, { clientX: 500, clientY: 400, button: 0, pointerType: "mouse", pointerId: 3 });
    fireEvent.pointerCancel(stage, { pointerType: "mouse", pointerId: 3 });
    expect(peer.inputs.at(-1)).toEqual({ t: "mu", b: 0 });
    expect(peer.inputs.some((i) => i.t === "reset")).toBe(false);

    // Trackpad pinch-to-zoom (Ctrl+wheel) scales the local stage cleanly without emitting remote wheel
    peer.inputs.length = 0;
    const pinchEv = new WheelEvent("wheel", { deltaY: -80, ctrlKey: true, clientX: 500, clientY: 400, bubbles: true, cancelable: true });
    act(() => void stage.dispatchEvent(pinchEv));
    expect(pinchEv.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([]);
    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;
    expect(canvasWrap.style.transform).toContain("scale(");

    // Contextmenu immediately after pointerDown(button=2) is deduped within 350ms
    const baseNow = Date.now();
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(baseNow);
    peer.inputs.length = 0;
    const dedupedCtx = new MouseEvent("contextmenu", {
      clientX: 500,
      clientY: 400,
      bubbles: true,
      cancelable: true,
    });
    Object.defineProperty(dedupedCtx, "pointerType", { value: "mouse" });
    act(() => void stage.dispatchEvent(dedupedCtx));
    expect(dedupedCtx.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([]);

    // Magic Keyboard two-finger secondary click fires contextmenu with pointerType="mouse" (>350ms after any pointerdown button=2) -> emits mm, md(2), mu(2)
    nowSpy.mockReturnValue(baseNow + 500);
    peer.inputs.length = 0;
    const trackpadCtx = new MouseEvent("contextmenu", {
      clientX: 500,
      clientY: 400,
      bubbles: true,
      cancelable: true,
    });
    Object.defineProperty(trackpadCtx, "pointerType", { value: "mouse" });
    act(() => void stage.dispatchEvent(trackpadCtx));
    expect(trackpadCtx.defaultPrevented).toBe(true);
    expect(peer.inputs).toHaveLength(3);
    expect(peer.inputs[0]).toMatchObject({ t: "mm" });
    if (peer.inputs[0]?.t === "mm") {
      expect(peer.inputs[0].x).toBeCloseTo(0.5, 5);
      expect(peer.inputs[0].y).toBeCloseTo(0.5, 5);
    }
    expect(peer.inputs.slice(1)).toEqual([
      { t: "md", b: 2 },
      { t: "mu", b: 2 },
    ]);

    // Mobile touch long-press synthesized contextmenu (pointerType="touch" or omitted on mobile) must NOT double-fire right-click
    peer.inputs.length = 0;
    const touchCtx = new MouseEvent("contextmenu", {
      clientX: 500,
      clientY: 400,
      bubbles: true,
      cancelable: true,
    });
    Object.defineProperty(touchCtx, "pointerType", { value: "touch" });
    act(() => void stage.dispatchEvent(touchCtx));
    expect(touchCtx.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([]);

    const omittedPointerTypeCtx = new MouseEvent("contextmenu", {
      clientX: 500,
      clientY: 400,
      bubbles: true,
      cancelable: true,
    });
    act(() => void stage.dispatchEvent(omittedPointerTypeCtx));
    expect(omittedPointerTypeCtx.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([]);
  });

  it("renders prominent banner on macos_permission_screen / macos_permission_accessibility notices", async () => {
    const { peer } = await renderConnected();
    act(() => {
      peer.emit("notice", {
        level: "warn",
        code: "macos_permission_screen",
        text: "Mac 尚未授予屏幕录制权限",
      });
    });

    const banner = await screen.findByTestId("viewer-mac-perm-banner");
    expect(banner).toHaveTextContent("Mac 尚未授予屏幕录制权限");
    fireEvent.click(within(banner).getByRole("button", { name: "关闭" }));
    expect(screen.queryByTestId("viewer-mac-perm-banner")).not.toBeInTheDocument();
  });

  it("handles iwr:indirect-scroll over viewer-stage with cursor sync + natural direction and deduplicates DOM wheel within 80ms", async () => {
    const { peer } = await renderConnected();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });

    const baseNow = 10_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(baseNow);

    // 1. iwr:indirect-scroll over stage emits synced mm + natural-direction wh (deltaY: 50 => dy: -60)
    act(() => {
      window.dispatchEvent(
        new CustomEvent("iwr:indirect-scroll", {
          detail: { deltaX: 0, deltaY: 50, clientX: 500, clientY: 400 },
        }),
      );
    });
    expect(peer.inputs).toHaveLength(2);
    expect(peer.inputs[0]).toMatchObject({ t: "mm" });
    if (peer.inputs[0]?.t === "mm") {
      expect(peer.inputs[0].x).toBeCloseTo(0.5, 5);
      expect(peer.inputs[0].y).toBeCloseTo(0.5, 5);
    }
    expect(peer.inputs[1]).toEqual({ t: "wh", dx: 0, dy: -60 });

    // 2. Subsequent DOM wheel within 80ms is deduplicated
    peer.inputs.length = 0;
    nowSpy.mockReturnValue(baseNow + 30);
    const dupWheel = new WheelEvent("wheel", {
      deltaY: 50,
      deltaMode: 0,
      bubbles: true,
      cancelable: true,
    });
    act(() => void stage.dispatchEvent(dupWheel));
    expect(dupWheel.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([]);

    // 3. Another indirect scroll at the exact same position after >=80ms skips redundant mm and emits wh
    nowSpy.mockReturnValue(baseNow + 100);
    act(() => {
      window.dispatchEvent(
        new CustomEvent("iwr:indirect-scroll", {
          detail: { deltaX: 0, deltaY: -50, clientX: 500, clientY: 400 },
        }),
      );
    });
    expect(peer.inputs).toEqual([{ t: "wh", dx: 0, dy: 60 }]);
  });

  it("never triggers haptic feedback on iwr:indirect-scroll or DOM wheel events", async () => {
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const hapticSpy = vi.fn();
    adapter.triggerHaptic = hapticSpy;
    await renderConnected({ adapter });
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });

    act(() => {
      window.dispatchEvent(
        new CustomEvent("iwr:indirect-scroll", {
          detail: { deltaX: 0, deltaY: 120, clientX: 500, clientY: 400 },
        }),
      );
      stage.dispatchEvent(
        new WheelEvent("wheel", {
          deltaY: 120,
          deltaMode: 0,
          bubbles: true,
          cancelable: true,
        }),
      );
    });

    expect(hapticSpy).not.toHaveBeenCalled();
  });

  it("scrolls overlay container instead of leaking remote wh when iwr:indirect-scroll hits an overlay outside viewer-stage", async () => {
    const { peer } = await renderConnected();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });

    // Open Control Center overlay and mark its scrollable dialog body
    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    const inner = within(sheet).getByRole("button", { name: "⌘↔Ctrl 互换" });
    sheet.style.overflowY = "auto";
    Object.defineProperty(sheet, "clientHeight", { configurable: true, value: 300 });
    Object.defineProperty(sheet, "scrollHeight", { configurable: true, value: 800 });
    sheet.scrollTop = 20;

    // Mock elementFromPoint (jsdom lacks layout) to return the overlay child
    const originalElementFromPoint = document.elementFromPoint;
    document.elementFromPoint = vi.fn().mockReturnValue(inner);
    try {
      act(() => {
        window.dispatchEvent(
          new CustomEvent("iwr:indirect-scroll", {
            detail: { deltaX: 0, deltaY: 45, clientX: 500, clientY: 400 },
          }),
        );
      });
      expect(sheet.scrollTop).toBe(65);
      expect(peer.inputs).toEqual([]);
    } finally {
      document.elementFromPoint = originalElementFromPoint;
    }
  });

  it("zooms local stage cleanly on WebKit gesturestart + gesturechange without emitting remote wheel events", async () => {
    const { peer, container } = await renderConnected();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });

    const gStart = new Event("gesturestart", { bubbles: true, cancelable: true });
    Object.defineProperty(gStart, "scale", { value: 1 });
    Object.defineProperty(gStart, "clientX", { value: 500 });
    Object.defineProperty(gStart, "clientY", { value: 400 });

    const gChange = new Event("gesturechange", { bubbles: true, cancelable: true });
    Object.defineProperty(gChange, "scale", { value: 1.8 });
    Object.defineProperty(gChange, "clientX", { value: 500 });
    Object.defineProperty(gChange, "clientY", { value: 400 });

    const gEnd = new Event("gestureend", { bubbles: true, cancelable: true });

    act(() => {
      stage.dispatchEvent(gStart);
      stage.dispatchEvent(gChange);
      stage.dispatchEvent(gEnd);
    });

    expect(gStart.defaultPrevented).toBe(true);
    expect(gChange.defaultPrevented).toBe(true);
    expect(gEnd.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([]);

    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;
    expect(canvasWrap.style.transform).toContain("scale(1.8)");
    expect(canvasWrap.style.transform).toContain("translate(-400px, -320px)");
  });

  it("ignores WebKit gesturestart/gesturechange while direct touchscreen touches are active (or within 180ms), while still honoring trackpad gestures with zero screen touches", async () => {
    const { peer, container } = await renderConnected();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });

    const baseNow = 50_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(baseNow);

    // 1. Direct 2-finger touchscreen scroll triggers touchstart + concurrent WebKit gesturestart/gesturechange
    const t0 = { identifier: 0, clientX: 400, clientY: 500 };
    const t1 = { identifier: 1, clientX: 600, clientY: 500 };
    fireEvent.touchStart(stage, { touches: [t0, t1], changedTouches: [t0, t1] });

    const gStartTouch = new Event("gesturestart", { bubbles: true, cancelable: true });
    Object.defineProperty(gStartTouch, "scale", { value: 1 });
    Object.defineProperty(gStartTouch, "clientX", { value: 500 });
    Object.defineProperty(gStartTouch, "clientY", { value: 500 });

    const gChangeTouch = new Event("gesturechange", { bubbles: true, cancelable: true });
    Object.defineProperty(gChangeTouch, "scale", { value: 2.2 });
    Object.defineProperty(gChangeTouch, "clientX", { value: 500 });
    Object.defineProperty(gChangeTouch, "clientY", { value: 500 });

    act(() => {
      stage.dispatchEvent(gStartTouch);
      stage.dispatchEvent(gChangeTouch);
    });

    // WebKit gesture* must still preventDefault() (no browser page zoom) yet apply ZERO stage zoom!
    expect(gStartTouch.defaultPrevented).toBe(true);
    expect(gChangeTouch.defaultPrevented).toBe(true);
    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;
    expect(canvasWrap.style.transform).toBe("");

    // Lift touches; within <180ms grace window gesturechange is still ignored
    const t0End = { identifier: 0, clientX: 400, clientY: 440 };
    const t1End = { identifier: 1, clientX: 600, clientY: 440 };
    fireEvent.touchMove(stage, { touches: [t0End, t1End], changedTouches: [t0End, t1End] });
    fireEvent.touchEnd(stage, { touches: [], changedTouches: [t0End, t1End] });

    nowSpy.mockReturnValue(baseNow + 100);
    const gChangeGrace = new Event("gesturechange", { bubbles: true, cancelable: true });
    Object.defineProperty(gChangeGrace, "scale", { value: 2.0 });
    act(() => void stage.dispatchEvent(gChangeGrace));
    expect(canvasWrap.style.transform).toBe("");

    // 2. After >= 180ms with 0 screen touches, trackpad gesturestart/gesturechange works normally
    nowSpy.mockReturnValue(baseNow + 250);
    const gStartTrackpad = new Event("gesturestart", { bubbles: true, cancelable: true });
    Object.defineProperty(gStartTrackpad, "scale", { value: 1 });
    Object.defineProperty(gStartTrackpad, "clientX", { value: 500 });
    Object.defineProperty(gStartTrackpad, "clientY", { value: 400 });

    const gChangeTrackpad = new Event("gesturechange", { bubbles: true, cancelable: true });
    Object.defineProperty(gChangeTrackpad, "scale", { value: 1.6 });
    Object.defineProperty(gChangeTrackpad, "clientX", { value: 500 });
    Object.defineProperty(gChangeTrackpad, "clientY", { value: 400 });

    const gEndTrackpad = new Event("gestureend", { bubbles: true, cancelable: true });

    act(() => {
      stage.dispatchEvent(gStartTrackpad);
      stage.dispatchEvent(gChangeTrackpad);
      stage.dispatchEvent(gEndTrackpad);
    });

    expect(canvasWrap.style.transform).toContain("scale(1.6)");
    expect(peer.inputs.some((e) => e.t === "wh")).toBe(true);
  });

  it("blocks late unpaired WebKit gesturechange (>180ms after touch) when gesturestart was suppressed, and ignores sub-0.04 scale jitter", async () => {
    const { container } = await renderConnected();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });

    const baseNow = 80_000;
    const nowSpy = vi.spyOn(Date, "now").mockReturnValue(baseNow);
    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;

    // 1. Touchscreen 2-finger start suppresses concurrent gesturestart (webkitGestureBlocked = true, gestureBaseZoom = null)
    const t0 = { identifier: 0, clientX: 400, clientY: 500 };
    const t1 = { identifier: 1, clientX: 460, clientY: 500 };
    fireEvent.touchStart(stage, { touches: [t0, t1], changedTouches: [t0, t1] });

    const gStartBlocked = new Event("gesturestart", { bubbles: true, cancelable: true });
    Object.defineProperty(gStartBlocked, "scale", { value: 1 });
    act(() => void stage.dispatchEvent(gStartBlocked));

    // Touches cancel/end, then >180ms later a stray/late gesturechange fires without a new gesturestart
    fireEvent.touchCancel(stage, { touches: [], changedTouches: [t0, t1] });
    nowSpy.mockReturnValue(baseNow + 300);

    const gChangeLate = new Event("gesturechange", { bubbles: true, cancelable: true });
    Object.defineProperty(gChangeLate, "scale", { value: 1.9 });
    Object.defineProperty(gChangeLate, "clientX", { value: 500 });
    Object.defineProperty(gChangeLate, "clientY", { value: 400 });
    act(() => void stage.dispatchEvent(gChangeLate));

    expect(gChangeLate.defaultPrevented).toBe(true);
    expect(canvasWrap.style.transform).toBe("");

    // Complete blocked cycle with gestureend
    act(() => void stage.dispatchEvent(new Event("gestureend", { bubbles: true, cancelable: true })));

    // 2. Fresh trackpad gesturestart + sub-deadband scale jitter (1.02) does not zoom until >= 0.04 delta
    const gStartTp = new Event("gesturestart", { bubbles: true, cancelable: true });
    Object.defineProperty(gStartTp, "scale", { value: 1 });
    Object.defineProperty(gStartTp, "clientX", { value: 500 });
    Object.defineProperty(gStartTp, "clientY", { value: 400 });

    const gChangeTiny = new Event("gesturechange", { bubbles: true, cancelable: true });
    Object.defineProperty(gChangeTiny, "scale", { value: 1.02 });

    act(() => {
      stage.dispatchEvent(gStartTp);
      stage.dispatchEvent(gChangeTiny);
    });
    expect(canvasWrap.style.transform).toBe("");

    // Once trackpad scale crosses 0.04 deadband, zoom engages cleanly
    const gChangeReal = new Event("gesturechange", { bubbles: true, cancelable: true });
    Object.defineProperty(gChangeReal, "scale", { value: 1.3 });
    act(() => {
      stage.dispatchEvent(gChangeReal);
      stage.dispatchEvent(new Event("gestureend", { bubbles: true, cancelable: true }));
    });
    expect(canvasWrap.style.transform).toContain("scale(1.3)");
  });
});
