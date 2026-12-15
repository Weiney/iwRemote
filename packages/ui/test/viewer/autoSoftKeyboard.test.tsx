import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { KeyboardPopupMode, PeripheralState, TouchMode, ViewerParams } from "@iwr/protocol";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";
import { buildControllerPeerOptions } from "../../src/viewer/sessionLifecycle";
import { SENTINEL } from "../../src/viewer/softKeyboardIme";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { cleanupApp, renderApp } from "../app/helpers";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-auto-kb",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Office-PC",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function renderMobileViewer(opts: {
  kind?: "mobile" | "web";
  touchMode?: TouchMode;
  keyboardPopupMode?: KeyboardPopupMode;
  peripheralState?: Partial<PeripheralState>;
  stageWidth?: number;
  stageHeight?: number;
} = {}) {
  const w = opts.stageWidth ?? 393;
  const h = opts.stageHeight ?? 852;
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: w });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: h });

  const adapter = createMockAdapter({
    kind: opts.kind ?? "mobile",
    platform: opts.kind === "web" ? "web" : "ios",
    canHost: false,
    ...(opts.peripheralState ? { peripheralState: opts.peripheralState } : {}),
  });
  const baseSettings = await adapter.getSettings();
  await adapter.updateSettings({
    viewer: {
      ...baseSettings.viewer,
      ...(opts.touchMode ? { touchMode: opts.touchMode } : {}),
      ...(opts.keyboardPopupMode ? { keyboardPopupMode: opts.keyboardPopupMode } : {}),
    },
  });

  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(buildParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-auto-kb" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );

  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0]!;
  act(() => {
    peer.connect();
    peer.emit("frame", {
      codec: "jpeg",
      seq: 1,
      width: w * 2,
      height: h * 2,
      timestampMs: 100,
      bytes: new Uint8Array([0xff, 0xd8]),
    });
  });

  const stage = await screen.findByTestId("viewer-stage");
  vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
    x: 0,
    y: 0,
    left: 0,
    top: 0,
    right: w,
    bottom: h,
    width: w,
    height: h,
    toJSON: () => ({}),
  });

  return { adapter, peer, stage, ...utils };
}

function tapStage(stage: HTMLElement, x: number, y: number) {
  fireEvent.touchStart(stage, {
    touches: [{ identifier: 0, clientX: x, clientY: y }],
    changedTouches: [{ identifier: 0, clientX: x, clientY: y }],
  });
  fireEvent.touchEnd(stage, {
    touches: [],
    changedTouches: [{ identifier: 0, clientX: x, clientY: y }],
  });
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  delete (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__;
  delete (window as unknown as { __IWR_PERIPHERAL_STATE__?: unknown }).__IWR_PERIPHERAL_STATE__;
  document.documentElement.style.removeProperty("--iwr-kb-inset");
});

