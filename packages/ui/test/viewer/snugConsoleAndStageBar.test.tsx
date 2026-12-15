import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { HapticFeedbackKind, HostInfo, RemoteAppInfo, RemoteWindowInfo, ViewerParams } from "@iwr/protocol";
import { SnugStageBar } from "../../src/viewer/SnugStageBar";
import { WorkbenchSheet } from "../../src/viewer/WorkbenchSheet";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeer, createFakePeerFactory } from "../../src/dev/mock-viewer";

afterEach(() => {
  cleanup();
  window.localStorage?.clear?.();
  vi.restoreAllMocks();
});

describe("SnugStageBar", () => {
  it("handles portrait tap, swipe-up, horizontal window-cycle swipe, and screenshot button with haptics", () => {
    const haptics: HapticFeedbackKind[] = [];
    const onTakeScreenshot = vi.fn();
    const onOpenConsole = vi.fn();
    const onCycleWindow = vi.fn();

    render(
      <SnugStageBar
        visible
        portraitMobile
        activeWindowLabel="Code"
        onTakeScreenshot={onTakeScreenshot}
        onOpenConsole={onOpenConsole}
        onCycleWindow={onCycleWindow}
        onHaptic={(k) => haptics.push(k)}
      />,
    );

    const shotBtn = screen.getByTestId("snug-bar-screenshot");
    fireEvent.click(shotBtn);
    expect(onTakeScreenshot).toHaveBeenCalledTimes(1);
    expect(haptics.at(-1)).toBe("light");

    const handle = screen.getByTestId("snug-bar-handle");
    expect(handle).toHaveTextContent("Code");

    // Tap handle -> opens console
    fireEvent.click(handle);
    expect(onOpenConsole).toHaveBeenCalledTimes(1);
    expect(haptics.at(-1)).toBe("medium");

    // Swipe up -> opens console once (without double-firing on following synthetic click)
    fireEvent.pointerDown(handle, { clientX: 180, clientY: 750 });
    fireEvent.pointerUp(handle, { clientX: 182, clientY: 724 });
    fireEvent.click(handle);
    expect(onOpenConsole).toHaveBeenCalledTimes(2);

    // Swipe left -> next window
    fireEvent.pointerDown(handle, { clientX: 200, clientY: 750 });
    fireEvent.pointerUp(handle, { clientX: 150, clientY: 752 });
    fireEvent.click(handle);
    expect(onCycleWindow).toHaveBeenCalledWith(1);
    expect(onOpenConsole).toHaveBeenCalledTimes(2);
    expect(haptics.at(-1)).toBe("rigid");

    // Swipe right -> previous window
    fireEvent.pointerDown(handle, { clientX: 150, clientY: 750 });
    fireEvent.pointerUp(handle, { clientX: 204, clientY: 749 });
    expect(onCycleWindow).toHaveBeenCalledWith(-1);
  });

  it("renders left-edge handle in landscape/desktop and opens console on tap or swipe-right", () => {
    const onOpenConsole = vi.fn();
    render(
      <SnugStageBar
        visible
        portraitMobile={false}
        activeWindowLabel={null}
        onTakeScreenshot={vi.fn()}
        onOpenConsole={onOpenConsole}
        onCycleWindow={vi.fn()}
      />,
    );

    const edge = screen.getByTestId("snug-edge-handle");
    fireEvent.pointerDown(edge, { clientX: 4, clientY: 300 });
    fireEvent.pointerUp(edge, { clientX: 28, clientY: 302 });
    fireEvent.click(edge);
    expect(onOpenConsole).toHaveBeenCalledTimes(1);

    fireEvent.click(edge);
    expect(onOpenConsole).toHaveBeenCalledTimes(2);
  });
});

