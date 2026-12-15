import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

afterEach(() => {
  delete (window as { __IWR_NATIVE_BOOT__?: { startMinimized?: boolean } }).__IWR_NATIVE_BOOT__;
  cleanupApp();
});

describe("VirtualDisplaySetupModal & cross-platform onboarding guide", () => {
  it("Windows first launch auto-opens once, persists vddGuideSeen, and respects vddGuideSeen and startMinimized", async () => {
    const first = createMockAdapter({ platform: "windows" });
    first.mock.setVirtualDisplayState({
      ...first.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });
    await renderApp(first);

    expect(await screen.findByRole("dialog", { name: "自适应虚拟屏配置" })).toBeInTheDocument();
    await waitFor(async () => expect((await first.getSettings()).vddGuideSeen).toBe(true));

    cleanupApp();

    const seenAdapter = createMockAdapter({ platform: "windows" });
    await seenAdapter.updateSettings({ vddGuideSeen: true });
    seenAdapter.mock.setVirtualDisplayState({
      ...seenAdapter.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });
    await renderApp(seenAdapter);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    await waitFor(() => expect(hostSection.querySelector(".iwr-vdd-guide-inline")).not.toBeNull());
    expect(screen.queryByRole("dialog", { name: "自适应虚拟屏配置" })).not.toBeInTheDocument();

    cleanupApp();

    const minimizedAdapter = createMockAdapter({ platform: "windows" });
    minimizedAdapter.mock.setVirtualDisplayState({
      ...minimizedAdapter.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });
    try {
      (window as { __IWR_NATIVE_BOOT__?: { startMinimized?: boolean } }).__IWR_NATIVE_BOOT__ = {
        startMinimized: true,
      };
      await renderApp(minimizedAdapter);

      const hostSectionMin = await screen.findByRole("region", { name: "本机设备" });
      await waitFor(() => expect(hostSectionMin.querySelector(".iwr-vdd-guide-inline")).not.toBeNull());
      expect(screen.queryByRole("dialog", { name: "自适应虚拟屏配置" })).not.toBeInTheDocument();
      expect((await minimizedAdapter.getSettings()).vddGuideSeen).toBe(false);
    } finally {
      delete (window as { __IWR_NATIVE_BOOT__?: { startMinimized?: boolean } }).__IWR_NATIVE_BOOT__;
    }
  });

  it("Windows setup switches Parsec/MTT drivers, copies winget commands, handles Winget install & cancel, and transitions live via hot-probe", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ platform: "windows" });
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });
    const extSpy = vi.spyOn(a, "openExternal");
    const installSpy = vi.spyOn(a.host!, "installVirtualDisplayDriver");

    await renderApp(a);

    const dialog = await screen.findByRole("dialog", { name: "自适应虚拟屏配置" });
    expect(within(dialog).getByText("winget install -e --id Parsec.ParsecVDD")).toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "复制" }));
    expect(a.mock.clipboard).toBe("winget install -e --id Parsec.ParsecVDD");

    await user.click(within(dialog).getAllByRole("button", { name: "下载安装包 (.exe)" })[0]!);
    expect(extSpy).toHaveBeenCalledWith("https://github.com/nomi-san/parsec-vdd/releases/latest");

    await user.click(within(dialog).getByRole("button", { name: "Virtual Display Driver (HDR)" }));
    expect(
      within(dialog).getByText("winget install -e --id VirtualDrivers.Virtual-Display-Driver"),
    ).toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "复制" }));
    expect(a.mock.clipboard).toBe("winget install -e --id VirtualDrivers.Virtual-Display-Driver");

    await user.click(within(dialog).getAllByRole("button", { name: "下载安装包 (.exe)" })[0]!);
    expect(extSpy).toHaveBeenCalledWith(
      "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest",
    );

    await user.click(within(dialog).getByRole("button", { name: "Parsec VDD (推荐)" }));

    a.mock.setVirtualDisplayInstallHandler(() => ({
      ok: false,
      launched: false,
      error: "canceled",
    }));
    await user.click(within(dialog).getAllByRole("button", { name: "一键 Winget 安装" })[0]!);
    expect(installSpy).toHaveBeenCalledWith("parsec-vdd");
    expect(await within(dialog).findByRole("status")).toHaveTextContent(/安装已取消/);

    a.mock.setVirtualDisplayInstallHandler(() => ({ ok: true, launched: true }));
    await user.click(within(dialog).getAllByRole("button", { name: "一键 Winget 安装" })[0]!);
    expect(installSpy).toHaveBeenLastCalledWith("parsec-vdd");
    expect(await within(dialog).findByRole("status")).toHaveTextContent(/已拉起终端执行 Winget 安装/);

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        supported: true,
        driver: "vdd",
      });
    });
    await user.click(within(dialog).getAllByRole("button", { name: "重新检测" })[0]!);

    expect(await within(dialog).findByText(/虚拟屏已就绪 · Parsec VDD/)).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "试建虚拟屏" }));
    expect(await screen.findByRole("dialog", { name: "虚拟扩展副屏管理" })).toBeInTheDocument();
  });

  it("Windows inline banner appears after closing setup modal, dismisses to compact pill, and re-opens setup modal", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ platform: "windows" });
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });
    await renderApp(a);

    const dialog = await screen.findByRole("dialog", { name: "自适应虚拟屏配置" });
    await user.click(within(dialog).getByRole("button", { name: "暂不配置" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "自适应虚拟屏配置" })).not.toBeInTheDocument(),
    );

    const hostSection = screen.getByRole("region", { name: "本机设备" });
    const inline = hostSection.querySelector(".iwr-vdd-guide-inline") as HTMLElement | null;
    expect(inline).not.toBeNull();
    expect(within(inline!).getByText("未装虚拟屏驱动")).toBeInTheDocument();

    await user.click(within(inline!).getByRole("button", { name: "收起虚拟屏引导提示" }));
    await waitFor(async () => expect((await a.getSettings()).vddBannerDismissed).toBe(true));
    expect(hostSection.querySelector(".iwr-vdd-guide-inline")).toBeNull();

    const pill = hostSection.querySelector(".iwr-vdd-pill-trigger") as HTMLElement | null;
    expect(pill).not.toBeNull();
    expect(pill).toHaveTextContent("未装虚拟屏 · 去配置");

    await user.click(pill!);
    expect(await screen.findByRole("dialog", { name: "自适应虚拟屏配置" })).toBeInTheDocument();
  });

  it("macOS sequences onboarding behind TCC permission grants and drives 3-step Snug checklist", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ platform: "macos" });
    a.mock.setOsPermissions({ screen: "denied", accessibility: "granted" });
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
      snugInstalled: false,
      snugRunning: false,
    });
    const launchSpy = vi.spyOn(a.host!, "launchSnugCompanion");

    await renderApp(a);

    expect(await screen.findByText("待授屏幕录制")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "自适应虚拟屏配置" })).not.toBeInTheDocument();

    act(() => {
      a.mock.setOsPermissions({ screen: "granted", accessibility: "granted" });
    });

    const dialog = await screen.findByRole("dialog", { name: "自适应虚拟屏配置" });
    expect(within(dialog).getByRole("button", { name: "启动 Snug" })).toBeDisabled();

    await user.click(within(dialog).getByRole("button", { name: /首次打开提示「无法验证开发者」/ }));
    await user.click(within(dialog).getByRole("button", { name: "复制" }));
    expect(a.mock.clipboard).toBe("xattr -cr /Applications/Snug.app");

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        snugInstalled: true,
        snugRunning: false,
      });
    });

    expect(await within(dialog).findByText("✓ 已安装")).toBeInTheDocument();
    const launchButtons = within(dialog).getAllByRole("button", { name: "启动 Snug" });
    expect(launchButtons[0]).toBeEnabled();
    await user.click(launchButtons[0]!);
    expect(launchSpy).toHaveBeenCalledTimes(1);

    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        snugInstalled: true,
        snugRunning: true,
      });
    });

    expect(await within(dialog).findByText("✓ 运行中")).toBeInTheDocument();
    expect(within(dialog).getByText("✓ 已就绪")).toBeInTheDocument();
    expect(within(dialog).getByText(/虚拟屏已就绪 · Snug 虚拟屏/)).toBeInTheDocument();
  });

  it("Linux skips auto-open, renders physical-only inline + footer entry, and switches distro commands without Parsec VDD", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ platform: "linux" });
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });

    await renderApp(a);

    const hostSection = await screen.findByRole("region", { name: "本机设备" });
    expect(await within(hostSection).findByText("仅实体屏模式")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "自适应虚拟屏配置" })).not.toBeInTheDocument();

    const footerBtn = within(hostSection).getByRole("button", { name: "虚拟屏说明" });
    await user.click(footerBtn);

    const dialog = await screen.findByRole("dialog", { name: "自适应虚拟屏配置" });
    expect(within(dialog).getByText("当前显示环境")).toBeInTheDocument();
    expect(within(dialog).getByText("X11")).toBeInTheDocument();
    expect(within(dialog).getByText(/HDMI \/ DP 显卡欺骗器/)).toBeInTheDocument();
    expect(dialog.textContent).not.toContain("Parsec VDD");

    expect(
      within(dialog).getByText("sudo apt install -y xserver-xorg-video-dummy"),
    ).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Fedora" }));
    expect(within(dialog).getByText("sudo dnf install -y xorg-x11-drv-dummy")).toBeInTheDocument();
    await user.click(within(dialog).getByRole("button", { name: "Arch" }));
    expect(
      within(dialog).getByText("sudo pacman -S --noconfirm xf86-video-dummy"),
    ).toBeInTheDocument();
  });

  it("ShareLinkDialog shows VDD hint when unsupported & auto-virtual checked, and 去配置 opens setup modal", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ platform: "windows" });
    await a.updateSettings({ vddGuideSeen: true });
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });

    await renderApp(a);

    await user.click(await screen.findByRole("button", { name: "分享链接" }));
    const shareDialog = await screen.findByRole("dialog", { name: "分享直连链接" });
    expect(within(shareDialog).getByRole("switch", { name: "自动开启虚拟屏" })).toBeChecked();
    expect(shareDialog.querySelector(".iwr-share__vdd-hint")).not.toBeNull();

    await user.click(within(shareDialog).getByRole("button", { name: "去配置" }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "分享直连链接" })).not.toBeInTheDocument(),
    );
    expect(await screen.findByRole("dialog", { name: "自适应虚拟屏配置" })).toBeInTheDocument();
  });

  it("SettingsPage advanced drawer shows virtual display status and opens VirtualDisplaySetupModal", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ platform: "windows" });
    a.mock.setVirtualDisplayState({
      ...a.mock.getVirtualDisplayState(),
      supported: false,
      driver: "none",
    });

    await renderApp(a, "#/settings");

    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    expect(await screen.findByText("虚拟屏驱动状态")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "安装引导" }));
    expect(await screen.findByRole("dialog", { name: "自适应虚拟屏配置" })).toBeInTheDocument();
  });

  it("CSS guard: VDD setup and inline guide styles use design tokens only (no raw #hex or border-left stripes)", () => {
    const appCss = readFileSync(resolve(__dirname, "../../src/app/app.css"), "utf8");

    const inlineStart = appCss.indexOf(".iwr-vdd-guide-inline {");
    const inlineEnd = appCss.indexOf(".iwr-host__vdd-slot .iwr-btn--compact", inlineStart);
    expect(inlineStart).toBeGreaterThan(-1);
    expect(inlineEnd).toBeGreaterThan(inlineStart);
    const inlineCss = appCss.slice(inlineStart, inlineEnd);

    const setupStart = appCss.indexOf("/* ---------- VirtualDisplaySetupModal ---------- */");
    const setupEnd = appCss.indexOf("/* ---------- ConnectCard", setupStart);
    expect(setupStart).toBeGreaterThan(-1);
    expect(setupEnd).toBeGreaterThan(setupStart);
    const setupCss = appCss.slice(setupStart, setupEnd);

    for (const block of [inlineCss, setupCss]) {
      expect(block).not.toMatch(/#[0-9a-fA-F]{3,8}/);
      expect(block).not.toMatch(/\bborder-left\b/i);
    }
  });
});
