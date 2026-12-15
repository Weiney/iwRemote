import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { DEFAULT_QUALITY, type HapticFeedbackKind, type ViewerParams } from "@iwr/protocol";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";
import { MobileViewerDock, type MobileViewerDockProps } from "../../src/viewer/MobileViewerDock";
import {
  resolveRadialHubCenter,
  GHOST_CLICK_GUARD_MS,
  HORIZ_ARM_PX,
  LONG_PRESS_BLOOM_MS,
  PRESS_CHARGE_MS,
  SWIPE_UP_ARM_PX,
} from "../../src/viewer/capsuleSwipeMath";
import { computeRadialPlacement, formatOrbShortLabel } from "../../src/viewer/mobileRadialModel";
import { useCapsuleGesture } from "../../src/viewer/useCapsuleGesture";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import type { ViewerPooledSessionItem } from "../../src/viewer/sessionPoolTypes";

const SESSIONS: readonly ViewerPooledSessionItem[] = [
  {
    sessionId: "s1", targetKey: "fp1::control", title: "Desk-PC", addr: "192.168.1.10:21120",
    platform: "windows", mode: "control", peerState: "connected", rttMs: 14,
    displayLabel: "Main", resolutionLabel: "1920×1080", virtualDisplayActive: false,
    thumbnailDataUrl: null, transfer: null,
  },
  {
    sessionId: "s2", targetKey: "fp2::control", title: "Mac-Mini", addr: "192.168.1.22:21120",
    platform: "macos", mode: "control", peerState: "connected", rttMs: 19,
    displayLabel: "Studio", resolutionLabel: "2560×1440", virtualDisplayActive: false,
    thumbnailDataUrl: "data:image/jpeg;base64,thumb", transfer: null,
  },
];

function makeDockProps(overrides: Partial<MobileViewerDockProps> = {}): MobileViewerDockProps {
  return {
    canControl: true, hostPlatform: "windows", activeDisplayId: "d1", canCycleDisplay: false,
    displays: [{ id: "d1", name: "Main", width: 1920, height: 1080, scaleFactor: 1, primary: true }],
    virtualDisplayActive: false, privacyCurtain: false, quality: DEFAULT_QUALITY, scaleMode: "fit",
    touchMode: "touchpad", audioEnabled: true, audioPermitted: true, clipboardPermitted: true,
    showStats: false, fullscreen: true, keyboardOpen: false, filesOpen: false, workbenchOpen: false,
    capturingScreenshot: false, activeTransfersCount: 0, stats: null, currentSessionId: "s1",
    pooledSessions: SESSIONS,
    quickConnectDevices: [
      { key: "fp:abc", title: "Lab-Linux", subtitle: "192.168.1.33:21120", platform: "linux", online: true },
    ],
    onCycleDisplay: vi.fn(), onToggleVirtualDisplay: vi.fn(), onTogglePrivacy: vi.fn(),
    onChangeQuality: vi.fn(), onChangeScaleMode: vi.fn(), onChangeTouchMode: vi.fn(),
    onToggleAudio: vi.fn(), onSyncClipboard: vi.fn(), onSpecialAction: vi.fn(),
    onToggleKeyboard: vi.fn(), onToggleFiles: vi.fn(), onToggleWorkbench: vi.fn(),
    onCaptureScreenshot: vi.fn(), onToggleStats: vi.fn(), onToggleFullscreen: vi.fn(),
    onDisconnect: vi.fn(), ...overrides,
  };
}

function renderDock(overrides: Partial<MobileViewerDockProps> = {}) {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
  const haptics: HapticFeedbackKind[] = [];
  const props = makeDockProps({ onHaptic: (k) => haptics.push(k), ...overrides });
  const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
  const view = render(
    <AdapterContext.Provider value={adapter}>
      <MobileViewerDock {...props} />
    </AdapterContext.Provider>,
  );
  return { ...view, props, haptics };
}

afterEach(() => {
  vi.useRealTimers();
  cleanup();
  vi.restoreAllMocks();
});

