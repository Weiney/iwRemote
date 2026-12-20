import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { parseConnectLink, type ActiveHostSession } from "@iwr/protocol";
import { formatPeerHost } from "../../src/app/format";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

afterEach(() => {
  cleanupApp();
  vi.useRealTimers();
});

const office = { id: "ctl-office", name: "Office-PC", platform: "windows" } as const;

describe("formatPeerHost", () => {
  it("strips ephemeral TCP ports from IPv4 and bracketed IPv6 while preserving bare hosts", () => {
    expect(formatPeerHost("10.5.3.91:49258")).toBe("10.5.3.91");
    expect(formatPeerHost("192.168.1.88:54321")).toBe("192.168.1.88");
    expect(formatPeerHost("[fd7a:115c:a1e0::8]:51234")).toBe("fd7a:115c:a1e0::8");
    expect(formatPeerHost("[fe80::1]")).toBe("fe80::1");
    expect(formatPeerHost("fe80::1")).toBe("fe80::1");
    expect(formatPeerHost(undefined, "ctl-office")).toBe("ctl-office");
  });
});

function pushRequest(a: MockAdapter) {
  a.mock.pushIncoming({
    sessionId: "s1",
    from: office,
    remoteAddr: "192.168.1.88:54321",
    mode: "control",
    expiresAt: Date.now() + 30_000,
  });
}

describe("approval window accept/reject + auto-reject after countdown (fake timers)", () => {
  it("accept responds true and displays controller name & clean peer IP without ephemeral port", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    pushRequest(a);
    await renderApp(a, "#/approve/s1");

    expect(screen.getByText("Office-PC")).toBeInTheDocument();
    expect(screen.getByText("192.168.1.88")).toBeInTheDocument();
    expect(screen.queryByText(/54321/)).not.toBeInTheDocument();
    expect(screen.getByText("Windows")).toBeInTheDocument();
    expect(screen.getByText("控制")).toBeInTheDocument();
    expect(screen.queryByRole("navigation")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "接受" }));
    await waitFor(() => expect(a.mock.respondedIncoming).toEqual([{ sessionId: "s1", accept: true }]));
  });

  it("reject responds false", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    pushRequest(a);
    await renderApp(a, "#/approve/s1");

    await user.click(await screen.findByRole("button", { name: "拒绝" }));
    await waitFor(() => expect(a.mock.respondedIncoming).toEqual([{ sessionId: "s1", accept: false }]));
  });

  it("auto-rejects once when the countdown reaches 0", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
    const a = createMockAdapter();
    pushRequest(a);
    await renderApp(a, "#/approve/s1");

    expect(await screen.findByText("30 秒后自动拒绝")).toBeInTheDocument();
    await act(async () => {
      vi.advanceTimersByTime(10_000);
    });
    expect(screen.getByText("20 秒后自动拒绝")).toBeInTheDocument();
    expect(a.mock.respondedIncoming).toEqual([]);

    await act(async () => {
      vi.advanceTimersByTime(21_000);
    });
    await waitFor(() => expect(a.mock.respondedIncoming).toEqual([{ sessionId: "s1", accept: false }]));
    await act(async () => {
      vi.advanceTimersByTime(5_000);
    });
    expect(a.mock.respondedIncoming).toHaveLength(1);
  });

  it("shows expired notice for unknown request with a working Close button", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/approve/nope");
    expect(await screen.findByText("该请求已失效")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "关闭" }));
    expect(a.mock.windowControlsCalls.close).toBe(1);
  });

  it("auto-rejects at exact expiresAt even with setTimeout-only fake timers", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const a = createMockAdapter();
    pushRequest(a);
    await renderApp(a, "#/approve/s1");

    expect(screen.getByText("Office-PC")).toBeInTheDocument();
    await act(async () => {
      vi.advanceTimersByTime(30_000);
    });
    expect(a.mock.respondedIncoming).toEqual([{ sessionId: "s1", accept: false }]);
  });

  it("closes ApprovalWindow when session transitions to connected or disappears after being seen", async () => {
    const a = createMockAdapter();
    pushRequest(a);
    a.mock.setSessions([
      {
        sessionId: "s1",
        controller: office,
        remoteAddr: "192.168.1.88:54321",
        mode: "control",
        startedAt: Date.now(),
        state: "awaiting-approval",
      },
    ]);
    await renderApp(a, "#/approve/s1");
    expect(screen.getByText("Office-PC")).toBeInTheDocument();
    expect(a.mock.windowControlsCalls.close).toBe(0);

    // Controller cancels early: session disappears from sessions list
    await act(async () => {
      a.mock.setSessions([]);
    });
    await waitFor(() => expect(a.mock.windowControlsCalls.close).toBe(1));

    cleanupApp();

    // Session transitions to connected (e.g. approved elsewhere)
    const b = createMockAdapter();
    pushRequest(b);
    await renderApp(b, "#/approve/s1");
    expect(screen.getByText("Office-PC")).toBeInTheDocument();
    await act(async () => {
      b.mock.setSessions([
        {
          sessionId: "s1",
          controller: office,
          remoteAddr: "192.168.1.88:54321",
          mode: "control",
          startedAt: Date.now(),
          state: "connected",
        },
      ]);
    });
    await waitFor(() => expect(b.mock.windowControlsCalls.close).toBe(1));
  });
});

