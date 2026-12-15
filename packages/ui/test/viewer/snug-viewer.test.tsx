import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fromBase64, toBase64, type ViewerParams } from "@iwr/protocol";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-snug",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Studio-Workstation",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function renderSnugViewer(opts: {
  params?: ViewerParams;
  adapter?: MockAdapter;
  hostPatch?: Parameters<FakePeer["connect"]>[0];
} = {}) {
  const adapter = opts.adapter ?? createMockAdapter();
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? buildParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-snug" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0]!;
  act(() => void peer.connect(opts.hostPatch));
  return { adapter, peer, peers, ...utils };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("Snug Viewer orchestration, MobileViewerDock, Workbench, Screenshot & CSS scoping", () => {
  it("ensures virtual display matching viewport on connect (with privacy curtain), updates <canvas> on rotated frame, and sends debounced resize", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const releaseWakeLock = vi.fn(async () => {});
    const requestWakeLock = vi.fn(async (_type: "screen") => ({ release: releaseWakeLock }));
    Object.defineProperty(navigator, "wakeLock", {
      configurable: true,
      writable: true,
      value: { request: requestWakeLock },
    });

    const adapter = createMockAdapter({ kind: "mobile", platform: "android", canHost: false });
    const { peer, unmount } = await renderSnugViewer({
      adapter,
      params: buildParams({ virtualDisplay: "auto", privacy: true }),
    });

    await waitFor(() =>
      expect(peer.virtualDisplayRequests).toContainEqual({
        action: "ensure",
        preset: "auto",
        clarity: "readable",
        width: 1080,
        height: 1842,
        scaleFactor: 2,
      }),
    );
    expect(peer.privacyCurtainCalls).toEqual([true]);
    expect(requestWakeLock).toHaveBeenCalledWith("screen");

    const stage = screen.getByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 393,
      bottom: 852,
      width: 393,
      height: 852,
      toJSON: () => ({}),
    });

    const canvas = screen.getByTestId("remote-canvas") as HTMLCanvasElement;
    const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    vi.spyOn(canvas, "getContext").mockReturnValue({
      imageSmoothingEnabled: false,
      drawImage: vi.fn(),
    } as unknown as CanvasRenderingContext2D);
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
      .fn()
      .mockResolvedValueOnce({ width: 786, height: 1704, close: vi.fn() })
      .mockResolvedValueOnce({ width: 1704, height: 786, close: vi.fn() });
    try {
    const stageCanvasWrap = stage.querySelector(".iwr-stage__canvas") as HTMLElement;
    await act(async () => {
      peer.emit("frame", {
        codec: "jpeg",
        seq: 1,
        width: 786,
        height: 1704,
        timestampMs: 10,
        bytes: new Uint8Array([0xff, 0xd8]),
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(canvas.width).toBe(786);
    expect(canvas.height).toBe(1704);
    expect(screen.getByTestId("viewer-root")).toHaveAttribute("data-stream-size", "786x1704");

    // Pinch-zoom in on the portrait virtual display (distance 100 -> 200 => scale 2)
    fireEvent.touchStart(stage, {
      changedTouches: [
        { identifier: 1, clientX: 150, clientY: 400 },
        { identifier: 2, clientX: 250, clientY: 400 },
      ],
    });
    fireEvent.touchMove(stage, {
      changedTouches: [
        { identifier: 1, clientX: 100, clientY: 400 },
        { identifier: 2, clientX: 300, clientY: 400 },
      ],
    });
    fireEvent.touchEnd(stage, {
      changedTouches: [
        { identifier: 1, clientX: 100, clientY: 400 },
        { identifier: 2, clientX: 300, clientY: 400 },
      ],
    });
    expect(stageCanvasWrap.style.transform).toContain("scale(2)");

    // Accidental viewport rotation without user toggle stays locked in portrait on phone
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 852,
      bottom: 393,
      width: 852,
      height: 393,
      toJSON: () => ({}),
    });
    vi.useFakeTimers();
    act(() => {
      window.innerWidth = 852;
      window.innerHeight = 393;
      window.dispatchEvent(new Event("orientationchange"));
      window.dispatchEvent(new Event("resize"));
      vi.advanceTimersByTime(200);
    });
    expect(peer.virtualDisplayRequests.filter((r) => r.action === "resize")).toHaveLength(0);

    // User-initiated rotate toggle unlocks landscape and sends debounced resize
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByTestId("mobile-dock-rotate"));
    expect(peer.virtualDisplayRequests.filter((r) => r.action === "resize")).toHaveLength(0);

    act(() => {
      vi.advanceTimersByTime(200);
    });

    expect(peer.virtualDisplayRequests).toContainEqual({
      action: "resize",
      preset: "auto",
      clarity: "readable",
      width: 2538,
      height: 1080,
      scaleFactor: 2,
    });

    await act(async () => {
      peer.emit("frame", {
        codec: "jpeg",
        seq: 2,
        width: 1704,
        height: 786,
        timestampMs: 26,
        bytes: new Uint8Array([0xff, 0xd8]),
      });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(canvas.width).toBe(1704);
    expect(canvas.height).toBe(786);
    expect(screen.getByTestId("viewer-root")).toHaveAttribute("data-stream-size", "1704x786");
    expect(stageCanvasWrap.style.transform).toBe("");

    vi.useRealTimers();
    unmount();
    await waitFor(() => expect(releaseWakeLock).toHaveBeenCalledTimes(1));
    } finally {
      if (origCreateImageBitmap !== undefined) {
        (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
      } else {
        delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
      }
    }
  });

  it("opens 应用工作台, lists remote windows via peer.listWindows(), and dispatches maximize / left-half / right-half actions", async () => {
    const { peer } = await renderSnugViewer();
    peer.windows = [
      { id: "win-code", title: "iwRemote — Visual Studio Code", appName: "Code", minimized: false },
      { id: "win-term", title: "Windows PowerShell", appName: "WindowsTerminal", minimized: true },
    ];

    fireEvent.click(screen.getByRole("button", { name: "应用工作台" }));
    await waitFor(() => expect(peer.listWindowsCalls).toBe(1));

    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    expect(await within(dialog).findByText("iwRemote — Visual Studio Code")).toBeInTheDocument();
    expect(within(dialog).getByText("Windows PowerShell")).toBeInTheDocument();

    const codeRow = within(dialog).getByText("iwRemote — Visual Studio Code").closest("[data-window-id='win-code']") as HTMLElement;
    fireEvent.click(within(codeRow).getByRole("button", { name: "最大化" }));
    fireEvent.click(within(codeRow).getByRole("button", { name: "左半" }));

    const termRow = within(dialog).getByText("Windows PowerShell").closest("[data-window-id='win-term']") as HTMLElement;
    fireEvent.click(within(termRow).getByRole("button", { name: "右半" }));

    expect(peer.windowActions).toEqual([
      { windowId: "win-code", action: "maximize" },
      { windowId: "win-code", action: "left-half" },
      { windowId: "win-term", action: "right-half" },
    ]);
  });

  it("captures lossless screenshot via peer.captureScreenshot() and writes decoded PNG bytes to adapter.createDownloadSink", async () => {
    const pngBytes = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3, 4]);
    const { adapter, peer } = await renderSnugViewer();
    peer.screenshotResult = {
      dataB64: toBase64(pngBytes),
      width: 1920,
      height: 1080,
    };

    fireEvent.click(screen.getByRole("button", { name: "无损截图" }));
    await waitFor(() => expect(peer.captureScreenshotCalls).toBe(1));
    await waitFor(() => expect(adapter.mock.sinks).toHaveLength(1));

    const sink = adapter.mock.sinks[0]!;
    await waitFor(() => expect(Array.from(sink.result())).toEqual(Array.from(pngBytes)));
    expect(fromBase64(peer.screenshotResult.dataB64)).toEqual(pngBytes);
  });

  it("renders MobileViewerDock on mobile with Dynamic Island, Control Center sheet, full ARIA labels, and zero overflow at 375x812", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 375 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 812 });

    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer, container } = await renderSnugViewer({ adapter });

    const root = container.querySelector(".iwr-viewer") as HTMLElement;
    expect(root.scrollWidth).toBeLessThanOrEqual(375);
    expect(screen.getByTestId("mobile-dynamic-island")).toBeInTheDocument();
    expect(screen.getByTestId("mobile-dock-bar")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });

    expect(within(sheet).getByRole("group", { name: "画质" })).toBeInTheDocument();
    expect(within(sheet).getByTestId("cc-switch-display")).toBeInTheDocument();
    expect(within(sheet).getByTestId("cc-display-count")).toHaveTextContent("1/2");
    expect(within(screen.getByTestId("mobile-dynamic-island")).getByTestId("island-screen-index")).toHaveTextContent("1/2");
    expect(within(sheet).queryByLabelText("显示器")).not.toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "切换屏幕" })).toBeInTheDocument();
    expect(within(sheet).getByTestId("cc-audio-mute")).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "快捷键" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "键盘" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "文件传输" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "应用工作台" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "无损截图" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "隐私屏" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "虚拟屏" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "断开" })).toBeInTheDocument();

    // Dock bar keeps at most 5 quick buttons + collapse toggle (no 应用工作台 / 无损截图 in dock bar)
    const dockBar = screen.getByTestId("mobile-dock-bar");
    expect(dockBar.querySelectorAll(".iwr-dock-bar__items .iwr-dock-bar__btn").length).toBeLessThanOrEqual(5);
    expect(within(dockBar).queryByRole("button", { name: "应用工作台" })).not.toBeInTheDocument();
    expect(within(dockBar).queryByRole("button", { name: "无损截图" })).not.toBeInTheDocument();

    fireEvent.click(within(sheet).getByRole("button", { name: "隐私屏" }));
    expect(peer.privacyCurtainCalls).toEqual([true]);
  });

  it("SoftKeyboardBar sends macro chords (Cmd on macOS, Ctrl on Windows) and locks modifiers on double-tap", async () => {
    const { peer } = await renderSnugViewer({
      hostPatch: { platform: "macos" },
    });

    fireEvent.click(screen.getByRole("button", { name: "键盘" }));
    const bar = await screen.findByTestId("viewer-keybar");

    fireEvent.click(within(bar).getByRole("button", { name: "复制" }));
    expect(peer.inputs).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "KeyC" },
      { t: "ku", code: "KeyC" },
      { t: "ku", code: "MetaLeft" },
    ]);

    peer.inputs.length = 0;
    const shiftBtn = within(bar).getByRole("button", { name: "Shift" });
    fireEvent.click(shiftBtn);
    fireEvent.click(shiftBtn);
    expect(shiftBtn).toHaveAttribute("data-locked", "true");
    expect(peer.inputs).toEqual([{ t: "kd", code: "ShiftLeft" }]);

    fireEvent.click(within(bar).getByRole("button", { name: "→" }));
    fireEvent.click(within(bar).getByRole("button", { name: "→" }));
    expect(peer.inputs).toEqual([
      { t: "kd", code: "ShiftLeft" },
      { t: "kd", code: "ArrowRight" },
      { t: "ku", code: "ArrowRight" },
      { t: "kd", code: "ArrowRight" },
      { t: "ku", code: "ArrowRight" },
    ]);

    fireEvent.click(shiftBtn);
    expect(shiftBtn).not.toHaveAttribute("data-locked", "true");
    expect(peer.inputs.at(-1)).toEqual({ t: "ku", code: "ShiftLeft" });
  });

  it("scopes every selector in viewer.css under .iwr-viewer with zero unscoped .iwr-card, .iwr-btn, or .iwr-input rules", () => {
    const css = readFileSync(resolve(__dirname, "../../src/viewer/viewer.css"), "utf8");
    const withoutComments = css.replace(/\/\*[\s\S]*?\*\//g, "");
    const withoutKeyframes = withoutComments.replace(/@keyframes\s+[\w-]+\s*\{(?:[^{}]*\{[^{}]*\})*[^{}]*\}/g, "");
    const flattened = withoutKeyframes.replace(/@media[^{]+\{([\s\S]*?)\}\s*(?=@|\.|\/|$)/g, "$1");

    const selectorBlocks = [...flattened.matchAll(/([^{}@]+)\{[^{}]*\}/g)].map((m) => m[1]!.trim()).filter(Boolean);
    expect(selectorBlocks.length).toBeGreaterThan(10);

    for (const rawBlock of selectorBlocks) {
      const selectors = rawBlock.split(",").map((s) => s.trim()).filter(Boolean);
      for (const sel of selectors) {
        expect(sel.startsWith(".iwr-viewer")).toBe(true);
        expect(/^\.iwr-(?:card|btn|input|field)\b/.test(sel)).toBe(false);
      }
    }
  });

  it("locks expanded mobile-dynamic-island movement on drag and maintains mutual collapse with mobile-dock-bar", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });

    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderSnugViewer({ adapter });

    const island = screen.getByTestId("mobile-dynamic-island");
    const ccBtn = within(island).getByRole("button", { name: "控制中心" });
    const hangupBtn = within(island).getByRole("button", { name: "断开" });

    fireEvent.pointerDown(ccBtn, { pointerId: 1, clientX: 196, clientY: 810 });
    fireEvent.pointerMove(ccBtn, { pointerId: 1, clientX: 236, clientY: 795 });
    fireEvent.pointerUp(ccBtn, { pointerId: 1, clientX: 236, clientY: 795 });

    expect(island.style.transform).toBe("");
    expect(screen.queryByRole("dialog", { name: "控制中心" })).not.toBeInTheDocument();

    fireEvent.pointerDown(hangupBtn, { pointerId: 2, clientX: 236, clientY: 810 });
    fireEvent.pointerMove(hangupBtn, { pointerId: 2, clientX: 270, clientY: 810 });
    fireEvent.pointerUp(hangupBtn, { pointerId: 2, clientX: 270, clientY: 810 });

    expect(peer.closedWith).toBeNull();
    expect(adapter.mock.closeViewerCalls).toBe(0);

    // Expanding right dock bar always collapses left island symmetrically
    const dockBar = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    expect(dockBar).not.toHaveClass("iwr-dock-bar--collapsed");
    expect(island).toHaveClass("iwr-island--collapsed");

    fireEvent.click(ccBtn);
    expect(await screen.findByRole("dialog", { name: "控制中心" })).toBeInTheDocument();
  });

  it("clears virtual display active state and stops rotation resize calls on virtual_display_unavailable notice or physical display selection", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });

    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderSnugViewer({
      adapter,
      params: buildParams({ virtualDisplay: "auto" }),
    });

    const dockBar = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    const vdBtn = within(dockBar).getByRole("button", { name: "虚拟屏" });
    await waitFor(() => expect(vdBtn).toHaveAttribute("aria-pressed", "true"));
    expect(peer.virtualDisplayRequests).toHaveLength(1);

    act(() => {
      peer.emit("notice", {
        level: "warn",
        code: "virtual_display_unavailable",
        text: "Unavailable",
      });
    });

    await waitFor(() => expect(vdBtn).toHaveAttribute("aria-pressed", "false"));

    vi.useFakeTimers();
    act(() => {
      window.innerWidth = 852;
      window.innerHeight = 393;
      window.dispatchEvent(new Event("orientationchange"));
      window.dispatchEvent(new Event("resize"));
      vi.advanceTimersByTime(250);
    });
    expect(peer.virtualDisplayRequests.filter((r) => r.action === "resize")).toHaveLength(0);
    vi.useRealTimers();
  });

  it("cooperates with macOS Snug companion on mobile: keeps inertial scroll default, reports viewport, selects Snug display, renders Snug pill & Control Center card, and allows manual direct touch", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const adapter = createMockAdapter({ kind: "mobile", platform: "android", canHost: false });
    const { peer } = await renderSnugViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos", virtualDisplay: "auto" }),
      hostPatch: {
        platform: "macos",
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "companion",
          privacyCurtain: true,
          windowWorkbench: true,
          snugCompanion: true,
        },
        displays: [
          { id: "main", name: "Built-in Retina", width: 2560, height: 1600, scaleFactor: 2, primary: true },
          { id: "snug-1", name: "Snug Virtual Display", width: 1179, height: 2556, scaleFactor: 3, primary: false, virtual: true },
        ],
        activeDisplayId: "main",
      },
    });

    // Always reports viewport on connect and sends configureVirtualDisplay({ action: "ensure" }) without locking user_selected_display via selectDisplay
    await waitFor(() =>
      expect(peer.viewports).toContainEqual({ width: 393, height: 852, scaleFactor: 2 }),
    );
    expect(peer.virtualDisplayRequests).toEqual([
      {
        action: "ensure",
        preset: "auto",
        clarity: "readable",
        width: 1080,
        height: 1926,
        scaleFactor: 2,
      },
    ]);
    expect(peer.selectedDisplays).toEqual([]);
    // Mobile direct-touch modes ("inertial" / "touch") enable cursorShape so no mouse arrow is baked onto Snug screen
    expect(peer.opts.enableCursorShape).toBe(true);
    expect(peer.cursorShapeEnabledCalls.at(-1)).toBe(true);

    // Dynamic Island shows "直连" and screen index "1/2" without cluttered Snug badge/pill
    const island = screen.getByTestId("mobile-dynamic-island");
    expect(within(island).getByText("直连")).toBeInTheDocument();
    expect(within(island).queryByText("Snug")).not.toBeInTheDocument();
    expect(within(island).queryByTestId("mobile-snug-pill")).not.toBeInTheDocument();
    expect(within(island).getByTestId("island-screen-index")).toHaveTextContent("1/2");

    // On connect with virtualDisplay: "auto", Snug virtual display is already active; 1-tap 虚拟屏 toggles OFF (back to physical) and ON (Snug)
    const dockBar = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    const dockVddBtn = within(dockBar).getByRole("button", { name: "虚拟屏" });
    await waitFor(() => expect(dockVddBtn).toHaveAttribute("aria-pressed", "true"));
    fireEvent.click(dockVddBtn);
    expect(peer.selectedDisplays.at(-1)).toBe("main");
    await waitFor(() => expect(dockVddBtn).toHaveAttribute("aria-pressed", "false"));
    fireEvent.click(dockVddBtn);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-1");
    await waitFor(() => expect(dockVddBtn).toHaveAttribute("aria-pressed", "true"));

    // Persisted default and active session both stay on inertial scroll ("inertial") on Snug
    expect((await adapter.getSettings()).viewer.touchMode).toBe("inertial");
    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    const touchSelect = within(sheet).getByLabelText("触控模式", { selector: "select" }) as HTMLSelectElement;
    expect(touchSelect.value).toBe("inertial");
    fireEvent.change(touchSelect, { target: { value: "touchpad" } });
    await waitFor(() => expect(peer.cursorShapeEnabledCalls.at(-1)).toBe(false));
    fireEvent.change(touchSelect, { target: { value: "inertial" } });
    await waitFor(() => expect(peer.cursorShapeEnabledCalls.at(-1)).toBe(true));

    // Control Center omits mobile-snug-card and display list chips; exposes 切换屏幕 & 虚拟屏 tiles
    expect(within(sheet).queryByTestId("mobile-snug-card")).not.toBeInTheDocument();
    expect(within(sheet).queryByText("Snug Virtual Display")).not.toBeInTheDocument();
    expect(within(sheet).getByTestId("cc-switch-display")).toBeInTheDocument();
    expect(within(sheet).getByTestId("cc-virtual-display")).toHaveAttribute("aria-pressed", "true");

    // macOS shortcut labels rendered in Control Center without duplicate ⌘⌥Esc
    fireEvent.click(within(sheet).getByRole("button", { name: "快捷键" }));
    expect(within(sheet).getByRole("button", { name: "聚焦搜索 (⌘Space)" })).toBeInTheDocument();
    expect(within(sheet).getByRole("button", { name: "强制退出 (⌘⌥Esc)" })).toBeInTheDocument();
    expect(within(sheet).queryByRole("button", { name: "强制退出应用 (⌘⌥Esc)" })).not.toBeInTheDocument();

    const stage = screen.getByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 393,
      bottom: 852,
      width: 393,
      height: 852,
      toJSON: () => ({}),
    });
    act(() => {
      peer.emit("frame", {
        codec: "jpeg",
        seq: 1,
        width: 393,
        height: 852,
        timestampMs: 10,
        bytes: new Uint8Array([0xff, 0xd8]),
      });
    });

    // Default inertial mode ("inertial") emits smooth scroll wheel events on 1-finger swipe
    peer.inputs.length = 0;
    fireEvent.touchStart(stage, { changedTouches: [{ identifier: 1, clientX: 100, clientY: 200 }] });
    fireEvent.touchMove(stage, { changedTouches: [{ identifier: 1, clientX: 100, clientY: 280 }] });
    fireEvent.touchEnd(stage, { changedTouches: [{ identifier: 1, clientX: 100, clientY: 280 }] });
    expect(peer.inputs.some((e) => e.t === "wh")).toBe(true);

    // User can manually switch to 1:1 Direct Touch ("touch") in Control Center
    fireEvent.change(within(sheet).getByLabelText("触控模式", { selector: "select" }), { target: { value: "touch" } });
    peer.inputs.length = 0;
    fireEvent.touchStart(stage, { changedTouches: [{ identifier: 2, clientX: 100, clientY: 200 }] });
    fireEvent.touchMove(stage, { changedTouches: [{ identifier: 2, clientX: 100, clientY: 320 }] });
    fireEvent.touchEnd(stage, { changedTouches: [{ identifier: 2, clientX: 100, clientY: 320 }] });
    expect(peer.inputs.map((e) => e.t)).toEqual(["mm", "md", "mm", "mu"]);

    // Debounced resize reports updated viewport and skips identical duplicate reports
    vi.useFakeTimers();
    const beforeResizeCount = peer.viewports.length;
    act(() => {
      window.dispatchEvent(new Event("resize"));
      vi.advanceTimersByTime(200);
    });
    expect(peer.viewports).toHaveLength(beforeResizeCount);

    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 852,
      bottom: 393,
      width: 852,
      height: 393,
      toJSON: () => ({}),
    });
    act(() => {
      window.innerWidth = 852;
      window.innerHeight = 393;
      window.dispatchEvent(new Event("orientationchange"));
      vi.advanceTimersByTime(200);
    });
    expect(peer.viewports.at(-1)).toEqual({ width: 852, height: 393, scaleFactor: 2 });
    vi.useRealTimers();
  });

  it("renders '直连' (not 'Snug'), inertial touch mode, and Windows shortcuts on mobile connected to a Windows host", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderSnugViewer({
      adapter,
      params: buildParams({ targetPlatform: "windows" }),
      hostPatch: {
        platform: "windows",
        capabilities: {
          virtualDisplay: true,
          virtualDisplayDriver: "vdd",
          privacyCurtain: true,
          windowWorkbench: true,
          snugCompanion: false,
        },
      },
    });

    await waitFor(() =>
      expect(peer.viewports).toContainEqual({ width: 393, height: 852, scaleFactor: 2 }),
    );

    const island = screen.getByTestId("mobile-dynamic-island");
    expect(within(island).getByText("直连")).toBeInTheDocument();
    expect(within(island).queryByText("Snug")).not.toBeInTheDocument();

    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    expect((within(sheet).getByLabelText("触控模式", { selector: "select" }) as HTMLSelectElement).value).toBe("inertial");

    fireEvent.click(within(sheet).getByRole("button", { name: "快捷键" }));
    expect(within(sheet).getByRole("button", { name: "任务管理器" })).toBeInTheDocument();
    expect(within(sheet).queryByRole("button", { name: "聚焦搜索 (⌘Space)" })).not.toBeInTheDocument();
  });

  it("keeps mobile touchMode as 'inertial' when a virtual display is active", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    await renderSnugViewer({
      adapter,
      params: buildParams({ targetPlatform: "windows", virtualDisplay: "auto" }),
      hostPatch: {
        platform: "windows",
        capabilities: {
          virtualDisplay: true,
          virtualDisplayDriver: "vdd",
          privacyCurtain: true,
          windowWorkbench: true,
          snugCompanion: false,
        },
        displays: [
          { id: "win-1", name: "Primary", width: 1920, height: 1080, scaleFactor: 1, primary: true },
          { id: "vdd-1", name: "Parsec VDD", width: 1080, height: 1842, scaleFactor: 2, primary: false, virtual: true },
        ],
        activeDisplayId: "vdd-1",
      },
    });

    const island = screen.getByTestId("mobile-dynamic-island");
    await waitFor(() => expect(within(island).getByText("虚拟屏")).toBeInTheDocument());
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    expect((within(sheet).getByLabelText("触控模式", { selector: "select" }) as HTMLSelectElement).value).toBe("inertial");
  });

  it("renders macOS shortcut labels and Snug virtual screen entry in desktop ViewerToolbar when host platform is macos", async () => {
    const { peer } = await renderSnugViewer({
      params: buildParams({ targetPlatform: "macos" }),
      hostPatch: {
        platform: "macos",
        displays: [
          { id: "main", name: "Built-in Retina", width: 2560, height: 1600, scaleFactor: 2, primary: true },
          { id: "snug-1", name: "Snug Display", width: 1179, height: 2556, scaleFactor: 2, primary: false, virtual: true },
        ],
        activeDisplayId: "main",
      },
    });

    fireEvent.click(screen.getByRole("button", { name: "快捷键" }));
    const spotlight = screen.getByRole("menuitem", { name: "聚焦搜索 (⌘Space)" });
    expect(screen.getByRole("menuitem", { name: "强制退出 (⌘⌥Esc)" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "强制退出应用 (⌘⌥Esc)" })).not.toBeInTheDocument();
    fireEvent.click(spotlight);
    expect(peer.specials).toEqual(["win"]);

    fireEvent.click(screen.getByRole("button", { name: "虚拟屏" }));
    expect(peer.selectedDisplays).toContain("snug-1");

    const switchBtn = screen.getByRole("button", { name: "切换屏幕" });
    expect(switchBtn).toHaveTextContent("1/2");
    fireEvent.click(switchBtn);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-1");
  });

  it("updates Dynamic Island Snug badge & pill on mid-session Snug hot-plug while keeping inertial touchMode", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { factory, peers } = createFakePeerFactory();
    const macParams = buildParams({ sessionId: "s-mac-hotplug", targetPlatform: "macos", targetName: "Mac-Mini" });
    const winParams = buildParams({ sessionId: "s-win-next", targetPlatform: "windows", targetName: "Win-PC" });
    await adapter.openViewer(macParams);
    await adapter.openViewer(winParams);

    const { rerender } = render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-mac-hotplug" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );

    await waitFor(() => expect(peers.length).toBe(1));
    const macPeer = peers[0]!;
    act(() => {
      void macPeer.connect({
        platform: "macos",
        displays: [
          { id: "cg-1", name: "Built-in Display", width: 2560, height: 1600, scaleFactor: 2, primary: true },
        ],
        activeDisplayId: "cg-1",
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "none",
          privacyCurtain: false,
          windowWorkbench: false,
          snugCompanion: false,
        },
      });
    });

    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    const dockVddBtn = within(dockBar).getByRole("button", { name: "虚拟屏" });
    expect(within(island).queryByText("Snug")).not.toBeInTheDocument();
    expect(within(island).queryByTestId("mobile-snug-pill")).not.toBeInTheDocument();
    expect(within(island).queryByTestId("island-screen-index")).not.toBeInTheDocument();
    expect(dockVddBtn).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(dockVddBtn);
    expect(macPeer.virtualDisplayRequests.at(-1)).toMatchObject({ action: "ensure", preset: "auto" });

    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    let sheet = await screen.findByRole("dialog", { name: "控制中心" });
    expect((within(sheet).getByLabelText("触控模式", { selector: "select" }) as HTMLSelectElement).value).toBe("inertial");

    // Hot-plug Snug virtual display mid-session -> 虚拟屏 tag & 2/2 index appear while touchMode stays inertial
    act(() => {
      macPeer.emit(
        "display-changed",
        [
          { id: "cg-1", name: "Built-in Display", width: 2560, height: 1600, scaleFactor: 2, primary: true },
          { id: "cg-42", name: "Snug", width: 393, height: 852, scaleFactor: 2, primary: false, virtual: true },
        ],
        "cg-42",
      );
    });

    await waitFor(() => expect(within(island).getByText("虚拟屏")).toBeInTheDocument());
    expect(within(island).getByTestId("island-screen-index")).toHaveTextContent("2/2");
    expect(dockVddBtn).toHaveAttribute("aria-pressed", "true");
    expect((within(sheet).getByLabelText("触控模式", { selector: "select" }) as HTMLSelectElement).value).toBe("inertial");

    // Tapping active 虚拟屏 dock button with Snug active switches back to physical display
    fireEvent.click(dockVddBtn);
    expect(macPeer.selectedDisplays).toContain("cg-1");

    // Switch the same ViewerPage instance to a Windows non-Snug session
    rerender(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-win-next" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );

    await waitFor(() => expect(peers.length).toBe(2));
    const winPeer = peers[1]!;
    act(() => {
      void winPeer.connect({
        platform: "windows",
        capabilities: {
          virtualDisplay: true,
          virtualDisplayDriver: "vdd",
          privacyCurtain: true,
          windowWorkbench: true,
          snugCompanion: false,
        },
      });
    });

    const nextIsland = screen.getByTestId("mobile-dynamic-island");
    await waitFor(() => expect(within(nextIsland).queryByText("Snug")).not.toBeInTheDocument());
    expect(within(nextIsland).queryByTestId("mobile-snug-pill")).not.toBeInTheDocument();
    if (!screen.queryByRole("dialog", { name: "控制中心" })) {
      fireEvent.click(within(nextIsland).getByRole("button", { name: "控制中心" }));
    }
    sheet = await screen.findByRole("dialog", { name: "控制中心" });
    await waitFor(() =>
      expect((within(sheet).getByLabelText("触控模式", { selector: "select" }) as HTMLSelectElement).value).toBe("inertial"),
    );
  });

  it("locks portrait on iPhone on connect, offers Snug 横屏 & manual 横屏/竖屏 toggle (replacing 全屏), reports landscape viewport, and locks portrait on exit", async () => {
    const origUa = Object.getOwnPropertyDescriptor(navigator, "userAgent");
    const origTouchPoints = Object.getOwnPropertyDescriptor(navigator, "maxTouchPoints");
    try {
      Object.defineProperty(navigator, "userAgent", {
        configurable: true,
        value: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
      });
      Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: 5 });
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

      const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const { peer, unmount } = await renderSnugViewer({
        adapter,
        params: buildParams({ targetPlatform: "macos", virtualDisplay: "auto" }),
        hostPatch: {
          platform: "macos",
          capabilities: {
            virtualDisplay: false,
            virtualDisplayDriver: "companion",
            privacyCurtain: true,
            windowWorkbench: true,
            snugCompanion: true,
          },
          displays: [
            { id: "main", name: "Built-in Retina", width: 2560, height: 1600, scaleFactor: 2, primary: true },
            { id: "snug-1", name: "手机屏 (Snug)", width: 1179, height: 2556, scaleFactor: 3, primary: false, virtual: true },
          ],
          activeDisplayId: "main",
        },
      });

      await waitFor(() =>
        expect(peer.viewports).toContainEqual({ width: 393, height: 852, scaleFactor: 2 }),
      );
      expect(adapter.mock.setScreenOrientationCalls).toContain("portrait");
      expect(adapter.mock.setScreenOrientationCalls).not.toContain("auto");

      // Quick rotate toggle in bottom dock bar switches landscape <-> portrait
      const dockBar = screen.getByTestId("mobile-dock-bar");
      fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
      const dockRotateBtn = screen.getByTestId("mobile-dock-rotate");
      expect(dockRotateBtn).toHaveAttribute("aria-label", "横屏");
      fireEvent.click(dockRotateBtn);
      expect(adapter.mock.setScreenOrientationCalls.at(-1)).toBe("landscape");
      expect(dockRotateBtn).toHaveAttribute("aria-label", "竖屏");
      fireEvent.click(dockRotateBtn);
      expect(adapter.mock.setScreenOrientationCalls.at(-1)).toBe("portrait");

      const island = screen.getByTestId("mobile-dynamic-island");
      fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
      fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
      const sheet = await screen.findByRole("dialog", { name: "控制中心" });
      expect(within(sheet).queryByTestId("mobile-snug-card")).not.toBeInTheDocument();
      expect(within(sheet).getByTestId("cc-switch-display")).toBeInTheDocument();
      // On iPhone, Control Center replaces non-functional 全屏 tile with 横屏/竖屏 tile
      expect(within(sheet).queryByRole("button", { name: /全屏/ })).not.toBeInTheDocument();
      expect(within(sheet).getByRole("button", { name: "横屏" })).toBeInTheDocument();

      const stage = screen.getByTestId("viewer-stage");
      vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 852,
        bottom: 393,
        width: 852,
        height: 393,
        toJSON: () => ({}),
      });
      vi.useFakeTimers();
      act(() => {
        window.innerWidth = 852;
        window.innerHeight = 393;
        window.dispatchEvent(new Event("orientationchange"));
        vi.advanceTimersByTime(250);
      });
      expect(peer.viewports.at(-1)).toEqual({ width: 852, height: 393, scaleFactor: 2 });
      vi.useRealTimers();

      unmount();
      expect(adapter.mock.setScreenOrientationCalls.at(-1)).toBe("portrait");
    } finally {
      if (origUa) Object.defineProperty(navigator, "userAgent", origUa);
      else delete (navigator as { userAgent?: string }).userAgent;
      if (origTouchPoints) Object.defineProperty(navigator, "maxTouchPoints", origTouchPoints);
      else delete (navigator as { maxTouchPoints?: number }).maxTouchPoints;
    }
  });

  it("wakes Mac Snug via ensure when 0 Snug displays exist, blocks premature resize & soft-keyboard height jitter, and resizes only on orientation flip", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { peer } = await renderSnugViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos", virtualDisplay: "auto" }),
      hostPatch: {
        platform: "macos",
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "companion",
          privacyCurtain: true,
          windowWorkbench: true,
          snugCompanion: true,
        },
        displays: [
          { id: "main", name: "Built-in Retina", width: 2560, height: 1600, scaleFactor: 2, primary: true },
        ],
        activeDisplayId: "main",
      },
    });

    await waitFor(() =>
      expect(peer.virtualDisplayRequests).toContainEqual({
        action: "ensure",
        preset: "auto",
        clarity: "readable",
        width: 1080,
        height: 1926,
        scaleFactor: 2,
      }),
    );

    const stage = screen.getByTestId("viewer-stage");
    vi.useFakeTimers();

    // 1. Before Snug display-changed arrives, resize events must NOT race action: "ensure"
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 852,
      bottom: 393,
      width: 852,
      height: 393,
      toJSON: () => ({}),
    });
    act(() => {
      window.dispatchEvent(new Event("resize"));
      vi.advanceTimersByTime(250);
    });
    expect(peer.virtualDisplayRequests.filter((r) => r.action === "resize")).toHaveLength(0);

    // 2. Host finishes waking Snug portrait screen and emits display-changed
    act(() => {
      peer.emit(
        "display-changed",
        [
          { id: "main", name: "Built-in Retina", width: 2560, height: 1600, scaleFactor: 2, primary: true },
          { id: "snug-1", name: "Snug 手机屏", width: 1179, height: 2556, scaleFactor: 2, primary: false, virtual: true },
        ],
        "snug-1",
      );
    });

    // 3. Soft keyboard sliding up shrinks portrait height (393x520) without flipping orientation -> NO resize
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 393,
      bottom: 520,
      width: 393,
      height: 520,
      toJSON: () => ({}),
    });
    act(() => {
      window.dispatchEvent(new Event("resize"));
      vi.advanceTimersByTime(250);
    });
    expect(peer.virtualDisplayRequests.filter((r) => r.action === "resize")).toHaveLength(0);

    // 4. Unrequested orientationchange on phone stays locked in portrait; explicit user toggle resizes once
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 852,
      bottom: 393,
      width: 852,
      height: 393,
      toJSON: () => ({}),
    });
    act(() => {
      window.innerWidth = 852;
      window.innerHeight = 393;
      window.dispatchEvent(new Event("orientationchange"));
      vi.advanceTimersByTime(250);
    });
    expect(peer.virtualDisplayRequests.filter((r) => r.action === "resize")).toHaveLength(0);

    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByTestId("mobile-dock-rotate"));
    act(() => {
      vi.advanceTimersByTime(250);
    });
    expect(peer.virtualDisplayRequests.filter((r) => r.action === "resize")).toEqual([
      { action: "resize", preset: "auto", clarity: "readable", width: 2538, height: 1080, scaleFactor: 2 },
    ]);
    vi.useRealTimers();
  });

  it("locks orientation to portrait in mode === 'file', exits session cleanly from FileDrawer 退出/关闭, and dismisses non-standalone FileDrawer on backdrop tap", async () => {
    const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { peer } = await renderSnugViewer({
      adapter: mobileAdapter,
      params: buildParams({ mode: "file" }),
    });
    peer.fs.set("~", { path: "/Users/demo/Downloads", parent: null, sep: "/", entries: [] });

    expect(mobileAdapter.mock.setScreenOrientationCalls).toContain("portrait");
    expect(mobileAdapter.mock.setScreenOrientationCalls).not.toContain("auto");
    expect(screen.queryByTestId("mobile-dock-bar")).not.toBeInTheDocument();

    const standaloneDrawer = await screen.findByTestId("viewer-file-drawer");
    expect(standaloneDrawer).toHaveClass("iwr-drawer--standalone");
    expect(screen.queryByTestId("viewer-file-drawer-backdrop")).not.toBeInTheDocument();

    fireEvent.click(within(standaloneDrawer).getByRole("button", { name: "退出" }));
    expect(peer.closedWith).toBe("user_hangup");
    expect(mobileAdapter.mock.closeViewerCalls).toBe(1);

    cleanup();

    // Non-standalone FileDrawer renders click-to-dismiss backdrop
    const mobileAdapter2 = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { peer: peer2 } = await renderSnugViewer({
      adapter: mobileAdapter2,
      params: buildParams({ sessionId: "s-snug", mode: "control" }),
    });
    peer2.fs.set("~", { path: "/Users/demo/Downloads", parent: null, sep: "/", entries: [] });

    const dockBar2 = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(dockBar2).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(within(dockBar2).getByRole("button", { name: "文件传输" }));
    expect(await screen.findByTestId("viewer-file-drawer")).toBeInTheDocument();
    const backdrop = screen.getByTestId("viewer-file-drawer-backdrop");
    fireEvent.click(backdrop);
    expect(screen.queryByTestId("viewer-file-drawer")).not.toBeInTheDocument();
    expect(peer2.closedWith).toBeNull();
  });

  it("preserves full rotation and shows both Snug 竖屏 and Snug 横屏 on iPad (iPadOS UA)", async () => {
    const origUa = Object.getOwnPropertyDescriptor(navigator, "userAgent");
    try {
      Object.defineProperty(navigator, "userAgent", {
        configurable: true,
        value: "Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X)",
      });
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 820 });
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 1180 });
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 2 });

      const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const { peer } = await renderSnugViewer({
        adapter,
        params: buildParams({ targetPlatform: "macos", virtualDisplay: "auto" }),
        hostPatch: {
          platform: "macos",
          capabilities: {
            virtualDisplay: false,
            virtualDisplayDriver: "companion",
            privacyCurtain: true,
            windowWorkbench: true,
            snugCompanion: true,
          },
          displays: [
            { id: "main", name: "Built-in Retina", width: 2560, height: 1600, scaleFactor: 2, primary: true },
            { id: "snug-1", name: "iPad 屏 (Snug)", width: 1640, height: 2360, scaleFactor: 2, primary: false, virtual: true },
          ],
          activeDisplayId: "main",
        },
      });

      await waitFor(() =>
        expect(peer.viewports).toContainEqual({ width: 820, height: 1180, scaleFactor: 2 }),
      );

      const island = screen.getByTestId("mobile-dynamic-island");
      fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
      const sheet = await screen.findByRole("dialog", { name: "控制中心" });
      expect(within(sheet).queryByTestId("mobile-snug-card")).not.toBeInTheDocument();
      expect(within(sheet).getByTestId("cc-switch-display")).toBeInTheDocument();
      expect(within(sheet).getByRole("button", { name: "退出全屏" })).toHaveAttribute("aria-pressed", "true");

      const stage = screen.getByTestId("viewer-stage");
      vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 1180,
        bottom: 820,
        width: 1180,
        height: 820,
        toJSON: () => ({}),
      });
      vi.useFakeTimers();
      act(() => {
        window.innerWidth = 1180;
        window.innerHeight = 820;
        window.dispatchEvent(new Event("orientationchange"));
        vi.advanceTimersByTime(250);
      });
      expect(peer.viewports.at(-1)).toEqual({ width: 1180, height: 820, scaleFactor: 2 });
      vi.useRealTimers();
    } finally {
      if (origUa) Object.defineProperty(navigator, "userAgent", origUa);
      else delete (navigator as { userAgent?: string }).userAgent;
    }
  });

  it("supports horizontal dock-bar swipe (left/right) to cycle screens with click suppression & in-place toast, Control Center sequential 切换屏幕 without display list, and 1-tap 虚拟屏 toggle across Light & Dark themes", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    document.documentElement.dataset.theme = "light";

    const displays3 = [
      { id: "phys-1", name: "U27N3G6R4B", width: 1920, height: 1080, scaleFactor: 2, primary: true },
      { id: "snug-phone", name: "Snug 手机屏", width: 540, height: 950, scaleFactor: 2, primary: false, virtual: true },
      { id: "snug-ipad", name: "Snug iPad Pro", width: 976, height: 673, scaleFactor: 2, primary: false, virtual: true },
    ];

    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { peer } = await renderSnugViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
      hostPatch: {
        platform: "macos",
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "companion",
          privacyCurtain: true,
          windowWorkbench: true,
          snugCompanion: true,
        },
        displays: displays3,
        activeDisplayId: "phys-1",
      },
    });

    const dockBar = screen.getByTestId("mobile-dock-bar");
    const island = screen.getByTestId("mobile-dynamic-island");
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    const kbBtn = within(dockBar).getByRole("button", { name: "键盘" });
    expect(within(island).getByTestId("island-screen-index")).toHaveTextContent("1/3");

    const swipeDock = (dx: number, dy: number, triggerClickAfter = false) => {
      fireEvent.pointerDown(kbBtn, { pointerId: 11, clientX: 200, clientY: 780 });
      fireEvent.pointerMove(kbBtn, { pointerId: 11, clientX: 200 + dx, clientY: 780 + dy });
      fireEvent.pointerUp(kbBtn, { pointerId: 11, clientX: 200 + dx, clientY: 780 + dy });
      if (triggerClickAfter) {
        fireEvent.click(kbBtn);
      }
    };

    // 1. Left swipe (dx = -56, dy = 2) cycles forward 1 -> 2 -> 3 -> 1, suppresses button click, updates 1 toast in-place
    swipeDock(-56, 2, true);
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    expect(peer.selectedDisplays.at(-1)).toBe("snug-phone");
    expect(document.querySelectorAll(".iwr-toast")).toHaveLength(1);
    expect(screen.getByText("已切换至 Snug 手机屏 (2/3)")).toBeInTheDocument();
    act(() => peer.emit("display-changed", displays3, "snug-phone"));
    expect(within(island).getByTestId("island-screen-index")).toHaveTextContent("2/3");

    swipeDock(-56, 2);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-ipad");
    expect(document.querySelectorAll(".iwr-toast")).toHaveLength(1);
    expect(screen.getByText("已切换至 Snug iPad Pro (3/3)")).toBeInTheDocument();
    act(() => peer.emit("display-changed", displays3, "snug-ipad"));

    swipeDock(-56, 2);
    expect(peer.selectedDisplays.at(-1)).toBe("phys-1");
    expect(document.querySelectorAll(".iwr-toast")).toHaveLength(1);
    expect(screen.getByText("已切换至 U27N3G6R4B (1/3)")).toBeInTheDocument();
    act(() => peer.emit("display-changed", displays3, "phys-1"));

    // 2. Right swipe (dx = +56, dy = -3) cycles backward 1 -> 3 -> 2 -> 1
    swipeDock(56, -3);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-ipad");
    expect(document.querySelectorAll(".iwr-toast")).toHaveLength(1);
    expect(screen.getByText("已切换至 Snug iPad Pro (3/3)")).toBeInTheDocument();
    act(() => peer.emit("display-changed", displays3, "snug-ipad"));

    swipeDock(56, -3);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-phone");
    act(() => peer.emit("display-changed", displays3, "snug-phone"));

    swipeDock(56, -3);
    expect(peer.selectedDisplays.at(-1)).toBe("phys-1");
    act(() => peer.emit("display-changed", displays3, "phys-1"));

    // 3. Control Center 切换屏幕 cycles 1/3 -> 2/3 -> 3/3 -> 1/3, keeps sheet open, and renders ZERO display list chips
    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    expect(within(sheet).queryByTestId("mobile-snug-card")).not.toBeInTheDocument();
    expect(within(sheet).queryByText("U27N3G6R4B")).not.toBeInTheDocument();
    expect(within(sheet).queryByLabelText("显示器")).not.toBeInTheDocument();

    const switchTile = within(sheet).getByTestId("cc-switch-display");
    expect(within(switchTile).getByTestId("cc-display-count")).toHaveTextContent("1/3");

    switchTile.focus();
    fireEvent.click(switchTile, { detail: 0 });
    expect(document.activeElement).toBe(switchTile);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-phone");
    act(() => peer.emit("display-changed", displays3, "snug-phone"));
    expect(within(switchTile).getByTestId("cc-display-count")).toHaveTextContent("2/3");
    expect(screen.getByRole("dialog", { name: "控制中心" })).toBeInTheDocument();

    fireEvent.click(switchTile);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-ipad");
    act(() => peer.emit("display-changed", displays3, "snug-ipad"));
    expect(within(switchTile).getByTestId("cc-display-count")).toHaveTextContent("3/3");

    fireEvent.click(switchTile);
    expect(peer.selectedDisplays.at(-1)).toBe("phys-1");
    act(() => peer.emit("display-changed", displays3, "phys-1"));
    expect(within(switchTile).getByTestId("cc-display-count")).toHaveTextContent("1/3");

    // 4. 1-tap 虚拟屏 tile in Control Center turns virtual display ON (Snug) and OFF (back to physical)
    const vddTile = within(sheet).getByTestId("cc-virtual-display");
    expect(vddTile).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(vddTile);
    expect(peer.selectedDisplays.at(-1)).toBe("snug-phone");
    act(() => peer.emit("display-changed", displays3, "snug-phone"));
    expect(vddTile).toHaveClass("iwr-cc-tile--vdd");
    expect(vddTile).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(vddTile);
    expect(peer.selectedDisplays.at(-1)).toBe("phys-1");
    act(() => peer.emit("display-changed", displays3, "phys-1"));
    expect(vddTile).toHaveAttribute("aria-pressed", "false");

    // 5. Verify Windows 1-tap 虚拟屏 toggle (ensure when OFF -> remove when ON) & theme token invariants
    cleanup();
    const winDisplays = [
      { id: "win-1", name: "Primary", width: 1920, height: 1080, scaleFactor: 1, primary: true },
      { id: "vdd-1", name: "Parsec VDD", width: 1179, height: 2556, scaleFactor: 2, primary: false, virtual: true },
    ];
    const { peer: winPeer } = await renderSnugViewer({
      adapter: createMockAdapter({ kind: "desktop", canHost: false }),
      params: buildParams({ targetPlatform: "windows" }),
      hostPatch: {
        platform: "windows",
        capabilities: { virtualDisplay: true, virtualDisplayDriver: "vdd", privacyCurtain: true, windowWorkbench: true },
        displays: [winDisplays[0]!],
        activeDisplayId: "win-1",
      },
    });
    const toolbarVdd = screen.getByRole("button", { name: "虚拟屏" });
    fireEvent.click(toolbarVdd);
    expect(winPeer.virtualDisplayRequests.at(-1)).toMatchObject({ action: "ensure", preset: "auto" });
    act(() => winPeer.emit("display-changed", winDisplays, "vdd-1"));
    expect(toolbarVdd).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(toolbarVdd);
    expect(winPeer.virtualDisplayRequests.at(-1)).toEqual({ action: "remove" });

    // Verify CSS theme token discipline for Control Center tiles & badge in Light & Dark modes
    const viewerCss = readFileSync(resolve(__dirname, "../../src/viewer/viewer.css"), "utf8");
    const themeCss = readFileSync(resolve(__dirname, "../../src/shared/theme.css"), "utf8");
    expect(themeCss).toContain("--iwr-text: #111827");
    expect(themeCss).toContain("--iwr-surface-elevated: #ffffff");
    expect(viewerCss).toMatch(
      /\.iwr-viewer\s+\.iwr-mobile-cc\s+\.iwr-v-chip\s*\{[^}]*background:\s*var\(--iwr-surface\)[^}]*color:\s*var\(--iwr-text\)/,
    );
    expect(viewerCss).toMatch(
      /\.iwr-viewer\s+\.iwr-cc-tile__badge\s*\{[^}]*background:\s*var\(--iwr-surface-elevated\)[^}]*color:\s*var\(--iwr-text\)/,
    );
    expect(viewerCss).toMatch(/\.iwr-viewer\s+\.iwr-cc-tile\s*\{[^}]*height:\s*auto;\s*min-height:\s*54px/);
    expect(viewerCss).toMatch(/\.iwr-viewer\s+\.iwr-v-chip\s*\{[^}]*color:\s*#e2e8f0/);
    expect(viewerCss).toMatch(
      /\.iwr-viewer\s+\.iwr-toast\s*\{[^}]*position:\s*relative;[^}]*inset:\s*auto;[^}]*transform:\s*none;/,
    );

    delete document.documentElement.dataset.theme;
  });

  it("wires settled initialViewport on ctl-hello options in control/view modes, suppresses pre-fullscreen iOS status-bar resize jump, and emits phone rotate immediately", async () => {
    const origScreen = Object.getOwnPropertyDescriptor(window, "screen");
    const origUa = Object.getOwnPropertyDescriptor(navigator, "userAgent");
    const origTouchPoints = Object.getOwnPropertyDescriptor(navigator, "maxTouchPoints");
    try {
      Object.defineProperty(navigator, "userAgent", {
        configurable: true,
        value: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
      });
      Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: 5 });
      Object.defineProperty(window, "screen", {
        configurable: true,
        value: { width: 393, height: 852 },
      });
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 793 });
      Object.defineProperty(window, "devicePixelRatio", { configurable: true, writable: true, value: 3 });

      const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const { peer } = await renderSnugViewer({
        adapter,
        params: buildParams({ targetPlatform: "macos", virtualDisplay: "auto" }),
        hostPatch: {
          platform: "macos",
          capabilities: {
            virtualDisplay: false,
            virtualDisplayDriver: "companion",
            privacyCurtain: true,
            windowWorkbench: true,
            snugCompanion: true,
          },
          displays: [
            { id: "main", name: "Built-in Retina", width: 2560, height: 1600, scaleFactor: 2, primary: true },
            { id: "snug-1", name: "Snug 手机屏", width: 1179, height: 2556, scaleFactor: 3, primary: false, virtual: true },
          ],
          activeDisplayId: "main",
        },
      });

      // initialViewport passed into peer options carries settled 393x852@3x even before setFullscreen finishes
      expect((peer.opts as { initialViewport?: { width: number; height: number; scaleFactor: number } }).initialViewport).toEqual({
        width: 393,
        height: 852,
        scaleFactor: 3,
      });
      await waitFor(() => expect(peer.viewports).toEqual([{ width: 393, height: 852, scaleFactor: 3 }]));

      // Simulate iOS setFullscreen(true) settling 793 -> 852: NO duplicate client-viewport emitted
      const stage = screen.getByTestId("viewer-stage");
      vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 393,
        bottom: 852,
        width: 393,
        height: 852,
        toJSON: () => ({}),
      });
      vi.useFakeTimers();
      act(() => {
        window.innerHeight = 852;
        window.dispatchEvent(new Event("resize"));
        vi.advanceTimersByTime(250);
      });
      expect(peer.viewports).toHaveLength(1);
      vi.useRealTimers();

      // Deliberate phone rotate toggle immediately reports snapped 852x393@3x
      const dockBar = screen.getByTestId("mobile-dock-bar");
      fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
      fireEvent.click(screen.getByTestId("mobile-dock-rotate"));
      expect(peer.viewports.at(-1)).toEqual({ width: 852, height: 393, scaleFactor: 3 });

      // Standalone file mode omits initialViewport
      cleanup();
      const fileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const { peer: filePeer } = await renderSnugViewer({
        adapter: fileAdapter,
        params: buildParams({ mode: "file" }),
      });
      expect((filePeer.opts as { initialViewport?: unknown }).initialViewport).toBeUndefined();
    } finally {
      if (origScreen) Object.defineProperty(window, "screen", origScreen);
      if (origUa) Object.defineProperty(navigator, "userAgent", origUa);
      else delete (navigator as { userAgent?: string }).userAgent;
      if (origTouchPoints) Object.defineProperty(navigator, "maxTouchPoints", origTouchPoints);
      else delete (navigator as { maxTouchPoints?: number }).maxTouchPoints;
    }
  });
});
