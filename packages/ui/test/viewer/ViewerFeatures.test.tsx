import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { CloseReasons, fileSourceFromBytes, type ViewerParams } from "@iwr/protocol";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { SENTINEL } from "../../src/viewer/softKeyboardIme";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";

function params(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s1",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Office-PC",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function renderConnectedViewer(opts: {
  params?: ViewerParams;
  adapter?: MockAdapter;
  hostPatch?: Parameters<FakePeer["connect"]>[0];
} = {}) {
  const adapter = opts.adapter ?? createMockAdapter();
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? params());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s1" />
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
  vi.restoreAllMocks();
});

describe("ViewerPage desktop pointer, wheel & IME input on <canvas>", () => {
  it("maps pointermove (rAF-coalesced), pointerdown/up buttons, prevents contextmenu, and reacts to frame intrinsic dimensions", async () => {
    const rafQueue: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      rafQueue.push(cb);
      return rafQueue.length;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});

    const { peer } = await renderConnectedViewer();
    const stage = await screen.findByTestId("viewer-stage");
    // 800x600 container with 1920x1080 frame in "fit" mode => video rect is x=0, y=75, width=800, height=450
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 800,
      bottom: 600,
      width: 800,
      height: 600,
      toJSON: () => ({}),
    });

    // Move in black top bar (y=20 < 75) -> ignored
    fireEvent.pointerMove(stage, { clientX: 400, clientY: 20, pointerType: "mouse" });
    // Two moves inside video within same frame -> coalesced to the latest one
    fireEvent.pointerMove(stage, { clientX: 200, clientY: 187.5, pointerType: "mouse" });
    fireEvent.pointerMove(stage, { clientX: 400, clientY: 300, pointerType: "mouse" });
    expect(peer.inputs).toEqual([]);

    act(() => {
      const cbs = rafQueue.splice(0);
      for (const cb of cbs) cb(16);
    });
    expect(peer.inputs).toEqual([{ t: "mm", x: 0.5, y: 0.5 }]);

    // Right click at center + contextmenu prevented
    peer.inputs.length = 0;
    fireEvent.pointerDown(stage, { clientX: 400, clientY: 300, button: 2, pointerType: "mouse" });
    fireEvent.pointerUp(stage, { clientX: 400, clientY: 300, button: 2, pointerType: "mouse" });
    const ctxEv = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    stage.dispatchEvent(ctxEv);
    expect(ctxEv.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([
      { t: "mm", x: 0.5, y: 0.5 },
      { t: "md", b: 2 },
      { t: "mu", b: 2 },
    ]);

    // Incoming 4:3 frame (1600x1200) fills 800x600 without top letterbox -> y=30 is now inside video!
    peer.inputs.length = 0;
    act(() => {
      peer.emit("frame", {
        codec: "jpeg",
        seq: 10,
        width: 1600,
        height: 1200,
        timestampMs: 200,
        bytes: new Uint8Array([0xff, 0xd8]),
      });
    });
    fireEvent.pointerDown(stage, { clientX: 400, clientY: 30, button: 0, pointerType: "mouse" });
    fireEvent.pointerUp(stage, { clientX: 400, clientY: 30, button: 0, pointerType: "mouse" });
    expect(peer.inputs[0]).toEqual({ t: "mm", x: 0.5, y: 0.05 });
  });

  it("accumulates wheel units with passive:false preventDefault and forwards IME compositionend as tx", async () => {
    const { peer } = await renderConnectedViewer();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 800,
      bottom: 600,
      width: 800,
      height: 600,
      toJSON: () => ({}),
    });

    const wheelEv = new WheelEvent("wheel", { deltaY: 50, deltaMode: 0, bubbles: true, cancelable: true });
    act(() => void stage.dispatchEvent(wheelEv));
    expect(wheelEv.defaultPrevented).toBe(true);
    expect(peer.inputs).toEqual([{ t: "wh", dx: 0, dy: -60 }]);

    peer.inputs.length = 0;
    const compEv = new CompositionEvent("compositionend", { data: "你好", bubbles: true });
    act(() => void stage.dispatchEvent(compEv));
    expect(peer.inputs).toEqual([{ t: "tx", text: "你好" }]);
  });
});

