import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { DisplayInfo, HapticFeedbackKind, HostInfo, RemoteWindowInfo, ViewerParams } from "@iwr/protocol";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";

const WINDOWS_PHYSICAL: DisplayInfo = {
  id: "disp-phys",
  name: "Primary Monitor",
  width: 2560,
  height: 1440,
  scaleFactor: 1,
  primary: true,
  virtual: false,
};

const WINDOWS_VDD: DisplayInfo = {
  id: "disp-vdd",
  name: "Parsec VDD",
  width: 1080,
  height: 1900,
  scaleFactor: 2,
  primary: false,
  virtual: true,
};

const WINDOWS_VDD_2: DisplayInfo = {
  id: "disp-vdd-2",
  name: "Parsec VDD 2",
  width: 1920,
  height: 1440,
  scaleFactor: 2,
  primary: false,
  virtual: true,
};

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-win-summon",
    addr: "192.168.1.90:21120",
    expectedFingerprint: "a1b2c3d4e5f60708",
    targetName: "Win11-Workstation",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

function buildWindowsVddHostPatch(patch: Partial<HostInfo> = {}): Partial<HostInfo> {
  return {
    platform: "windows",
    displays: [WINDOWS_PHYSICAL, WINDOWS_VDD],
    activeDisplayId: WINDOWS_VDD.id,
    capabilities: {
      virtualDisplay: true,
      virtualDisplayDriver: "vdd",
      privacyCurtain: true,
      windowWorkbench: true,
    },
    ...patch,
  };
}