describe("MobileViewerDock Wave 2 capsule lock, swipe-up, and corner radials", () => {
  it("locks expanded left capsule movement on horizontal and diagonal drag", () => {
    const { props } = renderDock();
    const island = screen.getByTestId("mobile-dynamic-island");
    const ccBtn = within(island).getByRole("button", { name: "控制中心" });

    fireEvent.pointerDown(ccBtn, { pointerId: 1, clientX: 160, clientY: 800 });
    fireEvent.pointerMove(ccBtn, { pointerId: 1, clientX: 240, clientY: 790 });
    fireEvent.pointerUp(ccBtn, { pointerId: 1, clientX: 240, clientY: 790 });

    expect(island.style.transform).toBe("");
    expect(island.style.getPropertyValue("--iwr-capsule-swipe-y")).toBe("");
    expect(props.onToggleStats).not.toHaveBeenCalled();
  });

  it("toggles stats with rigid+medium haptics on left capsule swipe-up in both collapsed and expanded states", () => {
    const onToggleStats = vi.fn();
    const { haptics } = renderDock({ onToggleStats });
    const island = screen.getByTestId("mobile-dynamic-island");
    const ccBtn = within(island).getByRole("button", { name: "控制中心" });

    fireEvent.pointerDown(ccBtn, { pointerId: 2, clientX: 180, clientY: 800 });
    fireEvent.pointerMove(ccBtn, { pointerId: 2, clientX: 182, clientY: 760 });
    expect(island).toHaveAttribute("data-swipe-up-armed", "true");
    expect(island.style.getPropertyValue("--iwr-capsule-swipe-y")).toBe("-14px");
    fireEvent.pointerUp(ccBtn, { pointerId: 2, clientX: 182, clientY: 760 });
    fireEvent.click(ccBtn);

    expect(onToggleStats).toHaveBeenCalledTimes(1);
    expect(haptics).toEqual(["rigid", "medium"]);
    expect(screen.queryByRole("dialog", { name: "控制中心" })).not.toBeInTheDocument();

    haptics.length = 0;
    fireEvent.click(within(island).getByRole("button", { name: "收起状态胶囊" }));
    expect(island).toHaveClass("iwr-island--collapsed");
    const pebble = within(island).getByRole("button", { name: "展开状态胶囊" });
    fireEvent.pointerDown(pebble, { pointerId: 3, clientX: 39, clientY: 800 });
    fireEvent.pointerMove(pebble, { pointerId: 3, clientX: 39, clientY: 760 });
    fireEvent.pointerUp(pebble, { pointerId: 3, clientX: 39, clientY: 760 });

    expect(onToggleStats).toHaveBeenCalledTimes(2);
    expect(haptics).toEqual(["rigid", "medium"]);
  });

  it("opens Control Center with rigid+medium haptics on right capsule swipe-up", async () => {
    const { haptics } = renderDock();
    const dockBar = screen.getByTestId("mobile-dock-bar");
    const pebble = within(dockBar).getByRole("button", { name: "展开快捷栏" });

    fireEvent.pointerDown(pebble, { pointerId: 4, clientX: 340, clientY: 800 });
    fireEvent.pointerMove(pebble, { pointerId: 4, clientX: 340, clientY: 760 });
    expect(dockBar).toHaveAttribute("data-swipe-up-armed", "true");
    expect(dockBar.style.getPropertyValue("--iwr-capsule-swipe-y")).toBe("-14px");
    fireEvent.pointerUp(pebble, { pointerId: 4, clientX: 340, clientY: 760 });

    expect(haptics).toEqual(["rigid", "medium"]);
    expect(await screen.findByRole("dialog", { name: "控制中心" })).toBeInTheDocument();
  });

  it("supports 1-stroke drag-release and resident tap selection on collapsed left corner radial menu", async () => {
    vi.useFakeTimers();
    const onSelectPooledSession = vi.fn();
    const onQuickConnectDevice = vi.fn();
    const onStartNewConnection = vi.fn();
    const { haptics } = renderDock({ onSelectPooledSession, onQuickConnectDevice, onStartNewConnection });
    const island = screen.getByTestId("mobile-dynamic-island");
    fireEvent.click(within(island).getByRole("button", { name: "收起状态胶囊" }));
    expect(island).toHaveClass("iwr-island--collapsed");
    const pebble = within(island).getByRole("button", { name: "展开状态胶囊" });

    // 1. 1-stroke long-press + drag to 14° (session-s2) + release
    fireEvent.pointerDown(pebble, { pointerId: 5, clientX: 39, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    expect(haptics).toContain("rigid");
    expect(screen.getByTestId("mobile-radial-menu-left")).toBeInTheDocument();
    expect(screen.getByTestId("mobile-radial-preview-left")).toHaveTextContent("多设备切换");
    expect(screen.getByTestId("mobile-radial-item-session-s2")).toHaveAttribute("data-highlighted", "false");

    fireEvent.pointerMove(pebble, { pointerId: 5, clientX: 200, clientY: 780 }); // hub-relative ~12° -> slot 0 (s2)
    expect(screen.getByTestId("mobile-radial-item-session-s2")).toHaveAttribute("data-highlighted", "true");
    expect(screen.getByTestId("mobile-radial-preview-left")).toHaveTextContent("Mac-Mini");
    expect(haptics).toContain("selection");

    fireEvent.pointerUp(pebble, { pointerId: 5, clientX: 200, clientY: 780 });
    expect(onSelectPooledSession).toHaveBeenCalledWith("s2");
    expect(haptics.at(-1)).toBe("medium");
    expect(screen.queryByTestId("mobile-radial-menu-left")).not.toBeInTheDocument();

    // 2. Resident tap mode: release at origin keeps menu open, tapping device connects & closes
    haptics.length = 0;
    fireEvent.pointerDown(pebble, { pointerId: 6, clientX: 39, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    fireEvent.pointerUp(pebble, { pointerId: 6, clientX: 41, clientY: 815 });
    expect(screen.getByTestId("mobile-radial-menu-left")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("mobile-radial-item-device-fp:abc"));
    expect(onQuickConnectDevice).toHaveBeenCalledWith("fp:abc");
    expect(screen.queryByTestId("mobile-radial-menu-left")).not.toBeInTheDocument();

    // 3. New connection slot and hub close button
    fireEvent.pointerDown(pebble, { pointerId: 7, clientX: 39, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    fireEvent.pointerUp(pebble, { pointerId: 7, clientX: 39, clientY: 815 });
    fireEvent.click(screen.getByTestId("mobile-radial-item-new-connection"));
    expect(onStartNewConnection).toHaveBeenCalledTimes(1);
  });

  it("does not open radial menu or emit charging haptic on long-press of expanded island or expanded dock", async () => {
    vi.useFakeTimers();
    const { haptics } = renderDock();
    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");

    // 1. Default-expanded island (main button + hangup button): long-press does nothing
    const ccBtn = within(island).getByRole("button", { name: "控制中心" });
    fireEvent.pointerDown(ccBtn, { pointerId: 21, clientX: 140, clientY: 805 });
    await act(async () => { await vi.advanceTimersByTimeAsync(PRESS_CHARGE_MS); });
    expect(island).not.toHaveClass("iwr-island--press-charging");
    expect(island).not.toHaveAttribute("data-press-charging");
    expect(haptics).toEqual([]);
    await act(async () => { await vi.advanceTimersByTimeAsync(LONG_PRESS_BLOOM_MS); });
    expect(screen.queryByTestId("mobile-radial-menu-left")).not.toBeInTheDocument();
    expect(haptics).toEqual([]);
    fireEvent.pointerUp(ccBtn, { pointerId: 21, clientX: 140, clientY: 805 });

    // 2. Expanded dock bar: long-press on child button does not open radial or charge haptic
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    expect(dockBar).not.toHaveClass("iwr-dock-bar--collapsed");
    const kbBtn = within(dockBar).getByRole("button", { name: "键盘" });
    fireEvent.pointerDown(kbBtn, { pointerId: 22, clientX: 280, clientY: 805 });
    await act(async () => { await vi.advanceTimersByTimeAsync(LONG_PRESS_BLOOM_MS + 50); });
    expect(dockBar).not.toHaveClass("iwr-dock-bar--press-charging");
    expect(screen.queryByTestId("mobile-radial-menu-right")).not.toBeInTheDocument();
    expect(haptics).toEqual([]);
    fireEvent.pointerUp(kbBtn, { pointerId: 22, clientX: 280, clientY: 805 });
  });

  it("cancels in-flight pending long-press timers if longPressEnabled becomes false while pressed", async () => {
    vi.useFakeTimers();
    const onHaptic = vi.fn();
    const onRadialOpen = vi.fn();
    let longPressEnabled = true;
    const { rerender } = render(
      <GestureProbe longPressEnabled={longPressEnabled} onHaptic={onHaptic} onRadialOpen={onRadialOpen} />,
    );
    const target = screen.getByTestId("gesture-probe");
    fireEvent.pointerDown(target, { pointerId: 30, clientX: 40, clientY: 810 });
    await act(async () => { await vi.advanceTimersByTimeAsync(PRESS_CHARGE_MS); });
    expect(onHaptic).toHaveBeenCalledWith("light");
    expect(target).toHaveAttribute("data-charging", "true");

    longPressEnabled = false;
    rerender(<GestureProbe longPressEnabled={longPressEnabled} onHaptic={onHaptic} onRadialOpen={onRadialOpen} />);
    expect(target).toHaveAttribute("data-charging", "false");
    await act(async () => { await vi.advanceTimersByTimeAsync(LONG_PRESS_BLOOM_MS); });
    expect(onRadialOpen).not.toHaveBeenCalled();
  });

  it("suppresses delayed ghost click at lift point after radial drag-select/cancel/resident, while preserving genuine later or distant clicks", async () => {
    vi.useFakeTimers();
    const onSelectPooledSession = vi.fn();
    renderDock({ onSelectPooledSession });
    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");

    // 1. Collapse island -> open left radial -> drag-select -> pointerUp at (110, 815)
    fireEvent.click(within(island).getByRole("button", { name: "收起状态胶囊" }));
    expect(island).toHaveClass("iwr-island--collapsed");
    const islandPebble = within(island).getByRole("button", { name: "展开状态胶囊" });
    fireEvent.pointerDown(islandPebble, { pointerId: 31, clientX: 39, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(LONG_PRESS_BLOOM_MS); });
    fireEvent.pointerMove(islandPebble, { pointerId: 31, clientX: 200, clientY: 780 });
    fireEvent.pointerUp(islandPebble, { pointerId: 31, clientX: 200, clientY: 780 });
    expect(onSelectPooledSession).toHaveBeenCalledWith("s2");
    expect(island).toHaveClass("iwr-island--collapsed");

    // Advance past setTimeout(0) but still within guard window -> delayed ghost click at lift point is suppressed
    await act(async () => { await vi.advanceTimersByTimeAsync(120); });
    fireEvent.click(islandPebble, { clientX: 200, clientY: 780 });
    expect(island).toHaveClass("iwr-island--collapsed");

    // 2. Click outside guard window (> GHOST_CLICK_GUARD_MS) works normally
    await act(async () => { await vi.advanceTimersByTimeAsync(GHOST_CLICK_GUARD_MS); });
    fireEvent.click(islandPebble, { clientX: 200, clientY: 780 });
    expect(island).not.toHaveClass("iwr-island--collapsed");

    // 3. Far-away click (> GHOST_CLICK_RADIUS_PX) within guard window still works
    // Right dock starts collapsed; drag-cancel on right radial at (354, 815)
    const dockPebble = within(dockBar).getByRole("button", { name: "展开快捷栏" });
    fireEvent.pointerDown(dockPebble, { pointerId: 32, clientX: 354, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(LONG_PRESS_BLOOM_MS); });
    fireEvent.pointerMove(dockPebble, { pointerId: 32, clientX: 310, clientY: 815 });
    fireEvent.pointerMove(dockPebble, { pointerId: 32, clientX: 354, clientY: 815 }); // drag back into deadzone
    fireEvent.pointerUp(dockPebble, { pointerId: 32, clientX: 354, clientY: 815 });
    expect(screen.queryByTestId("mobile-radial-menu-right")).not.toBeInTheDocument();
    expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");

    await act(async () => { await vi.advanceTimersByTimeAsync(80); });
    // Click on left island collapse toggle far from (354, 815) works immediately
    fireEvent.click(within(island).getByRole("button", { name: "收起状态胶囊" }), { clientX: 39, clientY: 815 });
    expect(island).toHaveClass("iwr-island--collapsed");

    // 4. Resident mode: delayed ghost click on hub at lift point does NOT close menu, while fresh pointerdown->click on orb works
    fireEvent.pointerDown(dockPebble, { pointerId: 33, clientX: 354, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(LONG_PRESS_BLOOM_MS); });
    fireEvent.pointerUp(dockPebble, { pointerId: 33, clientX: 354, clientY: 815 });
    expect(screen.getByTestId("mobile-radial-menu-right")).toBeInTheDocument();

    await act(async () => { await vi.advanceTimersByTimeAsync(100); });
    fireEvent.click(screen.getByTestId("mobile-radial-hub-right"), { clientX: 354, clientY: 815 });
    expect(screen.getByTestId("mobile-radial-menu-right")).toBeInTheDocument();

    // Fresh pointerdown -> click on hub/orb disarms guard and works even within guard window
    const hub = screen.getByTestId("mobile-radial-hub-right");
    fireEvent.pointerDown(hub, { pointerId: 34, clientX: 354, clientY: 815 });
    fireEvent.pointerUp(hub, { pointerId: 34, clientX: 354, clientY: 815 });
    fireEvent.click(hub, { clientX: 354, clientY: 815 });
    expect(screen.queryByTestId("mobile-radial-menu-right")).not.toBeInTheDocument();
  });

  it("suppresses late iOS ghost clicks at start coordinates after horizontal or swipe-up gestures on child buttons while preserving fresh taps and post-guard clicks", async () => {
    vi.useFakeTimers();
    const onCycleDisplay = vi.fn();
    const onToggleTerminal = vi.fn();
    const onToggleStats = vi.fn();
    const onDisconnect = vi.fn();
    renderDock({
      canCycleDisplay: true,
      onCycleDisplay,
      onToggleTerminal,
      onToggleStats,
      onDisconnect,
    });

    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");

    // (a) Expanded dock: horizontal swipe starting on terminal button -> cycles display, late click at start point is suppressed
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    const terminalBtn = within(dockBar).getByRole("button", { name: "远程终端" });
    const dockStartX = 310;
    const dockStartY = 800;
    const dockLiftX = dockStartX - (HORIZ_ARM_PX + 18); // 50px left (> GHOST_CLICK_RADIUS_PX)
    fireEvent.pointerDown(terminalBtn, { pointerId: 40, pointerType: "touch", clientX: dockStartX, clientY: dockStartY });
    fireEvent.pointerMove(terminalBtn, { pointerId: 40, pointerType: "touch", clientX: dockLiftX, clientY: dockStartY });
    fireEvent.pointerUp(terminalBtn, { pointerId: 40, pointerType: "touch", clientX: dockLiftX, clientY: dockStartY });
    expect(onCycleDisplay).toHaveBeenCalledTimes(1);
    expect(onCycleDisplay).toHaveBeenCalledWith(1);

    await act(async () => { await vi.advanceTimersByTimeAsync(120); });
    fireEvent.click(terminalBtn, { clientX: dockStartX, clientY: dockStartY });
    expect(onToggleTerminal).not.toHaveBeenCalled();

    // (c1) Fresh pointerdown -> click within guard window works normally
    fireEvent.pointerDown(terminalBtn, { pointerId: 41, pointerType: "touch", clientX: dockStartX, clientY: dockStartY });
    fireEvent.pointerUp(terminalBtn, { pointerId: 41, pointerType: "touch", clientX: dockStartX, clientY: dockStartY });
    fireEvent.click(terminalBtn, { clientX: dockStartX, clientY: dockStartY });
    expect(onToggleTerminal).toHaveBeenCalledTimes(1);

    // (b) Expanded island: swipe-up starting on hangup button -> toggles stats, late click at start point does NOT disconnect
    // (Expanding dock above auto-collapsed island, so re-expand island first)
    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    const hangupBtn = within(island).getByRole("button", { name: "断开" });
    const islandStartX = 210;
    const islandStartY = 800;
    const islandLiftY = islandStartY + SWIPE_UP_ARM_PX - 16; // 44px up (> GHOST_CLICK_RADIUS_PX)
    fireEvent.pointerDown(hangupBtn, { pointerId: 42, pointerType: "touch", clientX: islandStartX, clientY: islandStartY });
    fireEvent.pointerMove(hangupBtn, { pointerId: 42, pointerType: "touch", clientX: islandStartX, clientY: islandLiftY });
    fireEvent.pointerUp(hangupBtn, { pointerId: 42, pointerType: "touch", clientX: islandStartX, clientY: islandLiftY });
    expect(onToggleStats).toHaveBeenCalledTimes(1);

    await act(async () => { await vi.advanceTimersByTimeAsync(120); });
    fireEvent.click(hangupBtn, { clientX: islandStartX, clientY: islandStartY });
    expect(onDisconnect).not.toHaveBeenCalled();

    // (c2) After guard window expires, clicking the button works
    await act(async () => { await vi.advanceTimersByTimeAsync(GHOST_CLICK_GUARD_MS); });
    fireEvent.click(hangupBtn, { clientX: islandStartX, clientY: islandStartY });
    expect(onDisconnect).toHaveBeenCalledTimes(1);
  });

  it("formats concise orb shortLabels without ellipsis and auto-closes radial menu on overlay/lock transitions", async () => {
    expect(formatOrbShortLabel("Mac")).toBe("Mac");
    expect(formatOrbShortLabel("Win11")).toBe("Win11");
    expect(formatOrbShortLabel("笔记本")).toBe("笔记本");
    expect(formatOrbShortLabel("Mac Studio")).toBe("Mac");
    expect(formatOrbShortLabel("Lab Linux")).toBe("Lab");
    expect(formatOrbShortLabel("Win-4090")).toBe("Win");
    expect(formatOrbShortLabel("mbp.local")).toBe("mbp");
    expect(formatOrbShortLabel("MacBook Pro")).toBe("MacB");
    expect(formatOrbShortLabel("办公室电脑")).toBe("办公室");

    vi.useFakeTimers();
    const { rerender } = renderDock();
    const island = screen.getByTestId("mobile-dynamic-island");
    fireEvent.click(within(island).getByRole("button", { name: "收起状态胶囊" }));
    const pebble = within(island).getByRole("button", { name: "展开状态胶囊" });

    fireEvent.pointerDown(pebble, { pointerId: 22, clientX: 39, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    fireEvent.pointerUp(pebble, { pointerId: 22, clientX: 39, clientY: 815 });

    const s2Orb = screen.getByTestId("mobile-radial-item-session-s2");
    expect(s2Orb).toHaveAttribute("aria-label", "Mac-Mini");
    expect(s2Orb).toHaveTextContent("Mac");
    expect(screen.getByTestId("mobile-radial-preview-left")).toHaveTextContent("滑向或点按设备秒切");

    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    rerender(
      <AdapterContext.Provider value={adapter}>
        <MobileViewerDock {...makeDockProps({ filesOpen: true })} />
      </AdapterContext.Provider>,
    );
    expect(screen.queryByTestId("mobile-radial-menu-left")).not.toBeInTheDocument();
  });

  it("renders right 5-key radial menu, cycles touchMode, and adapts 5th smart slot", async () => {
    vi.useFakeTimers();
    const onChangeTouchMode = vi.fn();
    const onOpenUnlock = vi.fn();
    const onResetZoom = vi.fn();
    const onTogglePrivacy = vi.fn();
    const { rerender } = renderDock({
      remoteLocked: true, onChangeTouchMode, onOpenUnlock, onResetZoom, onTogglePrivacy,
    });
    const dockBar = screen.getByTestId("mobile-dock-bar");
    const pebble = within(dockBar).getByRole("button", { name: "展开快捷栏" });

    fireEvent.pointerDown(pebble, { pointerId: 8, clientX: 340, clientY: 800 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    fireEvent.pointerUp(pebble, { pointerId: 8, clientX: 340, clientY: 800 });

    const menu = screen.getByTestId("mobile-radial-menu-right");
    expect(within(menu).getAllByRole("menuitem")).toHaveLength(5);
    expect(screen.getByTestId("mobile-radial-item-unlock")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("mobile-radial-item-touch-mode"));
    expect(onChangeTouchMode).toHaveBeenCalledWith("touch");

    // Reopen with zoomScale = 1.8 -> 1:1 reset slot
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    rerender(
      <AdapterContext.Provider value={adapter}>
        <MobileViewerDock {...makeDockProps({ remoteLocked: false, zoomScale: 1.8, onResetZoom, onTogglePrivacy })} />
      </AdapterContext.Provider>,
    );
    fireEvent.pointerDown(pebble, { pointerId: 9, clientX: 340, clientY: 800 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    fireEvent.pointerUp(pebble, { pointerId: 9, clientX: 340, clientY: 800 });
    expect(screen.getByTestId("mobile-radial-item-reset-zoom")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("mobile-radial-item-reset-zoom"));
    expect(onResetZoom).toHaveBeenCalledTimes(1);

    // Reopen at 100% zoom -> privacy curtain slot
    rerender(
      <AdapterContext.Provider value={adapter}>
        <MobileViewerDock {...makeDockProps({ remoteLocked: false, zoomScale: 1, onResetZoom, onTogglePrivacy })} />
      </AdapterContext.Provider>,
    );
    fireEvent.pointerDown(pebble, { pointerId: 10, clientX: 340, clientY: 800 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    fireEvent.pointerUp(pebble, { pointerId: 10, clientX: 340, clientY: 800 });
    expect(screen.getByTestId("mobile-radial-item-privacy")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("mobile-radial-hub-right"));
    expect(screen.queryByTestId("mobile-radial-menu-right")).not.toBeInTheDocument();
  });

  it("hides both bottom capsules and notifies onRadialOpenChange when either corner radial opens, with non-overlapping 5-orb spacing", async () => {
    for (let i = 0; i < 5; i += 1) {
      for (let j = i + 1; j < 5; j += 1) {
        const a = computeRadialPlacement("right", i, 5);
        const b = computeRadialPlacement("right", j, 5);
        const dist = Math.hypot(a.offsetX - b.offsetX, a.offsetY - b.offsetY);
        expect(dist).toBeGreaterThanOrEqual(52);
      }
    }

    vi.useFakeTimers();
    const onRadialOpenChange = vi.fn();
    renderDock({ onRadialOpenChange });
    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(island).getByRole("button", { name: "收起状态胶囊" }));
    const pebble = within(island).getByRole("button", { name: "展开状态胶囊" });

    fireEvent.pointerDown(pebble, { pointerId: 11, clientX: 39, clientY: 815 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    fireEvent.pointerUp(pebble, { pointerId: 11, clientX: 39, clientY: 815 });

    expect(island).toHaveClass("iwr-island--radial-open");
    expect(dockBar).toHaveClass("iwr-dock-bar--radial-open");
    expect(onRadialOpenChange).toHaveBeenLastCalledWith(true);

    fireEvent.click(screen.getByTestId("mobile-radial-hub-left"));
    expect(island).not.toHaveClass("iwr-island--radial-open");
    expect(dockBar).not.toHaveClass("iwr-dock-bar--radial-open");
    expect(onRadialOpenChange).toHaveBeenLastCalledWith(false);
  });

  it("places viewer-mac-perm-banner inside viewer-top-stack on mobile ViewerPage", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const params: ViewerParams = {
      sessionId: "s-mac-perm", addr: "192.168.1.40:21120", expectedFingerprint: "fp-mac",
      targetName: "MacBook", targetPlatform: "macos", mode: "control",
    };
    await adapter.openViewer(params);
    const { factory, peers } = createFakePeerFactory();
    render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-mac-perm" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );
    await waitFor(() => expect(peers.length).toBeGreaterThan(0));
    const peer = peers[0];
    if (!peer) throw new Error("Expected peer");
    act(() => void peer.connect());
    act(() => peer.emit("notice", { level: "warn", code: "macos_permission_screen", text: "请授予屏幕录制权限" }));

    const stack = await screen.findByTestId("viewer-top-stack");
    expect(within(stack).getByTestId("viewer-mac-perm-banner")).toHaveTextContent("请授予屏幕录制权限");
  });

  it("resolves live safe-area hub center from mounted mobile-radial-hub element when rect.width > 0", () => {
    const viewer = document.createElement("div");
    viewer.className = "iwr-viewer";
    const target = document.createElement("div");
    const hub = document.createElement("button");
    hub.setAttribute("data-testid", "mobile-radial-hub-left");
    viewer.append(target, hub);

    vi.spyOn(viewer, "getBoundingClientRect").mockReturnValue({
      x: 0, y: 0, left: 0, top: 0, right: 393, bottom: 852, width: 393, height: 852,
      toJSON: () => ({}),
    });
    const hubRectSpy = vi.spyOn(hub, "getBoundingClientRect").mockReturnValue({
      x: 28, y: 760, left: 28, top: 760, right: 82, bottom: 814, width: 54, height: 54,
      toJSON: () => ({}),
    });

    expect(resolveRadialHubCenter(target, "left")).toEqual({ x: 55, y: 787 });

    hubRectSpy.mockReturnValue({
      x: 0, y: 0, left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0,
      toJSON: () => ({}),
    });
    expect(resolveRadialHubCenter(target, "left")).toEqual({ x: 39, y: 815 });
  });

  it("completes swipe-up, horizontal swipe, and jittered long-press when child button dispatches bubbling lostpointercapture on implicit touch capture transfer", async () => {
    vi.useFakeTimers();
    const onToggleStats = vi.fn();
    const onCycleDisplay = vi.fn();
    const onChangeTouchMode = vi.fn();
    renderDock({
      canCycleDisplay: true,
      onToggleStats,
      onCycleDisplay,
      onChangeTouchMode,
    });

    const island = screen.getByTestId("mobile-dynamic-island");
    const ccBtn = within(island).getByRole("button", { name: "控制中心" });

    // 1. Left capsule swipe-up: child ccBtn loses implicit touch capture to island
    fireEvent.pointerDown(ccBtn, { pointerId: 21, pointerType: "touch", clientX: 180, clientY: 800 });
    fireEvent.pointerMove(ccBtn, { pointerId: 21, pointerType: "touch", clientX: 180, clientY: 785 });
    fireEvent(ccBtn, new PointerEvent("lostpointercapture", { bubbles: true, pointerId: 21, pointerType: "touch" }));
    fireEvent.pointerMove(island, { pointerId: 21, pointerType: "touch", clientX: 180, clientY: 755 });
    expect(island).toHaveAttribute("data-swipe-up-armed", "true");
    fireEvent.pointerUp(island, { pointerId: 21, pointerType: "touch", clientX: 180, clientY: 755 });
    expect(onToggleStats).toHaveBeenCalledTimes(1);

    // 2. Right capsule swipe-up: child pebble loses implicit touch capture to dockBar
    const dockBar = screen.getByTestId("mobile-dock-bar");
    const pebble = within(dockBar).getByRole("button", { name: "展开快捷栏" });
    fireEvent.pointerDown(pebble, { pointerId: 22, pointerType: "touch", clientX: 340, clientY: 800 });
    fireEvent.pointerMove(pebble, { pointerId: 22, pointerType: "touch", clientX: 340, clientY: 785 });
    fireEvent(pebble, new PointerEvent("lostpointercapture", { bubbles: true, pointerId: 22, pointerType: "touch" }));
    fireEvent.pointerMove(dockBar, { pointerId: 22, pointerType: "touch", clientX: 340, clientY: 755 });
    expect(dockBar).toHaveAttribute("data-swipe-up-armed", "true");
    fireEvent.pointerUp(dockBar, { pointerId: 22, pointerType: "touch", clientX: 340, clientY: 755 });

    const ccDialog = screen.getByRole("dialog", { name: "控制中心" });
    expect(ccDialog).toBeInTheDocument();
    fireEvent.click(within(ccDialog).getByRole("button", { name: "关闭弹窗" }));
    expect(screen.queryByRole("dialog", { name: "控制中心" })).not.toBeInTheDocument();
    await act(async () => { await vi.advanceTimersByTimeAsync(GHOST_CLICK_GUARD_MS); });

    // 3. Expanded dock horizontal swipe on child keyboard button with bubbling lostpointercapture
    fireEvent.click(pebble);
    const keyboardBtn = within(dockBar).getByRole("button", { name: "键盘" });
    fireEvent.pointerDown(keyboardBtn, { pointerId: 23, pointerType: "touch", clientX: 310, clientY: 800 });
    fireEvent.pointerMove(keyboardBtn, { pointerId: 23, pointerType: "touch", clientX: 295, clientY: 800 });
    fireEvent(keyboardBtn, new PointerEvent("lostpointercapture", { bubbles: true, pointerId: 23, pointerType: "touch" }));
    fireEvent.pointerMove(dockBar, { pointerId: 23, pointerType: "touch", clientX: 260, clientY: 800 });
    expect(dockBar).toHaveAttribute("data-swipe-armed", "true");
    fireEvent.pointerUp(dockBar, { pointerId: 23, pointerType: "touch", clientX: 260, clientY: 800 });
    expect(onCycleDisplay).toHaveBeenCalledWith(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(GHOST_CLICK_GUARD_MS); });

    fireEvent.click(within(dockBar).getByRole("button", { name: "收起快捷栏" }));
    const collapsedPebble = within(dockBar).getByRole("button", { name: "展开快捷栏" });

    // 4. Jittered long-press on pebble with bubbling lostpointercapture on bloom
    fireEvent.pointerDown(collapsedPebble, { pointerId: 24, pointerType: "touch", clientX: 340, clientY: 800 });
    fireEvent.pointerMove(collapsedPebble, { pointerId: 24, pointerType: "touch", clientX: 342, clientY: 800 });
    await act(async () => { await vi.advanceTimersByTimeAsync(320); });
    expect(screen.getByTestId("mobile-radial-menu-right")).toBeInTheDocument();
    fireEvent(collapsedPebble, new PointerEvent("lostpointercapture", { bubbles: true, pointerId: 24, pointerType: "touch" }));
    fireEvent.pointerMove(dockBar, { pointerId: 24, pointerType: "touch", clientX: 240, clientY: 800 });
    expect(screen.getByTestId("mobile-radial-item-touch-mode")).toHaveAttribute("data-highlighted", "true");
    fireEvent.pointerUp(dockBar, { pointerId: 24, pointerType: "touch", clientX: 240, clientY: 800 });
    expect(onChangeTouchMode).toHaveBeenCalledWith("touch");
    expect(screen.queryByTestId("mobile-radial-menu-right")).not.toBeInTheDocument();

    // 5. Direct lostpointercapture on island itself (e.target === e.currentTarget) still cancels active gesture
    fireEvent.pointerDown(ccBtn, { pointerId: 25, pointerType: "touch", clientX: 180, clientY: 800 });
    fireEvent.pointerMove(island, { pointerId: 25, pointerType: "touch", clientX: 180, clientY: 755 });
    expect(island).toHaveAttribute("data-swipe-up-armed", "true");
    fireEvent(island, new PointerEvent("lostpointercapture", { bubbles: true, pointerId: 25, pointerType: "touch" }));
    expect(island).not.toHaveAttribute("data-swipe-up-armed");
    fireEvent.pointerUp(island, { pointerId: 25, pointerType: "touch", clientX: 180, clientY: 755 });
    expect(onToggleStats).toHaveBeenCalledTimes(1);
  });

  it("collapses expanded island or dock on outside stage pointerdown without blocking stage input, while ignoring capsule/sheet/overlay pointerdowns and removing listener when collapsed or unmounted", () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const stagePointerDown = vi.fn();
    const onStatsPointerDown = vi.fn();
    const activeOutsideListeners = new Set<EventListenerOrEventListenerObject>();
    const origAdd = document.addEventListener.bind(document);
    const origRemove = document.removeEventListener.bind(document);
    vi.spyOn(document, "addEventListener").mockImplementation((type, listener, options) => {
      if (type === "pointerdown" && options === true && listener) activeOutsideListeners.add(listener);
      return origAdd(type, listener, options);
    });
    vi.spyOn(document, "removeEventListener").mockImplementation((type, listener, options) => {
      if (type === "pointerdown" && options === true && listener) activeOutsideListeners.delete(listener);
      return origRemove(type, listener, options);
    });

    const view = render(
      <AdapterContext.Provider value={adapter}>
        <div className="iwr-viewer">
          <div data-testid="viewer-stage" onPointerDown={stagePointerDown} />
          <div className="iwr-stats" data-testid="viewer-stats" onPointerDown={onStatsPointerDown} />
          <MobileViewerDock {...makeDockProps()} />
        </div>
      </AdapterContext.Provider>,
    );

    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");
    const stage = screen.getByTestId("viewer-stage");
    const stats = screen.getByTestId("viewer-stats");

    expect(island).not.toHaveClass("iwr-island--collapsed");
    expect(activeOutsideListeners.size).toBe(1);

    // Pointerdown inside expanded island does NOT collapse it
    fireEvent.pointerDown(within(island).getByRole("button", { name: "控制中心" }), { pointerId: 1, clientX: 120, clientY: 800 });
    expect(island).not.toHaveClass("iwr-island--collapsed");

    // Pointerdown inside overlay HUD does NOT collapse it
    fireEvent.pointerDown(stats, { pointerId: 2, clientX: 100, clientY: 100 });
    expect(onStatsPointerDown).toHaveBeenCalledTimes(1);
    expect(island).not.toHaveClass("iwr-island--collapsed");

    // Pointerdown inside BottomSheet (control center) suspends listener and does NOT collapse expanded island
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    expect(activeOutsideListeners.size).toBe(0);
    const sheetDialog = screen.getByRole("dialog", { name: "控制中心" });
    fireEvent.pointerDown(sheetDialog, { pointerId: 3, clientX: 200, clientY: 600 });
    expect(island).not.toHaveClass("iwr-island--collapsed");
    fireEvent.click(within(sheetDialog).getByRole("button", { name: "关闭弹窗" }));
    expect(activeOutsideListeners.size).toBe(1);

    // Pointerdown on stage collapses expanded island AND still reaches stage handler (not stopped/prevented)
    const stageEvt = new PointerEvent("pointerdown", { bubbles: true, cancelable: true, pointerId: 4, clientX: 200, clientY: 400 });
    act(() => {
      stage.dispatchEvent(stageEvt);
    });
    expect(island).toHaveClass("iwr-island--collapsed");
    expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");
    expect(stagePointerDown).toHaveBeenCalledTimes(1);
    expect(stageEvt.defaultPrevented).toBe(false);

    // Listener is removed once both capsules are collapsed
    expect(activeOutsideListeners.size).toBe(0);

    // Expand dock -> listener re-attaches; pointerdown inside dock keeps it expanded; pointerdown on stage collapses dock
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    expect(dockBar).not.toHaveClass("iwr-dock-bar--collapsed");
    expect(activeOutsideListeners.size).toBe(1);

    fireEvent.pointerDown(within(dockBar).getByRole("button", { name: "键盘" }), { pointerId: 5, clientX: 280, clientY: 800 });
    expect(dockBar).not.toHaveClass("iwr-dock-bar--collapsed");

    fireEvent.pointerDown(stage, { pointerId: 6, clientX: 200, clientY: 400 });
    expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");
    expect(stagePointerDown).toHaveBeenCalledTimes(2);
    expect(activeOutsideListeners.size).toBe(0);

    // Re-expand island and unmount -> listener is cleaned up on unmount
    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    expect(activeOutsideListeners.size).toBe(1);
    view.unmount();
    expect(activeOutsideListeners.size).toBe(0);
  });
});

function GestureProbe({
  longPressEnabled,
  onHaptic,
  onRadialOpen,
}: {
  readonly longPressEnabled: boolean;
  readonly onHaptic: (kind: HapticFeedbackKind) => void;
  readonly onRadialOpen: () => void;
}) {
  const gesture = useCapsuleGesture({
    side: "left",
    disabled: false,
    radialOpen: false,
    longPressEnabled,
    radialItems: [],
    onHaptic,
    onSwipeUpCommit: vi.fn(),
    onRadialOpen,
    onRadialHoverChange: vi.fn(),
    onRadialClose: vi.fn(),
  });
  return (
    <div
      data-testid="gesture-probe"
      data-charging={gesture.isPressCharging ? "true" : "false"}
      {...gesture.handlers}
    />
  );
}
