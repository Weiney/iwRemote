import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MAX_CLIPBOARD_TEXT, toBase64, type ViewerParams } from "@iwr/protocol";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { ConnectingOverlay, ErrorOverlay } from "../../src/viewer/ViewerOverlays";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-polish",
    addr: "192.168.1.88:21120",
    altAddrs: ["100.64.0.88:21120"],
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Studio-PC",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function renderViewer(opts: {
  params?: ViewerParams;
  adapter?: MockAdapter;
  connect?: boolean;
  hostPatch?: Parameters<FakePeer["connect"]>[0];
  onCreatePeer?: (peer: FakePeer) => void;
} = {}) {
  const adapter = opts.adapter ?? createMockAdapter();
  const { factory: baseFactory, peers } = createFakePeerFactory();
  const factory: typeof baseFactory = (peerOpts) => {
    const p = baseFactory(peerOpts) as FakePeer;
    opts.onCreatePeer?.(p);
    return p;
  };
  await adapter.openViewer(opts.params ?? buildParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId={opts.params?.sessionId ?? "s-polish"} />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0]!;
  if (opts.connect !== false) {
    act(() => void peer.connect(opts.hostPatch));
  }
  return { adapter, peer, peers, ...utils };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("Viewer input safety, Escape isolation, F11 & SoftKeyboardBar", () => {
  it("prevents default on Mouse Back (3), Forward (4), and Middle (1) on VideoStage and window capture", async () => {
    await renderViewer();
    const stage = await screen.findByTestId("viewer-stage");

    for (const button of [1, 3, 4]) {
      const pd = new MouseEvent("pointerdown", { button, bubbles: true, cancelable: true });
      const pu = new MouseEvent("pointerup", { button, bubbles: true, cancelable: true });
      const md = new MouseEvent("mousedown", { button, bubbles: true, cancelable: true });
      const mu = new MouseEvent("mouseup", { button, bubbles: true, cancelable: true });
      const aux = new MouseEvent("auxclick", { button, bubbles: true, cancelable: true });

      stage.dispatchEvent(pd);
      stage.dispatchEvent(pu);
      stage.dispatchEvent(md);
      stage.dispatchEvent(mu);
      stage.dispatchEvent(aux);

      expect(pd.defaultPrevented).toBe(true);
      expect(pu.defaultPrevented).toBe(true);
      expect(md.defaultPrevented).toBe(true);
      expect(mu.defaultPrevented).toBe(true);
      expect(aux.defaultPrevented).toBe(true);
    }

    // Window capture prevents Back/Forward even outside stage (e.g. on toolbar)
    const toolbar = screen.getByTestId("viewer-toolbar");
    for (const button of [3, 4]) {
      const mu = new MouseEvent("mouseup", { button, bubbles: true, cancelable: true });
      const aux = new MouseEvent("auxclick", { button, bubbles: true, cancelable: true });
      toolbar.dispatchEvent(mu);
      toolbar.dispatchEvent(aux);
      expect(mu.defaultPrevented).toBe(true);
      expect(aux.defaultPrevented).toBe(true);
    }
  });

  it("Escape closes topmost local overlay (FileDrawer, WorkbenchSheet, SoftKeyboardBar, toolbar menu) without leaking Escape to host and refocuses keysink", async () => {
    const { peer, container } = await renderViewer();
    const keysink = container.querySelector('[data-iwr-keysink="true"]') as HTMLInputElement;
    expect(keysink).toBeTruthy();
    expect(document.activeElement).toBe(keysink);

    // 1. Open FileDrawer -> Escape closes FileDrawer, zero remote Escape, refocuses keysink
    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    expect(await screen.findByTestId("viewer-file-drawer")).toBeInTheDocument();
    peer.inputs.length = 0;

    const esc1 = new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true, cancelable: true });
    act(() => void window.dispatchEvent(esc1));
    expect(esc1.defaultPrevented).toBe(true);
    expect(screen.queryByTestId("viewer-file-drawer")).not.toBeInTheDocument();
    expect(peer.inputs).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(keysink));

    // 2. Open WorkbenchSheet -> Escape closes WorkbenchSheet without leaking Escape
    fireEvent.click(screen.getByRole("button", { name: "应用工作台" }));
    expect(await screen.findByRole("dialog", { name: "应用控制台" })).toBeInTheDocument();
    peer.inputs.length = 0;
    act(() => void window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true, cancelable: true })));
    expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument();
    expect(peer.inputs).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(keysink));

    // 3. Open SoftKeyboardBar -> physical Tab & ArrowRight forward, Escape blurs & closes bar
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));
    expect(await screen.findByTestId("viewer-keybar")).toBeInTheDocument();
    const softInput = screen.getByTestId("viewer-soft-input") as HTMLTextAreaElement;
    peer.inputs.length = 0;

    fireEvent.keyDown(softInput, { key: "Tab", code: "Tab" });
    fireEvent.keyDown(softInput, { key: "ArrowRight", code: "ArrowRight" });
    fireEvent.keyDown(softInput, { key: "F5", code: "F5" });
    expect(peer.inputs).toEqual([
      { t: "kd", code: "Tab" },
      { t: "ku", code: "Tab" },
      { t: "kd", code: "ArrowRight" },
      { t: "ku", code: "ArrowRight" },
      { t: "kd", code: "F5" },
      { t: "ku", code: "F5" },
    ]);

    peer.inputs.length = 0;
    act(() => void window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true, cancelable: true })));
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    expect(peer.inputs).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(keysink));

    // 4. Open toolbar menu -> Escape closes menu without sending Escape to remote
    fireEvent.click(screen.getByRole("button", { name: "画质" }));
    expect(screen.getByRole("button", { name: "高清" })).toBeInTheDocument();
    peer.inputs.length = 0;
    act(() => void window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true, cancelable: true })));
    expect(screen.queryByRole("button", { name: "高清" })).not.toBeInTheDocument();
    expect(peer.inputs).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(keysink));
  });

  it("does not hijack keys when focus is on toolbar button or drawer, and toggles fullscreen on F11 in view/file modes", async () => {
    const adapter = createMockAdapter();
    const setFsSpy = vi.spyOn(adapter, "setFullscreen");
    const { peer } = await renderViewer({ adapter });

    const audioBtn = screen.getByRole("button", { name: "声音" });
    audioBtn.focus();
    peer.inputs.length = 0;
    const spaceEv = new KeyboardEvent("keydown", { code: "Space", key: " ", bubbles: true, cancelable: true });
    audioBtn.dispatchEvent(spaceEv);
    expect(spaceEv.defaultPrevented).toBe(false);
    expect(peer.inputs).toEqual([]);

    // F11 toggles fullscreen ON and OFF
    act(() => void window.dispatchEvent(new KeyboardEvent("keydown", { key: "F11", code: "F11", bubbles: true, cancelable: true })));
    await waitFor(() => expect(setFsSpy).toHaveBeenCalledWith(true));
    expect(await screen.findByRole("button", { name: "退出全屏" })).toBeInTheDocument();
    act(() => void window.dispatchEvent(new KeyboardEvent("keydown", { key: "F11", code: "F11", bubbles: true, cancelable: true })));
    await waitFor(() => expect(setFsSpy).toHaveBeenCalledWith(false));
    expect(await screen.findByRole("button", { name: "全屏" })).toBeInTheDocument();

    // Also works in view and file modes
    cleanup();
    const adapter2 = createMockAdapter();
    const setFsSpy2 = vi.spyOn(adapter2, "setFullscreen");
    await renderViewer({ adapter: adapter2, params: buildParams({ sessionId: "s-view", mode: "view" }) });
    act(() => void window.dispatchEvent(new KeyboardEvent("keydown", { key: "F11", code: "F11", bubbles: true, cancelable: true })));
    await waitFor(() => expect(setFsSpy2).toHaveBeenCalledWith(true));

    cleanup();
    const adapter3 = createMockAdapter();
    const setFsSpy3 = vi.spyOn(adapter3, "setFullscreen");
    await renderViewer({ adapter: adapter3, params: buildParams({ sessionId: "s-file", mode: "file" }) });
    act(() => void window.dispatchEvent(new KeyboardEvent("keydown", { key: "F11", code: "F11", bubbles: true, cancelable: true })));
    await waitFor(() => expect(setFsSpy3).toHaveBeenCalledWith(true));
  });
});