describe("ViewerPage toolbar, clipboard & soft keyboard", () => {
  it("switches displays, updates quality, toggles audio, triggers special keys and fullscreen", async () => {
    const { adapter, peer } = await renderConnectedViewer();
    const setFsSpy = vi.spyOn(adapter, "setFullscreen");

    fireEvent.click(screen.getByRole("button", { name: "切换屏幕" }));
    expect(peer.selectedDisplays).toEqual(["2"]);

    fireEvent.click(screen.getByRole("button", { name: /画质/ }));
    fireEvent.click(screen.getByRole("button", { name: "高清" }));
    expect(peer.qualities.at(-1)).toMatchObject({ preset: "hd" });

    fireEvent.click(screen.getByRole("button", { name: "声音" }));
    expect(peer.audio).toEqual([true]);

    fireEvent.click(screen.getByRole("button", { name: "快捷键" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "任务管理器" }));
    expect(peer.specials).toEqual(["task-manager"]);

    fireEvent.click(screen.getByRole("button", { name: "全屏" }));
    await waitFor(() => expect(setFsSpy).toHaveBeenCalledWith(true));
  });

  it("syncs clipboard manually and automatically when clipboardSync is enabled", async () => {
    const adapter = createMockAdapter();
    adapter.mock.clipboard = "local-text";
    const { peer } = await renderConnectedViewer({ adapter });

    fireEvent.click(screen.getByRole("button", { name: "发送本机剪贴板" }));
    await waitFor(() => expect(peer.clipboardSent).toContain("local-text"));

    const countBefore = peer.clipboardSent.length;
    act(() => peer.emit("clipboard", "from-host"));
    await waitFor(() => expect(adapter.mock.clipboard).toBe("from-host"));
    expect(peer.clipboardSent.length).toBe(countBefore);

    adapter.mock.clipboard = "copied-outside";
    act(() => void window.dispatchEvent(new Event("focus")));
    await waitFor(() => expect(peer.clipboardSent.at(-1)).toBe("copied-outside"));
  });

  it("syncs clipboard image via toolbar button and awaits image transfer before sending Ctrl+V on keybar Paste", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: pngBytes };

    let resolveImage!: () => void;
    const imageGate = new Promise<void>((resolve) => {
      resolveImage = resolve;
    });

    const { peer } = await renderConnectedViewer({ adapter });
    const events: string[] = [];
    const sendImageSpy = vi.spyOn(peer, "sendClipboardImage").mockImplementation(async (img) => {
      events.push(`img:start:${img.mime}:${img.bytes.byteLength}`);
      await imageGate;
      events.push("img:done");
      peer.clipboardImagesSent.push(img);
    });
    const origSendInput = peer.sendInput.bind(peer);
    vi.spyOn(peer, "sendInput").mockImplementation((evt) => {
      if (evt.t === "kd" || evt.t === "ku") events.push(`${evt.t}:${evt.code}`);
      origSendInput(evt);
    });

    // 1. Open SoftKeyboardBar and tap "粘贴" (Paste)
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));
    const bar = await screen.findByTestId("viewer-keybar");
    const pasteBtn = bar.querySelector('[data-chord="Paste"]') as HTMLElement;
    expect(pasteBtn).toBeTruthy();

    fireEvent.click(pasteBtn);
    await waitFor(() => expect(sendImageSpy).toHaveBeenCalledTimes(1));
    // Ctrl+V must NOT fire until sendClipboardImage resolves
    expect(peer.inputs).toEqual([]);

    await act(async () => {
      resolveImage();
      await imageGate;
    });

    await waitFor(() =>
      expect(peer.inputs).toEqual([
        { t: "kd", code: "ControlLeft" },
        { t: "kd", code: "KeyV" },
        { t: "ku", code: "KeyV" },
        { t: "ku", code: "ControlLeft" },
      ]),
    );
    expect(events).toEqual([
      `img:start:image/png:${pngBytes.byteLength}`,
      "img:done",
      "kd:ControlLeft",
      "kd:KeyV",
      "ku:KeyV",
      "ku:ControlLeft",
    ]);

    // 2. Close keybar, expand Dynamic Island, and trigger manual "发送本机剪贴板" via Control Center
    fireEvent.click(within(bar).getByRole("button", { name: "收起" }));
    fireEvent.click(within(screen.getByTestId("mobile-dynamic-island")).getByRole("button", { name: "展开状态胶囊" }));
    sendImageSpy.mockImplementation(async (img) => {
      peer.clipboardImagesSent.push(img);
    });
    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
    fireEvent.click(await screen.findByRole("button", { name: "发送本机剪贴板" }));
    expect(await screen.findByText("已同步图片到远端剪贴板")).toBeInTheDocument();
  });

  it("soft keyboard direct-streams tx/Backspace/Enter/IME, uses sentinel deletion, strips safe-area padding when keyboard is open, and prevents KeyboardResize.Body double-offset", async () => {
    const vvListeners = new Map<string, Set<() => void>>();
    const mockVv = {
      height: 852,
      offsetTop: 0,
      addEventListener(type: string, cb: () => void) {
        if (!vvListeners.has(type)) vvListeners.set(type, new Set());
        vvListeners.get(type)?.add(cb);
      },
      removeEventListener(type: string, cb: () => void) {
        vvListeners.get(type)?.delete(cb);
      },
    };
    const origInnerHeight = window.innerHeight;
    const origVv = window.visualViewport;
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    Object.defineProperty(window, "visualViewport", { configurable: true, writable: true, value: mockVv });

    try {
      const adapter = createMockAdapter({ kind: "mobile", canHost: false });
      const { peer } = await renderConnectedViewer({ adapter });

      fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
      fireEvent.click(screen.getByRole("button", { name: "键盘" }));
      const softInput = screen.getByTestId("viewer-soft-input") as HTMLTextAreaElement;
      const bar = screen.getByTestId("viewer-keybar");

      // Zero visible draft composer or HUD
      expect(screen.queryByTestId("soft-keyboard-hud")).not.toBeInTheDocument();
      expect(screen.queryByTestId("soft-keyboard-send")).not.toBeInTheDocument();
      expect(softInput.value).toBe(SENTINEL);

      // 1. Direct character input streams { t: "tx", text } immediately and restores sentinel
      fireEvent.input(softInput, { target: { value: `${SENTINEL}hi` } });
      expect(peer.inputs).toEqual([{ t: "tx", text: "hi" }]);
      expect(softInput.value).toBe(SENTINEL);

      // 2. IME composition streams composed text directly after compositionEnd macrotask
      peer.inputs.length = 0;
      fireEvent.compositionStart(softInput);
      fireEvent.compositionEnd(softInput, { data: "你好" });
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      expect(peer.inputs).toEqual([{ t: "tx", text: "你好" }]);
      expect(softInput.value).toBe(SENTINEL);

      // 3. Sentinel deletion (iOS Backspace without keydown) sends remote Backspace and restores sentinel
      peer.inputs.length = 0;
      fireEvent.input(softInput, { target: { value: "" } });
      expect(peer.inputs).toEqual([
        { t: "kd", code: "Backspace" },
        { t: "ku", code: "Backspace" },
      ]);
      expect(softInput.value).toBe(SENTINEL);

      // 4. Physical/virtual keyDown Backspace & Enter
      peer.inputs.length = 0;
      fireEvent.keyDown(softInput, { key: "Backspace", code: "Backspace" });
      fireEvent.keyDown(softInput, { key: "Enter", code: "Enter" });
      expect(peer.inputs).toEqual([
        { t: "kd", code: "Backspace" },
        { t: "ku", code: "Backspace" },
        { t: "kd", code: "Enter" },
        { t: "ku", code: "Enter" },
      ]);

      // 5. Sticky Ctrl + single char sends Ctrl+C immediately
      peer.inputs.length = 0;
      fireEvent.click(within(bar).getByRole("button", { name: "Ctrl" }));
      fireEvent.input(softInput, { target: { value: `${SENTINEL}c` } });
      expect(peer.inputs).toEqual([
        { t: "kd", code: "ControlLeft" },
        { t: "kd", code: "KeyC" },
        { t: "ku", code: "KeyC" },
        { t: "ku", code: "ControlLeft" },
      ]);

      // 6. Sticky Ctrl + Esc releases modifier after shortcut
      peer.inputs.length = 0;
      fireEvent.click(within(bar).getByRole("button", { name: "Ctrl" }));
      expect(peer.inputs).toEqual([{ t: "kd", code: "ControlLeft" }]);
      fireEvent.click(within(bar).getByRole("button", { name: "Esc" }));
      expect(peer.inputs).toEqual([
        { t: "kd", code: "ControlLeft" },
        { t: "kd", code: "Escape" },
        { t: "ku", code: "Escape" },
        { t: "ku", code: "ControlLeft" },
      ]);

      // 7. Under Capacitor KeyboardResize.Body (.iwr-viewer already shrunk to 516px matching vvBottom),
      //    bottomOffset stays 0px (no double-offset) while iwr-keybar--kb-open strips safe-area inset!
      const viewerRoot = screen.getByTestId("viewer-root");
      vi.spyOn(viewerRoot, "getBoundingClientRect").mockReturnValue({
        x: 0,
        y: 0,
        top: 0,
        left: 0,
        right: 393,
        bottom: 516,
        width: 393,
        height: 516,
        toJSON: () => ({}),
      });
      act(() => {
        mockVv.height = 516;
        for (const cb of vvListeners.get("resize") ?? []) cb();
      });
      expect(bar).toHaveClass("iwr-keybar--kb-open");
      expect(bar.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("");

      // 8. If Chinese IME candidate bar shrinks vvBottom further to 472px while viewer stayed 516px,
      //    bottomOffset bridges only the 44px delta.
      act(() => {
        mockVv.height = 472;
        for (const cb of vvListeners.get("resize") ?? []) cb();
      });
      expect(bar).toHaveClass("iwr-keybar--kb-open");
      expect(bar.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("44px");
    } finally {
      Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: origInnerHeight });
      Object.defineProperty(window, "visualViewport", { configurable: true, writable: true, value: origVv });
    }
  });
});

