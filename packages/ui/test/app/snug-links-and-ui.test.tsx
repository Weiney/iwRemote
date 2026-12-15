import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { parseConnectLink } from "@iwr/protocol";
import { ShareLinkDialog } from "../../src/app/pages/home/ShareLinkDialog";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { AdapterContext } from "../../src/shared/context";
import { BottomSheet, SelectPopover } from "../../src/shared/primitives";
import { cleanupApp, renderApp } from "./helpers";

afterEach(cleanupApp);

describe("Direct iwr:// links, QR sharing, Virtual Display, Frameless Caption Controls & Container Queries", () => {
  it("HostCard '分享链接' opens ShareLinkDialog, hides scheme selector on desktop/wry, renders QR SVG, toggles 3 direct options, and copies iwr:// link & invite text", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const { temp } = await a.host!.getPasswords();
    await renderApp(a);

    await user.click(await screen.findByRole("button", { name: "分享链接" }));
    const dialog = await screen.findByRole("dialog", { name: "分享直连链接" });

    const qrSvg = within(dialog).getByTestId("share-qr-svg");
    expect(qrSvg.tagName.toLowerCase()).toBe("svg");

    // Desktop adapter hides 链接协议 selector (only iwr:// is used)
    expect(within(dialog).queryByLabelText("链接协议")).not.toBeInTheDocument();

    // Default iwr:// link includes primary addr, altAddrs, fingerprint, temp password, vd=auto
    await user.click(within(dialog).getByRole("button", { name: "复制链接" }));
    expect(a.mock.clipboard.startsWith("iwr://connect?")).toBe(true);
    expect(parseConnectLink(a.mock.clipboard)).toMatchObject({
      addr: "192.168.1.50:21120",
      altAddrs: ["100.64.0.8:21120"],
      fingerprint: "a1b2c3d4e5f60718",
      password: temp,
      virtualDisplay: "auto",
    });

    // Enable 开启防窥黑屏
    await user.click(within(dialog).getByLabelText("开启防窥黑屏"));
    await user.click(within(dialog).getByRole("button", { name: "复制链接" }));
    expect(a.mock.clipboard.startsWith("iwr://connect?")).toBe(true);
    expect(parseConnectLink(a.mock.clipboard)).toMatchObject({
      addr: "192.168.1.50:21120",
      altAddrs: ["100.64.0.8:21120"],
      fingerprint: "a1b2c3d4e5f60718",
      password: temp,
      privacy: true,
    });

    // Toggle off 附带临时密码 and 自动开启虚拟屏
    await user.click(within(dialog).getByLabelText("附带临时密码"));
    await user.click(within(dialog).getByLabelText("自动开启虚拟屏"));
    await user.click(within(dialog).getByRole("button", { name: "复制链接" }));

    const minimal = parseConnectLink(a.mock.clipboard);
    expect(minimal).not.toBeNull();
    expect(minimal!.addr).toBe("192.168.1.50:21120");
    expect(minimal!.password).toBeUndefined();
    expect(minimal!.virtualDisplay).toBeUndefined();

    // Copy invite text and verify it round-trips via parseConnectLink
    await user.click(within(dialog).getByRole("button", { name: "复制邀请口令" }));
    expect(parseConnectLink(a.mock.clipboard)).toMatchObject({
      addr: "192.168.1.50:21120",
      fingerprint: "a1b2c3d4e5f60718",
    });
  });

  it("ShareLinkDialog exposes Web scheme selector only when adapter.kind === 'web' and hostname is not *.localhost", () => {
    const webAdapter = createMockAdapter({ kind: "web", canHost: false });
    const origLocation = window.location;

    const renderShareWithLocation = (url: string) => {
      const parsed = new URL(url);
      Object.defineProperty(window, "location", {
        configurable: true,
        value: {
          origin: parsed.origin,
          protocol: parsed.protocol,
          hostname: parsed.hostname,
        },
      });
      return render(
        <AdapterContext.Provider value={webAdapter}>
          <ShareLinkDialog addrs={["192.168.1.50:21120"]} onClose={() => {}} />
        </AdapterContext.Provider>,
      );
    };

    try {
      const realWeb = renderShareWithLocation("https://remote.example.com/");
      const selectReal = within(realWeb.getByRole("dialog")).getByLabelText("链接协议") as HTMLSelectElement;
      expect(Array.from(selectReal.options, (o) => o.value)).toEqual(["iwr", "web"]);
      realWeb.unmount();

      const wryLocal = renderShareWithLocation("http://iwr.localhost/");
      expect(within(wryLocal.getByRole("dialog")).queryByLabelText("链接协议")).not.toBeInTheDocument();
      wryLocal.unmount();
    } finally {
      Object.defineProperty(window, "location", { configurable: true, value: origLocation });
    }
  });

  it("HostCard Virtual Display & Privacy quick bar creates/removes virtual screen and toggles privacy curtain", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const createSpy = vi.spyOn(a.host!, "createVirtualDisplay");
    const removeSpy = vi.spyOn(a.host!, "removeVirtualDisplay");
    const privacySpy = vi.spyOn(a.host!, "setPrivacyCurtainPolicy");
    await renderApp(a);

    expect(await screen.findByText(/虚拟屏就绪/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "新建虚拟屏" }));
    const modal = await screen.findByRole("dialog");
    await user.selectOptions(within(modal).getByLabelText("虚拟屏预设"), "phone");
    expect(within(modal).getByText(/1179 × 2556 · 2x HiDPI/)).toBeInTheDocument();
    await user.click(within(modal).getByRole("button", { name: "创建虚拟屏" }));

    await waitFor(() =>
      expect(createSpy).toHaveBeenCalledWith({
        preset: "phone",
        width: 1179,
        height: 2556,
        scaleFactor: 2,
      }),
    );
    expect(await screen.findByText(/1179×2556/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /移除虚拟屏/ }));
    await waitFor(() => expect(removeSpy).toHaveBeenCalledWith("vdd-1"));
    await waitFor(() => expect(screen.queryByText(/1179×2556/)).not.toBeInTheDocument());

    const privacyGroup = screen.getByRole("group", { name: "隐私防窥屏" });
    const autoBtn = within(privacyGroup).getByRole("button", { name: "自动" });
    const alwaysBtn = within(privacyGroup).getByRole("button", { name: "常开" });
    expect(autoBtn).toHaveAttribute("aria-pressed", "true");
    await user.click(alwaysBtn);
    await waitFor(() => expect(privacySpy).toHaveBeenCalledWith("always"));
    expect(alwaysBtn).toHaveAttribute("aria-pressed", "true");
  });

  it("ConnectCard smart-pastes iwr:// direct link and invite text, auto-fills fields, and forwards altAddrs + expectedFingerprint", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ lanPeers: [] });
    await renderApp(a);

    const addrInput = await screen.findByLabelText("目标地址");
    await user.click(addrInput);
    await user.paste(
      "iwr://connect?addr=192.168.1.88%3A21120&alt=100.64.0.88%3A21120&fp=f1e2d3c4b5a69788&pwd=sec999&mode=control&vd=phone&privacy=1",
    );

    expect(addrInput).toHaveValue("192.168.1.88:21120");
    expect(screen.getByLabelText("连接密码")).toHaveValue("sec999");
    expect(screen.getByLabelText("自适应虚拟屏")).toBeChecked();
    expect(screen.getByText(/已识别直连配置/)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      altAddrs: ["100.64.0.88:21120"],
      expectedFingerprint: "f1e2d3c4b5a69788",
      mode: "control",
      password: "sec999",
      virtualDisplay: "phone",
      privacy: true,
    });

    // Paste second link without pwd/privacy -> resets stale fields cleanly
    await user.click(addrInput);
    await user.paste("iwr://connect?addr=%5B%3A%3A1%5D%3A21120");
    expect(addrInput).toHaveValue("[::1]:21120");
    expect(screen.getByLabelText("连接密码")).toHaveValue("");
  });

  it("ingests #/connect?addr=... hash route (stripping query from hash) and consumeInitialDeepLink once", async () => {
    const a = createMockAdapter({ lanPeers: [] });
    a.mock.setInitialDeepLink({
      addr: "192.168.1.88:21120",
      fingerprint: "f1e2d3c4b5a69788",
      password: "init77",
      mode: "view",
      virtualDisplay: "tablet",
    });
    await renderApp(a, "#/settings");

    expect(await screen.findByLabelText("目标地址")).toHaveValue("192.168.1.88:21120");
    expect(screen.getByLabelText("连接密码")).toHaveValue("init77");

    await act(async () => {
      window.location.hash = "#/connect?addr=10.0.0.77%3A21120&pwd=hash88&vd=desktop";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(await screen.findByLabelText("目标地址")).toHaveValue("10.0.0.77:21120");
    expect(screen.getByLabelText("连接密码")).toHaveValue("hash88");
    await waitFor(() => expect(window.location.hash).toBe("#/"));

    // Navigating away and back does not re-fire consumed link
    await act(async () => {
      window.location.hash = "#/settings";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(await screen.findByLabelText("允许远程控制本机")).toBeInTheDocument();

    await act(async () => {
      window.location.hash = "#/";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(await screen.findByLabelText("目标地址")).toHaveValue("");
    expect(screen.getByLabelText("连接密码")).toHaveValue("");
  });

  it("DevicesPage search filters LAN, address book & recents live, and SettingsPage offers 'inertial' touch mode", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await a.upsertAddressBook({ id: "b1", addr: "192.168.1.101:21120", alias: "设计工作站", note: "4K Studio" });
    await a.upsertAddressBook({ id: "b2", addr: "192.168.1.102:21120", alias: "家里电脑", note: "Living Room" });
    await a.addRecent({ addr: "100.64.0.5:21120", name: "MacBook-Pro", platform: "macos", lastConnected: Date.now() });
    await renderApp(a, "#/devices");

    const book = await screen.findByRole("region", { name: "地址簿" });
    const recents = screen.getByRole("region", { name: "最近连接" });
    expect(within(book).getByText("设计工作站")).toBeInTheDocument();
    expect(within(recents).getByText("MacBook-Pro")).toBeInTheDocument();

    const searchInput = screen.getByLabelText("搜索设备");
    await user.type(searchInput, "设计");
    expect(within(book).getByText("设计工作站")).toBeInTheDocument();
    expect(within(book).queryByText("家里电脑")).not.toBeInTheDocument();
    expect(within(recents).queryByText("MacBook-Pro")).not.toBeInTheDocument();

    await user.click(screen.getByRole("link", { name: "设置" }));
    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    const touchSelect = (await screen.findByLabelText("触控模式", { selector: "select" })) as HTMLSelectElement;
    expect(Array.from(touchSelect.options, (o) => o.value)).toEqual(["inertial", "touchpad", "touch"]);
    await user.selectOptions(touchSelect, "inertial");
    await waitFor(async () => {
      expect((await a.getSettings()).viewer.touchMode).toBe("inertial");
    });
  });

  it("Desktop Shell renders frameless windowControls (最小化/最大化/关闭/收起至托盘) and startDrag on titlebar & ControlBar", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "desktop", platform: "windows" });
    await renderApp(a);

    const titlebar = await screen.findByTestId("desktop-titlebar");

    // Primary mousedown on titlebar background triggers startDrag()
    fireEvent.mouseDown(titlebar, { button: 0 });
    expect(a.mock.windowControlsCalls.startDrag).toBe(1);

    // Mousedown on interactive button inside titlebar does NOT trigger startDrag()
    const themeBtn = within(titlebar).getByRole("button", { name: "切换主题" });
    fireEvent.mouseDown(themeBtn, { button: 0 });
    expect(a.mock.windowControlsCalls.startDrag).toBe(1);

    // Double-click mousedown (detail >= 2) skips startDrag(), and dblclick maximizes window
    fireEvent.mouseDown(titlebar, { button: 0, detail: 2 });
    expect(a.mock.windowControlsCalls.startDrag).toBe(1);
    fireEvent.doubleClick(titlebar, { button: 0 });
    expect(a.mock.windowControlsCalls.toggleMaximize).toBe(1);

    // Double-click inside nav or window controls does NOT call toggleMaximize()
    fireEvent.doubleClick(within(titlebar).getByRole("link", { name: "设备列表" }), { button: 0 });
    fireEvent.doubleClick(themeBtn, { button: 0 });
    expect(a.mock.windowControlsCalls.toggleMaximize).toBe(1);

    await user.click(within(titlebar).getByRole("button", { name: "收起至托盘" }));
    await user.click(within(titlebar).getByRole("button", { name: "最小化" }));
    await user.click(within(titlebar).getByRole("button", { name: "最大化" }));
    await user.click(within(titlebar).getByRole("button", { name: "关闭" }));
    expect(a.mock.windowControlsCalls).toEqual({
      minimize: 1,
      toggleMaximize: 2,
      close: 1,
      startDrag: 1,
      hideToTray: 1,
      openMainWindow: 0,
      quitApp: 0,
    });

    cleanupApp();

    // macOS desktop uses .iwr-titlebar--mac class
    const mac = createMockAdapter({ kind: "desktop", platform: "macos", windowControls: false });
    await renderApp(mac);
    expect(await screen.findByTestId("desktop-titlebar")).toHaveClass("iwr-titlebar--mac");
    cleanupApp();

    // ControlBar triggers startDrag on .iwr-bar primary mousedown and renders VDD/privacy badges
    const b = createMockAdapter();
    await b.host!.createVirtualDisplay!({ preset: "phone" });
    await b.host!.setPrivacyCurtain!(true);
    b.mock.setSessions([
      {
        sessionId: "s-bar",
        controller: { id: "ctl-ipad", name: "iPad-Pro", platform: "ios" },
        remoteAddr: "192.168.1.66:55110",
        mode: "control",
        startedAt: Date.now() - 15_000,
        state: "connected",
      },
    ]);
    await renderApp(b, "#/control-bar");

    expect(document.documentElement).not.toHaveAttribute("data-transparent");
    expect(await screen.findByText("远控中")).toBeInTheDocument();
    expect(screen.getByText("iPad-Pro")).toBeInTheDocument();
    expect(screen.getByText("192.168.1.66")).toBeInTheDocument();
    expect(screen.queryByText(/55110/)).not.toBeInTheDocument();
    expect(screen.getByText("虚拟屏")).toBeInTheDocument();
    expect(screen.getByText("隐私屏")).toBeInTheDocument();

    const bar = document.querySelector(".iwr-bar") as HTMLElement;
    fireEvent.mouseDown(bar, { button: 0 });
    expect(b.mock.windowControlsCalls.startDrag).toBe(1);
  });

  it("enforces Paper & Pebble tokens, unified topbar, ticket card, odometer & container-query layout rules", () => {
    const onClose = vi.fn();
    const { rerender, unmount } = render(
      <BottomSheet title="控制中心" open={false} onClose={onClose}>
        <div>Sheet Content</div>
      </BottomSheet>,
    );
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    rerender(
      <BottomSheet title="控制中心" open={true} onClose={onClose}>
        <div>Sheet Content</div>
      </BottomSheet>,
    );
    const dialog = screen.getByRole("dialog", { name: "控制中心" });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    fireEvent.mouseDown(dialog.parentElement!);
    expect(onClose).toHaveBeenCalledTimes(2);
    unmount();

    const appCss = readFileSync(resolve(__dirname, "../../src/app/app.css"), "utf8");
    const themeCss = readFileSync(resolve(__dirname, "../../src/shared/theme.css"), "utf8");

    // Paper & Pebble clean tokens (no neon mesh gradient) + Odometer reel CSS
    expect(themeCss).toContain("--iwr-bg-mesh: none");
    expect(themeCss).toContain(".iwr-odometer");

    // Container declarations
    expect(appCss).toMatch(/\.iwr-content\s*\{[^}]*container-type:\s*inline-size/);
    expect(appCss).toMatch(/\.iwr-content\s*\{[^}]*container-name:\s*iwr-content/);
    expect(appCss).toMatch(/\.iwr-shell\s+\.iwr-card\s*\{[^}]*container-type:\s*inline-size/);
    expect(appCss).toMatch(/\.iwr-shell\s+\.iwr-card\s*\{[^}]*container-name:\s*iwr-card/);
    expect(appCss).toMatch(/\.iwr-shell\s+\.iwr-card\s*\{[^}]*min-width:\s*0/);
    expect(appCss).toMatch(/\.iwr-shell\s+\.iwr-card\s*\{[^}]*max-width:\s*none/);

    // Unified topbar pill nav, Ticket card notches, and container queries (no legacy left sidebar rail)
    expect(appCss).toContain(".iwr-topnav");
    expect(appCss).toContain(".iwr-ticket");
    expect(appCss).toContain("@container iwr-content (max-width: 720px)");
    expect(appCss).toContain("@container iwr-card (max-width: 460px)");
    expect(appCss).toContain("@container iwr-card (max-width: 560px)");

    // Titlebar padding (no legacy Electron 148px right reserve)
    expect(appCss).not.toContain("148px");
    expect(appCss).toMatch(/\.iwr-titlebar\s*\{[^}]*padding:\s*0 8px 0 16px/);

    // SegmentedControl min-width: 0 in theme.css
    expect(themeCss).toMatch(/\.iwr-segmented\s*\{[^}]*min-width:\s*0/);
    expect(themeCss).toMatch(/\.iwr-segmented__btn\s*>\s*span\s*\{[^}]*min-width:\s*0/);

    // Contrast invariants: themed viewer buttons use primary-ink pair; dark-glass toolbar badges & active soft keys use fixed light-on-dark tokens
    const viewerCss = readFileSync(resolve(__dirname, "../../src/viewer/viewer.css"), "utf8");
    expect(viewerCss).toMatch(/\.iwr-viewer\s+\.iwr-v-btn--primary\s*\{[^}]*color:\s*var\(--iwr-primary-ink-fg\)/);
    expect(viewerCss).toMatch(/\.iwr-viewer\s+\.iwr-toolbtn__dot\s*\{[^}]*background:\s*#f4f4f5[^}]*color:\s*#18181b/);
    expect(viewerCss).toMatch(/\.iwr-viewer\s+\.iwr-keybtn--active\s*\{[^}]*background:\s*#f4f4f5[^}]*color:\s*#18181b/);
  });

  it("VirtualDisplayModal renders role=alert error banner when createVirtualDisplay returns null or rejects", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const createSpy = vi
      .fn<NonNullable<typeof a.host>["createVirtualDisplay"] & {}>()
      .mockResolvedValueOnce(null)
      .mockRejectedValueOnce(new Error("driver busy"));
    a.host!.createVirtualDisplay = createSpy;
    await renderApp(a);

    await user.click(await screen.findByRole("button", { name: "新建虚拟屏" }));
    const modal = await screen.findByRole("dialog");

    await user.click(within(modal).getByRole("button", { name: "创建虚拟屏" }));
    expect(createSpy).toHaveBeenCalledTimes(1);
    expect(await within(modal).findByRole("alert")).toBeInTheDocument();

    await user.click(within(modal).getByRole("button", { name: "创建虚拟屏" }));
    expect(createSpy).toHaveBeenCalledTimes(2);
    expect(await within(modal).findByRole("alert")).toBeInTheDocument();
  });

  it("renders Blinky Pebble brand emblem with live mood transitions and empty-state mascot illustrations", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    a.mock.setLanPeers([]);
    await renderApp(a);

    const titlebar = await screen.findByTestId("desktop-titlebar");
    const mark = within(titlebar).getByTestId("blinky-mark");
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");

    // Empty LAN & recents render Blinky scenes
    const scenes = screen.getAllByTestId("blinky-scene");
    expect(scenes.some((el) => el.getAttribute("data-blinky-scene") === "lan-empty")).toBe(true);
    expect(scenes.some((el) => el.getAttribute("data-blinky-scene") === "recents-empty")).toBe(true);

    // Pausing incoming connections switches Blinky mood to paused
    await user.click(screen.getByRole("switch", { name: "允许远程控制本机" }));
    await waitFor(() =>
      expect(within(titlebar).getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "paused"),
    );
  });

  it("Escape closes open SelectPopover inside BottomSheet without closing BottomSheet, then closes BottomSheet on second Escape", async () => {
    const user = userEvent.setup();
    const onClose = vi.fn();
    const { unmount } = render(
      <BottomSheet title="控制中心" open={true} onClose={onClose}>
        <SelectPopover
          ariaLabel="缩放方式"
          value="fit"
          options={[
            { value: "fit", label: "适应窗口" },
            { value: "original", label: "原始大小" },
          ]}
          onChange={() => {}}
        />
      </BottomSheet>,
    );

    const trigger = screen.getByRole("button", { name: "缩放方式" });
    expect(trigger).toHaveTextContent("适应窗口");
    await user.click(trigger);
    expect(screen.getByRole("listbox")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();
  });
});