describe("Viewer overlays, approval countdown, password clearing, secure_desktop & live quality sync", () => {
  it("ConnectingOverlay orders steps connect -> auth -> approval (33% -> 67% -> 92%) and ticks live 30s approval countdown", () => {
    vi.useFakeTimers();
    const onCancel = vi.fn();
    const { rerender, container } = render(
      <ConnectingOverlay targetName="Host-A" peerState="connecting" onCancel={onCancel} />,
    );

    const stepLabels = [...container.querySelectorAll(".iwr-steps__item")].map((el) => el.textContent);
    expect(stepLabels).toEqual(["建立连接", "验证中", "等待对方同意"]);
    expect(screen.getByText("建立连接")).toHaveAttribute("aria-current", "step");
    expect((container.querySelector(".iwr-steps-bar__fill") as HTMLElement).style.width).toBe("33%");

    rerender(<ConnectingOverlay targetName="Host-A" peerState="authenticating" onCancel={onCancel} />);
    expect(screen.getByText("验证中")).toHaveAttribute("aria-current", "step");
    expect((container.querySelector(".iwr-steps-bar__fill") as HTMLElement).style.width).toBe("67%");

    rerender(<ConnectingOverlay targetName="Host-A" peerState="awaiting-approval" onCancel={onCancel} />);
    expect(screen.getByText("等待对方同意")).toHaveAttribute("aria-current", "step");
    expect((container.querySelector(".iwr-steps-bar__fill") as HTMLElement).style.width).toBe("92%");
    expect(screen.getByText("等待主机确认（还剩 30s）")).toBeInTheDocument();

    act(() => {
      vi.advanceTimersByTime(3_000);
    });
    expect(screen.getByText("等待主机确认（还剩 27s）")).toBeInTheDocument();
  });

  it("ErrorOverlay renders 重新连接 primary button calling onRetry alongside 关闭", () => {
    const onRetry = vi.fn();
    const onClose = vi.fn();
    render(
      <ErrorOverlay
        closedReason="timeout"
        authFail={null}
        reconnectError={null}
        onRetry={onRetry}
        onClose={onClose}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "重新连接" }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("preserves AuthDialog remember checkbox across bad_password retry, only saves after connected, and clears all matching keys when remember=false", async () => {
    const adapter = createMockAdapter();
    await adapter.setSavedPassword("192.168.1.88:21120", "old-pw");
    await adapter.setSavedPassword("100.64.0.88:21120", "old-pw");
    await adapter.setSavedPassword("f1e2d3c4b5a69788", "old-pw");
    await adapter.setSavedPassword("10.0.0.5:21120", "old-pw");
    await adapter.upsertAddressBook({
      id: "ab-1",
      addr: "10.0.0.5:21120",
      altAddrs: ["192.168.1.88:21120"],
      fingerprint: "f1e2d3c4b5a69788",
      alias: "Studio",
    });

    const saveSpy = vi.spyOn(adapter, "setSavedPassword");
    const { peer } = await renderViewer({ adapter, connect: false });

    act(() =>
      peer.emit("auth-required", {
        reason: "initial",
        methods: ["password"],
        host: { fingerprint: "f1e2d3c4b5a69788", name: "Studio-PC", platform: "windows" },
      }),
    );

    const rememberBox = (await screen.findByLabelText("记住密码")) as HTMLInputElement;
    fireEvent.click(rememberBox);
    expect(rememberBox.checked).toBe(true);
    fireEvent.change(screen.getByLabelText("密码"), { target: { value: "wrong-pw" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));

    // Password must NOT be saved before auth succeeds!
    expect(saveSpy).not.toHaveBeenCalled();

    // Host rejects with bad_password -> remember checkbox stays checked!
    act(() =>
      peer.emit("auth-required", {
        reason: "bad_password",
        remaining: 4,
        methods: ["password"],
        host: { fingerprint: "f1e2d3c4b5a69788", name: "Studio-PC", platform: "windows" },
      }),
    );

    const retryRemember = (await screen.findByLabelText("记住密码")) as HTMLInputElement;
    expect(retryRemember.checked).toBe(true);

    // User unchecks remember and submits valid password -> clears ALL matching keys on connected!
    fireEvent.click(retryRemember);
    expect(retryRemember.checked).toBe(false);
    fireEvent.change(screen.getByLabelText("密码"), { target: { value: "good-pw" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    act(() => void peer.connect());

    await waitFor(async () => {
      expect(await adapter.getSavedPassword("192.168.1.88:21120")).toBeNull();
      expect(await adapter.getSavedPassword("100.64.0.88:21120")).toBeNull();
      expect(await adapter.getSavedPassword("f1e2d3c4b5a69788")).toBeNull();
      expect(await adapter.getSavedPassword("10.0.0.5:21120")).toBeNull();
    });
  });

  it("renders secure_desktop banner and clears it when a video frame arrives, and forwards live adapter.onSettings quality updates", async () => {
    const adapter = createMockAdapter();
    const { peer } = await renderViewer({ adapter });

    act(() => {
      peer.emit("notice", {
        level: "warn",
        code: "secure_desktop",
        text: "远端正在 UAC/锁屏安全桌面",
      });
    });

    expect(await screen.findByTestId("viewer-secure-desktop-banner")).toHaveTextContent(
      "远端正在 UAC/锁屏安全桌面",
    );

    act(() => {
      peer.emit("frame", {
        codec: "jpeg",
        seq: 1,
        width: 1280,
        height: 720,
        timestampMs: 10,
        bytes: new Uint8Array([0xff, 0xd8]),
      });
    });
    await waitFor(() =>
      expect(screen.queryByTestId("viewer-secure-desktop-banner")).not.toBeInTheDocument(),
    );

    // Live quality update from settings forwards immediately to peer.setQuality
    await act(async () => {
      await adapter.updateSettings({ quality: { preset: "smooth", codec: "jpeg" } });
    });
    await waitFor(() =>
      expect(peer.qualities).toContainEqual({ preset: "smooth", codec: "jpeg" }),
    );
  });
});

describe("Multi-drive FileDrawer, mkdir, error recovery, clipboard pull & Workbench polish", () => {
  it("supports Windows multi-drive 此电脑 root, 新建文件夹, PermissionDenied recovery, 0 B transfer progress & error display", async () => {
    const adapter = createMockAdapter();
    const revealSpy = vi.fn();
    adapter.revealDownload = revealSpy;
    const mkdirCalls: Array<{ parent: string | null; name: string }> = [];

    const { peer } = await renderViewer({
      adapter,
      onCreatePeer: (p) => {
        p.createDirectory = async (parent, name) => {
          mkdirCalls.push({ parent, name });
          const next = parent ? `${parent}\\${name}` : name;
          const existing = p.fs.get(parent ?? "~");
          if (existing) {
            existing.entries = [...existing.entries, { name, dir: true, size: 0, mtime: 2000 }];
          }
          return next;
        };
      },
    });

    peer.fs.set("~", {
      path: "",
      parent: null,
      sep: "\\",
      entries: [
        { name: "C:\\", dir: true, size: 0, mtime: 0 },
        { name: "D:\\", dir: true, size: 0, mtime: 0 },
      ],
    });
    peer.fs.set("C:\\", {
      path: "C:\\",
      parent: "",
      sep: "\\",
      entries: [
        { name: "Users", dir: true, size: 0, mtime: 1000 },
        { name: "System Volume Information", dir: true, size: 0, mtime: 1000 },
      ],
    });
    peer.fs.set("C:\\Users", {
      path: "C:\\Users",
      parent: "C:\\",
      sep: "\\",
      entries: [],
    });

    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");

    // Root "" displays "此电脑" and disables 新建文件夹
    expect(await within(drawer).findByRole("button", { name: "此电脑" })).toBeInTheDocument();
    const newFolderBtn = within(drawer).getByRole("button", { name: "新建文件夹" });
    expect(newFolderBtn).toBeDisabled();

    // Open C:\ -> joinRemotePath("C:\\", "Users", "\\") must be "C:\\Users"
    fireEvent.click(within(drawer).getByText("C:\\"));
    expect(await within(drawer).findByText("Users")).toBeInTheDocument();
    expect(newFolderBtn).not.toBeDisabled();

    // Enter locked subfolder -> error shown, 上一级 & 刷新 stay enabled and recover to C:\
    fireEvent.click(within(drawer).getByText("System Volume Information"));
    expect(await within(drawer).findByText(/无法读取目录/)).toBeInTheDocument();
    const upBtn = within(drawer).getByRole("button", { name: "上一级" });
    const refreshBtn = within(drawer).getByRole("button", { name: "刷新" });
    expect(upBtn).not.toBeDisabled();
    expect(refreshBtn).not.toBeDisabled();

    fireEvent.click(upBtn);
    expect(await within(drawer).findByText("Users")).toBeInTheDocument();

    // Open Users and create a new folder via Enter
    fireEvent.click(within(drawer).getByText("Users"));
    expect(await within(drawer).findByText("空文件夹")).toBeInTheDocument();
    expect(peer.listFilesCalls.at(-1)).toBe("C:\\Users");

    fireEvent.click(newFolderBtn);
    const mkdirInput = await within(drawer).findByPlaceholderText("输入文件夹名称");
    fireEvent.change(mkdirInput, { target: { value: "MyDocs" } });
    fireEvent.submit(mkdirInput.closest("form")!);

    await waitFor(() =>
      expect(mkdirCalls).toEqual([{ parent: "C:\\Users", name: "MyDocs" }]),
    );
    expect(await within(drawer).findByText("MyDocs")).toBeInTheDocument();

    // 0 B completed download shows 100% progress & reveal button; failed transfer displays error text
    act(() => {
      peer.emit("transfer", {
        id: "dl-zero",
        direction: "download",
        name: "empty.txt",
        size: 0,
        transferred: 0,
        bytesPerSec: 0,
        state: "done",
        path: "C:\\Downloads\\empty.txt",
      });
      peer.emit("transfer", {
        id: "up-err",
        direction: "upload",
        name: "locked.bin",
        size: 100,
        transferred: 0,
        bytesPerSec: 0,
        state: "error",
        error: "Disk full",
      });
    });

    const zeroRow = within(drawer).getByText(/empty\.txt/).closest(".iwr-transfer") as HTMLElement;
    expect((zeroRow.querySelector(".iwr-progress__fill") as HTMLElement).style.width).toBe("100%");
    fireEvent.click(within(zeroRow).getByRole("button", { name: "打开所在位置" }));
    expect(revealSpy).toHaveBeenCalledWith("C:\\Downloads\\empty.txt");
    expect(within(drawer).getByText("Disk full")).toBeInTheDocument();
  });

  it("silently seeds clipboard on connect, validates empty/oversized clipboard, pulls remote clipboard without echo, and reveals screenshot", async () => {
    const adapter = createMockAdapter();
    adapter.mock.clipboard = "stale-pre-session-text";
    const revealSpy = vi.fn();
    adapter.revealDownload = revealSpy;
    let pullResult = "from-remote-host";

    const { peer } = await renderViewer({
      adapter,
      onCreatePeer: (p) => {
        p.pullClipboard = async () => pullResult;
      },
    });

    // Wait for silent seed, then fire window focus -> stale text must NOT be pushed!
    await new Promise((r) => setTimeout(r, 15));
    act(() => void window.dispatchEvent(new Event("focus")));
    await new Promise((r) => setTimeout(r, 15));
    expect(peer.clipboardSent).toEqual([]);

    // Empty local clipboard shows toast
    adapter.mock.clipboard = "";
    fireEvent.click(screen.getByRole("button", { name: "发送本机剪贴板" }));
    expect(await screen.findByText("本机剪贴板为空")).toBeInTheDocument();

    // Oversized local clipboard (> 1 MB) shows warning toast and does NOT send
    adapter.mock.clipboard = "x".repeat(MAX_CLIPBOARD_TEXT + 1);
    fireEvent.click(screen.getByRole("button", { name: "发送本机剪贴板" }));
    expect(await screen.findByText(/超过 1 MB/)).toBeInTheDocument();
    expect(peer.clipboardSent).toEqual([]);

    // Pull remote clipboard -> writes to local adapter, shows toast, does NOT echo back
    fireEvent.click(screen.getByRole("button", { name: "读取远端剪贴板" }));
    await waitFor(() => expect(adapter.mock.clipboard).toBe("from-remote-host"));
    expect(await screen.findByText("已读取远端剪贴板")).toBeInTheDocument();
    expect(peer.clipboardSent).toEqual([]);

    // Empty remote clipboard shows empty toast
    pullResult = "";
    fireEvent.click(screen.getByRole("button", { name: "读取远端剪贴板" }));
    expect(await screen.findByText("远端剪贴板为空")).toBeInTheDocument();

    // Lossless screenshot shows actionable toast to reveal folder
    peer.screenshotResult = {
      dataB64: toBase64(new Uint8Array([137, 80, 78, 71])),
      width: 100,
      height: 100,
    };
    fireEvent.click(screen.getByRole("button", { name: "无损截图" }));
    const toastRevealBtn = await screen.findByRole("button", { name: "打开所在位置" });
    fireEvent.click(toastRevealBtn);
    expect(revealSpy).toHaveBeenCalledTimes(1);
  });

  it("hides workbench when capability is false, hides 关闭虚拟屏 on physical display, applies custom quality on Enter, and refreshes/closes WorkbenchSheet", async () => {
    // 1. windowWorkbench === false hides button
    await renderViewer({
      hostPatch: {
        capabilities: {
          virtualDisplay: false,
          virtualDisplayDriver: "none",
          privacyCurtain: false,
          windowWorkbench: false,
        },
      },
    });
    expect(screen.queryByRole("button", { name: "应用工作台" })).not.toBeInTheDocument();

    // Active display is physical -> 虚拟屏 toggle button starts unpressed (no popover menuitem)
    expect(screen.getByRole("button", { name: "虚拟屏" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.queryByRole("menuitem", { name: "关闭虚拟屏" })).not.toBeInTheDocument();
    cleanup();

    // 2. Workbench auto-refresh 150ms after maximize + focus closes sheet & refocuses keysink + custom quality Enter
    const { peer, container } = await renderViewer();
    const keysink = container.querySelector('[data-iwr-keysink="true"]') as HTMLInputElement;
    peer.windows = [{ id: "w1", title: "Editor", appName: "Code", minimized: false }];

    // Press Enter in custom quality Mbps input applies immediately
    fireEvent.click(screen.getByRole("button", { name: "画质" }));
    fireEvent.click(screen.getByRole("button", { name: "自定义" }));
    const mbpsInput = screen.getByLabelText("码率 (Mbps)") as HTMLInputElement;
    fireEvent.change(mbpsInput, { target: { value: "20" } });
    fireEvent.keyDown(mbpsInput, { key: "Enter", code: "Enter" });
    expect(peer.qualities.at(-1)).toMatchObject({ preset: "custom", bitrateKbps: 20_000 });

    // WorkbenchSheet auto-refresh & focus close
    fireEvent.click(screen.getByRole("button", { name: "应用工作台" }));
    const dialog = await screen.findByRole("dialog", { name: "应用控制台" });
    expect(await within(dialog).findByText("Editor")).toBeInTheDocument();
    expect(peer.listWindowsCalls).toBe(1);

    vi.useFakeTimers();
    fireEvent.click(within(dialog).getByRole("button", { name: "最大化" }));
    expect(peer.windowActions).toContainEqual({ windowId: "w1", action: "maximize" });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(160);
    });
    expect(peer.listWindowsCalls).toBe(2);

    vi.useRealTimers();
    fireEvent.click(within(dialog).getByRole("button", { name: "切换至此" }));
    expect(peer.windowActions).toContainEqual({ windowId: "w1", action: "focus" });
    expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument();
    await waitFor(() => expect(document.activeElement).toBe(keysink));
  });

  it("direct toolbar actions return keyboard focus to keysink and ViewerParams.rememberPassword persists only after connected", async () => {
    const { peer, peers, adapter, container } = await renderViewer({
      connect: false,
      params: buildParams({
        addr: "192.168.1.50:21120",
        expectedFingerprint: undefined,
        password: "verified99",
        rememberPassword: true,
      }),
    });
    const saveSpy = vi.spyOn(adapter, "setSavedPassword");

    // Not persisted before auth succeeds
    expect(saveSpy).not.toHaveBeenCalled();

    // Once connected, persists under both addr and verified hostInfo.fingerprint
    act(() => void peer.connect({ fingerprint: "03396219237f75a6" }));
    await waitFor(() => expect(saveSpy).toHaveBeenCalledWith("192.168.1.50:21120", "verified99"));
    expect(saveSpy).toHaveBeenCalledWith("03396219237f75a6", "verified99");

    // Clicking direct non-popover toolbar buttons (e.g. Stats) restores focus to keysink
    const keysink = container.querySelector('[data-iwr-keysink="true"]') as HTMLInputElement;
    const statsBtn = screen.getByRole("button", { name: "统计信息" });
    statsBtn.focus();
    expect(document.activeElement).toBe(statsBtn);
    fireEvent.click(statsBtn);
    expect(document.activeElement).toBe(keysink);

    // Subsequent key press reaches remote peer immediately
    fireEvent.keyDown(window, { key: "k", code: "KeyK" });
    expect(peer.inputs.some((i) => i.t === "kd" && i.code === "KeyK")).toBe(true);

    // Reconnecting after a prior connected session must NOT re-persist stale rememberPassword
    saveSpy.mockClear();
    act(() => peer.close("host_disconnect"));
    const retryBtn = await screen.findByRole("button", { name: "重新连接" });
    fireEvent.click(retryBtn);
    await waitFor(() => expect(peers.length).toBe(2));
    act(() => void peers[1]!.connect({ fingerprint: "03396219237f75a6" }));
    await waitFor(() => expect(screen.getByTestId("viewer-toolbar")).toBeInTheDocument());
    expect(saveSpy).not.toHaveBeenCalled();
  });
});

describe("Viewer transition smoothness, spinners & loading skeletons", () => {
  it("suppresses ConnectingOverlay backdrop while AuthDialog is open, shows waiting sheen in awaiting-approval, and cross-fades cleanly after connect", async () => {
    const { peer, container } = await renderViewer({ connect: false });

    const connectingOverlay = container.querySelector(".iwr-overlay--connecting");
    expect(connectingOverlay).toBeInTheDocument();
    expect(connectingOverlay).not.toHaveClass("iwr-overlay--suppressed");

    // AuthDialog opens -> ConnectingOverlay suppresses duplicate backdrop & card
    act(() =>
      peer.emit("auth-required", {
        reason: "initial",
        methods: ["password", "approve"],
        host: { fingerprint: "f1e2d3c4b5a69788", name: "Studio-PC", platform: "windows" },
      }),
    );
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(container.querySelector(".iwr-overlay--connecting")).toHaveClass("iwr-overlay--suppressed");

    // Requesting approval restores ConnectingOverlay and renders live sheen + countdown meter
    fireEvent.click(screen.getByRole("button", { name: "请求对方同意" }));
    act(() => peer.setState("awaiting-approval"));
    expect(container.querySelector(".iwr-overlay--connecting")).not.toHaveClass("iwr-overlay--suppressed");
    expect(container.querySelector(".iwr-steps-bar__fill")).toHaveClass("iwr-steps-bar__fill--waiting");
    expect(container.querySelector(".iwr-approval-meter__fill")).toBeInTheDocument();

    // Connect settles via 220ms fallback + 180ms cross-fade without blocking toolbar interactions
    vi.useFakeTimers();
    act(() => void peer.connect());
    const canvas = screen.getByTestId("remote-canvas");
    expect(container.querySelector(".iwr-overlay--connecting")).toHaveClass("iwr-overlay--settling");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(230);
    });
    expect(canvas).toHaveClass("iwr-video--ready");
    expect(container.querySelector(".iwr-overlay--connecting")).toHaveClass("iwr-overlay--leaving");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(190);
    });
    expect(container.querySelector(".iwr-overlay--connecting")).not.toBeInTheDocument();
  });

  it("shows loading spinner on Screenshot button while capturing and smoothly toggles ViewerToolbar collapse/expand", async () => {
    let resolveShot!: (v: { dataB64: string; width: number; height: number }) => void;
    const { peer } = await renderViewer({
      onCreatePeer: (p) => {
        p.captureScreenshot = () =>
          new Promise((res) => {
            p.captureScreenshotCalls += 1;
            resolveShot = res;
          });
      },
    });

    const shotBtn = screen.getByRole("button", { name: "无损截图" });
    fireEvent.click(shotBtn);
    expect(shotBtn).toBeDisabled();
    expect(shotBtn).toHaveAttribute("aria-busy", "true");
    expect(shotBtn.querySelector(".iwr-v-spin")).toBeInTheDocument();

    await act(async () => {
      resolveShot({
        dataB64: toBase64(new Uint8Array([137, 80, 78, 71])),
        width: 100,
        height: 100,
      });
    });
    await waitFor(() => expect(shotBtn).not.toBeDisabled());
    expect(shotBtn.querySelector(".iwr-v-spin")).not.toBeInTheDocument();
    expect(peer.captureScreenshotCalls).toBe(1);

    // Collapse & expand toolbar smoothly while keeping data-testid="viewer-toolbar" mounted
    fireEvent.click(screen.getByRole("button", { name: "收起工具栏" }));
    expect(screen.getByTestId("viewer-toolbar")).toHaveClass("iwr-toolbar-wrap--collapsed");
    const expandBtn = screen.getByRole("button", { name: "展开工具栏" });
    fireEvent.click(expandBtn);
    expect(screen.getByTestId("viewer-toolbar")).not.toHaveClass("iwr-toolbar-wrap--collapsed");
    expect(screen.getByRole("button", { name: "收起工具栏" })).toBeInTheDocument();
  });

  it("renders skeleton loaders with accessible loading status in FileDrawer and WorkbenchSheet and spins FileDrawer refresh", async () => {
    let resolveFiles!: (res: { path: string; parent: string | null; sep: "/"; entries: [] }) => void;
    let resolveWindows!: (list: []) => void;

    await renderViewer({
      onCreatePeer: (p) => {
        p.listFiles = () =>
          new Promise((res) => {
            resolveFiles = res;
          });
        p.listWindows = () =>
          new Promise((res) => {
            resolveWindows = res;
          });
      },
    });

    // FileDrawer skeleton + spinning RefreshCw
    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");
    expect(within(drawer).getByRole("status")).toHaveTextContent("加载中…");
    expect(drawer.querySelectorAll(".iwr-skeleton-row").length).toBeGreaterThanOrEqual(3);
    expect(within(drawer).getByRole("button", { name: "刷新" }).querySelector(".iwr-v-spin")).toBeInTheDocument();

    await act(async () => {
      resolveFiles({ path: "/home", parent: null, sep: "/", entries: [] });
    });
    expect(await within(drawer).findByText("空文件夹")).toBeInTheDocument();
    expect(within(drawer).getByRole("button", { name: "刷新" }).querySelector(".iwr-v-spin")).not.toBeInTheDocument();

    fireEvent.click(within(drawer).getByRole("button", { name: "关闭" }));

    // WorkbenchSheet skeleton cards
    fireEvent.click(screen.getByRole("button", { name: "应用工作台" }));
    const wbDialog = await screen.findByRole("dialog", { name: "应用控制台" });
    expect(within(wbDialog).getByRole("status")).toHaveTextContent("加载中…");
    expect(wbDialog.querySelectorAll(".iwr-workbench__skeleton-card").length).toBeGreaterThanOrEqual(2);

    await act(async () => {
      resolveWindows([]);
    });
    expect(await within(wbDialog).findByText("暂无运行中的窗口")).toBeInTheDocument();
  });

  it("shifts ViewerToolbar via drawer-open class when FileDrawer opens, morphs MobileViewerDock items on collapse, and localizes ToastStack dismiss button", async () => {
    const { peer } = await renderViewer();
    const toolbarWrap = screen.getByTestId("viewer-toolbar");
    expect(toolbarWrap).not.toHaveClass("iwr-toolbar-wrap--drawer-open");

    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    const drawer = await screen.findByTestId("viewer-file-drawer");
    expect(toolbarWrap).toHaveClass("iwr-toolbar-wrap--drawer-open");
    const closeDrawerBtn = within(drawer).getByRole("button", { name: "关闭" });
    expect(closeDrawerBtn).toHaveAttribute("title", "关闭");
    fireEvent.click(closeDrawerBtn);
    expect(toolbarWrap).not.toHaveClass("iwr-toolbar-wrap--drawer-open");

    // Localized ToastStack dismiss button
    act(() => peer.emit("notice", { level: "info", code: "t", text: "Toast check" }));
    const toast = await screen.findByText("Toast check");
    const dismissBtn = within(toast.closest(".iwr-toast") as HTMLElement).getByRole("button", { name: "关闭" });
    expect(dismissBtn).toHaveAttribute("title", "关闭");

    cleanup();

    // MobileViewerDock keeps .iwr-dock-bar__items & .iwr-island__items mounted and arbitrates bottom occlusion
    const mobileAdapter = createMockAdapter({ kind: "mobile", canHost: false });
    await renderViewer({ adapter: mobileAdapter, params: buildParams({ sessionId: "s-mobile-morph" }) });
    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");
    const islandItems = island.querySelector(".iwr-island__items") as HTMLElement;
    const dockItems = dockBar.querySelector(".iwr-dock-bar__items") as HTMLElement;
    expect(islandItems).toBeInTheDocument();
    expect(dockItems).toBeInTheDocument();
    expect(island).not.toHaveClass("iwr-island--collapsed");
    expect(islandItems).not.toHaveAttribute("aria-hidden", "true");
    expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");
    expect(dockItems).toHaveAttribute("aria-hidden", "true");

    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    expect(dockBar).not.toHaveClass("iwr-dock-bar--collapsed");
    expect(dockItems).not.toHaveAttribute("aria-hidden", "true");
    expect(island).toHaveClass("iwr-island--collapsed");
    expect(islandItems).toHaveAttribute("aria-hidden", "true");

    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    expect(island).not.toHaveClass("iwr-island--collapsed");
    expect(islandItems).not.toHaveAttribute("aria-hidden", "true");
    expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");
    expect(dockItems).toHaveAttribute("aria-hidden", "true");
  });

  it("never auto-reads clipboard on mobile, avoids duplicate mac-perm toast, deduplicates notices (max 2), and keeps per-toast auto-dismiss timers independent", async () => {
    const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const readClipSpy = vi.spyOn(mobileAdapter, "readClipboard");
    const { peer } = await renderViewer({
      adapter: mobileAdapter,
      params: buildParams({ sessionId: "s-mobile-toasts" }),
    });

    // Mobile must NEVER call readClipboard automatically on connect, focus, or visibilitychange
    await new Promise((r) => setTimeout(r, 15));
    act(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(readClipSpy).not.toHaveBeenCalled();

    // Host -> mobile clipboard push still writes cleanly without prompting readClipboard
    act(() => peer.emit("clipboard", "host-push"));
    await waitFor(() => expect(mobileAdapter.mock.clipboard).toBe("host-push"));
    expect(readClipSpy).not.toHaveBeenCalled();

    // macos_permission_screen renders banner ONLY, not a duplicate toast
    act(() => {
      peer.emit("notice", {
        level: "warn",
        code: "macos_permission_screen",
        text: "请授予屏幕录制权限",
      });
    });
    expect(screen.getByTestId("viewer-mac-perm-banner")).toBeInTheDocument();
    expect(document.querySelector(".iwr-toasts")).toBeNull();

    // Deduplicate identical notices, cap stack at 2, and preserve first toast's timer when a second toast arrives
    vi.useFakeTimers();
    act(() => {
      peer.emit("notice", { level: "info", code: "n1", text: "第一条提示" });
      peer.emit("notice", { level: "info", code: "n1", text: "第一条提示" });
    });
    expect(document.querySelectorAll(".iwr-toast")).toHaveLength(1);

    act(() => {
      vi.advanceTimersByTime(2_000);
      peer.emit("notice", { level: "info", code: "n2", text: "第二条提示" });
    });
    expect(document.querySelectorAll(".iwr-toast")).toHaveLength(2);

    // 900ms later (total 2900ms > 2800ms since n1, only 900ms since n2): n1 auto-dismisses while n2 remains!
    act(() => {
      vi.advanceTimersByTime(900);
    });
    expect(screen.queryByText("第一条提示")).not.toBeInTheDocument();
    expect(screen.getByText("第二条提示")).toBeInTheDocument();

    // Cap at 2 when 3 distinct notices arrive
    act(() => {
      peer.emit("notice", { level: "warn", code: "n3", text: "第三条提示" });
      peer.emit("notice", { level: "error", code: "n4", text: "第四条提示" });
    });
    expect(document.querySelectorAll(".iwr-toast")).toHaveLength(2);
    expect(screen.queryByText("第二条提示")).not.toBeInTheDocument();
    expect(screen.getByText("第三条提示")).toBeInTheDocument();
    expect(screen.getByText("第四条提示")).toBeInTheDocument();
    vi.useRealTimers();
  });
});