describe("control bar", () => {
  it("control bar shows structured status, controller name, clean IP without ephemeral port, and disconnects all", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const spy = vi.spyOn(a.host!, "disconnectAll");
    const sessions: ActiveHostSession[] = [
      {
        sessionId: "s1",
        controller: { id: "ctl-pcw", name: "PCW2300203", platform: "windows" },
        remoteAddr: "10.5.3.91:49258",
        mode: "control",
        startedAt: Date.now() - 754_000,
        state: "connected",
      },
      {
        sessionId: "s2",
        controller: { id: "ctl-mac", name: "Laptop", platform: "macos" },
        remoteAddr: "192.168.1.92:54322",
        mode: "view",
        startedAt: Date.now(),
        state: "connected",
      },
    ];
    a.mock.setSessions(sessions);
    await renderApp(a, "#/control-bar");

    expect(await screen.findByText("远控中")).toBeInTheDocument();
    expect(screen.getByText("PCW2300203")).toBeInTheDocument();
    expect(screen.getByText("10.5.3.91")).toBeInTheDocument();
    expect(screen.queryByText(/49258/)).not.toBeInTheDocument();
    expect(screen.getByText(/00:12:3\d/)).toBeInTheDocument();
    expect(screen.getByText("+1")).toBeInTheDocument();
    expect(document.documentElement).not.toHaveAttribute("data-transparent");
    expect(screen.queryByRole("navigation")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "全部断开" }));
    expect(spy).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("当前没有远程连接")).toBeInTheDocument();
  });

  it("morphs from expanded to quiet after 2.6s and re-expands on mouse hover", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
    const a = createMockAdapter();
    a.mock.setSessions([
      {
        sessionId: "s-morph",
        controller: { id: "ctl-mac", name: "MacBook-Air", platform: "macos" },
        remoteAddr: "192.168.1.92:54322",
        mode: "control",
        startedAt: Date.now() - 12_000,
        state: "connected",
      },
    ]);
    await renderApp(a, "#/control-bar");

    const bar = document.querySelector(".iwr-bar") as HTMLElement;
    expect(bar).toHaveClass("iwr-bar--expanded");
    expect(bar).toHaveAttribute("data-expanded", "true");

    await act(async () => {
      vi.advanceTimersByTime(2650);
    });
    expect(bar).toHaveClass("iwr-bar--quiet");
    expect(bar).toHaveAttribute("data-expanded", "false");
    expect(a.mock.setBarExpandedCalls).toContain(false);

    fireEvent.mouseEnter(bar);
    expect(bar).toHaveClass("iwr-bar--expanded");
    expect(bar).toHaveAttribute("data-expanded", "true");
    expect(a.mock.setBarExpandedCalls.at(-1)).toBe(true);

    fireEvent.mouseLeave(bar);
    await act(async () => {
      vi.advanceTimersByTime(950);
    });
    expect(bar).toHaveClass("iwr-bar--quiet");
    expect(bar).toHaveAttribute("data-expanded", "false");
  });

  it("sequences CSS quiet collapse before native setBarExpanded(false) and cancels shrink on mid-flight re-hover", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
    const a = createMockAdapter();
    a.mock.setSessions([
      {
        sessionId: "s-seq",
        controller: { id: "ctl-mac", name: "MacBook-Air", platform: "macos" },
        remoteAddr: "192.168.1.92:54322",
        mode: "control",
        startedAt: Date.now() - 5_000,
        state: "connected",
      },
    ]);
    await renderApp(a, "#/control-bar");

    const bar = document.querySelector(".iwr-bar") as HTMLElement;
    const disconnectBtn = screen.getByRole("button", { name: "断开" });
    expect(disconnectBtn).toHaveAttribute("tabindex", "0");

    // Hover then leave -> enters iwr-bar--quiet at 460ms BEFORE setBarExpanded(false) at +280ms
    fireEvent.mouseEnter(bar);
    a.mock.setBarExpandedCalls.length = 0;
    fireEvent.mouseLeave(bar);

    await act(async () => {
      vi.advanceTimersByTime(470);
    });
    expect(bar).toHaveClass("iwr-bar--quiet");
    expect(bar).toHaveAttribute("data-expanded", "false");
    expect(disconnectBtn).toHaveAttribute("tabindex", "-1");
    expect(a.mock.setBarExpandedCalls).toEqual([]);

    // Re-hovering during the 280ms CSS settle cancels native shrink cleanly
    fireEvent.mouseEnter(bar);
    expect(bar).toHaveClass("iwr-bar--expanded");
    expect(bar).toHaveAttribute("data-expanded", "true");
    expect(disconnectBtn).toHaveAttribute("tabindex", "0");

    await act(async () => {
      vi.advanceTimersByTime(400);
    });
    expect(a.mock.setBarExpandedCalls).toEqual([]);

    // Leaving again completes CSS quiet at 460ms then native shrink at +280ms (740ms total)
    fireEvent.mouseLeave(bar);
    await act(async () => {
      vi.advanceTimersByTime(470);
    });
    expect(bar).toHaveClass("iwr-bar--quiet");
    expect(a.mock.setBarExpandedCalls).toEqual([]);

    await act(async () => {
      vi.advanceTimersByTime(280);
    });
    expect(a.mock.setBarExpandedCalls).toEqual([false]);
  });

  it("resets stuck hover/focus state and collapses cleanly on window blur", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
    const a = createMockAdapter();
    a.mock.setSessions([
      {
        sessionId: "s-blur",
        controller: { id: "ctl-mac", name: "MacBook-Air", platform: "macos" },
        remoteAddr: "192.168.1.92:54322",
        mode: "control",
        startedAt: Date.now() - 5_000,
        state: "connected",
      },
    ]);
    await renderApp(a, "#/control-bar");

    const bar = document.querySelector(".iwr-bar") as HTMLElement;
    const disconnectBtn = screen.getByRole("button", { name: "断开" });

    fireEvent.mouseEnter(bar);
    disconnectBtn.focus();
    expect(document.activeElement).toBe(disconnectBtn);

    // Even if mouseLeave never fired, window blur clears hover + focus and collapses after 140ms + 280ms
    await act(async () => {
      window.dispatchEvent(new Event("blur"));
    });
    expect(document.activeElement).not.toBe(disconnectBtn);

    await act(async () => {
      vi.advanceTimersByTime(150);
    });
    expect(bar).toHaveClass("iwr-bar--quiet");
    expect(bar).toHaveAttribute("data-expanded", "false");
    expect(a.mock.setBarExpandedCalls).toEqual([]);

    await act(async () => {
      vi.advanceTimersByTime(280);
    });
    expect(a.mock.setBarExpandedCalls).toEqual([false]);
  });

  it("excludes awaiting-approval handshakes from ControlBar active session display and count", async () => {
    const a = createMockAdapter();
    a.mock.setSessions([
      {
        sessionId: "s-pending",
        controller: { id: "ctl-pending", name: "Pending-Guest", platform: "ios" },
        remoteAddr: "192.168.1.77:54111",
        mode: "control",
        startedAt: Date.now(),
        state: "awaiting-approval",
      },
    ]);
    await renderApp(a, "#/control-bar");

    expect(await screen.findByText("当前没有远程连接")).toBeInTheDocument();
    expect(screen.queryByText("远控中")).not.toBeInTheDocument();
    expect(screen.queryByText("Pending-Guest")).not.toBeInTheDocument();

    // Once a real connected session joins alongside a pending one, only the connected session is counted
    await act(async () => {
      a.mock.setSessions([
        {
          sessionId: "s-pending",
          controller: { id: "ctl-pending", name: "Pending-Guest", platform: "ios" },
          remoteAddr: "192.168.1.77:54111",
          mode: "control",
          startedAt: Date.now() - 5000,
          state: "awaiting-approval",
        },
        {
          sessionId: "s-live",
          controller: { id: "ctl-live", name: "Live-Mac", platform: "macos" },
          remoteAddr: "192.168.1.99:54222",
          mode: "control",
          startedAt: Date.now(),
          state: "connected",
        },
      ]);
    });
    expect(await screen.findByText("Live-Mac")).toBeInTheDocument();
    expect(screen.queryByText("+1")).not.toBeInTheDocument();
    expect(screen.queryByText("Pending-Guest")).not.toBeInTheDocument();
  });
});