describe("WorkbenchSheet Snug App Console & Live Resolution Switcher", () => {
  function setupPeerWithApps() {
    const peer = createFakePeer({
      mode: "control",
      target: { addr: "192.168.1.20:21120", expectedFingerprint: "deadbeef12345678", name: "WinPC", platform: "windows" },
      client: { id: "c1", name: "iPhone", platform: "ios" },
    });
    const hostPatch: Partial<HostInfo> = {
      fingerprint: "deadbeef12345678",
      platform: "windows",
      capabilities: {
        virtualDisplay: true,
        virtualDisplayDriver: "vdd",
        privacyCurtain: true,
        windowWorkbench: true,
        appLauncher: true,
      },
      displays: [
        { id: "main", name: "Primary", width: 2560, height: 1440, scaleFactor: 1, primary: true },
        { id: "vdd-1", name: "Parsec VDD", width: 1080, height: 1900, scaleFactor: 2, primary: false, virtual: true },
      ],
      activeDisplayId: "vdd-1",
    };
    const windows: RemoteWindowInfo[] = [
      { id: "w-1", title: "微信", appName: "WeChat", minimized: false, onActiveDisplay: true, canRestore: true },
      { id: "w-2", title: "记事本", appName: "Notepad", minimized: false, onActiveDisplay: false },
    ];
    const apps: RemoteAppInfo[] = [
      { id: "app-wx", name: "微信", source: "start-menu" },
      { id: "app-zd", name: "终端", source: "system" },
      { id: "app-llq", name: "Edge 浏览器", source: "start-menu" },
    ];
    peer.windows = windows;
    peer.setMockApps(apps);
    peer.connect(hostPatch);
    return peer;
  }

  it("supports 运行中 (snug-fit/restore/close), 全部应用 (listApps/launchApp/pinning), Pinyin search, and live resolution chip", async () => {
    const peer = setupPeerWithApps();
    const onWindowSummoned = vi.fn();
    const onClose = vi.fn();
    const onConfigure = vi.fn();

    render(
      <WorkbenchSheet
        open
        peer={peer}
        isVirtualDisplay
        activeDisplay={peer.hostInfo!.displays[1]}
        virtualDisplayPreset="phone"
        virtualDisplayClarity="readable"
        onConfigureVirtualDisplay={onConfigure}
        onWindowSummoned={onWindowSummoned}
        onClose={onClose}
      />,
    );

    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    expect(await within(dialog).findByText("微信")).toBeInTheDocument();

    // Resolution chip toggles inline quick controls
    const resChip = within(dialog).getByTestId("workbench-res-chip");
    expect(resChip).toHaveTextContent("1080×1900 · 舒适");
    fireEvent.click(resChip);
    fireEvent.click(within(dialog).getByRole("button", { name: "原生超清" }));
    expect(onConfigure).toHaveBeenCalledWith("phone", "sharpest", undefined);

    // Close window action
    const wxRow = within(dialog).getByText("微信").closest("[data-window-id='w-1']") as HTMLElement;
    fireEvent.click(within(wxRow).getByRole("button", { name: "关闭" }));
    expect(peer.windowActions).toContainEqual({ windowId: "w-1", action: "close" });

    // Switch to 全部应用 tab -> pin 终端 -> launch 终端
    fireEvent.click(within(dialog).getByTestId("workbench-tab-apps"));
    expect(await within(dialog).findByTestId("workbench-app-grid")).toBeInTheDocument();
    expect(peer.listAppsCalls).toBeGreaterThanOrEqual(1);

    fireEvent.click(within(dialog).getByTestId("app-pin-app-zd"));
    expect(within(dialog).getByText("常用置顶")).toBeInTheDocument();

    // Pinyin search filters both Running Windows and Installed Apps simultaneously!
    const search = within(dialog).getByTestId("workbench-search");
    fireEvent.change(search, { target: { value: "jsb" } });
    expect(within(dialog).getByText("记事本")).toBeInTheDocument();
    expect(within(dialog).queryByText("Edge 浏览器")).not.toBeInTheDocument();

    fireEvent.change(search, { target: { value: "zd" } });
    expect(within(dialog).getByText("终端")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "终端" }));
    await waitFor(() => expect(peer.launchedApps).toEqual(["app-zd"]));
    expect(onWindowSummoned).toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
  });

  it("switches virtual display preset & clarity live inside MobileViewerDock Control Center", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { factory, peers } = createFakePeerFactory();
    const params: ViewerParams = {
      sessionId: "s-vd-live",
      addr: "192.168.1.90:21120",
      expectedFingerprint: "a1b2c3d4e5f60708",
      targetName: "Win11",
      targetPlatform: "windows",
      mode: "control",
      virtualDisplay: "auto",
    };
    await adapter.openViewer(params);
    render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-vd-live" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );
    await waitFor(() => expect(peers.length).toBe(1));
    const peer = peers[0]!;
    peer.windows = [{ id: "w1", title: "Editor", appName: "Code", minimized: false, onActiveDisplay: true }];
    act(() =>
      void peer.connect({
        platform: "windows",
        displays: [
          { id: "main", name: "Primary", width: 2560, height: 1440, scaleFactor: 1, primary: true },
          { id: "vdd-1", name: "Parsec VDD", width: 1080, height: 1900, scaleFactor: 2, primary: false, virtual: true },
        ],
        activeDisplayId: "vdd-1",
        capabilities: {
          virtualDisplay: true,
          virtualDisplayDriver: "vdd",
          privacyCurtain: true,
          windowWorkbench: true,
        },
      }),
    );

    const island = screen.getByTestId("mobile-dynamic-island");
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });

    // Switch preset to tablet & clarity to sharpest live -> emits action: "resize"
    fireEvent.click(within(sheet).getByTestId("vd-preset-tablet"));
    expect(peer.virtualDisplayRequests.at(-1)).toEqual({
      action: "resize",
      preset: "tablet",
      clarity: "readable",
      width: 1920,
      height: 1440,
      scaleFactor: 2,
    });

    fireEvent.click(within(sheet).getByRole("button", { name: "原生超清" }));
    expect(peer.virtualDisplayRequests.at(-1)).toEqual({
      action: "resize",
      preset: "tablet",
      clarity: "sharpest",
      width: 2360,
      height: 1640,
      scaleFactor: 2,
    });
  });

  it("ensures safe-area portrait virtual display on Windows MttVDD even when a persistent 1920x1080 virtual display already exists", async () => {
    const prevW = window.innerWidth;
    const prevH = window.innerHeight;
    const prevDpr = window.devicePixelRatio;
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 3 });

    try {
      const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const { factory, peers } = createFakePeerFactory();
      await adapter.openViewer({
        sessionId: "s-mttvdd",
        addr: "192.168.1.90:21120",
        expectedFingerprint: "a1b2c3d4e5f60708",
        targetName: "Win11-MttVDD",
        targetPlatform: "windows",
        mode: "control",
      });
      render(
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>
            <ViewerPage sessionId="s-mttvdd" />
          </PeerFactoryContext.Provider>
        </AdapterContext.Provider>,
      );
      await waitFor(() => expect(peers.length).toBe(1));
      const peer = peers[0]!;
      act(() =>
        void peer.connect({
          platform: "windows",
          displays: [
            { id: "1", name: "Primary", width: 1920, height: 1080, scaleFactor: 1, primary: true, virtual: false },
            { id: "2", name: "MttVDD", width: 1920, height: 1080, scaleFactor: 1, primary: false, virtual: true },
          ],
          activeDisplayId: "1",
          capabilities: {
            virtualDisplay: true,
            virtualDisplayDriver: "vdd",
            privacyCurtain: true,
            windowWorkbench: true,
          },
        }),
      );

      const island = screen.getByTestId("mobile-dynamic-island");
      fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
      const sheet = await screen.findByRole("dialog", { name: "控制中心" });
      fireEvent.click(within(sheet).getByRole("button", { name: /虚拟屏/ }));

      expect(peer.selectedDisplays).not.toContain("2");
      const req = peer.virtualDisplayRequests.at(-1);
      expect(req).toBeDefined();
      expect(req?.action).toBe("ensure");
      expect(req?.preset).toBe("auto");
      expect(req?.clarity).toBe("readable");
      expect(req?.width).toBe(1080);
      expect(req?.height).toBeGreaterThan(1080);
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: prevW });
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: prevH });
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: prevDpr });
    }
  });
});
