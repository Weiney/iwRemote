import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { filterDisplayHostAddrs } from "../../src/app/pages/home/HostCard";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";

afterEach(cleanupApp);

describe("home (Serverless Direct P2P)", () => {
  it("HostCard shows listening pill, LAN/VPN endpoint chips, fingerprint badge, and temp password", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const { temp } = await a.host!.getPasswords();
    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    expect(await within(hostSection).findByText("监听中 :21120")).toBeInTheDocument();
    expect(within(hostSection).getByRole("button", { name: "新建虚拟屏" })).toBeInTheDocument();
    expect(within(screen.getByRole("navigation")).getByText("监听中 :21120")).toBeInTheDocument();
    expect(within(hostSection).getByText("192.168.1.50:21120")).toBeInTheDocument();
    expect(within(hostSection).getByText("100.64.0.8:21120")).toBeInTheDocument();
    expect(within(hostSection).getByText("a1b2…0718")).toBeInTheDocument();
    expect(within(hostSection).queryByText(temp)).not.toBeInTheDocument();

    // 1-click copy endpoint chip
    await user.click(within(hostSection).getByRole("button", { name: /192\.168\.1\.50:21120/ }));
    expect(a.mock.clipboard).toBe("192.168.1.50:21120");

    // 1-click copy full 16-hex fingerprint
    await user.click(within(hostSection).getByRole("button", { name: /复制设备指纹|a1b2…0718/ }));
    expect(a.mock.clipboard).toBe("a1b2c3d4e5f60718");

    // Reveal temp password
    await user.click(within(hostSection).getByRole("button", { name: "显示密码" }));
    expect(within(hostSection).getByText(temp)).toBeInTheDocument();
  });

  it("HostCard shows 已暂停被控 when allowIncoming is false and surfaces port error when listenStatus has error", async () => {
    const a = createMockAdapter();
    await a.updateSettings({ allowIncoming: false });
    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    expect(within(hostSection).getByText("已暂停被控")).toBeInTheDocument();
    expect(within(screen.getByRole("navigation")).getByText("已暂停被控")).toBeInTheDocument();

    await act(async () => {
      await a.updateSettings({ allowIncoming: true });
      a.mock.setHostListenStatus({ listening: false, error: "端口 21120 已被占用" });
    });
    expect(await within(hostSection).findByText(/端口 21120 已被占用/)).toBeInTheDocument();
  });

  it("refresh password calls host.refreshTempPassword", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const spy = vi.spyOn(a.host!, "refreshTempPassword");
    await renderApp(a);

    await user.click(await screen.findByRole("button", { name: "显示密码" }));
    await user.click(screen.getByRole("button", { name: "刷新密码" }));
    expect(spy).toHaveBeenCalledTimes(1);
    const { temp } = await a.host!.getPasswords();
    expect(await screen.findByText(temp)).toBeInTheDocument();
  });

  it("ConnectCard normalizes direct IP/Port target and opens viewer with ViewerParams", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ lanPeers: [] });
    await renderApp(a);

    const addrInput = await screen.findByLabelText("目标地址");
    await user.type(addrInput, "192.168.1.88");
    await user.type(screen.getByLabelText("连接密码"), "abc123");
    await user.selectOptions(screen.getByLabelText("连接模式"), "view");
    await user.click(screen.getByRole("button", { name: "连接" }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      mode: "view",
      password: "abc123",
    });
    expect(a.mock.viewerOpened[0]!.sessionId).toEqual(expect.any(String));
  });

  it("ConnectCard displays 局域网在线设备 strip, probes on 刷新, and 1-click connects discovered LanPeer", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a);

    const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
    expect(within(lanSection).getByText("Office-PC")).toBeInTheDocument();
    expect(within(lanSection).getByText("192.168.1.88:21120")).toBeInTheDocument();
    expect(within(lanSection).getByText("f1e2…9788")).toBeInTheDocument();

    await user.click(within(lanSection).getByRole("button", { name: "刷新" }));
    expect(a.mock.probeLanCalls).toBe(1);

    await user.click(within(lanSection).getByRole("button", { name: /Office-PC/ }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      altAddrs: ["100.64.0.88:21120"],
      expectedFingerprint: "f1e2d3c4b5a69788",
      targetName: "Office-PC",
      targetPlatform: "windows",
      mode: "control",
    });
  });

  it("remember password saves via setSavedPassword, protects saved passwords by default, and prefills when requireAuthForSavedPassword is disabled", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ lanPeers: [] });
    const spy = vi.spyOn(a, "setSavedPassword");
    await renderApp(a);

    const addrInput = await screen.findByLabelText("目标地址");
    await user.type(addrInput, "192.168.1.88:21120");
    await user.type(screen.getByLabelText("连接密码"), "secret1");
    await user.click(screen.getByLabelText("记住密码"));
    await user.click(screen.getByRole("button", { name: "连接" }));

    // Password persistence is deferred to Viewer post-auth via ViewerParams.rememberPassword
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      password: "secret1",
      rememberPassword: true,
    });
    expect(spy).not.toHaveBeenCalledWith("192.168.1.88:21120", "secret1");

    // Default requireAuthForSavedPassword=true: does NOT leak plaintext into input value; shows protected indicator and authenticates on Connect
    cleanupApp();
    await a.setSavedPassword("10.0.0.12:21120", "kept99");
    await a.setSavedPassword("b2c3d4e5f6071829", "kept99");
    await a.addRecent({
      addr: "10.0.0.12:21120",
      fingerprint: "b2c3d4e5f6071829",
      name: "Host12",
      platform: "windows",
      lastConnected: 100,
    });
    await renderApp(a);

    const protectedAddrInput = await screen.findByLabelText("目标地址");
    const protectedPwInput = screen.getByLabelText("连接密码");
    const protectedRememberBox = screen.getByLabelText("记住密码");
    await user.type(protectedAddrInput, "10.0.0.12:21120");
    await waitFor(() =>
      expect(protectedPwInput).toHaveAttribute("placeholder", "已保存密码（连接时验证本机身份）"),
    );
    expect(protectedPwInput).toHaveValue("");
    expect(protectedRememberBox).toBeChecked();

    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(() => expect(a.mock.localAuthCalls).toHaveLength(1));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(2));
    expect(a.mock.viewerOpened[1]).toMatchObject({
      addr: "10.0.0.12:21120",
      password: "kept99",
      rememberPassword: true,
    });

    // Explicit opt-out (requireAuthForSavedPassword: false): prefills saved password into input and clears on uncheck
    cleanupApp();
    await a.updateSettings({ requireAuthForSavedPassword: false });
    await renderApp(a);

    const addrInput2 = await screen.findByLabelText("目标地址");
    const pwInput = screen.getByLabelText("连接密码");
    const rememberBox = screen.getByLabelText("记住密码");

    await user.type(addrInput2, "10.0.0.12:21120");
    await waitFor(() => expect(pwInput).toHaveValue("kept99"));
    expect(rememberBox).toBeChecked();

    // Unchecking remember and connecting clears saved password for both normalized addr and matching recent fingerprint
    await user.click(rememberBox);
    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(async () => {
      expect(await a.getSavedPassword("10.0.0.12:21120")).toBeNull();
      expect(await a.getSavedPassword("b2c3d4e5f6071829")).toBeNull();
    });

    // Switching to an unsaved address clears the prefilled password
    await user.clear(addrInput2);
    await user.type(addrInput2, "10.0.0.99:21120");
    expect(pwInput).toHaveValue("");
    expect(rememberBox).not.toBeChecked();
  });

  it("recents appear after connect and support 1-click reconnect & remove", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await a.setSavedPassword("192.168.1.88:21120", "savedpw");
    await renderApp(a);

    const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: /Office-PC/ }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));

    const recents = await screen.findByRole("region", { name: "最近连接" });
    expect(within(recents).queryByText("Office-PC")).not.toBeInTheDocument();
    act(() => a.mock.setLanPeers([]));
    expect(await within(recents).findByText("Office-PC")).toBeInTheDocument();
    expect(await a.listRecents()).toHaveLength(1);

    await user.click(within(recents).getByRole("button", { name: /Office-PC/ }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(2));
    expect(a.mock.viewerOpened[1]).toMatchObject({
      addr: "192.168.1.88:21120",
      password: "savedpw",
    });

    await user.click(within(recents).getByRole("button", { name: "移除" }));
    await waitFor(() => expect(within(recents).queryByText("Office-PC")).not.toBeInTheDocument());
  });

  it("host card hidden when canHost=false and web adapter shows local-storage warning", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "web", canHost: false });
    await renderApp(a);

    expect(await screen.findByText("远程控制设备")).toBeInTheDocument();
    expect(screen.queryByText("本机设备")).not.toBeInTheDocument();

    await user.click(await screen.findByLabelText("记住密码"));
    expect(await screen.findByText(/公共设备/)).toBeInTheDocument();
  });

  it("active incoming sessions show remoteAddr and can be disconnected", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const spy = vi.spyOn(a.host!, "disconnect");
    await renderApp(a);
    a.mock.setSessions([
      {
        sessionId: "s1",
        controller: { id: "ctl-mac", name: "Laptop", platform: "macos" },
        remoteAddr: "192.168.1.99:51234",
        mode: "control",
        startedAt: Date.now(),
        state: "connected",
      },
    ]);

    const list = await screen.findByRole("region", { name: "当前被控连接" });
    expect(within(list).getByText("Laptop")).toBeInTheDocument();
    expect(within(list).getByText("192.168.1.99")).toBeInTheDocument();
    expect(within(list).queryByText(/51234/)).not.toBeInTheDocument();
    await user.click(within(list).getByRole("button", { name: "断开" }));
    expect(spy).toHaveBeenCalledWith("s1");
  });

  it("permanent password set validates min 6 and match, then saves and clears", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const spy = vi.spyOn(a.host!, "setPermanentPassword");
    await renderApp(a);

    expect(await screen.findByText("未设置")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "设置" }));

    const dialog = screen.getByRole("dialog");
    const newPw = within(dialog).getByLabelText("新密码");
    const confirmPw = within(dialog).getByLabelText("确认密码");

    await user.type(newPw, "123");
    await user.type(confirmPw, "123");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));
    expect(within(dialog).getByText("密码至少 6 位")).toBeInTheDocument();

    await user.clear(newPw);
    await user.clear(confirmPw);
    await user.type(newPw, "123456");
    await user.type(confirmPw, "654321");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));
    expect(within(dialog).getByText("两次输入的密码不一致")).toBeInTheDocument();

    await user.clear(confirmPw);
    await user.type(confirmPw, "123456");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));

    await waitFor(() => expect(spy).toHaveBeenCalledWith("123456"));
    expect(await screen.findByText("已设置")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "清除" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith(null));
    expect(await screen.findByText("未设置")).toBeInTheDocument();
  });

  it("permission strip renders single compact row when screen/accessibility missing and opens OS permission settings", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    vi.spyOn(a.host!, "getOsPermissions").mockResolvedValue({ screen: "denied", accessibility: "not-determined" });
    const openSpy = vi.spyOn(a.host!, "openOsPermissionSettings");
    const resetSpy = vi.spyOn(a.host!, "resetOsPermissions");
    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    const strip = hostSection.querySelector(".iwr-perm-strip") as HTMLElement | null;
    expect(strip).not.toBeNull();
    expect(within(strip!).getByText("待授录屏·辅助")).toBeInTheDocument();

    const buttons = within(strip!).getAllByRole("button", { name: "去设置" });
    expect(buttons).toHaveLength(1);
    await user.click(buttons[0]!);
    expect(openSpy).toHaveBeenCalledWith("screen");

    await user.click(within(strip!).getByText("重置"));
    expect(resetSpy).toHaveBeenCalledWith("all");
  });

  it("filterDisplayHostAddrs strips ULA and SLAAC IPv6 spam when IPv4s exist, and keeps primary IPv6 on IPv6-only hosts", () => {
    const slaacs = Array.from({ length: 10 }, (_, i) => `[2408:8207:1234::${i + 1}]:21120`);
    expect(
      filterDisplayHostAddrs([
        "127.0.0.1:21120",
        "[fdaa:bbcc:ddee::1]:21120",
        "[fe80::1%en0]:21120",
        "169.254.12.34:21120",
        ...slaacs,
        "192.168.6.232:21120",
        "192.168.6.164:21120",
      ]),
    ).toEqual(["192.168.6.232:21120", "192.168.6.164:21120", "127.0.0.1:21120"]);

    expect(
      filterDisplayHostAddrs([
        "[fdaa:bbcc:ddee::1]:21120",
        "[fe80::1]:21120",
        "[2408:8207:1234::1]:21120",
        "[2408:8207:1234::2]:21120",
      ]),
    ).toEqual(["[2408:8207:1234::1]:21120"]);
  });

  it("HostCard prioritizes LAN IPv4 ahead of loopback and opens clean Dialog on +N without overflowing ticket card", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    a.mock.setHostListenStatus({
      addrs: [
        "127.0.0.1:21120",
        "[fd7a:115c:a1e0::8]:21120",
        "100.64.0.8:21120",
        "192.168.1.50:21120",
      ],
    });
    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    // First two visible chips are LAN IPv4 and Tailscale VPN, NOT loopback
    expect(within(hostSection).getByText("192.168.1.50:21120")).toBeInTheDocument();
    expect(within(hostSection).getByText("100.64.0.8:21120")).toBeInTheDocument();
    expect(within(hostSection).queryByText("127.0.0.1:21120")).not.toBeInTheDocument();

    const moreBtn = within(hostSection).getByText("+1");
    expect(moreBtn).toHaveAttribute("aria-expanded", "false");
    await user.click(moreBtn);

    // Loopback is NOT dumped inline into HostCard; instead a clean Dialog opens with 1-click Copy
    expect(within(hostSection).queryByText("127.0.0.1:21120")).not.toBeInTheDocument();
    const dialog = await screen.findByRole("dialog", { name: "全部本机直连地址" });
    expect(within(dialog).getByText("192.168.1.50:21120")).toBeInTheDocument();
    expect(within(dialog).getByText("100.64.0.8:21120")).toBeInTheDocument();
    expect(within(dialog).getByText("127.0.0.1:21120")).toBeInTheDocument();
    expect(within(dialog).queryByText("[fd7a:115c:a1e0::8]:21120")).not.toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: /127\.0\.0\.1:21120/ }));
    expect(a.mock.clipboard).toBe("127.0.0.1:21120");
  });

  it("Mobile scan hero opens QR scanner modal and connects from clipboard iwr:// invite", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    a.mock.clipboard = "iwr://connect?addr=192.168.1.90:21120&pwd=mob888&vd=phone";
    await renderApp(a);

    await user.click(await screen.findByTestId("mobile-scan-hero"));
    const dialog = await screen.findByRole("dialog", { name: "扫描二维码" });
    await user.click(within(dialog).getByRole("button", { name: "粘贴剪贴板链接" }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.90:21120",
      password: "mob888",
      virtualDisplay: "phone",
    });
  });

  it("HostCard displays — and disables temp password copy/refresh when host is inactive or tempPassword is empty", async () => {
    const a = createMockAdapter();
    a.mock.setHostListenStatus({ listening: false });
    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    expect(within(hostSection).getByText("—")).toBeInTheDocument();
    expect(within(hostSection).getByRole("button", { name: "复制密码" })).toBeDisabled();
    expect(within(hostSection).getByRole("button", { name: "刷新密码" })).toBeDisabled();
    expect(within(hostSection).getByRole("button", { name: "显示密码" })).toBeDisabled();

    cleanupApp();

    const b = createMockAdapter();
    vi.spyOn(b.host!, "getPasswords").mockResolvedValue({ temp: "", hasPermanent: false });
    await renderApp(b);
    const hostSection2 = await screen.findByRole("region", { name: "本机设备" });
    expect(within(hostSection2).getByText("—")).toBeInTheDocument();
    expect(within(hostSection2).getByRole("button", { name: "复制密码" })).toBeDisabled();
    expect(within(hostSection2).getByRole("button", { name: "刷新密码" })).toBeDisabled();
  });

  it("HostSessions ignores awaiting-approval sessions and HostCard re-queries OS permissions on window focus", async () => {
    const a = createMockAdapter();
    const permSpy = vi
      .spyOn(a.host!, "getOsPermissions")
      .mockResolvedValueOnce({ screen: "denied", accessibility: "granted" })
      .mockResolvedValueOnce({ screen: "granted", accessibility: "granted" });
    a.mock.setSessions([
      {
        sessionId: "s-pending",
        controller: { id: "ctl-wait", name: "Waiting-Peer", platform: "ios" },
        remoteAddr: "192.168.1.77:51111",
        mode: "control",
        startedAt: Date.now(),
        state: "awaiting-approval",
      },
    ]);
    await renderApp(a);

    expect(await screen.findByText(/屏幕录制/)).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "当前被控连接" })).not.toBeInTheDocument();

    // Switching back from System Settings triggers focus -> re-queries OS permissions and clears banner
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(permSpy).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.queryByText(/屏幕录制/)).not.toBeInTheDocument());
  });

  it("ConnectCard forwards rememberPassword in ViewerParams when clicking a LAN peer after typing password", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const spy = vi.spyOn(a, "setSavedPassword");
    await renderApp(a);

    await user.type(await screen.findByLabelText("连接密码"), "lanpass1");
    await user.click(screen.getByLabelText("记住密码"));
    const lanSection = screen.getByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: /Office-PC/ }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      expectedFingerprint: "f1e2d3c4b5a69788",
      password: "lanpass1",
      rememberPassword: true,
    });
    expect(spy).not.toHaveBeenCalled();
  });

  it("HostCard renders single-row macOS permission strip (拖入授权 & 重置), disappears live on onOsPermissions, and merges Snug into VDD row", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ platform: "macos" });
    const permSpy = vi
      .spyOn(a.host!, "getOsPermissions")
      .mockResolvedValueOnce({ screen: "denied", accessibility: "granted" })
      .mockResolvedValueOnce({ screen: "granted", accessibility: "granted" });
    const openSpy = vi.spyOn(a.host!, "openOsPermissionSettings");
    const resetSpy = vi.spyOn(a.host!, "resetOsPermissions");
    const launchSpy = vi.spyOn(a.host!, "launchSnugCompanion");
    const extSpy = vi.spyOn(a, "openExternal");
    a.mock.setVirtualDisplayState({
      supported: true,
      driver: "companion",
      maxDisplays: 4,
      displays: [],
      privacyCurtain: false,
      snugInstalled: true,
      snugRunning: false,
    });

    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    expect(within(hostSection).getByText("待授屏幕录制")).toBeInTheDocument();
    expect(hostSection.querySelectorAll(".iwr-perm-strip")).toHaveLength(1);
    expect(hostSection.querySelector(".iwr-host__snug-row")).toBeNull();
    expect(within(hostSection).queryByText("未检测到虚拟屏驱动")).not.toBeInTheDocument();
    expect(within(hostSection).queryByRole("button", { name: "新建虚拟屏" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "拖入授权" }));
    expect(openSpy).toHaveBeenCalledWith("screen");

    await user.click(within(hostSection).getByText("重置"));
    expect(resetSpy).toHaveBeenCalledWith("screen");
    await waitFor(() => expect(permSpy).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.queryByText("待授屏幕录制")).not.toBeInTheDocument());

    // Live host:os-permissions push updates single strip and auto-dismisses immediately
    act(() => {
      a.mock.setOsPermissions({ screen: "denied", accessibility: "not-determined" });
    });
    expect(await within(hostSection).findByText("待授录屏·辅助")).toBeInTheDocument();
    expect(hostSection.querySelectorAll(".iwr-perm-strip")).toHaveLength(1);

    act(() => {
      a.mock.setOsPermissions({ screen: "granted", accessibility: "not-determined" });
    });
    await waitFor(() => expect(screen.queryByText("待授录屏·辅助")).not.toBeInTheDocument());
    expect(within(hostSection).getByText("待授辅助功能")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "拖入授权" }));
    expect(openSpy).toHaveBeenCalledWith("accessibility");

    act(() => {
      a.mock.setOsPermissions({ screen: "granted", accessibility: "granted" });
    });
    await waitFor(() => expect(screen.queryByText("待授辅助功能")).not.toBeInTheDocument());

    // Single-row macOS Snug status inside VDD bar: launch -> running -> install fallback
    const snugSlot = screen.getByTestId("host-snug-status");
    await user.click(within(snugSlot).getByRole("button", { name: "启动 Snug" }));
    expect(launchSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        snugInstalled: true,
        snugRunning: true,
        displays: [
          {
            id: "cg-42",
            name: "Snug 手机屏",
            x: 1280,
            y: 0,
            width: 1320,
            height: 2868,
            scaleFactor: 3,
            primary: false,
            virtual: true,
          },
        ],
      });
    });
    expect(within(hostSection).getByText("Snug 手机屏")).toBeInTheDocument();
    expect(within(hostSection).getByText("1320×2868")).toBeInTheDocument();
    expect(within(hostSection).queryByRole("button", { name: /移除虚拟屏/ })).not.toBeInTheDocument();

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        displays: [],
        snugInstalled: true,
        snugRunning: true,
      });
    });
    expect(within(screen.getByTestId("host-snug-status")).getByText("已联动 Snug")).toBeInTheDocument();

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        supported: false,
        driver: "none",
        snugInstalled: false,
        snugRunning: false,
      });
    });
    await user.click(within(screen.getByTestId("host-snug-status")).getByRole("button", { name: "获取 Snug 虚拟屏" }));
    const setupDialog = await screen.findByRole("dialog", { name: "自适应虚拟屏配置" });
    await user.click(within(setupDialog).getAllByRole("button", { name: "下载 Snug 安装包 (.dmg)" })[0]!);
    expect(extSpy).toHaveBeenCalledWith("https://github.com/zephyr4123/snug/releases/latest");
  });

  it("HostCard and ShareLinkDialog disable privacy curtain controls when privacyCurtainSupported is false and switch 3-mode policy when true", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const setPolicySpy = vi.spyOn(a.host!, "setPrivacyCurtainPolicy");
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      privacyCurtainSupported: false,
    });
    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    const privacyGroup = within(hostSection).getByRole("group", { name: "隐私防窥屏" });
    const offBtn = within(privacyGroup).getByRole("button", { name: "关闭" });
    const autoBtn = within(privacyGroup).getByRole("button", { name: "自动" });
    const alwaysBtn = within(privacyGroup).getByRole("button", { name: "常开" });
    expect(offBtn).toBeDisabled();
    expect(autoBtn).toBeDisabled();
    expect(alwaysBtn).toBeDisabled();
    expect(autoBtn).toHaveAttribute("aria-pressed", "true");

    await user.click(within(hostSection).getByRole("button", { name: "分享链接" }));
    const shareDialog = await screen.findByRole("dialog");
    const shareSwitch = within(shareDialog).getByRole("switch", { name: "开启防窥黑屏" });
    expect(shareSwitch).toBeDisabled();
    await user.click(within(shareDialog).getByRole("button", { name: "关闭弹窗" }));

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        privacyCurtainSupported: true,
      });
    });

    await waitFor(() => expect(alwaysBtn).toBeEnabled());
    await user.click(alwaysBtn);
    expect(setPolicySpy).toHaveBeenCalledWith("always");
    await waitFor(() => expect(alwaysBtn).toHaveAttribute("aria-pressed", "true"));

    // Idle policy arming MUST keep topbar Blinky out of active "privacy" mood until a control session connects.
    const titlebar = screen.getByTestId("desktop-titlebar");
    const topbarMark = within(titlebar).getByTestId("blinky-mark");
    expect(topbarMark).toHaveAttribute("data-blinky-mood", "ready");
    expect(a.mock.getVirtualDisplayState().privacyCurtainPolicy).toBe("always");
    expect(a.mock.getVirtualDisplayState().privacyCurtainEnabled).toBe(true);
    expect(a.mock.getVirtualDisplayState().privacyCurtain).toBe(false);

    act(() => {
      a.mock.setSessions([
        {
          sessionId: "sess-ctl",
          controller: { id: "ctl-1", name: "iPhone", platform: "ios" },
          mode: "control",
          startedAt: Date.now(),
          state: "connected",
        },
      ]);
    });
    await waitFor(() => expect(topbarMark).toHaveAttribute("data-blinky-mood", "privacy"));
    expect(within(hostSection).getByText("防窥保护中")).toBeInTheDocument();

    await user.click(offBtn);
    expect(setPolicySpy).toHaveBeenCalledWith("off");
    await waitFor(() => expect(offBtn).toHaveAttribute("aria-pressed", "true"));
    await waitFor(() => expect(topbarMark).toHaveAttribute("data-blinky-mood", "active"));
  });

  it("HostCard falls back to legacy setPrivacyCurtain when setPrivacyCurtainPolicy is unavailable", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    delete a.host!.setPrivacyCurtainPolicy;
    const legacySpy = vi.spyOn(a.host!, "setPrivacyCurtain");
    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    const privacyGroup = within(hostSection).getByRole("group", { name: "隐私防窥屏" });
    await user.click(within(privacyGroup).getByRole("button", { name: "常开" }));
    expect(legacySpy).toHaveBeenCalledWith(true);

    await user.click(within(privacyGroup).getByRole("button", { name: "关闭" }));
    expect(legacySpy).toHaveBeenCalledWith(false);
  });

  it("gates saved connection passwords behind local auth when requireAuthForSavedPassword is enabled", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await a.updateSettings({ requireAuthForSavedPassword: true });
    await a.setSavedPassword("192.168.1.88:21120", "lan-secret");
    await a.setSavedPassword("f1e2d3c4b5a69788", "lan-secret");

    let authResult: { ok: boolean; error?: "canceled" | "failed" } = { ok: false, error: "canceled" };
    a.mock.setLocalAuthHandler(() => authResult);
    const getPwSpy = vi.spyOn(a, "getSavedPassword");

    await renderApp(a);

    // 1. Entering host address with saved password does NOT prefill plaintext into input
    const addrInput = await screen.findByLabelText("目标地址");
    const pwInput = screen.getByLabelText("连接密码");
    await user.type(addrInput, "192.168.1.88:21120");
    await waitFor(() =>
      expect(pwInput).toHaveAttribute("placeholder", "已保存密码（连接时验证本机身份）"),
    );
    expect(pwInput).toHaveValue("");
    expect(getPwSpy).not.toHaveBeenCalled();

    // 2. Submitting when auth is canceled aborts cleanly without opening viewer
    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(() => expect(a.mock.localAuthCalls).toHaveLength(1));
    expect(a.mock.viewerOpened).toHaveLength(0);
    expect(await a.getSavedPassword("192.168.1.88:21120")).toBe("lan-secret");

    // 3. Submitting when auth fails displays inline alert
    authResult = { ok: false, error: "failed" };
    await user.click(screen.getByRole("button", { name: "连接" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/本机身份验证未通过/);
    expect(a.mock.viewerOpened).toHaveLength(0);

    // 4. Submitting when auth succeeds opens viewer with saved password without leaking plaintext into input
    authResult = { ok: true };
    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      password: "lan-secret",
      rememberPassword: true,
    });
    expect(pwInput).toHaveValue("");

    // 5. Clicking LAN peer with no saved password skips local auth prompt
    const authCountBefore = a.mock.localAuthCalls.length;
    await a.setSavedPassword("192.168.1.88:21120", null);
    await a.setSavedPassword("f1e2d3c4b5a69788", null);
    const lanSection = screen.getByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: /Office-PC/ }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(2));
    expect(a.mock.localAuthCalls).toHaveLength(authCountBefore);
  });

  it("unifies local owner auth lease across IP-only saved connection password and auto-unlock OS screen so Connect prompts only once", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "web", canHost: false });
    await a.updateSettings({ requireAuthForSavedPassword: true });
    const TARGET_IP = "192.168.1.88:21120";
    const TARGET_FP = "f1e2d3c4b5a69788";
    // Connection password saved by IP-only (no fingerprint in savedPasswords)
    await a.setSavedPassword(TARGET_IP, "lan-secret");
    // OS unlock credential saved by fingerprint with autoUnlock: true
    await a.setSavedUnlockCredential!(TARGET_FP, { password: "os-unlock-pw", autoUnlock: true });

    // Mirror browser-local-auth / IwrSecureStorePlugin wildcard + exact lease cache
    const leases = new Set<string>();
    let authPromptCount = 0;
    a.mock.setLocalAuthHandler((opts) => {
      const sid = opts.sessionScopeId?.trim() ?? "";
      const tid = opts.targetKey?.trim() ?? "";
      if (sid && ((tid && leases.has(`${sid}|${tid}`)) || leases.has(`${sid}|*`))) {
        return { ok: true };
      }
      authPromptCount += 1;
      if (sid && tid) {
        leases.add(`${sid}|${tid}`);
      }
      return { ok: true };
    });
    const origClear = a.clearLocalAuthSession!.bind(a);
    a.clearLocalAuthSession = async (sessionScopeId?: string) => {
      await origClear(sessionScopeId);
      const sid = sessionScopeId?.trim() ?? "";
      if (!sid) {
        leases.clear();
        return;
      }
      for (const k of [...leases]) {
        if (k.startsWith(`${sid}|`)) leases.delete(k);
      }
    };

    const { factory, peers } = createFakePeerFactory();
    await renderApp(a, "#/", { peerFactory: factory });

    // 1. Connect by raw IP -> prompts local owner auth ONCE (targetKey: "*")
    const addrInput = await screen.findByLabelText("目标地址");
    await user.type(addrInput, TARGET_IP);
    await user.click(screen.getByRole("button", { name: "连接" }));

    await waitFor(() => expect(peers).toHaveLength(1));
    expect(authPromptCount).toBe(1);
    const sessionId = a.mock.viewerOpened[0]!.sessionId;
    expect(a.mock.localAuthCalls[0]).toMatchObject({ sessionScopeId: sessionId, targetKey: "*" });

    // 2. Host connects with fingerprint & locked screen -> auto-unlock reuses wildcard lease (ZERO second prompt)
    const peer1 = peers[0]!;
    peer1.unlockOsHandler = async (pw) =>
      pw === "os-unlock-pw"
        ? { ok: true, locked: false, remainingAttempts: 5 }
        : { ok: false, locked: true, remainingAttempts: 4, error: "bad" };
    act(() => {
      peer1.connect({ fingerprint: TARGET_FP });
      peer1.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    await waitFor(() => expect(peer1.unlockOsCalls).toEqual(["os-unlock-pw"]));
    expect(authPromptCount).toBe(1);
    expect(a.mock.localAuthCalls).toHaveLength(2);
    expect(a.mock.localAuthCalls[1]).toMatchObject({ sessionScopeId: sessionId, targetKey: TARGET_FP });

    // 3. Disconnect clears the session lease -> reconnecting prompts local owner auth again (total = 2)
    await user.click(await screen.findByRole("button", { name: "断开" }));
    await waitFor(() => expect(a.mock.clearLocalAuthSessionCalls).toContain(sessionId));

    const addrInput2 = await screen.findByLabelText("目标地址");
    await user.clear(addrInput2);
    await user.type(addrInput2, TARGET_IP);
    await user.click(screen.getByRole("button", { name: "连接" }));

    await waitFor(() => expect(peers).toHaveLength(2));
    expect(authPromptCount).toBe(2);
    const peer2 = peers[1]!;
    peer2.unlockOsHandler = async () => ({ ok: true, locked: false, remainingAttempts: 5 });
    act(() => {
      peer2.connect({ fingerprint: TARGET_FP });
      peer2.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    await waitFor(() => expect(peer2.unlockOsCalls).toEqual(["os-unlock-pw"]));
    expect(authPromptCount).toBe(2);
  });

  it("preserves already-saved host passwords when connecting via QR scan or deep-link without checking Remember", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    await a.setSavedPassword("192.168.1.90:21120", "saved-perm-pw");
    await a.setSavedPassword("aabbccddeeff0011", "saved-perm-pw");

    // 1. QR scan auto-connect with iwr:// link & temporary password must NOT wipe saved permanent password
    a.mock.clipboard = "iwr://connect?addr=192.168.1.90:21120&fp=aabbccddeeff0011&pwd=temp123&vd=phone";
    await renderApp(a);

    await user.click(await screen.findByTestId("mobile-scan-hero"));
    const dialog = await screen.findByRole("dialog", { name: "扫描二维码" });
    await user.click(within(dialog).getByRole("button", { name: "粘贴剪贴板链接" }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.90:21120",
      expectedFingerprint: "aabbccddeeff0011",
      password: "temp123",
    });
    expect(await a.getSavedPassword("192.168.1.90:21120")).toBe("saved-perm-pw");
    expect(await a.getSavedPassword("aabbccddeeff0011")).toBe("saved-perm-pw");

    // 2. Deep-link / pasted link submit without checking Remember must ALSO preserve saved permanent password
    cleanupApp();
    await renderApp(a, "#/connect?addr=192.168.1.90:21120&fp=aabbccddeeff0011&pwd=temp456");
    expect(await screen.findByLabelText("目标地址")).toHaveValue("192.168.1.90:21120");
    await user.click(screen.getByRole("button", { name: "连接" }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(2));
    expect(await a.getSavedPassword("192.168.1.90:21120")).toBe("saved-perm-pw");
    expect(await a.getSavedPassword("aabbccddeeff0011")).toBe("saved-perm-pw");
  });

  it("Mobile Home omits duplicate inline QR scan button, toggles 连接选项 disclosure with live summary, and supports terminal mode selection", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false, lanPeers: [] });
    await renderApp(a, "#/");

    expect(await screen.findByTestId("mobile-scan-hero")).toBeInTheDocument();
    expect(document.querySelector(".iwr-cmdbar__scan")).toBeNull();

    const toggle = screen.getByTestId("mobile-connect-options-toggle");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveTextContent("连接选项");
    expect(toggle).toHaveTextContent("控制 · 自适应");

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");

    await user.click(screen.getByRole("button", { name: "平板" }));
    expect(toggle).toHaveTextContent("控制 · 平板");

    await user.selectOptions(screen.getByLabelText("连接模式"), "terminal");
    expect(toggle).toHaveTextContent("终端");
    expect(screen.queryByText("自适应虚拟屏")).not.toBeInTheDocument();
  });

  it("ignores duplicate Connect taps while Face ID / local auth is pending and sets aria-hidden on collapsed mobile options", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    await a.updateSettings({ requireAuthForSavedPassword: true });
    await a.setSavedPassword("192.168.1.95:21120", "saved-pw");

    let resolveAuth!: (res: { ok: true } | { ok: false; error: "canceled" }) => void;
    let authCalls = 0;
    a.authenticateLocalOwner = async () => {
      authCalls += 1;
      return await new Promise((r) => {
        resolveAuth = r;
      });
    };

    await renderApp(a, "#/");

    const panel = screen.getByTestId("mobile-connect-options-panel");
    expect(panel).toHaveAttribute("aria-hidden", "true");
    await user.click(screen.getByTestId("mobile-connect-options-toggle"));
    expect(panel).not.toHaveAttribute("aria-hidden");

    const addrInput = screen.getByLabelText("目标地址");
    await user.type(addrInput, "192.168.1.95:21120");

    const connectBtn = screen.getByRole("button", { name: "连接" });
    fireEvent.click(connectBtn);
    fireEvent.click(connectBtn);

    await waitFor(() => expect(authCalls).toBe(1));
    resolveAuth({ ok: true });
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
  });
});