describe("tray popover (#/tray)", () => {
  it("shows divided host address + OdometerCode passcode, QR drawer, active session banner, tabs, LAN connect & footer actions", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const { temp } = await a.host!.getPasswords();
    const refreshSpy = vi.spyOn(a.host!, "refreshTempPassword");
    const disconnectAllSpy = vi.spyOn(a.host!, "disconnectAll");
    await a.upsertAddressBook({
      id: "ab-studio",
      alias: "设计工作站",
      addr: "100.64.0.42:21120",
      fingerprint: "c3d4e5f60718293a",
      note: "Tailscale",
    });

    a.mock.setSessions([
      {
        sessionId: "s-tray-1",
        controller: { id: "ctl-iphone", name: "iPhone-16", platform: "ios" },
        remoteAddr: "192.168.1.88:55123",
        mode: "control",
        startedAt: Date.now() - 42_000,
        state: "connected",
      },
    ]);

    await renderApp(a, "#/tray");

    const popover = await screen.findByTestId("tray-popover");
    expect(screen.queryByRole("navigation")).not.toBeInTheDocument();

    // Active incoming session banner with clean IP and disconnect
    const banner = within(popover).getByRole("status");
    expect(within(banner).getByText("iPhone-16 正在控制本机")).toBeInTheDocument();
    expect(within(banner).getByText(/192\.168\.1\.88/)).toBeInTheDocument();
    expect(within(banner).queryByText(/55123/)).not.toBeInTheDocument();

    await user.click(within(banner).getByRole("button", { name: "断开" }));
    expect(disconnectAllSpy).toHaveBeenCalledTimes(1);

    // Host split card: address + unmasked OdometerCode temp passcode + refresh
    const split = within(popover).getByRole("region", { name: "本机地址" });
    expect(within(split).getByText("192.168.1.50:21120")).toBeInTheDocument();
    expect(within(split).getByText(temp)).toBeInTheDocument();

    await user.click(within(split).getByRole("button", { name: "刷新密码" }));
    expect(refreshSpy).toHaveBeenCalledTimes(1);
    const { temp: nextTemp } = await a.host!.getPasswords();
    expect(await within(split).findByText(nextTemp)).toBeInTheDocument();

    // Collapsible QR drawer renders tray-qr-svg and copies invite text
    await user.click(within(popover).getByRole("button", { name: "扫码直连" }));
    const qrSvg = await within(popover).findByTestId("tray-qr-svg");
    expect(qrSvg.tagName.toLowerCase()).toBe("svg");
    await user.click(within(popover).getByRole("button", { name: "复制邀请口令" }));
    expect(a.mock.clipboard).toContain("iwr://connect?");

    // 1-click connect to nearby LAN peer (and auto-hide tray popover)
    const peerRow = within(popover).getByText("Office-PC").closest("li")!;
    await user.click(within(peerRow).getByRole("button", { name: "连接" }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.windowControlsCalls.hideToTray).toBe(1);
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      expectedFingerprint: "f1e2d3c4b5a69788",
    });

    // Switch to 设备簿 tab and search
    const tabsBar = popover.querySelector(".iwr-tray__tabs") as HTMLElement;
    await user.click(within(tabsBar).getByRole("button", { name: "设备簿" }));
    expect(await within(popover).findByText("设计工作站")).toBeInTheDocument();
    await user.type(within(popover).getByLabelText("搜索设备"), "设计");
    expect(within(popover).getByText("设计工作站")).toBeInTheDocument();
    expect(within(popover).queryByText("Office-PC")).not.toBeInTheDocument();

    // Switch to 偏好 tab and toggle dark theme
    await user.click(within(tabsBar).getByRole("button", { name: "偏好" }));
    await user.click(within(popover).getByRole("switch", { name: "主题" }));
    await waitFor(() => expect(document.documentElement).toHaveAttribute("data-theme", "dark"));

    // Footer actions: 打开主窗口 & 退出
    await user.click(within(popover).getByRole("button", { name: "打开主窗口" }));
    await user.click(within(popover).getByRole("button", { name: "退出" }));
    expect(a.mock.windowControlsCalls.openMainWindow).toBe(1);
    expect(a.mock.windowControlsCalls.quitApp).toBe(1);
  });

  it("shows port-error label on error status pill and refreshes address book on window focus", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/tray");

    const popover = await screen.findByTestId("tray-popover");
    await act(async () => {
      a.mock.setHostListenStatus({ listening: false, error: "端口已被占用" });
    });
    expect(await within(popover).findByText("端口异常")).toBeInTheDocument();

    const tabsBar = popover.querySelector(".iwr-tray__tabs") as HTMLElement;
    await user.click(within(tabsBar).getByRole("button", { name: "设备簿" }));

    // Simulate an address book addition made in Main Window while TrayPopover stayed mounted
    await a.upsertAddressBook({ id: "ab-fresh", alias: "新加入主机", addr: "10.0.0.88:21120" });
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(await within(popover).findByText("新加入主机")).toBeInTheDocument();

    // Pausing allowIncoming surfaces inline paused banner with resume button on Connect tab
    await user.click(within(tabsBar).getByRole("button", { name: "远程连接" }));
    await act(async () => {
      await a.updateSettings({ allowIncoming: false });
    });
    const resumeBtn = await within(popover).findByRole("button", { name: "开启" });
    await user.click(resumeBtn);
    await waitFor(async () => expect((await a.getSettings()).allowIncoming).toBe(true));
  });

  it("excludes awaiting-approval from TrayPopover active banner, guards inactive/empty tempPassword, and preserves AddressBook alias & note when online on LAN", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await a.upsertAddressBook({
      id: "ab-office",
      alias: "我的主力工作站",
      addr: "192.168.1.88:21120",
      fingerprint: "f1e2d3c4b5a69788",
      note: "主力开发机",
    });
    a.mock.setSessions([
      {
        sessionId: "s-wait",
        controller: { id: "ctl-wait", name: "Wait-Phone", platform: "ios" },
        remoteAddr: "192.168.1.55:51234",
        mode: "control",
        startedAt: Date.now(),
        state: "awaiting-approval",
      },
    ]);
    await renderApp(a, "#/tray");

    const popover = await screen.findByTestId("tray-popover");
    // Pending handshake must NOT show controlling banner
    expect(within(popover).queryByText(/正在控制本机/)).not.toBeInTheDocument();

    // Inactive host (!listening) displays "—" and disables copy & refresh passcode buttons
    await act(async () => {
      a.mock.setHostListenStatus({ listening: false });
    });
    const split = within(popover).getByRole("region", { name: "本机地址" });
    expect(within(split).getByText("—")).toBeInTheDocument();
    expect(within(split).getByRole("button", { name: "复制密码" })).toBeDisabled();
    expect(within(split).getByRole("button", { name: "刷新密码" })).toBeDisabled();

    // Empty tempPassword even while listening also displays "—" and disables copy/refresh
    await act(async () => {
      a.mock.setHostListenStatus({ listening: true });
    });
    const pwListeners: ((p: { temp: string; hasPermanent: boolean }) => void)[] = [];
    const origOnPw = a.host!.onPasswords;
    a.host!.onPasswords = (cb) => {
      pwListeners.push(cb);
      return origOnPw(cb);
    };
    cleanupApp();
    vi.spyOn(a.host!, "getPasswords").mockResolvedValue({ temp: "", hasPermanent: false });
    await renderApp(a, "#/tray");
    const popover2 = await screen.findByTestId("tray-popover");
    const split2 = within(popover2).getByRole("region", { name: "本机地址" });
    expect(within(split2).getByText("—")).toBeInTheDocument();
    expect(within(split2).getByRole("button", { name: "复制密码" })).toBeDisabled();
    expect(within(split2).getByRole("button", { name: "刷新密码" })).toBeDisabled();
    expect(a.mock.clipboard).toBe("");

    // 设备簿 tab merges online LAN peer with AddressBook entry while preserving custom alias & note
    const tabsBar = popover2.querySelector(".iwr-tray__tabs") as HTMLElement;
    await user.click(within(tabsBar).getByRole("button", { name: "设备簿" }));
    expect(await within(popover2).findByText("我的主力工作站")).toBeInTheDocument();
    expect(within(popover2).getByText(/主力开发机/)).toBeInTheDocument();
    expect(within(popover2).queryByText("Office-PC")).not.toBeInTheDocument();
  });

  it("keeps QR drawer content mounted during collapse and unmounts cleanly once closed", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
    const a = createMockAdapter();
    await renderApp(a, "#/tray");

    const popover = screen.getByTestId("tray-popover");
    const qrToggle = within(popover).getByRole("button", { name: "扫码直连" });
    fireEvent.click(qrToggle);
    expect(within(popover).getByTestId("tray-qr-svg")).toBeInTheDocument();

    const drawer = popover.querySelector(".iwr-tray__qr-drawer");
    expect(drawer).toHaveClass("iwr-tray__qr-drawer--open");

    fireEvent.click(qrToggle);
    expect(drawer).not.toHaveClass("iwr-tray__qr-drawer--open");
    expect(drawer).toHaveAttribute("aria-hidden", "true");
    // Still mounted while 220ms collapse runs so it glides upward instead of snapping empty
    expect(within(popover).getByTestId("tray-qr-svg")).toBeInTheDocument();

    await act(async () => {
      vi.advanceTimersByTime(250);
    });
    expect(within(popover).queryByTestId("tray-qr-svg")).not.toBeInTheDocument();
  });

  it("Escape inside TrayPopover calls hideToTray", async () => {
    const a = createMockAdapter();
    await renderApp(a, "#/tray");

    await screen.findByTestId("tray-popover");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(a.mock.windowControlsCalls.hideToTray).toBe(1);
  });

  it("TrayPopover disables privacy curtain controls when privacyCurtainSupported is false and updates 3-mode policy in prefs & QR drawer", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const setPolicySpy = vi.spyOn(a.host!, "setPrivacyCurtainPolicy");
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      privacyCurtainSupported: false,
    });
    await renderApp(a, "#/tray");

    const popover = await screen.findByTestId("tray-popover");
    await user.click(within(popover).getByRole("button", { name: "扫码直连" }));
    const qrPrivacyBtn = await within(popover).findByRole("button", { name: "隐私防窥屏 · 自动" });
    expect(qrPrivacyBtn).toBeDisabled();

    const tabsBar = popover.querySelector(".iwr-tray__tabs") as HTMLElement;
    await user.click(within(tabsBar).getByRole("button", { name: "偏好" }));
    const prefGroup = await within(popover).findByRole("group", { name: "隐私防窥屏" });
    const prefOffBtn = within(prefGroup).getByRole("button", { name: "关" });
    const prefAutoBtn = within(prefGroup).getByRole("button", { name: "自动" });
    const prefAlwaysBtn = within(prefGroup).getByRole("button", { name: "常开" });
    expect(prefOffBtn).toBeDisabled();
    expect(prefAutoBtn).toBeDisabled();
    expect(prefAlwaysBtn).toBeDisabled();
    expect(prefAutoBtn).toHaveAttribute("aria-pressed", "true");

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        privacyCurtainSupported: true,
      });
    });

    await waitFor(() => expect(prefAlwaysBtn).toBeEnabled());
    await user.click(prefAlwaysBtn);
    expect(setPolicySpy).toHaveBeenCalledWith("always");
    await waitFor(() => expect(prefAlwaysBtn).toHaveAttribute("aria-pressed", "true"));

    // QR drawer quick-toggle cycles always -> off -> auto -> always
    const qrBtnAlways = await within(popover).findByRole("button", { name: "隐私防窥屏 · 常开" });
    await user.click(qrBtnAlways);
    expect(setPolicySpy).toHaveBeenLastCalledWith("off");
    const qrBtnOff = await within(popover).findByRole("button", { name: "隐私防窥屏 · 关" });
    await user.click(qrBtnOff);
    expect(setPolicySpy).toHaveBeenLastCalledWith("auto");
    const qrBtnAuto = await within(popover).findByRole("button", { name: "隐私防窥屏 · 自动" });
    await user.click(qrBtnAuto);
    expect(setPolicySpy).toHaveBeenLastCalledWith("always");
  });
});