async function renderWindowsViewer(opts: {
  params?: ViewerParams;
  adapter?: MockAdapter;
  windows?: RemoteWindowInfo[];
  hostPatch?: Partial<HostInfo>;
} = {}) {
  const adapter = opts.adapter ?? createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? buildParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-win-summon" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0];
  if (!peer) {
    throw new Error("Expected FakePeer to be created");
  }
  if (opts.windows) {
    peer.windows = opts.windows;
  }
  act(() => void peer.connect(buildWindowsVddHostPatch(opts.hostPatch)));
  return { adapter, peer, ...utils };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("Windows Snug-Like Virtual Workspace UX", () => {
  it("auto-opens Snug App Console (应用控制台) as Home Launcher on empty Parsec VDD without auto-moving windows or rendering legacy summon card", async () => {
    const { peer } = await renderWindowsViewer({
      windows: [
        { id: "w-code", title: "App.tsx — Code", appName: "Code", minimized: false, onActiveDisplay: false },
        { id: "w-edge", title: "Docs — Edge", appName: "msedge", minimized: false, onActiveDisplay: false },
        { id: "w-term", title: "PowerShell", appName: "WindowsTerminal", minimized: false, onActiveDisplay: false },
        { id: "w-extra", title: "Slack", appName: "Slack", minimized: false, onActiveDisplay: false },
      ],
    });

    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    expect(screen.queryByTestId("virtual-window-summon")).not.toBeInTheDocument();
    expect(await within(dialog).findByText("App.tsx — Code")).toBeInTheDocument();
    expect(within(dialog).getByText("Docs — Edge")).toBeInTheDocument();
    expect(within(dialog).getByText("PowerShell")).toBeInTheDocument();
    expect(within(dialog).getByText("Slack")).toBeInTheDocument();
    expect(peer.windowActions).toEqual([]);
  });

  it("summons and snug-fits an off-screen window on 铺满此屏 tap, fires medium haptic, and drops down to SnugStageBar", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const haptics: HapticFeedbackKind[] = [];
    adapter.triggerHaptic = (kind) => {
      haptics.push(kind);
    };
    const { peer } = await renderWindowsViewer({
      adapter,
      windows: [
        { id: "w-code", title: "App.tsx — Code", appName: "Code", minimized: false, onActiveDisplay: false },
        { id: "w-edge", title: "Docs — Edge", appName: "msedge", minimized: false, onActiveDisplay: false },
      ],
    });

    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    const codeRow = (await within(dialog).findByText("App.tsx — Code")).closest("[data-window-id='w-code']") as HTMLElement;
    fireEvent.click(within(codeRow).getByRole("button", { name: "铺满此屏" }));

    expect(peer.windowActions).toEqual([{ windowId: "w-code", action: "snug-fit" }]);
    expect(haptics).toContain("medium");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument());
    expect(await screen.findByTestId("snug-stage-bar")).toBeInTheDocument();
  });

  it("suppresses auto-home when an un-minimized window is on virtual display, when onActiveDisplay is omitted, or when workbench is unsupported", async () => {
    // 1. Un-minimized window already on virtual display -> Console stays closed, SnugStageBar is shown
    const first = await renderWindowsViewer({
      windows: [
        { id: "w-vdd", title: "VS Code", appName: "Code", minimized: false, onActiveDisplay: true },
        { id: "w-phys", title: "Edge", appName: "msedge", minimized: false, onActiveDisplay: false },
      ],
    });
    await waitFor(() => expect(first.peer.listWindowsCalls).toBeGreaterThanOrEqual(1));
    expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument();
    expect(screen.getByTestId("snug-stage-bar")).toBeInTheDocument();
    cleanup();

    // 2. Legacy host omitting onActiveDisplay -> stays closed
    const legacy = await renderWindowsViewer({
      windows: [{ id: "w-legacy", title: "Legacy Window", appName: "Notepad", minimized: false }],
    });
    await waitFor(() => expect(legacy.peer.listWindowsCalls).toBeGreaterThanOrEqual(1));
    expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument();
    cleanup();

    // 3. macOS / windowWorkbench: false -> never queries or opens
    const macHost = await renderWindowsViewer({
      params: buildParams({ targetPlatform: "macos" }),
      windows: [],
      hostPatch: {
        platform: "macos",
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "companion",
          privacyCurtain: false,
          windowWorkbench: false,
        },
      },
    });
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(macHost.peer.listWindowsCalls).toBe(0);
    expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument();
    cleanup();

    // 4. All virtual-display windows are minimized -> Auto-Home opens
    await renderWindowsViewer({
      windows: [
        { id: "w-min", title: "Minimized App", appName: "Code", minimized: true, onActiveDisplay: true },
        { id: "w-other", title: "Physical App", appName: "msedge", minimized: false, onActiveDisplay: false },
      ],
    });
    expect(await screen.findByRole("dialog", { name: "应用控制台" })).toBeInTheDocument();
  });

  it("shows 当前虚拟屏/主屏与其他窗口 sections, 放回原屏/关闭 actions, and 铺满此屏 on off-screen windows", async () => {
    const { peer } = await renderWindowsViewer({
      windows: [
        { id: "w-vdd-min", title: "Terminal", appName: "WindowsTerminal", minimized: true, onActiveDisplay: true },
        { id: "w-phys", title: "Browser", appName: "msedge", minimized: false, onActiveDisplay: false },
      ],
    });

    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    const vddRow = (await within(dialog).findByText("Terminal")).closest("[data-window-id='w-vdd-min']") as HTMLElement;
    const physRow = within(dialog).getByText("Browser").closest("[data-window-id='w-phys']") as HTMLElement;

    expect(within(dialog).getByText("当前虚拟屏")).toBeInTheDocument();
    expect(within(dialog).getByText("主屏与其他窗口")).toBeInTheDocument();
    expect(within(vddRow).getByText("已最小化")).toBeInTheDocument();
    expect(within(vddRow).getByRole("button", { name: "放回原屏" })).toBeInTheDocument();
    expect(within(vddRow).getByRole("button", { name: "关闭" })).toBeInTheDocument();

    fireEvent.click(within(vddRow).getByRole("button", { name: "放回原屏" }));
    expect(peer.windowActions).toContainEqual({ windowId: "w-vdd-min", action: "restore" });

    fireEvent.click(within(physRow).getByRole("button", { name: "铺满此屏" }));
    expect(peer.windowActions).toContainEqual({ windowId: "w-phys", action: "snug-fit" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument());
  });

  it("dismisses Auto-Home via 查看空桌面 down to SnugStageBar, resets on display switch, and performs 400ms settle recheck", async () => {
    const { peer } = await renderWindowsViewer({
      windows: [{ id: "w-1", title: "Explorer", appName: "explorer", minimized: false, onActiveDisplay: false }],
    });

    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    const callsAfterMount = peer.listWindowsCalls;
    await new Promise((resolve) => setTimeout(resolve, 430));
    expect(peer.listWindowsCalls).toBeGreaterThan(callsAfterMount);

    // Dismiss via 查看空桌面 on disp-vdd -> SnugStageBar becomes accessible
    fireEvent.click(within(dialog).getByTestId("workbench-view-empty-desktop"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument());
    expect(screen.getByTestId("snug-stage-bar")).toBeInTheDocument();

    // Switch to physical display -> console stays closed
    act(() => {
      peer.emit("display-changed", [WINDOWS_PHYSICAL, WINDOWS_VDD], WINDOWS_PHYSICAL.id);
    });
    expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument();

    // Switch back to empty virtual display -> Auto-Home re-opens
    act(() => {
      peer.emit("display-changed", [WINDOWS_PHYSICAL, WINDOWS_VDD], WINDOWS_VDD.id);
    });
    expect(await screen.findByRole("dialog", { name: "应用控制台" })).toBeInTheDocument();

    // Dismiss again, then switch directly to a second virtual display -> opens for new virtual display
    fireEvent.click(screen.getByTestId("workbench-view-empty-desktop"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument());

    act(() => {
      peer.emit("display-changed", [WINDOWS_PHYSICAL, WINDOWS_VDD, WINDOWS_VDD_2], WINDOWS_VDD_2.id);
    });
    expect(await screen.findByRole("dialog", { name: "应用控制台" })).toBeInTheDocument();
  });

  it("shows Win+S empty-PC guidance and refreshes when PC windows appear", async () => {
    const { peer } = await renderWindowsViewer({ windows: [] });

    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    expect(await within(dialog).findByText(/Win\+S/)).toBeInTheDocument();

    const refreshBtn = within(dialog).getByRole("button", { name: "刷新" });
    peer.windows = [
      { id: "w-new", title: "File Explorer", appName: "explorer", minimized: false, onActiveDisplay: false },
    ];
    fireEvent.click(refreshBtn);

    expect(await within(dialog).findByText("File Explorer")).toBeInTheDocument();
  });

  it("ignores out-of-order stale listWindows responses when settle recheck supersedes initial query", async () => {
    vi.useFakeTimers();
    let callIdx = 0;
    let resolveFirst!: (list: RemoteWindowInfo[]) => void;
    let resolveSecond!: (list: RemoteWindowInfo[]) => void;

    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer({
      sessionId: "sess-win-race",
      addr: "192.168.1.99:21120",
      expectedFingerprint: "0011223344556677",
      targetName: "Race-PC",
      targetPlatform: "windows",
      mode: "control",
      virtualDisplay: "phone",
    });

    render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="sess-win-race" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );

    await act(async () => {
      await Promise.resolve();
    });

    const peer = peers[0]!;
    peer.listWindows = vi.fn(() => {
      callIdx += 1;
      if (callIdx === 1) {
        return new Promise<RemoteWindowInfo[]>((r) => {
          resolveFirst = r;
        });
      }
      if (callIdx === 2) {
        return new Promise<RemoteWindowInfo[]>((r) => {
          resolveSecond = r;
        });
      }
      return Promise.resolve([
        { id: "w-fresh", title: "Fresh App", appName: "fresh", minimized: false, onActiveDisplay: false },
      ]);
    });

    act(() => {
      peer.connect();
      peer.emit("display-changed", [WINDOWS_PHYSICAL, WINDOWS_VDD], WINDOWS_VDD.id);
    });

    expect(callIdx).toBe(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(410);
    });
    expect(callIdx).toBe(2);

    // Newer settle query resolves first with newer window list
    await act(async () => {
      resolveSecond([
        { id: "w-fresh", title: "Fresh App", appName: "fresh", minimized: false, onActiveDisplay: false },
      ]);
      await Promise.resolve();
    });
    expect(screen.getByText("Fresh App")).toBeInTheDocument();

    // Older initial query resolves later with stale window -> MUST be ignored
    await act(async () => {
      resolveFirst([
        { id: "w-stale", title: "Stale App", appName: "stale", minimized: false, onActiveDisplay: false },
      ]);
      await Promise.resolve();
    });
    expect(screen.getByText("Fresh App")).toBeInTheDocument();
    expect(screen.queryByText("Stale App")).toBeNull();
  });
});
