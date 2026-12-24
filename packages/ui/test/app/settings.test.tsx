import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { translate } from "../../src/shared/i18n";
import { cleanupApp, renderApp } from "./helpers";

afterEach(cleanupApp);

describe("settings (Serverless Direct P2P)", () => {
  it("keeps advanced options collapsed by default, validates 直连监听端口 (1024..65535), toggles 局域网广播发现, and has zero central signaling field", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const spy = vi.spyOn(a, "updateSettings");
    await renderApp(a, "#/settings");

    expect(screen.queryByLabelText("服务器地址")).not.toBeInTheDocument();

    // Advanced drawer starts collapsed for clean personal settings view
    const advToggle = await screen.findByTestId("settings-advanced-toggle");
    expect(advToggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByLabelText("直连监听端口")).not.toBeInTheDocument();

    await user.click(advToggle);
    expect(advToggle).toHaveAttribute("aria-expanded", "true");

    const portInput = await screen.findByLabelText("直连监听端口");
    expect(portInput).toHaveValue(21120);

    // Out-of-range port (< 1024) shows validation error and does NOT save
    await user.clear(portInput);
    await user.type(portInput, "80");
    await user.tab();
    expect(await screen.findByRole("alert")).toHaveTextContent(/1024/);
    expect(spy).not.toHaveBeenCalled();
    expect((await a.getSettings()).listenPort).toBe(21120);

    // Valid port commits cleanly on Enter
    await user.clear(portInput);
    await user.type(portInput, "21125{Enter}");
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ listenPort: 21125 }));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    // LAN broadcast discovery switch
    const lanSwitch = screen.getByRole("switch", { name: "局域网广播发现" });
    expect(lanSwitch).toBeChecked();
    await user.click(lanSwitch);
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ lanDiscovery: false }));
  });

  it("language switch to en changes labels", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/settings");

    expect(await screen.findByRole("link", { name: "设置" })).toBeInTheDocument();
    await user.selectOptions(screen.getByLabelText("语言", { selector: "select" }), "en");
    expect(await screen.findByRole("link", { name: "Settings" })).toBeInTheDocument();
    await user.click(screen.getByTestId("settings-advanced-toggle"));
    expect(screen.getByLabelText("Direct listen port")).toBeInTheDocument();
    expect(screen.getByLabelText("LAN broadcast discovery")).toBeInTheDocument();
    expect((await a.getSettings()).language).toBe("en");
  });

  it("theme dark sets data-theme on <html>", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/settings");

    await user.selectOptions(await screen.findByLabelText("主题", { selector: "select" }), "dark");
    await waitFor(() => expect(document.documentElement).toHaveAttribute("data-theme", "dark"));
  });

  it("toggles and quality changes save via updateSettings", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/settings");

    await user.click(await screen.findByLabelText("允许远程控制本机"));
    await user.selectOptions(screen.getByLabelText("画质", { selector: "select" }), "custom");
    const bitrate = await screen.findByLabelText("码率 (Mbps)");
    await user.clear(bitrate);
    await user.type(bitrate, "250");
    await user.tab();

    await user.click(screen.getByTestId("settings-advanced-toggle"));
    await user.click(await screen.findByLabelText("剪贴板"));

    await waitFor(async () => {
      const s = await a.getSettings();
      expect(s.allowIncoming).toBe(false);
      expect(s.defaultPermissions.clipboard).toBe(false);
      expect(s.quality).toMatchObject({ preset: "custom", bitrateKbps: 100_000 });
    });
  });

  it("manages permanent password in core card, prevents unchecking all acceptMethods, toggles audio settings, and exposes H.264 codec choice", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const permSpy = vi.spyOn(a.host!, "setPermanentPassword");
    await renderApp(a, "#/settings");

    // Permanent password row is directly available in personal settings
    expect(await screen.findByText("未设置")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "设置" }));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText("新密码"), "keep1234");
    await user.type(within(dialog).getByLabelText("确认密码"), "keep1234");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));
    await waitFor(() => expect(permSpy).toHaveBeenCalledWith("keep1234"));
    expect(await screen.findByText("已设置")).toBeInTheDocument();

    // Unchecking one acceptMethod works, but attempting to uncheck the last remaining method is blocked
    const pwCheck = screen.getByRole("checkbox", { name: "密码验证" });
    const approveCheck = screen.getByRole("checkbox", { name: "本机确认" });
    await user.click(pwCheck);
    await waitFor(async () => expect((await a.getSettings()).acceptMethods).toEqual({ password: false, approve: true }));
    await user.click(approveCheck);
    expect((await a.getSettings()).acceptMethods).toEqual({ password: false, approve: true });

    // Advanced drawer exposes shareAudio & audio default permission, plus H.264 codec selection
    await user.click(screen.getByTestId("settings-advanced-toggle"));
    const shareAudioSwitch = screen.getByRole("switch", { name: "共享本机声音" });
    expect(shareAudioSwitch).toBeChecked();
    await user.click(shareAudioSwitch);
    await waitFor(async () => expect((await a.getSettings()).shareAudio).toBe(false));

    const audioPermCheck = screen.getByRole("checkbox", { name: "声音" });
    expect(audioPermCheck).toBeChecked();
    await user.click(audioPermCheck);
    await waitFor(async () => expect((await a.getSettings()).defaultPermissions.audio).toBe(false));

    const codecSelect = screen.getByLabelText("编码", { selector: "select" }) as HTMLSelectElement;
    expect(Array.from(codecSelect.options, (o) => o.value)).toEqual(["auto", "jpeg", "png", "h264"]);
    expect(Array.from(codecSelect.options, (o) => o.text)).toEqual(["自动", "JPEG", "PNG", "H.264"]);
    await user.selectOptions(codecSelect, "h264");
    await waitFor(async () => expect((await a.getSettings()).quality.codec).toBe("h264"));
  });

  it("hides desktop-only host port, LAN discovery, and autostart rows when adapter.canHost is false, and follows system theme live", async () => {
    const user = userEvent.setup();
    const listeners = new Set<(e: MediaQueryListEvent) => void>();
    const mq = {
      matches: false,
      media: "(prefers-color-scheme: dark)",
      addEventListener: (_type: string, cb: (e: MediaQueryListEvent) => void) => listeners.add(cb),
      removeEventListener: (_type: string, cb: (e: MediaQueryListEvent) => void) => listeners.delete(cb),
    };
    const origMatchMedia = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: vi.fn().mockReturnValue(mq),
    });

    try {
      const web = createMockAdapter({ kind: "web", canHost: false });
      await renderApp(web, "#/settings");

      expect(await screen.findByLabelText("画质", { selector: "select" })).toBeInTheDocument();
      expect(screen.queryByLabelText("开机自动启动")).not.toBeInTheDocument();
      expect(screen.queryByLabelText("关闭主窗口时")).not.toBeInTheDocument();
      expect(screen.queryByLabelText("允许远程控制本机")).not.toBeInTheDocument();

      await user.click(screen.getByTestId("settings-advanced-toggle"));
      expect(screen.queryByLabelText("直连监听端口")).not.toBeInTheDocument();
      expect(screen.queryByLabelText("局域网广播发现")).not.toBeInTheDocument();
      expect(screen.queryByLabelText("共享本机声音")).not.toBeInTheDocument();
      expect(screen.queryByLabelText("声音")).not.toBeInTheDocument();
      expect(screen.getByLabelText("设备名称")).toBeInTheDocument();

      // Switch to system theme -> dynamic prefers-color-scheme change updates data-theme on <html>
      await user.selectOptions(screen.getByLabelText("主题", { selector: "select" }), "system");
      expect(document.documentElement.dataset.theme).toBe("light");
      await waitFor(() => expect(listeners.size).toBeGreaterThan(0));
      mq.matches = true;
      await act(async () => {
        for (const cb of listeners) {
          cb({ matches: true, media: mq.media } as MediaQueryListEvent);
        }
      });
      await waitFor(() => expect(document.documentElement.dataset.theme).toBe("dark"));
    } finally {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: origMatchMedia,
      });
    }
  });

  it("PortSetting surfaces backend bind error and resets draft when settings.update rejects", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    vi.spyOn(a, "updateSettings").mockRejectedValueOnce(new Error("端口 23456 已被占用"));
    await renderApp(a, "#/settings");

    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    const portInput = screen.getByLabelText("直连监听端口") as HTMLInputElement;
    expect(portInput.value).toBe("21120");

    await user.clear(portInput);
    await user.type(portInput, "23456{Enter}");

    expect(await screen.findByRole("alert")).toHaveTextContent("端口 23456 已被占用");
    expect(portInput.value).toBe("21120");
  });

  it("supports Ultra (极致) quick pick setting custom 100 Mbps/120 fps and allows custom FPS up to 144", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/settings");

    const ultraBtn = await screen.findByRole("button", { name: "极致" });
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

    // Switching to 自定义 opens custom inputs with 15..144 FPS bounds
    await user.click(screen.getByRole("button", { name: "自定义" }));
    const fpsInput = await screen.findByLabelText("帧率 (fps)");
    expect(fpsInput).toHaveAttribute("max", "144");
    await user.clear(fpsInput);
    await user.type(fpsInput, "144{Enter}");
    await waitFor(async () => {
      expect((await a.getSettings()).quality).toMatchObject({ preset: "custom", fps: 144 });
    });
    await user.clear(fpsInput);
    await user.type(fpsInput, "240{Enter}");
    await waitFor(async () => {
      expect((await a.getSettings()).quality).toMatchObject({ preset: "custom", fps: 144 });
    });
  });

  it("translates all virtual display driver keys including snug in zh-CN and en, and shows macOS-specific driver hint on macOS", async () => {
    const drivers = ["vdd", "mtt-vdd", "cgvirtual", "xrandr", "companion", "snug", "simulated", "none"] as const;
    for (const driver of drivers) {
      const key = `app.host.vdd.driver.${driver}`;
      const zh = translate("zh-CN", key);
      const en = translate("en", key);
      expect(zh).not.toBe(key);
      expect(en).not.toBe(key);
      expect(zh.trim().length).toBeGreaterThan(0);
      expect(en.trim().length).toBeGreaterThan(0);
    }
    expect(translate("zh-CN", "app.host.vdd.driver.snug")).toBe("Snug 虚拟屏");
    expect(translate("en", "app.host.vdd.driver.snug")).toBe("Snug Display");

    const user = userEvent.setup();
    const mac = createMockAdapter({ kind: "desktop", platform: "macos" });
    await renderApp(mac, "#/settings");
    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    expect(await screen.findByText(/Snug.*CGVirtualDisplay/)).toBeInTheDocument();
  });

  it("updates settings.closeBehavior via SelectPopover in desktop core settings", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const spy = vi.spyOn(a, "updateSettings");
    await renderApp(a, "#/settings");

    const hiddenSelect = await screen.findByLabelText("关闭主窗口时", { selector: "select" });
    expect(hiddenSelect).toHaveValue("ask");

    const trigger = screen.getByRole("button", { name: "关闭主窗口时" });
    expect(trigger).toHaveAttribute("aria-haspopup", "listbox");
    expect(trigger).toHaveTextContent("每次询问");
    await user.click(trigger);

    const listbox = await screen.findByRole("listbox");
    expect(within(listbox).getByRole("option", { name: "每次询问" })).toHaveAttribute("aria-selected", "true");
    expect(within(listbox).getByRole("option", { name: "最小化到托盘" })).toBeInTheDocument();
    expect(within(listbox).getByRole("option", { name: "直接退出程序" })).toBeInTheDocument();

    await user.click(within(listbox).getByRole("option", { name: "最小化到托盘" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ closeBehavior: "minimize" }));
    expect((await a.getSettings()).closeBehavior).toBe("minimize");
    expect(screen.getByRole("button", { name: "关闭主窗口时" })).toHaveTextContent("最小化到托盘");

    await user.selectOptions(screen.getByLabelText("关闭主窗口时", { selector: "select" }), "quit");
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ closeBehavior: "quit" }));
    expect((await a.getSettings()).closeBehavior).toBe("quit");
  });

  it("renders 安全与锁屏 controls (autoLockOnDisconnect, allowRemoteUnlock, Windows Winlogon service & macOS note)", async () => {
    const user = userEvent.setup();
    const win = createMockAdapter({ kind: "desktop", platform: "windows" });
    const spy = vi.spyOn(win, "updateSettings");
    const policySpy = vi.spyOn(win.host!, "setPrivacyCurtainPolicy");
    await renderApp(win, "#/settings");
    await user.click(await screen.findByTestId("settings-advanced-toggle"));

    expect(await screen.findByRole("heading", { name: "安全与锁屏" })).toBeInTheDocument();
    const securityCard = screen.getByRole("heading", { name: "安全与锁屏" }).closest("section")!;
    const autoLockSelect = within(securityCard).getByLabelText("断开远控后自动锁屏", { selector: "select" });
    expect(autoLockSelect).toHaveValue("auto");

    await user.click(within(securityCard).getByRole("button", { name: "始终锁屏" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ autoLockOnDisconnect: "always" }));

    await user.click(within(securityCard).getByRole("button", { name: "仅连入时已锁屏" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ autoLockOnDisconnect: "if_was_locked" }));

    await user.click(within(securityCard).getByRole("button", { name: "从不" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ autoLockOnDisconnect: "never" }));

    await user.click(within(securityCard).getByRole("button", { name: "智能自动" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ autoLockOnDisconnect: "auto" }));

    const privacySelect = within(securityCard).getByLabelText("隐私防窥屏", { selector: "select" });
    expect(privacySelect).toHaveValue("auto");
    await user.click(within(securityCard).getByRole("button", { name: "始终开启" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ privacyCurtainPolicy: "always" }));
    expect(policySpy).toHaveBeenCalledWith("always");
    expect(win.mock.getVirtualDisplayState().privacyCurtainPolicy).toBe("always");

    await user.click(within(securityCard).getByRole("button", { name: "手动开启" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ privacyCurtainPolicy: "off" }));
    expect(policySpy).toHaveBeenCalledWith("off");
    expect(win.mock.getVirtualDisplayState().privacyCurtainPolicy).toBe("off");

    await user.click(within(securityCard).getByRole("button", { name: "智能自动（无人值守）" }));
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ privacyCurtainPolicy: "auto" }));
    expect(policySpy).toHaveBeenCalledWith("auto");

    const allowSwitch = within(securityCard).getByRole("switch", { name: "允许远程解锁本机锁屏" });
    expect(allowSwitch).toBeChecked();
    await user.click(allowSwitch);
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ allowRemoteUnlock: false }));

    expect(within(securityCard).getByText("未启用")).toBeInTheDocument();
    await user.click(within(securityCard).getByRole("button", { name: "一键启用服务" }));
    expect(await within(securityCard).findByText("已运行")).toBeInTheDocument();
    expect(win.mock.installWinlogonServiceCalls).toBe(1);
    cleanupApp();

    const mac = createMockAdapter({ kind: "desktop", platform: "macos" });
    await renderApp(mac, "#/settings");
    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    expect(await screen.findByText(/文件保险箱/)).toBeInTheDocument();
    expect(screen.queryByText("Windows 锁屏穿透服务")).not.toBeInTheDocument();

    const requireAuthDesktop = screen.getByRole("switch", { name: "使用已保存连接密码时需本机验证" });
    expect(requireAuthDesktop).toBeChecked();
    await user.click(requireAuthDesktop);
    await waitFor(async () => expect((await mac.getSettings()).requireAuthForSavedPassword).toBe(false));
    await user.click(requireAuthDesktop);
    await waitFor(async () => expect((await mac.getSettings()).requireAuthForSavedPassword).toBe(true));
    cleanupApp();

    // Mobile/client controller renders 4 flat iOS groups directly (no settings-advanced-toggle) while keeping host-only toggles hidden
    const mobile = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    await renderApp(mobile, "#/settings");
    expect(await screen.findByRole("heading", { name: "安全与锁屏" })).toBeInTheDocument();
    expect(screen.queryByTestId("settings-advanced-toggle")).not.toBeInTheDocument();
    expect(screen.getByRole("group", { name: "触控模式" })).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "键盘弹出" })).toBeInTheDocument();
    expect(screen.queryByLabelText("允许远程解锁本机锁屏")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("直连监听端口")).not.toBeInTheDocument();
    const requireAuthMobile = screen.getByRole("switch", { name: "使用已保存连接密码时需本机验证" });
    expect(requireAuthMobile).toBeChecked();
    await user.click(requireAuthMobile);
    await waitFor(async () => expect((await mobile.getSettings()).requireAuthForSavedPassword).toBe(false));
    await user.click(requireAuthMobile);
    await waitFor(async () => expect((await mobile.getSettings()).requireAuthForSavedPassword).toBe(true));
  });

  it("renders interactive footer BlinkyMark that triggers light/medium haptics on poke", async () => {
    const mobile = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const hapticSpy = vi.fn();
    mobile.triggerHaptic = hapticSpy;
    await renderApp(mobile, "#/settings");

    const footer = await screen.findByTestId("settings-footer");
    const pokeBtn = within(footer).getByTestId("blinky-poke-btn");
    const mark = within(footer).getByTestId("blinky-mark");
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");

    fireEvent.click(pokeBtn, { detail: 1 });
    expect(mark).toHaveAttribute("data-blinky-mood", "happy");
    fireEvent.click(pokeBtn, { detail: 1 });
    expect(mark).toHaveAttribute("data-blinky-mood", "happy");
    fireEvent.click(pokeBtn, { detail: 1 });
    expect(mark).toHaveAttribute("data-blinky-mood", "dizzy");
    expect(hapticSpy.mock.calls.map((c) => c[0])).toEqual(["light", "light", "medium"]);
  });

  it("exposes 清晰度 / Resolution setting (1000 Retina / 500 Performance) on desktop and mobile in zh-CN and en", async () => {
    const user = userEvent.setup();
    const mobile = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    await renderApp(mobile, "#/settings");

    const resGroupZh = await screen.findByRole("group", { name: "清晰度" });
    expect(within(resGroupZh).getByRole("button", { name: "高清 (Retina)" })).toHaveAttribute("aria-pressed", "true");
    await user.click(within(resGroupZh).getByRole("button", { name: "流畅 (性能模式)" }));
    await waitFor(async () => expect((await mobile.getSettings()).viewer.outputScalePermille).toBe(500));

    await user.selectOptions(screen.getByLabelText("语言", { selector: "select" }), "en");
    const resGroupEn = await screen.findByRole("group", { name: "Resolution" });
    expect(within(resGroupEn).getByRole("button", { name: "Smooth (Performance)" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    await user.click(within(resGroupEn).getByRole("button", { name: "HD (Retina)" }));
    await waitFor(async () => expect((await mobile.getSettings()).viewer.outputScalePermille).toBe(1000));
    cleanupApp();

    const desktop = createMockAdapter({ kind: "desktop", platform: "windows" });
    await renderApp(desktop, "#/settings");
    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    const desktopResGroup = await screen.findByRole("group", { name: "清晰度" });
    await user.click(within(desktopResGroup).getByRole("button", { name: "流畅 (性能模式)" }));
    await waitFor(async () => expect((await desktop.getSettings()).viewer.outputScalePermille).toBe(500));
  });

  it("validates and persists optional blind E2EE relay URL and relay token in host advanced settings", async () => {
    const user = userEvent.setup();
    const desktop = createMockAdapter({ kind: "desktop", platform: "macos" });
    const spy = vi.spyOn(desktop, "updateSettings");
    await renderApp(desktop, "#/settings");

    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    const relayUrlInput = await screen.findByLabelText("自托管加密中继地址 (ws:// / wss://)");
    const relayTokInput = screen.getByLabelText("中继访问令牌 (可选)");
    expect(relayTokInput).toHaveAttribute("type", "password");

    // Rejects non-ws/wss schemes with validation alert and does not save
    await user.type(relayUrlInput, "http://relay.example.com:21121{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent(/ws:\/\//);
    expect(spy).not.toHaveBeenCalled();

    // Commits normalized wss:// relay URL and optional relay token
    await user.clear(relayUrlInput);
    await user.type(relayUrlInput, "WSS://Relay.Example.COM:21121/{Enter}");
    await waitFor(() =>
      expect(spy).toHaveBeenCalledWith({ relayUrl: "wss://relay.example.com:21121" }),
    );
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    await user.type(relayTokInput, "relay-secret-123{Enter}");
    await waitFor(() => expect(spy).toHaveBeenCalledWith({ relayToken: "relay-secret-123" }));
    expect((await desktop.getSettings()).relayUrl).toBe("wss://relay.example.com:21121");
    expect((await desktop.getSettings()).relayToken).toBe("relay-secret-123");
    expect((await desktop.getHostListenStatus!()).relayUrl).toMatch(
      /^wss:\/\/relay\.example\.com:21121\/iwr-relay\/connect\?fp=[0-9a-f]{16}$/,
    );

    // Clearing relay URL clears listenStatus.relayUrl
    await user.clear(relayUrlInput);
    await user.tab();
    await waitFor(async () => expect((await desktop.getSettings()).relayUrl).toBeUndefined());
    expect((await desktop.getHostListenStatus!()).relayUrl).toBeUndefined();
    cleanupApp();

    // Hidden on client-only web/mobile controllers
    const webClient = createMockAdapter({ kind: "web", canHost: false });
    await renderApp(webClient, "#/settings");
    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    expect(
      screen.queryByLabelText("自托管加密中继地址 (ws:// / wss://)"),
    ).not.toBeInTheDocument();
    expect(screen.queryByLabelText("中继访问令牌 (可选)")).not.toBeInTheDocument();
  });

  it("renders 应用更新 / Software Update when adapter.checkForUpdates exists, handles up-to-date, signed update install, and errors", async () => {
    const user = userEvent.setup();

    // Hidden when adapter.checkForUpdates is undefined (web / mobile)
    const web = createMockAdapter({ kind: "web", canHost: false });
    await renderApp(web, "#/settings");
    expect(screen.queryByTestId("software-update-section")).not.toBeInTheDocument();
    cleanupApp();

    const desktop = createMockAdapter({ kind: "desktop", platform: "macos" });
    await renderApp(desktop, "#/settings");

    const section = await screen.findByTestId("software-update-section");
    expect(within(section).getByText("应用更新")).toBeInTheDocument();

    // 1. Default check reports up to date ("已是最新版本")
    await user.click(within(section).getByRole("button", { name: "检查更新" }));
    expect(await within(section).findByText("已是最新版本")).toBeInTheDocument();
    expect(desktop.mock.checkForUpdatesCalls).toBe(1);

    // 2. Check error surfaces role="alert"
    desktop.mock.setUpdateCheckHandler(async () => {
      throw new Error("无法连接 GitHub Releases");
    });
    await user.click(within(section).getByRole("button", { name: "检查更新" }));
    expect(await within(section).findByRole("alert")).toHaveTextContent("无法连接 GitHub Releases");

    // 3. Available signed update renders badge, changelog snippet, and Install & Restart flow
    desktop.mock.setUpdateCheckHandler(async () => ({
      currentVersion: "3.0.39",
      latestVersion: "3.1.0",
      updateAvailable: true,
      releaseTag: "v3.1.0",
      releaseUrl: "https://github.com/Weiney/iwRemote/releases/tag/v3.1.0",
      releaseNotes: "新增签名自更新与原子替换\n修复多显示器切换细节",
      assetName: "iwRemote-macos-arm64.app.zip",
      assetSize: 19_200_000,
      verifiedSignature: true,
    }));
    await user.click(within(section).getByRole("button", { name: "检查更新" }));
    expect(await within(section).findByText("新版本 v3.1.0")).toBeInTheDocument();
    expect(within(section).getByText("签名已验证")).toBeInTheDocument();
    expect(within(section).getByTestId("software-update-hint")).toHaveTextContent("新增签名自更新与原子替换");

    // Install error surfaces role="alert" and allows retry
    desktop.mock.setUpdateInstallHandler(async () => ({
      ok: false,
      relaunching: false,
      error: "SHA-256 校验未通过",
    }));
    await user.click(within(section).getByRole("button", { name: "安装更新并重启" }));
    expect(await within(section).findByRole("alert")).toHaveTextContent("SHA-256 校验未通过");

    // Install success transitions to restarting message
    desktop.mock.setUpdateInstallHandler(async () => ({
      ok: true,
      installedVersion: "3.1.0",
      relaunching: true,
    }));
    await user.click(within(section).getByRole("button", { name: "安装更新并重启" }));
    expect(await within(section).findByText(/已安装 v3\.1\.0，正在重启/)).toBeInTheDocument();
    expect(desktop.mock.installUpdateCalls).toEqual([{ relaunch: true }, { relaunch: true }]);

    // English translation check
    await user.selectOptions(screen.getByLabelText("语言", { selector: "select" }), "en");
    expect(await within(section).findByText("Software Update")).toBeInTheDocument();
    expect(within(section).getByRole("button", { name: "Check for Updates" })).toBeInTheDocument();
  });
});