describe("ApprovalWindow smooth sub-second progress & urgent tone", () => {
  it("drives sub-second scaleX progress and enters urgent state under 8s remaining", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "setTimeout", "clearTimeout", "Date"] });
    const a = createMockAdapter();
    pushRequest(a);
    await renderApp(a, "#/approve/s1");

    expect(screen.getByText("Office-PC")).toBeInTheDocument();
    const fill = document.querySelector(".iwr-approve__progress-fill");
    expect(fill).not.toBeNull();

    const parseScaleX = (el: Element | null) => {
      const m = /scaleX\(([^)]+)\)/.exec((el as HTMLElement | null)?.style.transform ?? "");
      return m ? Number(m[1]) : NaN;
    };

    expect(parseScaleX(fill)).toBeCloseTo(1, 2);
    expect(fill).not.toHaveClass("iwr-approve__progress-fill--urgent");

    // Advance 400ms (< 1s): progress must move smoothly below 1 instead of staying frozen for 1s
    await act(async () => {
      vi.advanceTimersByTime(400);
    });
    const subSecScale = parseScaleX(fill);
    expect(subSecScale).toBeGreaterThan(0.95);
    expect(subSecScale).toBeLessThan(0.995);

    // Advance to 23s elapsed (7s remaining < 8s threshold): urgent tone activates
    await act(async () => {
      vi.advanceTimersByTime(22_600);
    });
    expect(parseScaleX(fill)).toBeCloseTo(7 / 30, 2);
    expect(fill).toHaveClass("iwr-approve__progress-fill--urgent");
    expect(screen.getByText("7 秒后自动拒绝")).toHaveClass("iwr-approve__countdown--urgent");

    // Accepting clears the progress bar to scaleX(0)
    fireEvent.click(screen.getByRole("button", { name: "接受" }));
    expect(parseScaleX(fill)).toBe(0);
  });
});

