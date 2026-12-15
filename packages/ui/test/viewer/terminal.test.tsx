import { StrictMode } from "react";
import { readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ViewerParams } from "@iwr/protocol";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { TERMINAL_FONT_FAMILY } from "../../src/viewer/terminal/TerminalViewport";
import { ViewerPage } from "../../src/viewer/ViewerPage";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-term",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Mac-Studio",
    targetPlatform: "macos",
    mode: "control",
    ...patch,
  };
}

async function renderTerminalViewer(opts: {
  params?: ViewerParams;
  adapter?: MockAdapter;
  hostPatch?: Parameters<FakePeer["connect"]>[0];
  strictMode?: boolean;
} = {}) {
  const adapter = opts.adapter ?? createMockAdapter();
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? buildParams());
  const content = (
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId={(opts.params ?? buildParams()).sessionId} />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>
  );
  const utils = render(opts.strictMode ? <StrictMode>{content}</StrictMode> : content);
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0];
  if (!peer) throw new Error("Expected FakePeer instance");
  act(() => void peer.connect(opts.hostPatch));
  return { adapter, peer, ...utils };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("TerminalDrawer standalone & in-session PTY UX", () => {
  it("standalone mode='terminal' opens PTY, renders output, fires quick-keys & latches, supports multi-tab & reconnect, and exits via hangup", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    await adapter.writeClipboard("echo pasted\n");

    const { peer } = await renderTerminalViewer({
      adapter,
      params: buildParams({ mode: "terminal" }),
    });

    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    expect(drawer).toHaveClass("iwr-drawer--standalone");
    expect(screen.queryByTestId("mobile-dock-bar")).not.toBeInTheDocument();

    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));
    const firstPtyId = peer.terminalOpens[0]?.id ?? "";
    expect(firstPtyId).not.toBe("");

    // Stream ANSI-colored output and verify clean text in fallback screen
    act(() => {
      peer.emitTerminalData(firstPtyId, "\x1b[32mdev@mac\x1b[0m ~ % ls\r\nREADME.md\r\n");
    });
    const fallbackScreen = within(drawer).getByTestId("terminal-fallback-screen");
    expect(fallbackScreen).toHaveTextContent("dev@mac ~ % ls");
    expect(fallbackScreen).toHaveTextContent("README.md");

    // Quick-key bar: ^C, Tab, Esc, sticky Ctrl + 'd' -> \x04, Paste
    const quickBar = within(drawer).getByTestId("terminal-quick-bar");
    fireEvent.click(within(quickBar).getByRole("button", { name: "^C" }));
    fireEvent.click(within(quickBar).getByRole("button", { name: "Tab" }));
    fireEvent.click(within(quickBar).getByRole("button", { name: "Esc" }));

    const ctrlBtn = within(quickBar).getByRole("button", { name: "Ctrl" });
    fireEvent.click(ctrlBtn);
    expect(ctrlBtn).toHaveAttribute("aria-pressed", "true");
    const input = within(drawer).getByTestId("terminal-fallback-input");
    fireEvent.change(input, { target: { value: "d" } });
    expect(ctrlBtn).toHaveAttribute("aria-pressed", "false");

    fireEvent.click(within(quickBar).getByRole("button", { name: "粘贴" }));
    await waitFor(() =>
      expect(peer.terminalWrites.map((w) => w.text)).toEqual([
        "\x03",
        "\t",
        "\x1b",
        "\x04",
        "echo pasted\n",
      ]),
    );

    // Multi-tab up to 4 tabs & closing a tab calls closeTerminal
    const addTabBtn = within(drawer).getByRole("button", { name: "新建终端标签" });
    fireEvent.click(addTabBtn);
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(2));
    const secondPtyId = peer.terminalOpens[1]?.id ?? "";
    const closeSecondBtn = await within(drawer).findByRole("button", {
      name: "关闭 zsh #2",
    });
    fireEvent.click(closeSecondBtn);
    expect(peer.terminalCloses).toContain(secondPtyId);

    // Shell exit -> shows [进程已退出: 0] and 重连 opens a fresh PTY
    act(() => {
      peer.emitTerminalExit(firstPtyId, 0, "eof");
    });
    expect(within(drawer).getByTestId("terminal-fallback-screen")).toHaveTextContent("[进程已退出: 0]");
    fireEvent.click(within(drawer).getByRole("button", { name: "重连" }));
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(3));

    // Mobile rotate button toggles orientation; 退出 hangs up the session
    adapter.mock.setScreenOrientationCalls.length = 0;
    fireEvent.click(within(drawer).getByTestId("terminal-rotate-btn"));
    expect(adapter.mock.setScreenOrientationCalls).toContain("landscape");

    fireEvent.click(within(drawer).getByRole("button", { name: "退出" }));
    await waitFor(() => expect(peer.closedWith).not.toBeNull());
  });

  it("in-session TerminalDrawer toggles from ViewerToolbar & MobileViewerDock, closes FileDrawer, and NEVER swallows Escape", async () => {
    const { peer } = await renderTerminalViewer();

    // Open FileDrawer first, then open TerminalDrawer -> FileDrawer closes automatically
    const toolbar = await screen.findByTestId("viewer-toolbar");
    fireEvent.click(within(toolbar).getByRole("button", { name: "文件传输" }));
    expect(await screen.findByTestId("viewer-file-drawer")).toBeInTheDocument();

    fireEvent.click(within(toolbar).getByRole("button", { name: "远程终端" }));
    expect(await screen.findByTestId("viewer-terminal-drawer")).toBeInTheDocument();
    expect(screen.queryByTestId("viewer-file-drawer")).not.toBeInTheDocument();
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    // CRITICAL: Pressing Escape when TerminalDrawer is open must NOT be defaultPrevented,
    // must NOT close TerminalDrawer, must NOT send remote desktop kd:Escape, and MUST write \x1b to PTY!
    peer.inputs.length = 0;
    peer.terminalWrites.length = 0;
    const escEvent = new KeyboardEvent("keydown", {
      key: "Escape",
      code: "Escape",
      bubbles: true,
      cancelable: true,
    });
    const notCancelled = window.dispatchEvent(escEvent);
    expect(notCancelled).toBe(true);
    expect(escEvent.defaultPrevented).toBe(false);
    expect(screen.getByTestId("viewer-terminal-drawer")).toBeInTheDocument();
    expect(peer.inputs).toEqual([]);
    expect(peer.terminalWrites.map((w) => w.text)).toContain("\x1b");

    // Backdrop click closes non-standalone TerminalDrawer
    fireEvent.click(screen.getByTestId("viewer-terminal-drawer-backdrop"));
    expect(screen.queryByTestId("viewer-terminal-drawer")).not.toBeInTheDocument();
  });

  it("shows disabled explanation when permissions.terminal is false and exposes terminal button in MobileViewerDock", async () => {
    const mobileAdapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderTerminalViewer({
      adapter: mobileAdapter,
      hostPatch: {
        permissions: {
          control: true,
          clipboard: true,
          files: true,
          audio: false,
          terminal: false,
        },
      },
    });

    const dock = await screen.findByTestId("mobile-dock-bar");
    fireEvent.click(within(dock).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(within(dock).getByRole("button", { name: "远程终端" }));
    expect(await screen.findByText("对方未授予远程终端权限")).toBeInTheDocument();
    expect(peer.terminalOpens).toEqual([]);
  });

  it("tracks iOS visualViewport keyboard height offset and exposes 远程终端 in Mobile Control Center", async () => {
    const vvListeners = new Map<string, Set<() => void>>();
    const mockVv = {
      height: 844,
      offsetTop: 0,
      addEventListener(type: string, cb: () => void) {
        if (!vvListeners.has(type)) vvListeners.set(type, new Set());
        vvListeners.get(type)?.add(cb);
      },
      removeEventListener(type: string, cb: () => void) {
        vvListeners.get(type)?.delete(cb);
      },
    };
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 844 });
    Object.defineProperty(window, "visualViewport", { configurable: true, writable: true, value: mockVv });

    const mobileAdapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderTerminalViewer({ adapter: mobileAdapter });

    // Open Control Center from Dynamic Island and tap 远程终端 tile
    const island = await screen.findByTestId("mobile-dynamic-island");
    fireEvent.click(within(island).getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    fireEvent.click(within(sheet).getByRole("button", { name: "远程终端" }));

    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    // Simulate iOS software keyboard shrinking visualViewport.height from 844 -> 524 (320px keyboard)
    act(() => {
      mockVv.height = 524;
      for (const cb of vvListeners.get("resize") ?? []) cb();
    });

    expect(drawer.style.getPropertyValue("--iwr-term-kb-offset")).toBe("320px");
    expect(drawer).toHaveClass("iwr-term-drawer--kb-open");
    expect(peer.terminalResizes.length).toBeGreaterThan(0);
  });

  it("bundles offline Symbols Nerd Font Mono woff2 with valid wOF2 header and wires TERMINAL_FONT_FAMILY", () => {
    expect(TERMINAL_FONT_FAMILY).toContain('"Symbols Nerd Font Mono"');

    const woff2Path = resolve(
      __dirname,
      "../../src/viewer/terminal/fonts/SymbolsNerdFontMono-Regular.woff2",
    );
    const licensePath = resolve(__dirname, "../../src/viewer/terminal/fonts/LICENSE.txt");
    const fontCssPath = resolve(__dirname, "../../src/viewer/terminal/terminal-fonts.css");

    const stat = statSync(woff2Path);
    expect(stat.size).toBeGreaterThan(100_000);
    const bytes = readFileSync(woff2Path);
    expect(bytes.readUInt32BE(0)).toBe(0x774f4632); // "wOF2"
    expect(statSync(licensePath).size).toBeGreaterThan(100);
    expect(readFileSync(fontCssPath, "utf8")).toContain("./fonts/SymbolsNerdFontMono-Regular.woff2");
  });

  it("standalone mobile terminal spawns exactly 1 replacement tab when closing the last tab (including rapid double-click & StrictMode)", async () => {
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderTerminalViewer({
      adapter,
      params: buildParams({ mode: "terminal" }),
      strictMode: true,
    });

    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));
    const firstPtyId = peer.terminalOpens[0]?.id ?? "";
    expect(firstPtyId).not.toBe("");

    let tabs = within(drawer).getAllByRole("tab");
    expect(tabs).toHaveLength(1);
    expect(tabs[0]).toHaveTextContent("zsh #1");
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");

    // Rapid double-click on close button of the ONLY remaining tab
    const closeFirstBtn = await within(drawer).findByRole("button", { name: "关闭 zsh #1" });
    fireEvent.click(closeFirstBtn);
    fireEvent.click(closeFirstBtn);
    await act(async () => {
      await Promise.resolve();
    });

    expect(peer.terminalCloses).toEqual([firstPtyId]);
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(2));
    expect(peer.terminalOpens).toHaveLength(2);
    tabs = within(drawer).getAllByRole("tab");
    expect(tabs).toHaveLength(1);
    expect(tabs[0]).toHaveTextContent("zsh #2");
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");

    // Close the last tab a second time -> still spawns exactly 1 replacement tab
    const secondPtyId = peer.terminalOpens[1]?.id ?? "";
    const closeSecondBtn = await within(drawer).findByRole("button", { name: "关闭 zsh #2" });
    fireEvent.click(closeSecondBtn);
    await act(async () => {
      await Promise.resolve();
    });

    expect(peer.terminalCloses).toContain(secondPtyId);
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(3));
    expect(peer.terminalOpens).toHaveLength(3);
    tabs = within(drawer).getAllByRole("tab");
    expect(tabs).toHaveLength(1);
    expect(tabs[0]).toHaveTextContent("zsh #3");
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
  });

  it("in-session TerminalDrawer closes without spawning ghost tabs when closing the last tab, and re-opens cleanly", async () => {
    const { peer } = await renderTerminalViewer({
      params: buildParams({ mode: "control" }),
    });

    const toolbar = await screen.findByTestId("viewer-toolbar");
    fireEvent.click(within(toolbar).getByRole("button", { name: "远程终端" }));

    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));
    const firstPtyId = peer.terminalOpens[0]?.id ?? "";

    const closeFirstBtn = await within(drawer).findByRole("button", { name: "关闭 zsh #1" });
    fireEvent.click(closeFirstBtn);
    await act(async () => {
      await Promise.resolve();
    });

    expect(screen.queryByTestId("viewer-terminal-drawer")).not.toBeInTheDocument();
    expect(peer.terminalCloses).toContain(firstPtyId);
    expect(peer.terminalOpens).toHaveLength(1);

    // Re-opening TerminalDrawer spawns exactly 1 fresh tab
    fireEvent.click(within(toolbar).getByRole("button", { name: "远程终端" }));
    const reopenedDrawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(2));
    expect(peer.terminalOpens).toHaveLength(2);
    const tabs = within(reopenedDrawer).getAllByRole("tab");
    expect(tabs).toHaveLength(1);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
  });

  it("closes open PTYs on host lock unmount and opens a fresh tab cleanly after unlock", async () => {
    const { peer } = await renderTerminalViewer({
      params: buildParams({ mode: "terminal" }),
      strictMode: true,
    });

    await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));
    const firstPtyId = peer.terminalOpens[0]?.id ?? "";
    expect(peer.terminalCloses).toEqual([]);

    // Host locks -> TerminalDrawer unmounts and closes open PTY on host
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    expect(screen.queryByTestId("viewer-terminal-drawer")).not.toBeInTheDocument();
    await waitFor(() => expect(peer.terminalCloses).toEqual([firstPtyId]));

    // Host unlocks -> TerminalDrawer remounts cleanly with a fresh initial tab
    act(() => {
      peer.emit("screen-lock-changed", { locked: false, canUnlock: true, remainingAttempts: 5 });
    });
    const remountedDrawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(2));
    const secondPtyId = peer.terminalOpens[1]?.id ?? "";
    expect(secondPtyId).not.toBe(firstPtyId);
    const tabs = within(remountedDrawer).getAllByRole("tab");
    expect(tabs).toHaveLength(1);
    expect(tabs[0]).toHaveTextContent("zsh #1");
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
  });

  it("supports mobile soft keyboard dismiss, blocks kbOffset/quick-key auto-refocus, ignores scroll drags, and resumes on stationary tap or show button", async () => {
    const vvListeners = new Map<string, Set<() => void>>();
    const mockVv = {
      height: 524,
      offsetTop: 0,
      addEventListener(type: string, cb: () => void) {
        if (!vvListeners.has(type)) vvListeners.set(type, new Set());
        vvListeners.get(type)?.add(cb);
      },
      removeEventListener(type: string, cb: () => void) {
        vvListeners.get(type)?.delete(cb);
      },
    };
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 844 });
    Object.defineProperty(window, "visualViewport", { configurable: true, writable: true, value: mockVv });

    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderTerminalViewer({
      adapter,
      params: buildParams({ mode: "terminal" }),
    });

    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    const input = within(drawer).getByTestId("terminal-fallback-input") as HTMLTextAreaElement;
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect(input.readOnly).toBe(false);
    expect(input.getAttribute("inputmode")).toBe("text");

    // 1. Tap 收起键盘 -> blurs input, sets readOnly + inputmode="none", switches button to 弹出键盘
    const kbToggleBtn = within(drawer).getByTestId("terminal-keyboard-toggle-btn");
    expect(kbToggleBtn).toHaveAttribute("aria-label", "收起键盘");
    fireEvent.click(kbToggleBtn);

    expect(document.activeElement).not.toBe(input);
    expect(input.readOnly).toBe(true);
    expect(input.getAttribute("inputmode")).toBe("none");
    expect(kbToggleBtn).toHaveAttribute("aria-label", "弹出键盘");
    expect(kbToggleBtn).toHaveTextContent("键盘");

    // 2. While dismissed: visualViewport shrinking kbOffset back to 0 (524 -> 844), quick keys, and 清屏 must NOT re-focus
    act(() => {
      mockVv.height = 844;
      for (const cb of vvListeners.get("resize") ?? []) cb();
    });
    expect(document.activeElement).not.toBe(input);

    const quickBar = within(drawer).getByTestId("terminal-quick-bar");
    fireEvent.click(within(quickBar).getByRole("button", { name: "^C" }));
    fireEvent.click(within(quickBar).getByRole("button", { name: "Tab" }));
    fireEvent.click(within(drawer).getByRole("button", { name: "清屏" }));
    expect(document.activeElement).not.toBe(input);
    expect(input.readOnly).toBe(true);

    // 3. A 40px scroll drag on the terminal viewport must NOT summon the keyboard
    const fallbackScreen = within(drawer).getByTestId("terminal-fallback-screen");
    fireEvent.pointerDown(fallbackScreen, { pointerId: 1, clientX: 180, clientY: 320 });
    fireEvent.pointerUp(fallbackScreen, { pointerId: 1, clientX: 180, clientY: 280 });
    expect(document.activeElement).not.toBe(input);
    expect(input.readOnly).toBe(true);

    // 4. A stationary tap (<10px) on the terminal viewport re-summons keyboard
    fireEvent.pointerDown(fallbackScreen, { pointerId: 2, clientX: 180, clientY: 320 });
    fireEvent.pointerUp(fallbackScreen, { pointerId: 2, clientX: 182, clientY: 322 });
    expect(input.readOnly).toBe(false);
    expect(input.getAttribute("inputmode")).toBe("text");
    expect(document.activeElement).toBe(input);
    expect(kbToggleBtn).toHaveAttribute("aria-label", "收起键盘");

    // 5. Dismiss again and verify clicking 弹出键盘 button also re-summons keyboard
    fireEvent.click(kbToggleBtn);
    expect(document.activeElement).not.toBe(input);
    expect(input.readOnly).toBe(true);

    fireEvent.click(kbToggleBtn);
    expect(input.readOnly).toBe(false);
    expect(input.getAttribute("inputmode")).toBe("text");
    expect(document.activeElement).toBe(input);
  });

  it("opens inline Select & Copy view with ANSI-stripped output, retracts keyboard, and copies selected text or full buffer", async () => {
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const { peer } = await renderTerminalViewer({
      adapter,
      params: buildParams({ mode: "terminal" }),
    });

    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));
    const ptyId = peer.terminalOpens[0]?.id ?? "";

    // Empty output first -> opens Select & Copy view with empty hint and disabled Copy All
    fireEvent.click(within(drawer).getByTestId("terminal-header-copy-btn"));
    const emptySelectView = await within(drawer).findByTestId("terminal-select-copy-view");
    expect(within(emptySelectView).getByText("暂无可复制的终端输出")).toBeInTheDocument();
    expect(within(emptySelectView).getByTestId("terminal-copy-all-btn")).toBeDisabled();
    fireEvent.click(within(emptySelectView).getByTestId("terminal-copy-done-btn"));
    expect(within(drawer).queryByTestId("terminal-select-copy-view")).not.toBeInTheDocument();

    // Stream ANSI output
    act(() => {
      peer.emitTerminalData(
        ptyId,
        "\x1b[32muser@host\x1b[0m ~/app % echo hello\r\nhello world\r\n",
      );
    });

    // Click quick-bar 复制 -> opens Select & Copy view with clean text and retracts keyboard
    const input = within(drawer).getByTestId("terminal-fallback-input") as HTMLTextAreaElement;
    input.focus();
    expect(document.activeElement).toBe(input);

    fireEvent.click(within(drawer).getByTestId("terminal-quick-copy-btn"));
    const selectView = await within(drawer).findByTestId("terminal-select-copy-view");
    expect(document.activeElement).not.toBe(input);
    expect(input.readOnly).toBe(true);
    expect(input.getAttribute("inputmode")).toBe("none");

    const preEl = within(selectView).getByTestId("terminal-selectable-output");
    expect(preEl).toHaveTextContent("user@host ~/app % echo hello");
    expect(preEl).toHaveTextContent("hello world");

    // Select substring "echo hello" inside terminal-selectable-output and click 复制选中
    const textNode = preEl.firstChild;
    expect(textNode).not.toBeNull();
    const fullStr = textNode?.textContent ?? "";
    const startIdx = fullStr.indexOf("echo hello");
    expect(startIdx).toBeGreaterThan(-1);

    const range = document.createRange();
    range.setStart(textNode!, startIdx);
    range.setEnd(textNode!, startIdx + "echo hello".length);
    const sel = window.getSelection();
    sel?.removeAllRanges();
    sel?.addRange(range);
    act(() => {
      document.dispatchEvent(new Event("selectionchange"));
    });

    const copySelectedBtn = within(selectView).getByTestId("terminal-copy-selection-btn");
    expect(copySelectedBtn).not.toBeDisabled();
    fireEvent.click(copySelectedBtn);

    await waitFor(async () => {
      expect(await adapter.readClipboard()).toBe("echo hello");
    });
    expect(within(drawer).queryByTestId("terminal-select-copy-view")).not.toBeInTheDocument();

    // Re-open via header 复制 and click 复制全部
    fireEvent.click(within(drawer).getByTestId("terminal-header-copy-btn"));
    const selectView2 = await within(drawer).findByTestId("terminal-select-copy-view");
    fireEvent.click(within(selectView2).getByTestId("terminal-copy-all-btn"));

    await waitFor(async () => {
      expect(await adapter.readClipboard()).toBe("user@host ~/app % echo hello\nhello world");
    });
    expect(within(drawer).queryByTestId("terminal-select-copy-view")).not.toBeInTheDocument();
  });

  it("shows terminal-keyboard-toggle-btn on coarse-pointer web (mobile Safari/Chrome) and hides it on desktop", async () => {
    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: query === "(pointer: coarse)",
        media: query,
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false,
      }),
    });

    try {
      // Coarse-pointer web should render keyboard toggle button
      const webAdapter = createMockAdapter({ kind: "web", canHost: false });
      await renderTerminalViewer({
        adapter: webAdapter,
        params: buildParams({ mode: "terminal" }),
      });
      const webDrawer = await screen.findByTestId("viewer-terminal-drawer");
      expect(within(webDrawer).getByTestId("terminal-keyboard-toggle-btn")).toBeInTheDocument();

      cleanup();

      // Desktop should NOT render keyboard toggle button even if matchMedia matches coarse
      const desktopAdapter = createMockAdapter({ kind: "desktop", canHost: true });
      await renderTerminalViewer({
        adapter: desktopAdapter,
        params: buildParams({ mode: "terminal" }),
      });
      const desktopDrawer = await screen.findByTestId("viewer-terminal-drawer");
      expect(within(desktopDrawer).queryByTestId("terminal-keyboard-toggle-btn")).not.toBeInTheDocument();
    } finally {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: origMatchMedia,
      });
    }
  });

  it("normalizes IME non-breaking & special spaces (U+00A0/U+2006/U+202F) to ASCII 0x20 on terminal input & paste while preserving U+3000", async () => {
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    await adapter.writeClipboard("ssh\u00A0dev\n");

    const { peer } = await renderTerminalViewer({
      adapter,
      params: buildParams({ mode: "terminal" }),
    });

    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    const input = within(drawer).getByTestId("terminal-fallback-input");
    fireEvent.change(input, { target: { value: "ssh\u00A0dev\u2006-p\u202F22" } });
    fireEvent.change(input, { target: { value: "echo\u3000中文" } });
    fireEvent.click(within(drawer).getByRole("button", { name: "粘贴" }));

    await waitFor(() => {
      expect(peer.terminalWrites.map((w) => w.text)).toEqual([
        "ssh dev -p 22",
        "echo\u3000中文",
        "ssh dev\n",
      ]);
    });
  });
});