describe("6-Rule Smart Auto-Keyboard UX State Machine", () => {
  it("enables textFocus across all 3 touch modes on mobile and coarse mobile web in sessionLifecycle", async () => {
    for (const touchMode of ["inertial", "touch", "touchpad"] as const) {
      const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const s = await mobileAdapter.getSettings();
      const opts = buildControllerPeerOptions({
        sessionId: "s1",
        params: buildParams(),
        adapter: mobileAdapter,
        settings: { ...s, viewer: { ...s.viewer, touchMode } },
        password: undefined,
        pinnedFingerprint: undefined,
        resumeToken: null,
      });
      expect(opts.enableTextFocus).toBe(true);
    }

    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: vi.fn().mockImplementation((q: string) => ({
        matches: q === "(pointer: coarse)",
        media: q,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      })),
    });
    try {
      const coarseWeb = createMockAdapter({ kind: "web", platform: "web", canHost: false });
      const s = await coarseWeb.getSettings();
      const opts = buildControllerPeerOptions({
        sessionId: "s2",
        params: buildParams(),
        adapter: coarseWeb,
        settings: { ...s, viewer: { ...s.viewer, touchMode: "touchpad" } },
        password: undefined,
        pinnedFingerprint: undefined,
        resumeToken: null,
      });
      expect(opts.enableTextFocus).toBe(true);
    } finally {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: origMatchMedia,
      });
    }
  });

  it("Rule 1 & Rule 5: tap on editable input in 'auto' mode opens keyboard, focuses input, lifts lower-half caretRect, updates lift on second field, and resets ty on close; scroll/drag/right-click never opens", async () => {
    const { peer, stage, container } = await renderMobileViewer({ touchMode: "inertial" });

    // 1. Unsolicited text-input-focus without prior tap is ignored (tap gate)
    act(() => {
      peer.emit("text-input-focus", {
        editable: true,
        caretRect: { x: 0.2, y: 0.8, width: 0.4, height: 0.05 },
      });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // 2. One-finger inertial scroll must NOT arm tap gate
    fireEvent.touchStart(stage, {
      touches: [{ identifier: 0, clientX: 200, clientY: 400 }],
      changedTouches: [{ identifier: 0, clientX: 200, clientY: 400 }],
    });
    fireEvent.touchMove(stage, {
      touches: [{ identifier: 0, clientX: 200, clientY: 500 }],
      changedTouches: [{ identifier: 0, clientX: 200, clientY: 500 }],
    });
    fireEvent.touchEnd(stage, {
      touches: [],
      changedTouches: [{ identifier: 0, clientX: 200, clientY: 500 }],
    });
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // 3. Two-finger right-click tap must NOT arm tap gate
    fireEvent.touchStart(stage, {
      touches: [
        { identifier: 0, clientX: 150, clientY: 400 },
        { identifier: 1, clientX: 220, clientY: 400 },
      ],
      changedTouches: [
        { identifier: 0, clientX: 150, clientY: 400 },
        { identifier: 1, clientX: 220, clientY: 400 },
      ],
    });
    fireEvent.touchEnd(stage, {
      touches: [],
      changedTouches: [
        { identifier: 0, clientX: 150, clientY: 400 },
        { identifier: 1, clientX: 220, clientY: 400 },
      ],
    });
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // 4. Tap on upper half (y=200), but host reports mid-lower caretRect (y=0.50, h=0.05 -> bottom=0.55)
    tapStage(stage, 200, 200);
    act(() => {
      peer.emit("text-input-focus", {
        editable: true,
        elementId: "mid-input",
        caretRect: { x: 0.2, y: 0.5, width: 0.4, height: 0.05 },
      });
    });

    const bar = await screen.findByTestId("viewer-keybar");
    const softInput = screen.getByTestId("viewer-soft-input");
    expect(document.activeElement).toBe(softInput);
    Object.defineProperty(bar, "offsetHeight", { configurable: true, value: 47 });

    act(() => {
      (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
        insetBottom: 350,
        visible: true,
        durationMs: 250,
      };
      window.dispatchEvent(new Event("iwr:keyboard-frame"));
    });

    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;
    await waitFor(() => {
      expect(canvasWrap.style.transform).toContain("translate(0px, -");
    });
    const firstTransform = canvasWrap.style.transform;

    // 5. While keyboard is already open, tap a still-lower field (bottom=0.90) -> re-evaluates lift
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", {
        editable: true,
        elementId: "bottom-most-input",
        caretRect: { x: 0.2, y: 0.85, width: 0.4, height: 0.05 },
      });
    });
    await waitFor(() => {
      expect(canvasWrap.style.transform).not.toBe(firstTransform);
    });

    // 6. Close keyboard and hide native keyboard -> zoom.ty resets cleanly to 0 at scale=1
    fireEvent.click(within(bar).getByRole("button", { name: "收起" }));
    act(() => {
      (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
        insetBottom: 0,
        visible: false,
        durationMs: 200,
      };
      window.dispatchEvent(new Event("iwr:keyboard-frame"));
    });
    await waitFor(() => {
      expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
      expect(canvasWrap.style.transform).toBe("");
    });
  });

  it("Rule 4: tap on non-editable area auto-closes after 220ms debounce, cancels if editable: true returns within 220ms, and pauses during active CJK IME composition", async () => {
    const { peer, stage } = await renderMobileViewer();
    vi.useFakeTimers();

    // Open keyboard via editable tap
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();

    // Flicker: tap sends editable: false, then editable: true arrives 120ms later -> stays open!
    tapStage(stage, 200, 350);
    act(() => {
      peer.emit("text-input-focus", { editable: false });
      vi.advanceTimersByTime(120);
      peer.emit("text-input-focus", { editable: true });
      vi.advanceTimersByTime(200);
    });
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();

    // Composing CJK IME text protects against non-editable auto-close
    const softInput = screen.getByTestId("viewer-soft-input") as HTMLTextAreaElement;
    fireEvent.compositionStart(softInput);
    tapStage(stage, 50, 50);
    act(() => {
      peer.emit("text-input-focus", { editable: false });
      vi.advanceTimersByTime(300);
    });
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();
    fireEvent.compositionEnd(softInput, { data: "你好" });
    softInput.value = `${SENTINEL}你好`;
    act(() => {
      vi.advanceTimersByTime(10);
    });

    // Clean non-editable tap: stays open at 219ms, closes at 220ms
    tapStage(stage, 40, 40);
    act(() => {
      peer.emit("text-input-focus", { editable: false });
      vi.advanceTimersByTime(219);
    });
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
  });

  it("Rule 3: manual close suppresses late packets from prior tap, while a fresh subsequent tap re-opens; manual open in non-AX app is never auto-closed", async () => {
    const { peer, stage } = await renderMobileViewer();
    vi.useFakeTimers();

    // 1. Tap at t=1000, user manually closes at t=1050, late editable:true arrives at t=1100 -> ignored!
    vi.setSystemTime(new Date(1000));
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    const bar = screen.getByTestId("viewer-keybar");

    // Simulate a second tap at t=1040 whose packet hasn't arrived yet, then manual dismiss at t=1050
    vi.setSystemTime(new Date(1040));
    tapStage(stage, 200, 310);
    vi.setSystemTime(new Date(1050));
    fireEvent.click(within(bar).getByRole("button", { name: "收起" }));
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // Late packet from t=1040 arrives at t=1100 -> strictly suppressed!
    vi.setSystemTime(new Date(1100));
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // Brand-new tap at t=1200 (> manualDismissedAt 1050) -> opens normally!
    vi.setSystemTime(new Date(1200));
    tapStage(stage, 200, 320);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();

    // Close manually again
    vi.setSystemTime(new Date(1250));
    fireEvent.click(within(screen.getByTestId("viewer-keybar")).getByRole("button", { name: "收起" }));
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // 2. Manual open via dock button in a non-AX canvas (editable: false) -> NOT auto-closed!
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();

    vi.setSystemTime(new Date(1300));
    tapStage(stage, 180, 220);
    act(() => {
      peer.emit("text-input-focus", { editable: false });
      vi.advanceTimersByTime(500);
    });
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();

    // Once editable: true IS confirmed during manual open, subsequent editable: false CAN auto-close
    tapStage(stage, 180, 240);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    tapStage(stage, 40, 40);
    act(() => {
      peer.emit("text-input-focus", { editable: false });
      vi.advanceTimersByTime(220);
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
  });

  it("Rule 2: 'pill' mode renders viewer-ime-prompt-pill without opening keyboard, auto-hides after 3.5s, and synchronously focuses on tap; 'manual' mode never auto-opens", async () => {
    const { peer, stage, adapter } = await renderMobileViewer({ keyboardPopupMode: "pill" });
    vi.useFakeTimers();

    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });

    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    const pill = screen.getByTestId("viewer-ime-prompt-pill");
    expect(pill).toHaveTextContent("点击输入");

    // Auto-hides after 3500ms if untapped
    act(() => {
      vi.advanceTimersByTime(3500);
    });
    expect(screen.queryByTestId("viewer-ime-prompt-pill")).not.toBeInTheDocument();

    // Tap again -> pill shows -> tap pill -> synchronously opens keyboard & focuses softInput
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    const pill2 = screen.getByTestId("viewer-ime-prompt-pill");
    fireEvent.click(pill2);
    expect(screen.queryByTestId("viewer-ime-prompt-pill")).not.toBeInTheDocument();
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByTestId("viewer-soft-input"));

    // Close keyboard and switch to "manual" mode -> editable tap does neither pill nor auto-open
    fireEvent.click(within(screen.getByTestId("viewer-keybar")).getByRole("button", { name: "收起" }));
    await act(async () => {
      const s = await adapter.getSettings();
      await adapter.updateSettings({ viewer: { ...s.viewer, keyboardPopupMode: "manual" } });
    });
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-ime-prompt-pill")).not.toBeInTheDocument();
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
  });

  it("Rule 2 Safari fallback: shows 1-tap focus chip after 260ms on coarse mobile web when visualViewport didn't shrink or focus failed", async () => {
    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: vi.fn().mockImplementation((q: string) => ({
        matches: q === "(pointer: coarse)",
        media: q,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      })),
    });

    try {
      const { peer, stage } = await renderMobileViewer({ kind: "web", keyboardPopupMode: "auto" });
      vi.useFakeTimers();

      const softInput = screen.getByTestId("viewer-soft-input") as HTMLTextAreaElement;
      const focusSpy = vi.spyOn(softInput, "focus");
      // Simulate Safari blocking async .focus()
      focusSpy.mockImplementationOnce(() => {});
      focusSpy.mockImplementationOnce(() => {});

      tapStage(stage, 200, 300);
      act(() => {
        peer.emit("text-input-focus", { editable: true });
      });

      expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();
      expect(screen.queryByTestId("viewer-keybar-focus-tap")).not.toBeInTheDocument();

      act(() => {
        vi.advanceTimersByTime(260);
      });
      const chip = screen.getByTestId("viewer-keybar-focus-tap");
      expect(chip).toBeInTheDocument();

      // Tapping chip restores normal focus synchronously
      focusSpy.mockRestore();
      fireEvent.click(chip);
      expect(screen.queryByTestId("viewer-keybar-focus-tap")).not.toBeInTheDocument();
      expect(document.activeElement).toBe(softInput);
    } finally {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: origMatchMedia,
      });
    }
  });

  it("Rule 6: physical hardware keydown on mobile suppresses 'auto' pop-ups while manual keyboard toggle still works", async () => {
    const { peer, stage } = await renderMobileViewer({ keyboardPopupMode: "auto" });

    // Hardware keydown arrives on window
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "a", code: "KeyA", bubbles: true }));
    });

    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // Manual dock button still opens SoftKeyboardBar anytime
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));
    expect(await screen.findByTestId("viewer-keybar")).toBeInTheDocument();
  });

  it("Rule 7: MobileViewerDock Control Center & SettingsPage expose and persist keyboardPopupMode (auto / pill / manual) in zh-CN and en", async () => {
    const { adapter } = await renderMobileViewer();
    fireEvent.click(within(screen.getByTestId("mobile-dynamic-island")).getByRole("button", { name: "控制中心" }));

    const popupGroup = await screen.findByRole("group", { name: "键盘弹出" });
    fireEvent.click(within(popupGroup).getByRole("button", { name: "轻提示" }));
    await waitFor(async () => {
      expect((await adapter.getSettings()).viewer.keyboardPopupMode).toBe("pill");
    });

    fireEvent.click(within(popupGroup).getByRole("button", { name: "仅手动" }));
    await waitFor(async () => {
      expect((await adapter.getSettings()).viewer.keyboardPopupMode).toBe("manual");
    });

    cleanup();

    const settingsAdapter = createMockAdapter({
      kind: "mobile",
      platform: "ios",
      canHost: false,
    });
    await settingsAdapter.updateSettings({ language: "en" });
    await renderApp(settingsAdapter, "#/settings");
    expect(screen.queryByTestId("settings-advanced-toggle")).not.toBeInTheDocument();
    const settingsGroup = await screen.findByRole("group", { name: "Auto Keyboard" });
    expect(within(settingsGroup).getByRole("button", { name: "Smart Auto" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(within(settingsGroup).getByRole("button", { name: "Prompt Pill" }));
    await waitFor(async () => {
      expect((await settingsAdapter.getSettings()).viewer.keyboardPopupMode).toBe("pill");
    });
    cleanupApp();
  });

  it("Rule 8a: 'auto' mode emits triggerHaptic('light') once when opening from closed, and does not re-emit on second editable input while already open", async () => {
    const { adapter, peer, stage } = await renderMobileViewer({ keyboardPopupMode: "auto" });
    const hapticSpy = vi.fn();
    adapter.triggerHaptic = hapticSpy;

    tapStage(stage, 200, 260);
    act(() => {
      peer.emit("text-input-focus", {
        editable: true,
        elementId: "field-1",
        caretRect: { x: 0.2, y: 0.3, width: 0.4, height: 0.05 },
      });
    });

    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();
    expect(hapticSpy).toHaveBeenCalledTimes(1);
    expect(hapticSpy).toHaveBeenCalledWith("light");

    // Second editable field tapped while keyboard is already open -> no second haptic
    tapStage(stage, 200, 340);
    act(() => {
      peer.emit("text-input-focus", {
        editable: true,
        elementId: "field-2",
        caretRect: { x: 0.2, y: 0.4, width: 0.4, height: 0.05 },
      });
    });
    expect(hapticSpy).toHaveBeenCalledTimes(1);
  });

  it("Rule 8b: hardware keydown suppresses both auto-open / pill and triggerHaptic", async () => {
    const { adapter, peer, stage } = await renderMobileViewer({ keyboardPopupMode: "auto" });
    const hapticSpy = vi.fn();
    adapter.triggerHaptic = hapticSpy;

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "a", code: "KeyA", bubbles: true }));
    });

    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });

    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    expect(hapticSpy).not.toHaveBeenCalled();

    // Switch to 'pill' mode while hardware keyboard is active -> pill and haptic also suppressed
    await act(async () => {
      const s = await adapter.getSettings();
      await adapter.updateSettings({ viewer: { ...s.viewer, keyboardPopupMode: "pill" } });
    });
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });

    expect(screen.queryByTestId("viewer-ime-prompt-pill")).not.toBeInTheDocument();
    expect(hapticSpy).not.toHaveBeenCalled();
  });

  it("Rule 8c: 'pill' mode emits triggerHaptic('selection') once when prompt pill appears, and does not re-emit while already visible", async () => {
    const { adapter, peer, stage } = await renderMobileViewer({ keyboardPopupMode: "pill" });
    const hapticSpy = vi.fn();
    adapter.triggerHaptic = hapticSpy;
    vi.useFakeTimers();

    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });

    expect(screen.getByTestId("viewer-ime-prompt-pill")).toBeInTheDocument();
    expect(hapticSpy).toHaveBeenCalledTimes(1);
    expect(hapticSpy).toHaveBeenCalledWith("selection");

    // Second editable tap while pill is still visible -> resets timer without re-buzzing
    tapStage(stage, 200, 320);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.getByTestId("viewer-ime-prompt-pill")).toBeInTheDocument();
    expect(hapticSpy).toHaveBeenCalledTimes(1);

    // After pill auto-hides, a fresh editable tap re-shows pill and emits 'selection' again
    act(() => {
      vi.advanceTimersByTime(3500);
    });
    expect(screen.queryByTestId("viewer-ime-prompt-pill")).not.toBeInTheDocument();

    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.getByTestId("viewer-ime-prompt-pill")).toBeInTheDocument();
    expect(hapticSpy).toHaveBeenCalledTimes(2);
    expect(hapticSpy).toHaveBeenLastCalledWith("selection");
  });

  it("Rule 8d: 'manual' mode, unscoped focus events, and manual-dismiss suppression do not emit auto-open haptics", async () => {
    const { adapter, peer, stage } = await renderMobileViewer({ keyboardPopupMode: "auto" });
    const hapticSpy = vi.fn();
    adapter.triggerHaptic = hapticSpy;
    vi.useFakeTimers();

    // 1. Unscoped text-input-focus without prior tap
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    expect(hapticSpy).not.toHaveBeenCalled();

    // 2. Manual-dismiss suppression ignores late editable packet without haptic
    vi.setSystemTime(new Date(1000));
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(hapticSpy).toHaveBeenCalledTimes(1);
    hapticSpy.mockClear();

    vi.setSystemTime(new Date(1040));
    tapStage(stage, 200, 310);
    vi.setSystemTime(new Date(1050));
    fireEvent.click(within(screen.getByTestId("viewer-keybar")).getByRole("button", { name: "收起" }));

    vi.setSystemTime(new Date(1100));
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    expect(hapticSpy).not.toHaveBeenCalled();

    // 3. 'manual' mode tap + editable focus never emits auto-open haptics
    await act(async () => {
      const s = await adapter.getSettings();
      await adapter.updateSettings({ viewer: { ...s.viewer, keyboardPopupMode: "manual" } });
    });
    vi.setSystemTime(new Date(1200));
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    expect(hapticSpy).not.toHaveBeenCalled();
  });

  it("Rule 8e: coarse mobile web falls back to navigator.vibrate when adapter.triggerHaptic is absent", async () => {
    const origMatchMedia = window.matchMedia;
    const origVibrateDesc = Object.getOwnPropertyDescriptor(navigator, "vibrate");
    const vibrateSpy = vi.fn().mockReturnValue(true);

    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: vi.fn().mockImplementation((q: string) => ({
        matches: q === "(pointer: coarse)",
        media: q,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      })),
    });
    Object.defineProperty(navigator, "vibrate", {
      configurable: true,
      writable: true,
      value: vibrateSpy,
    });

    try {
      const { adapter, peer, stage } = await renderMobileViewer({ kind: "web", keyboardPopupMode: "auto" });
      expect(adapter.triggerHaptic).toBeUndefined();

      tapStage(stage, 200, 300);
      act(() => {
        peer.emit("text-input-focus", { editable: true });
      });
      expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();
      expect(vibrateSpy).toHaveBeenCalledWith(10);

      fireEvent.click(within(screen.getByTestId("viewer-keybar")).getByRole("button", { name: "收起" }));
      await act(async () => {
        const s = await adapter.getSettings();
        await adapter.updateSettings({ viewer: { ...s.viewer, keyboardPopupMode: "pill" } });
      });

      vibrateSpy.mockClear();
      tapStage(stage, 200, 300);
      act(() => {
        peer.emit("text-input-focus", { editable: true });
      });
      expect(screen.getByTestId("viewer-ime-prompt-pill")).toBeInTheDocument();
      expect(vibrateSpy).toHaveBeenCalledWith(5);
    } finally {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: origMatchMedia,
      });
      if (origVibrateDesc) {
        Object.defineProperty(navigator, "vibrate", origVibrateDesc);
      } else {
        delete (navigator as unknown as { vibrate?: unknown }).vibrate;
      }
    }
  });

  it("Peripheral default 1: connecting with external keyboard or mouse/trackpad defaults active mode to 'manual' ('仅手动'), suppresses auto-popup, keeps persisted setting 'auto', and allows manual keyboard toggle", async () => {
    const { adapter, peer, stage } = await renderMobileViewer({
      keyboardPopupMode: "auto",
      peripheralState: { hasExternalPointer: true },
    });

    // Control Center reflects active '仅手动' while persisted settings remain 'auto'
    fireEvent.click(within(screen.getByTestId("mobile-dynamic-island")).getByRole("button", { name: "控制中心" }));
    const popupGroup = await screen.findByRole("group", { name: "键盘弹出" });
    await waitFor(() => {
      expect(within(popupGroup).getByRole("button", { name: "仅手动" })).toHaveAttribute("aria-pressed", "true");
    });
    expect((await adapter.getSettings()).viewer.keyboardPopupMode).toBe("auto");

    // Close Control Center and tap an editable field -> auto-popup is suppressed
    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    expect(screen.queryByTestId("viewer-ime-prompt-pill")).not.toBeInTheDocument();

    // Manual '键盘' button in dock still opens SoftKeyboardBar
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));
    expect(await screen.findByTestId("viewer-keybar")).toBeInTheDocument();
  });

  it("Peripheral default 2: hot-plugging peripheral mid-session switches 'auto' -> 'manual' and closes an auto-opened soft keyboard; detaching restores 'auto'", async () => {
    const { adapter, peer, stage } = await renderMobileViewer({ keyboardPopupMode: "auto" });

    // Bare-handed: editable tap auto-opens SoftKeyboardBar
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(await screen.findByTestId("viewer-keybar")).toBeInTheDocument();

    // Hot-plug external keyboard -> auto-opened keyboard dismisses and mode becomes 'manual' without persisting
    act(() => {
      adapter.setPeripheralState({ hasExternalKeyboard: true });
    });
    await waitFor(() => {
      expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    });
    expect((await adapter.getSettings()).viewer.keyboardPopupMode).toBe("auto");

    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();

    // Detach external keyboard -> 'auto' mode is restored
    act(() => {
      adapter.setPeripheralState({ hasExternalKeyboard: false, hasExternalPointer: false });
    });
    await waitFor(async () => {
      tapStage(stage, 200, 300);
      act(() => {
        peer.emit("text-input-focus", { editable: true });
      });
      expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();
    });
  });

  it("Peripheral default 3: explicitly selecting '智能自动' or '轻提示' in Control Center overrides peripheral 'manual' default for the session and persists", async () => {
    const { adapter, peer, stage } = await renderMobileViewer({
      keyboardPopupMode: "auto",
      peripheralState: { hasExternalKeyboard: true, hasExternalPointer: true },
    });

    fireEvent.click(within(screen.getByTestId("mobile-dynamic-island")).getByRole("button", { name: "控制中心" }));
    const popupGroup = await screen.findByRole("group", { name: "键盘弹出" });
    await waitFor(() => {
      expect(within(popupGroup).getByRole("button", { name: "仅手动" })).toHaveAttribute("aria-pressed", "true");
    });

    // Explicitly pick '轻提示' -> overrides peripheral 'manual' default & persists 'pill'
    fireEvent.click(within(popupGroup).getByRole("button", { name: "轻提示" }));
    await waitFor(async () => {
      expect(within(popupGroup).getByRole("button", { name: "轻提示" })).toHaveAttribute("aria-pressed", "true");
      expect((await adapter.getSettings()).viewer.keyboardPopupMode).toBe("pill");
    });

    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.getByTestId("viewer-ime-prompt-pill")).toBeInTheDocument();

    // Explicitly pick '智能自动' -> overrides peripheral 'manual' default & persists 'auto'
    fireEvent.click(within(screen.getByTestId("mobile-dynamic-island")).getByRole("button", { name: "控制中心" }));
    const popupGroup2 = await screen.findByRole("group", { name: "键盘弹出" });
    fireEvent.click(within(popupGroup2).getByRole("button", { name: "智能自动" }));
    await waitFor(async () => {
      expect(within(popupGroup2).getByRole("button", { name: "智能自动" })).toHaveAttribute("aria-pressed", "true");
      expect((await adapter.getSettings()).viewer.keyboardPopupMode).toBe("auto");
    });

    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    tapStage(stage, 200, 300);
    act(() => {
      peer.emit("text-input-focus", { editable: true });
    });
    expect(screen.getByTestId("viewer-keybar")).toBeInTheDocument();
  });
});