describe("macOS Shell titlebar controls", () => {
  it("hides Windows minimize/maximize/close buttons on macOS while keeping hideToTray and theme toggle", async () => {
    const user = userEvent.setup();
    const mac = createMockAdapter({ kind: "desktop", platform: "macos", windowControls: true });
    await renderApp(mac);

    const titlebar = await screen.findByTestId("desktop-titlebar");
    expect(titlebar).toHaveClass("iwr-titlebar--mac");
    expect(titlebar.querySelector(".iwr-window-controls")).toBeNull();
    expect(within(titlebar).queryByRole("button", { name: "最小化" })).not.toBeInTheDocument();
    expect(within(titlebar).queryByRole("button", { name: "最大化" })).not.toBeInTheDocument();
    expect(within(titlebar).queryByRole("button", { name: "关闭" })).not.toBeInTheDocument();

    const hideBtn = within(titlebar).getByRole("button", { name: "收起至托盘" });
    await user.click(hideBtn);
    expect(mac.mock.windowControlsCalls.hideToTray).toBe(1);
    expect(within(titlebar).getByRole("button", { name: "切换主题" })).toBeInTheDocument();
  });

  it("TrayPopover QuickQuality includes Ultra (极致) setting custom 100 Mbps/120 fps and reflects selection", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/tray");

    const popover = await screen.findByTestId("tray-popover");
    const tabsBar = popover.querySelector(".iwr-tray__tabs") as HTMLElement;
    await user.click(within(tabsBar).getByRole("button", { name: "偏好" }));

    const ultraBtn = await within(popover).findByRole("button", { name: "极致" });
    await user.click(ultraBtn);
    await waitFor(async () => {
      expect((await a.getSettings()).quality).toEqual({
        preset: "custom",
        bitrateKbps: 100_000,
        fps: 120,
        codec: "auto",
      });
    });
    expect(ultraBtn).toHaveAttribute("aria-pressed", "true");
  });

  it("TrayPopover share link omits hardcoded vd=auto so desktop recipients enter physical display", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/tray");

    const popover = await screen.findByTestId("tray-popover");
    await user.click(within(popover).getByRole("button", { name: "扫码直连" }));
    await user.click(await within(popover).findByRole("button", { name: "复制邀请口令" }));

    expect(a.mock.clipboard).not.toContain("vd=auto");
    const parsed = parseConnectLink(a.mock.clipboard);
    expect(parsed).not.toBeNull();
    expect(parsed!.addr).toBe("192.168.1.50:21120");
    expect(parsed!.virtualDisplay).toBeUndefined();
  });
});