describe("ViewerPage file transfer drawer", () => {
  it("browses remote directories, downloads files, picks files to upload, and manages transfers", async () => {
    const adapter = createMockAdapter();
    adapter.mock.pickFilesResult = [fileSourceFromBytes("local.bin", new Uint8Array([1, 2, 3]))];
    const revealSpy = vi.fn();
    adapter.revealDownload = revealSpy;

    const { peer } = await renderConnectedViewer({ adapter });
    peer.fs.set("~", {
      path: "C:\\Users\\alice",
      parent: "C:\\Users",
      sep: "\\",
      entries: [
        { name: "Docs", dir: true, size: 0, mtime: 1000 },
        { name: "report.pdf", dir: false, size: 2048, mtime: 2000 },
      ],
    });
    peer.fs.set("C:\\Users\\alice\\Docs", {
      path: "C:\\Users\\alice\\Docs",
      parent: "C:\\Users\\alice",
      sep: "\\",
      entries: [],
    });

    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");
    expect(await within(drawer).findByText("report.pdf")).toBeInTheDocument();

    fireEvent.click(within(drawer).getByRole("button", { name: "下载" }));
    await waitFor(() => expect(peer.downloads).toHaveLength(1));
    expect(peer.downloads[0]!.path).toBe("C:\\Users\\alice\\report.pdf");

    fireEvent.click(within(drawer).getByText("Docs"));
    expect(await within(drawer).findByText("空文件夹")).toBeInTheDocument();

    fireEvent.click(within(drawer).getByRole("button", { name: "选择文件" }));
    await waitFor(() => expect(peer.uploads).toHaveLength(1));
    expect(peer.uploads[0]!.source.name).toBe("local.bin");
    expect(peer.uploads[0]!.targetDir).toBe("C:\\Users\\alice\\Docs");

    act(() =>
      peer.emit("transfer", {
        id: "dl1",
        direction: "download",
        name: "report.pdf",
        size: 2048,
        transferred: 1024,
        bytesPerSec: 1024,
        state: "active",
      }),
    );
    fireEvent.click(within(drawer).getByRole("button", { name: "取消" }));
    expect(peer.cancelled).toEqual(["dl1"]);

    act(() =>
      peer.emit("transfer", {
        id: "dl1",
        direction: "download",
        name: "report.pdf",
        size: 2048,
        transferred: 2048,
        bytesPerSec: 0,
        state: "done",
        path: "C:\\Downloads\\report.pdf",
      }),
    );
    fireEvent.click(await within(drawer).findByRole("button", { name: "打开所在位置" }));
    expect(revealSpy).toHaveBeenCalledWith("C:\\Downloads\\report.pdf");
  });

  it("shows disabled explanation when permissions.files is false", async () => {
    const { peer } = await renderConnectedViewer({
      hostPatch: {
        permissions: { control: true, clipboard: true, files: false, audio: true, terminal: true },
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    expect(await screen.findByText("对方未授予文件传输权限")).toBeInTheDocument();
    expect(peer.listFilesCalls).toEqual([]);
  });
});

describe("ViewerPage regressions", () => {
  it("clears drag-over overlay when dragging out from a child element or dropping onto FileDrawer", async () => {
    const { peer } = await renderConnectedViewer();
    const stage = await screen.findByTestId("viewer-stage");

    fireEvent.dragEnter(stage, { dataTransfer: { types: ["Files"] } });
    expect(screen.getByText("松开以上传文件")).toBeInTheDocument();

    fireEvent.dragLeave(stage, { relatedTarget: null });
    expect(screen.queryByText("松开以上传文件")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");
    fireEvent.dragEnter(drawer, { dataTransfer: { types: ["Files"] } });
    expect(screen.getByText("松开以上传文件")).toBeInTheDocument();

    const dropzone = within(drawer).getByText("拖动文件到这里上传到对方电脑").closest(".iwr-dropzone")!;
    const file = new File(["abc"], "note.txt", { type: "text/plain" });
    fireEvent.drop(dropzone, { dataTransfer: { files: [file], types: ["Files"] } });
    expect(screen.queryByText("松开以上传文件")).toBeNull();
    expect(peer.uploads).toHaveLength(1);
  });

  it("fetches fresh params and emits closed events when sessionId prop changes without remounting", async () => {
    const adapter = createMockAdapter();
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer({
      sessionId: "s1",
      addr: "192.168.1.88:21120",
      targetName: "Office-PC",
      mode: "control",
    });
    await adapter.openViewer({
      sessionId: "s2",
      addr: "192.168.1.99:21120",
      targetName: "Home-Mac",
      targetPlatform: "macos",
      mode: "control",
    });

    const { rerender } = render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s1" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );

    await waitFor(() => expect(peers).toHaveLength(1));
    act(() => void peers[0]!.connect());

    fireEvent.click(screen.getByRole("button", { name: "断开" }));
    expect(peers[0]!.closedWith).toBe("user_hangup");

    rerender(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s2" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );

    await waitFor(() => expect(peers).toHaveLength(2));
    expect(peers[1]!.sessionId).toBe("s2");
    expect(peers[1]!.target.name).toBe("Home-Mac");

    act(() => peers[1]!.emit("closed", "host_disconnect"));
    expect(await screen.findByText("对方断开了连接")).toBeInTheDocument();
  });

  it("supports staggered two-finger pinch-zoom in view-only mode without sending remote input", async () => {
    const { peer, container } = await renderConnectedViewer({
      params: params({ mode: "view" }),
    });
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 1000,
      width: 1000,
      height: 1000,
      toJSON: () => ({}),
    });

    const f0Start = { identifier: 0, clientX: 400, clientY: 500 };
    const f1Start = { identifier: 1, clientX: 600, clientY: 500 };
    const f0Move = { identifier: 0, clientX: 300, clientY: 500 };
    const f1Move = { identifier: 1, clientX: 700, clientY: 500 };

    fireEvent.touchStart(stage, { touches: [f0Start], changedTouches: [f0Start] });
    fireEvent.touchStart(stage, { touches: [f0Start, f1Start], changedTouches: [f1Start] });
    fireEvent.touchMove(stage, { touches: [f0Move, f1Move], changedTouches: [f0Move, f1Move] });
    fireEvent.touchEnd(stage, { touches: [], changedTouches: [f0Move, f1Move] });

    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;
    expect(canvasWrap.style.transform).toContain("scale(2)");
    expect(peer.inputs).toEqual([]);
  });

  it("resets gameMode when requestPointerLock rejects or pointerlockerror fires", async () => {
    const { peer } = await renderConnectedViewer();
    const stage = (await screen.findByTestId("viewer-stage")) as HTMLDivElement & {
      requestPointerLock?: () => Promise<void> | void;
    };
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 800,
      bottom: 600,
      width: 800,
      height: 600,
      toJSON: () => ({}),
    });

    stage.requestPointerLock = vi.fn().mockRejectedValue(new Error("Pointer lock denied"));
    const gameBtn = screen.getByRole("button", { name: "游戏模式" });
    fireEvent.click(gameBtn);
    await waitFor(() => expect(gameBtn).toHaveAttribute("aria-pressed", "false"));

    fireEvent.pointerDown(stage, { clientX: 400, clientY: 300, button: 0, pointerType: "mouse" });
    fireEvent.pointerUp(stage, { clientX: 400, clientY: 300, button: 0, pointerType: "mouse" });
    expect(peer.inputs).toEqual([
      { t: "mm", x: 0.5, y: 0.5 },
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
    ]);

    stage.requestPointerLock = vi.fn();
    fireEvent.click(gameBtn);
    expect(gameBtn).toHaveAttribute("aria-pressed", "true");
    act(() => void document.dispatchEvent(new Event("pointerlockerror")));
    expect(gameBtn).toHaveAttribute("aria-pressed", "false");
  });

  it("FileDrawer opens folders on single click, clamps sandbox root breadcrumbs, and auto-refreshes after upload done", async () => {
    const { peer } = await renderConnectedViewer();
    const sandboxRoot = "C:\\Users\\alice\\Downloads\\iwRemote";
    peer.fs.set("~", {
      path: sandboxRoot,
      parent: null,
      sep: "\\",
      entries: [{ name: "SubDir", dir: true, size: 0, mtime: 1000 }],
    });
    peer.fs.set(`${sandboxRoot}\\SubDir`, {
      path: `${sandboxRoot}\\SubDir`,
      parent: sandboxRoot,
      sep: "\\",
      entries: [],
    });

    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");
    expect(await within(drawer).findByText("SubDir")).toBeInTheDocument();

    // Sandbox root breadcrumbs must NOT expose ancestor OS paths like C: or Users
    expect(within(drawer).queryByRole("button", { name: "C:" })).not.toBeInTheDocument();
    expect(within(drawer).queryByRole("button", { name: "Users" })).not.toBeInTheDocument();
    expect(within(drawer).getByRole("button", { name: "iwRemote" })).toBeInTheDocument();

    // Single click navigates into SubDir (touch-friendly)
    fireEvent.click(within(drawer).getByText("SubDir"));
    expect(await within(drawer).findByText("空文件夹")).toBeInTheDocument();
    expect(within(drawer).getByRole("button", { name: "SubDir" })).toBeInTheDocument();

    // Upload completion automatically triggers a refresh of the active directory
    const callsBefore = peer.listFilesCalls.length;
    act(() =>
      peer.emit("transfer", {
        id: "ul-auto-1",
        direction: "upload",
        name: "fresh.txt",
        size: 16,
        transferred: 16,
        bytesPerSec: 0,
        state: "done",
      }),
    );
    await waitFor(() => expect(peer.listFilesCalls.length).toBeGreaterThan(callsBefore));
  });

  it("AuthDialog 记住密码 saves password on successful connect and ViewerPage pushes saved quality", async () => {
    const adapter = createMockAdapter();
    await adapter.updateSettings({ quality: { preset: "hd", codec: "auto" } });
    const savePwSpy = vi.spyOn(adapter, "setSavedPassword");

    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(params({ password: undefined }));
    render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s1" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );
    await waitFor(() => expect(peers.length).toBeGreaterThan(0));
    const peer = peers[0]!;

    act(() =>
      void peer.emit("auth-required", {
        reason: "initial",
        methods: ["password", "approve"],
        host: { fingerprint: "f1e2d3c4b5a69788", name: "Office-PC", platform: "windows" },
      }),
    );
    const pwInput = await screen.findByLabelText("密码");
    const rememberBox = screen.getByLabelText("记住密码");
    fireEvent.change(pwInput, { target: { value: "auth999" } });
    fireEvent.click(rememberBox);
    fireEvent.click(screen.getByRole("button", { name: "连接" }));

    act(() => void peer.connect());
    await waitFor(() => expect(savePwSpy).toHaveBeenCalledWith("192.168.1.88:21120", "auth999"));
    await waitFor(() =>
      expect(peer.qualities).toContainEqual(expect.objectContaining({ preset: "hd" })),
    );
  });

  it("gates Privacy Curtain UI and auto-enable on capabilities.privacyCurtain", async () => {
    const { peer: unsupportedDesktop } = await renderConnectedViewer({
      params: params({ privacy: true }),
      hostPatch: {
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "none",
          privacyCurtain: false,
          windowWorkbench: true,
        },
      },
    });
    expect(screen.queryByRole("button", { name: "隐私屏" })).not.toBeInTheDocument();
    expect(unsupportedDesktop.privacyCurtainCalls).toEqual([]);

    cleanup();

    const mobileAdapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer: unsupportedMobile } = await renderConnectedViewer({
      adapter: mobileAdapter,
      params: params({ privacy: true }),
      hostPatch: {
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "none",
          privacyCurtain: false,
          windowWorkbench: true,
        },
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
    expect(screen.queryByRole("button", { name: "隐私屏" })).not.toBeInTheDocument();
    expect(unsupportedMobile.privacyCurtainCalls).toEqual([]);

    cleanup();

    const { peer: supportedDesktop } = await renderConnectedViewer({
      params: params({ privacy: true }),
      hostPatch: {
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "none",
          privacyCurtain: true,
          windowWorkbench: true,
        },
      },
    });
    expect(screen.getByRole("button", { name: "隐私屏" })).toBeInTheDocument();
    expect(supportedDesktop.privacyCurtainCalls).toEqual([true]);
  });

  it("auto-enters immersive fullscreen on mobile/iPad mount, toggles in Control Center, syncs iwr:native-fullscreen, and restores on unmount", async () => {
    const origNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      writable: true,
      value: {
        ...origNav?.value,
        userAgent: "Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X)",
        maxTouchPoints: 5,
      },
    });
    try {
      const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const setFsSpy = vi.spyOn(mobileAdapter, "setFullscreen");
      const { unmount } = await renderConnectedViewer({
        adapter: mobileAdapter,
        params: params({ sessionId: "s1" }),
      });

      await waitFor(() => expect(setFsSpy).toHaveBeenCalledWith(true));

      fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
      const exitBtn = await screen.findByRole("button", { name: "退出全屏" });
      expect(exitBtn).toHaveAttribute("aria-pressed", "true");

      // Toggle off in Control Center -> calls setFullscreen(false) directly without snapping back via document.fullscreenElement
      fireEvent.click(exitBtn);
      await waitFor(() => expect(setFsSpy).toHaveBeenCalledWith(false));
      const enterBtn = await screen.findByRole("button", { name: "全屏" });
      expect(enterBtn).toHaveAttribute("aria-pressed", "false");

      // Native fullscreen event updates UI state directly
      act(() => {
        window.dispatchEvent(new CustomEvent("iwr:native-fullscreen", { detail: { fullscreen: true } }));
      });
      expect(await screen.findByRole("button", { name: "退出全屏" })).toHaveAttribute("aria-pressed", "true");

      // Unmount restores status bar via setFullscreen(false)
      setFsSpy.mockClear();
      unmount();
      expect(setFsSpy).toHaveBeenCalledWith(false);
    } finally {
      if (origNav) Object.defineProperty(globalThis, "navigator", origNav);
    }
  });

  it("ViewerToolbar and MobileViewerDock expose Ultra quick pick (100 Mbps / 120 fps) and custom FPS up to 144", async () => {
    const desktopAdapter = createMockAdapter();
    await desktopAdapter.updateSettings({
      quality: { preset: "custom", bitrateKbps: 100_000, fps: 120, codec: "auto" },
    });
    const { peer } = await renderConnectedViewer({ adapter: desktopAdapter });

    // ViewerToolbar reflects Ultra selected when settings equal 100 Mbps / 120 fps and exposes H.264 codec
    fireEvent.click(screen.getByRole("button", { name: /画质/ }));
    expect(screen.getByRole("button", { name: "极致" })).toHaveClass("iwr-v-chip--active");
    const toolbarCodecSelect = screen.getByLabelText("编码", { selector: "select" }) as HTMLSelectElement;
    expect(Array.from(toolbarCodecSelect.options, (o) => o.value)).toEqual([
      "auto",
      "jpeg",
      "png",
      "h264",
    ]);

    // Switching to 自定义 allows 144 fps and clamps >144 to 144
    fireEvent.click(screen.getByRole("button", { name: "自定义" }));
    const fpsInput = screen.getByLabelText("帧率");
    expect(fpsInput).toHaveAttribute("max", "144");
    fireEvent.change(fpsInput, { target: { value: "144" } });
    fireEvent.click(screen.getByRole("button", { name: "应用" }));
    expect(peer.qualities.at(-1)).toMatchObject({ preset: "custom", bitrateKbps: 100_000, fps: 144 });

    // Re-open and click 极致 to reset back to 100 Mbps / 120 fps
    fireEvent.click(screen.getByRole("button", { name: /画质/ }));
    fireEvent.click(screen.getByRole("button", { name: "极致" }));
    expect(peer.qualities.at(-1)).toEqual({
      preset: "custom",
      bitrateKbps: 100_000,
      fps: 120,
      codec: "auto",
    });

    cleanup();

    // MobileViewerDock: Ultra quick pick + custom bitrate/fps inputs consistent with ViewerToolbar
    const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { peer: mobilePeer } = await renderConnectedViewer({ adapter: mobileAdapter });
    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));

    const mobileUltra = await screen.findByRole("button", { name: "极致" });
    fireEvent.click(mobileUltra);
    expect(mobilePeer.qualities.at(-1)).toEqual({
      preset: "custom",
      bitrateKbps: 100_000,
      fps: 120,
      codec: "auto",
    });
    expect(mobileUltra).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(screen.getByRole("button", { name: "自定义" }));
    const mobileBitrate = await screen.findByLabelText("码率 (Mbps)");
    const mobileFps = await screen.findByLabelText("帧率");
    const mobileCodec = screen.getByLabelText("编码", { selector: "select" }) as HTMLSelectElement;
    expect(Array.from(mobileCodec.options, (o) => o.value)).toEqual(["auto", "jpeg", "png", "h264"]);
    expect(mobileFps).toHaveAttribute("max", "144");
    fireEvent.change(mobileBitrate, { target: { value: "50" } });
    fireEvent.change(mobileFps, { target: { value: "200" } });
    fireEvent.change(mobileCodec, { target: { value: "h264" } });
    fireEvent.click(screen.getByRole("button", { name: "应用" }));
    expect(mobilePeer.qualities.at(-1)).toEqual({
      preset: "custom",
      bitrateKbps: 50_000,
      fps: 144,
      codec: "h264",
    });
  });

  it("immediately closes active peer with user_hangup on iwr:app-will-terminate, pagehide, and beforeunload", async () => {
    const { peer: peer1 } = await renderConnectedViewer();
    expect(peer1.closedWith).toBeNull();
    act(() => {
      window.dispatchEvent(new Event("iwr:app-will-terminate"));
    });
    expect(peer1.closedWith).toBe(CloseReasons.userHangup);

    cleanup();

    const { peer: peer2 } = await renderConnectedViewer();
    expect(peer2.closedWith).toBeNull();
    act(() => {
      window.dispatchEvent(new Event("pagehide"));
    });
    expect(peer2.closedWith).toBe(CloseReasons.userHangup);

    cleanup();

    const { peer: peer3 } = await renderConnectedViewer();
    expect(peer3.closedWith).toBeNull();
    act(() => {
      window.dispatchEvent(new Event("beforeunload"));
    });
    expect(peer3.closedWith).toBe(CloseReasons.userHangup);
  });

  it("Control Center mute switch (cc-audio-mute) toggles peer.setAudio and WebAudio playback mutes instantly with gain=0", async () => {
    const createdContexts: Array<{
      state: AudioContextState;
      currentTime: number;
      gainValue: number;
      sources: Array<{ startedAt: number; playbackRate: number; bufferLeft: Float32Array; bufferRight: Float32Array }>;
      resumeCalls: number;
    }> = [];

    class FakeAudioContext {
      state: AudioContextState = "suspended";
      currentTime = 1.0;
      destination = {};
      private readonly rec = {
        state: "suspended" as AudioContextState,
        currentTime: 1.0,
        gainValue: 1,
        sources: [] as Array<{ startedAt: number; playbackRate: number; bufferLeft: Float32Array; bufferRight: Float32Array }>,
        resumeCalls: 0,
      };
      constructor() {
        createdContexts.push(this.rec);
      }
      async resume() {
        this.rec.resumeCalls += 1;
        this.state = "running";
        this.rec.state = "running";
      }
      createGain() {
        const rec = this.rec;
        return {
          gain: {
            get value() {
              return rec.gainValue;
            },
            set value(v: number) {
              rec.gainValue = v;
            },
          },
          connect() {},
        };
      }
      createBuffer(_channels: number, length: number, _sampleRate: number) {
        const ch0 = new Float32Array(length);
        const ch1 = new Float32Array(length);
        return {
          getChannelData: (ch: number) => (ch === 0 ? ch0 : ch1),
          _ch0: ch0,
          _ch1: ch1,
        };
      }
      createBufferSource() {
        const rec = this.rec;
        const node = {
          buffer: null as unknown as { _ch0: Float32Array; _ch1: Float32Array } | null,
          playbackRate: { value: 1 },
          connect() {},
          start(when = 0) {
            rec.sources.push({
              startedAt: when,
              playbackRate: node.playbackRate.value,
              bufferLeft: node.buffer!._ch0.slice(),
              bufferRight: node.buffer!._ch1.slice(),
            });
          },
        };
        return node;
      }
    }

    const origAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext;
    (globalThis as { AudioContext?: unknown }).AudioContext = FakeAudioContext;
    try {
      const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const { peer } = await renderConnectedViewer({
        adapter: mobileAdapter,
        hostPatch: {
          audio: true,
          permissions: { control: true, clipboard: true, files: true, audio: true, terminal: true },
        },
      });

      await waitFor(() => expect(createdContexts.length).toBeGreaterThan(0));
      const ctx = createdContexts[0]!;
      expect(ctx.gainValue).toBe(1);

      // Incoming stereo audio frame schedules WebAudio buffer
      act(() => {
        peer.emit("audio", {
          sampleRate: 48_000,
          channels: 2,
          frameCount: 4,
          seq: 1,
          left: new Float32Array([0.1, 0.2, 0.3, 0.4]),
          right: new Float32Array([-0.1, -0.2, -0.3, -0.4]),
        });
      });
      expect(ctx.sources).toHaveLength(1);
      expect(Array.from(ctx.sources[0]!.bufferLeft)).toEqual([
        expect.closeTo(0.1),
        expect.closeTo(0.2),
        expect.closeTo(0.3),
        expect.closeTo(0.4),
      ]);

      // Open Control Center -> tile shows "静音" (unmuted, aria-pressed="false")
      fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
      const muteTile = await screen.findByTestId("cc-audio-mute");
      expect(muteTile).toHaveTextContent("静音");
      expect(muteTile).toHaveAttribute("aria-pressed", "false");

      // Tap Mute -> calls peer.setAudio(false), flips to "已静音" (aria-pressed="true"), and immediately sets gain=0
      fireEvent.click(muteTile);
      expect(peer.audio).toEqual([false]);
      expect(muteTile).toHaveTextContent("已静音");
      expect(muteTile).toHaveAttribute("aria-pressed", "true");
      expect(ctx.gainValue).toBe(0);

      // Tap Unmute -> calls peer.setAudio(true), flips back to "静音" (aria-pressed="false"), and sets gain=1
      fireEvent.click(muteTile);
      expect(peer.audio).toEqual([false, true]);
      expect(muteTile).toHaveTextContent("静音");
      expect(muteTile).toHaveAttribute("aria-pressed", "false");
      expect(ctx.gainValue).toBe(1);
    } finally {
      if (origAudioContext !== undefined) {
        (globalThis as { AudioContext?: unknown }).AudioContext = origAudioContext;
      } else {
        delete (globalThis as { AudioContext?: unknown }).AudioContext;
      }
    }
  });

  it("FileDrawer ignores out-of-order listFiles responses, preserves dir across lock/close, recovers from stuck error on reopen, and displays cancelled transfer errors", async () => {
    const { peer } = await renderConnectedViewer();
    const rootListing = {
      path: "C:\\Users\\alice",
      parent: null,
      sep: "\\",
      entries: [
        { name: "Docs", dir: true, size: 0, mtime: 1000 },
        { name: "Music", dir: true, size: 0, mtime: 1000 },
      ],
    };
    const docsListing = {
      path: "C:\\Users\\alice\\Docs",
      parent: "C:\\Users\\alice",
      sep: "\\",
      entries: [{ name: "spec.md", dir: false, size: 120, mtime: 2000 }],
    };
    const musicListing = {
      path: "C:\\Users\\alice\\Music",
      parent: "C:\\Users\\alice",
      sep: "\\",
      entries: [{ name: "track.mp3", dir: false, size: 512, mtime: 3000 }],
    };

    // 1. Stuck error recovery when open transitions false -> true
    let failRoot = true;
    let resolveDelayedDocs: ((res: typeof docsListing) => void) | null = null;
    vi.spyOn(peer, "listFiles").mockImplementation(async (dirPath) => {
      peer.listFilesCalls.push(dirPath);
      if (dirPath === null && failRoot) {
        throw new Error("Host OS is locked");
      }
      if (dirPath === null || dirPath === "C:\\Users\\alice") return rootListing;
      if (dirPath === "C:\\Users\\alice\\Docs") {
        return await new Promise<typeof docsListing>((resolve) => {
          resolveDelayedDocs = resolve;
        });
      }
      if (dirPath === "C:\\Users\\alice\\Music") return musicListing;
      throw new Error("not found");
    });

    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");
    expect(await within(drawer).findByText(/Host OS is locked/)).toBeInTheDocument();

    // Close and reopen -> clears error and retries loadDir automatically
    failRoot = false;
    fireEvent.click(within(drawer).getByRole("button", { name: "关闭" }));
    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const reopened = await screen.findByTestId("viewer-file-drawer");
    expect(await within(reopened).findByText("Docs")).toBeInTheDocument();

    // 2. Out-of-order stale response guard: click Docs (hangs), click breadcrumb to Music? Let's navigate via Music/Docs
    fireEvent.click(within(reopened).getByText("Docs"));
    expect(resolveDelayedDocs).not.toBeNull();
    // Navigate via upload-done or click Music? Since Docs is loading, let's click Refresh? Wait: openDir blocks while loading;
    // clicking breadcrumb back to root while Docs is still pending triggers a newer reqSeq!
    fireEvent.click(within(reopened).getByRole("button", { name: "alice" }));
    expect(await within(reopened).findByText("Music")).toBeInTheDocument();

    // Late Docs response arrives -> must NOT overwrite root listing!
    await act(async () => {
      resolveDelayedDocs!(docsListing);
      await Promise.resolve();
    });
    expect(within(reopened).getByText("Music")).toBeInTheDocument();
    expect(within(reopened).queryByText("spec.md")).not.toBeInTheDocument();

    // 3. Navigate into Music, then lock & unlock host -> FileDrawer restores Music instead of resetting to root!
    fireEvent.click(within(reopened).getByText("Music"));
    expect(await within(reopened).findByText("track.mp3")).toBeInTheDocument();

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    expect(screen.queryByTestId("viewer-file-drawer")).not.toBeInTheDocument();

    act(() => {
      peer.emit("screen-lock-changed", { locked: false, canUnlock: true, remainingAttempts: 5 });
    });
    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const afterUnlockDrawer = await screen.findByTestId("viewer-file-drawer");
    expect(await within(afterUnlockDrawer).findByText("track.mp3")).toBeInTheDocument();

    // 4. Host-cancelled transfer shows tr.error, while user-cancelled without tr.error does not
    act(() => {
      peer.emit("transfer", {
        id: "dl-locked",
        direction: "download",
        name: "track.mp3",
        size: 512,
        transferred: 0,
        bytesPerSec: 0,
        state: "cancelled",
        error: "Host OS is locked; unlock the device first.",
      });
      peer.emit("transfer", {
        id: "dl-user",
        direction: "download",
        name: "other.mp3",
        size: 512,
        transferred: 128,
        bytesPerSec: 0,
        state: "cancelled",
      });
    });
    expect(await within(afterUnlockDrawer).findByText("Host OS is locked; unlock the device first.")).toBeInTheDocument();
    expect(within(afterUnlockDrawer).getAllByRole("alert")).toHaveLength(1);
  });

  it("MobileViewerDock syncs --iwr-items-w from child offsetWidth (or scrollWidth fallback), observes children only, keeps chevrons mounted, and arbitrates mutual collapse/expand", async () => {
    const origScrollWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollWidth");
    const origOffsetWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetWidth");
    const origResizeObserver = globalThis.ResizeObserver;
    let islandScrollW = 184.2;
    let dockScrollW = 240; // simulates +8px transform overflow on scrollWidth when offsetWidth > 0
    let useChildOffsetWidth = false;
    const roCallbacks: Array<() => void> = [];
    const observedTargets = new Set<Element>();

    Object.defineProperty(HTMLElement.prototype, "scrollWidth", {
      configurable: true,
      get(this: HTMLElement) {
        if (this.classList?.contains("iwr-island__items")) return islandScrollW;
        if (this.classList?.contains("iwr-dock-bar__items")) return dockScrollW;
        return 0;
      },
    });
    Object.defineProperty(HTMLElement.prototype, "offsetWidth", {
      configurable: true,
      get(this: HTMLElement) {
        if (useChildOffsetWidth && this.parentElement?.classList?.contains("iwr-dock-bar__items")) {
          return 44;
        }
        return 0;
      },
    });
    class MockResizeObserver {
      private readonly cb: () => void;
      constructor(cb: ResizeObserverCallback) {
        this.cb = () => cb([], this as unknown as ResizeObserver);
        roCallbacks.push(this.cb);
      }
      observe(target: Element) {
        observedTargets.add(target);
      }
      unobserve(target: Element) {
        observedTargets.delete(target);
      }
      disconnect() {
        observedTargets.clear();
      }
    }
    globalThis.ResizeObserver = MockResizeObserver as unknown as typeof ResizeObserver;

    try {
      const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      await renderConnectedViewer({ adapter: mobileAdapter });

      const island = screen.getByTestId("mobile-dynamic-island");
      const dockBar = screen.getByTestId("mobile-dock-bar");
      const islandItems = island.querySelector(".iwr-island__items") as HTMLElement;
      const dockItems = dockBar.querySelector(".iwr-dock-bar__items") as HTMLElement;
      const islandChevron = island.querySelector(".iwr-island__chevron");
      const dockChevron = dockBar.querySelector(".iwr-dock-bar__chevron");

      expect(islandChevron).toBeInstanceOf(SVGElement);
      expect(dockChevron).toBeInstanceOf(SVGElement);
      expect(islandItems.style.getPropertyValue("--iwr-items-w")).toBe("185px");
      expect(dockItems.style.getPropertyValue("--iwr-items-w")).toBe("240px");

      // ResizeObserver must observe direct children ONLY, never the __items wrapper itself
      expect(observedTargets.has(islandItems)).toBe(false);
      expect(observedTargets.has(dockItems)).toBe(false);
      for (const child of Array.from(islandItems.children)) {
        expect(observedTargets.has(child)).toBe(true);
      }
      for (const child of Array.from(dockItems.children)) {
        expect(observedTargets.has(child)).toBe(true);
      }

      // Initial resting state: island expanded, dock collapsed
      expect(island).not.toHaveClass("iwr-island--collapsed");
      expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");
      expect(island.querySelector(".iwr-island__toggle .iwr-island__dot")).toBeNull();

      // Enable child offsetWidth (5 * 44 + 4 * 3 = 232px) -> ignores 240px scrollWidth transform overflow, and skips redundant writes
      useChildOffsetWidth = true;
      const dockBtnCount = dockItems.children.length;
      const expectedDockW = `${dockBtnCount * 44 + (dockBtnCount - 1) * 3}px`;
      const setPropSpy = vi.spyOn(dockItems.style, "setProperty");

      fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
      expect(dockBar).not.toHaveClass("iwr-dock-bar--collapsed");
      expect(island).toHaveClass("iwr-island--collapsed");
      expect(within(dockBar).getByRole("button", { name: "收起快捷栏" })).toHaveAttribute("aria-expanded", "true");
      expect(within(island).getByRole("button", { name: "展开状态胶囊" })).toHaveAttribute("aria-expanded", "false");
      expect(island.querySelector(".iwr-island__toggle .iwr-island__dot")).toBeInTheDocument();
      expect(island.querySelector(".iwr-island__chevron")).toBe(islandChevron);
      expect(dockBar.querySelector(".iwr-dock-bar__chevron")).toBe(dockChevron);
      expect(dockItems.style.getPropertyValue("--iwr-items-w")).toBe(expectedDockW);

      // Subsequent ResizeObserver tick with unchanged width must NOT call setProperty again
      setPropSpy.mockClear();
      islandScrollW = 218;
      act(() => {
        for (const cb of roCallbacks) cb();
      });
      expect(islandItems.style.getPropertyValue("--iwr-items-w")).toBe("218px");
      expect(setPropSpy).not.toHaveBeenCalled();

      // Summon island -> dock collapses mutually; chevrons still remain the exact same DOM nodes
      fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
      expect(island).not.toHaveClass("iwr-island--collapsed");
      expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");
      expect(island.querySelector(".iwr-island__toggle .iwr-island__dot")).toBeNull();
      expect(island.querySelector(".iwr-island__chevron")).toBe(islandChevron);
      expect(dockBar.querySelector(".iwr-dock-bar__chevron")).toBe(dockChevron);
    } finally {
      if (origScrollWidth) {
        Object.defineProperty(HTMLElement.prototype, "scrollWidth", origScrollWidth);
      } else {
        delete (HTMLElement.prototype as { scrollWidth?: number }).scrollWidth;
      }
      if (origOffsetWidth) {
        Object.defineProperty(HTMLElement.prototype, "offsetWidth", origOffsetWidth);
      } else {
        delete (HTMLElement.prototype as { offsetWidth?: number }).offsetWidth;
      }
      globalThis.ResizeObserver = origResizeObserver;
    }
  });

  it("renders semantic calm BlinkyMark moods on MobileViewerDock island (active, privacy, peek, dizzy) and triggers light haptic on mobile info toast", async () => {
    const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const haptics: string[] = [];
    mobileAdapter.triggerHaptic = (kind) => haptics.push(kind);
    const { peer } = await renderConnectedViewer({
      adapter: mobileAdapter,
      params: params({ mode: "control" }),
    });

    const island = screen.getByTestId("mobile-dynamic-island");
    const getIslandMark = () => within(island).getByTestId("blinky-mark");

    // Healthy control session -> active + calm
    expect(getIslandMark()).toHaveClass("iwr-blinky-mark--calm");
    expect(getIslandMark()).toHaveAttribute("data-blinky-mood", "active");

    // Privacy curtain ON -> privacy
    act(() => {
      peer.emit("privacy-state", true);
    });
    expect(getIslandMark()).toHaveAttribute("data-blinky-mood", "privacy");

    // High RTT (>= 120ms, poor tier) overrides to dizzy
    act(() => {
      peer.emit("stats", {
        rttMs: 185,
        fps: 60,
        bitrateKbps: 4200,
        width: 1280,
        height: 720,
        codec: "h264",
        route: "direct",
        packetLossPct: 0,
        framesDropped: 0,
        jitterBufferMs: 8,
      });
    });
    expect(getIslandMark()).toHaveAttribute("data-blinky-mood", "dizzy");
    expect(island.querySelector(".iwr-island__dot")).toHaveAttribute("data-rtt-tier", "poor");

    // Recover RTT + turn off privacy, then collapse island -> collapsed pebble carries calm BlinkyMark
    act(() => {
      peer.emit("stats", {
        rttMs: 22,
        fps: 60,
        bitrateKbps: 5000,
        width: 1280,
        height: 720,
        codec: "h264",
        route: "direct",
        packetLossPct: 0,
        framesDropped: 0,
        jitterBufferMs: 2,
      });
      peer.emit("privacy-state", false);
    });
    expect(getIslandMark()).toHaveAttribute("data-blinky-mood", "active");

    fireEvent.click(within(island).getByRole("button", { name: "收起状态胶囊" }));
    expect(island.querySelector(".iwr-island__toggle [data-testid='blinky-mark']")).toHaveAttribute("data-blinky-mood", "active");

    // Info toast shows happy calm BlinkyMark and triggers subtle light haptic on mobile
    haptics.length = 0;
    act(() => {
      peer.emit("notice", { level: "info", code: "clipboard_synced", text: "已同步剪贴板" });
    });
    const toast = (await screen.findByText("已同步剪贴板")).closest(".iwr-toast") as HTMLElement;
    const toastMark = within(toast).getByTestId("blinky-mark");
    expect(toastMark).toHaveClass("iwr-blinky-mark--calm");
    expect(toastMark).toHaveAttribute("data-blinky-mood", "happy");
    expect(haptics).toContain("light");
    cleanup();

    // View-only observer mode -> peek
    await renderConnectedViewer({
      adapter: createMockAdapter({ kind: "mobile", platform: "ios", canHost: false }),
      params: params({ mode: "view" }),
    });
    const viewIsland = screen.getByTestId("mobile-dynamic-island");
    expect(within(viewIsland).getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "peek");
  });

  it("supports FileDrawer folder picker (webkitdirectory), recursive folder drag-and-drop, and folder ZIP download button", async () => {
    const { adapter, peer } = await renderConnectedViewer();
    const rootPath = "C:\\Users\\alice\\Downloads\\iwRemote";
    peer.fs.set("~", {
      path: rootPath,
      parent: null,
      sep: "\\",
      entries: [{ name: "Photos", dir: true, size: 0, mtime: 2000 }],
    });

    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");
    expect(await within(drawer).findByText("Photos")).toBeInTheDocument();

    // 1. Clicking "下载压缩包 (.zip)" on a folder row downloads `<dir>.zip` without navigating into the folder.
    const zipBtn = within(drawer).getByTestId("download-dir-zip-Photos");
    expect(zipBtn).toHaveTextContent("下载压缩包 (.zip)");
    fireEvent.click(zipBtn);
    await waitFor(() => expect(peer.downloads).toHaveLength(1));
    expect(peer.downloads[0]?.path).toBe(`${rootPath}\\Photos`);
    expect(adapter.mock.sinks).toHaveLength(1);
    expect(peer.listFilesCalls).toEqual([null]);

    // 2. Folder picker input (`webkitdirectory`) preserves nested relative paths.
    const folderInput = within(drawer).getByTestId("viewer-folder-input") as HTMLInputElement;
    const nestedFile = new File(["hello-folder"], "readme.md", { type: "text/markdown" });
    Object.defineProperty(nestedFile, "webkitRelativePath", {
      configurable: true,
      value: "MyFolder/docs/readme.md",
    });
    fireEvent.change(folderInput, { target: { files: [nestedFile] } });
    await waitFor(() => expect(peer.uploads).toHaveLength(1));
    expect(peer.uploads[0]?.source.name).toBe("MyFolder/docs/readme.md");
    expect(peer.uploads[0]?.options).toEqual({ relativePath: "MyFolder/docs/readme.md" });

    // 3. Recursive drag-and-drop directory traversal via `webkitGetAsEntry` (multi-batch DirectoryReader).
    const dropzone = within(drawer).getByText("拖动文件到这里上传到对方电脑").closest(".iwr-dropzone")!;
    const f1 = new File(["a"], "one.txt", { type: "text/plain" });
    const f2 = new File(["b"], "two.txt", { type: "text/plain" });
    let rootBatches = 0;
    let subBatches = 0;
    const mockDirEntry = {
      isFile: false,
      isDirectory: true,
      name: "DroppedAlbum",
      createReader: () => ({
        readEntries: (cb: (entries: unknown[]) => void) => {
          rootBatches += 1;
          if (rootBatches === 1) {
            cb([
              {
                isFile: true,
                isDirectory: false,
                name: "one.txt",
                file: (ok: (f: File) => void) => ok(f1),
              },
            ]);
          } else if (rootBatches === 2) {
            cb([
              {
                isFile: false,
                isDirectory: true,
                name: "2026",
                createReader: () => ({
                  readEntries: (subCb: (entries: unknown[]) => void) => {
                    subBatches += 1;
                    if (subBatches === 1) {
                      subCb([
                        {
                          isFile: true,
                          isDirectory: false,
                          name: "two.txt",
                          file: (ok: (f: File) => void) => ok(f2),
                        },
                      ]);
                    } else {
                      subCb([]);
                    }
                  },
                }),
              },
            ]);
          } else {
            cb([]);
          }
        },
      }),
    };

    fireEvent.drop(dropzone, {
      dataTransfer: {
        types: ["Files"],
        files: [],
        items: [{ kind: "file", webkitGetAsEntry: () => mockDirEntry }],
      },
    });

    await waitFor(() => expect(peer.uploads).toHaveLength(3));
    const relPaths = peer.uploads.slice(1).map((u) => u.options?.relativePath);
    expect(relPaths).toEqual(["DroppedAlbum/2026/two.txt", "DroppedAlbum/one.txt"]);
  });
});
