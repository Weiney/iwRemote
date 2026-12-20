import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

const ORIGINAL_INNER_WIDTH = window.innerWidth;

function setViewportWidth(width: number) {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: width,
  });
  fireEvent(window, new Event("resize"));
}

afterEach(() => {
  setViewportWidth(ORIGINAL_INNER_WIDTH);
  cleanupApp();
  cleanup();
});

async function seedRichDevices(kind: "mobile" | "web" | "desktop") {
  const adapter = createMockAdapter({
    kind,
    canHost: kind === "desktop",
    lanPeers: [
      {
        fingerprint: "1122334455667788",
        name: "Very-Long-Studio-Workstation-Name-With-Extra-Suffix-Pro-Max",
        platform: "macos",
        port: 21120,
        addrs: ["192.0.2.42:21120"],
        lastSeen: Date.now(),
      },
    ],
  });
  await adapter.upsertAddressBook({
    id: "book-offline-wol",
    alias: "Render-Farm-Primary-Desktop-Node-With-Very-Long-Alias",
    addr: "198.51.100.90:21120",
    fingerprint: "aabbccddeeff0011",
    mac: "AA:BB:CC:DD:EE:FF",
    platform: "windows",
    note: "Basement rack GPU host",
  });
  await adapter.addRecent({
    addr: "203.0.113.55:21120",
    name: "Edge-Linux-Build-Server-With-Extra-Long-Hostname",
    fingerprint: "9988776655443322",
    platform: "linux",
    lastConnected: Date.now() - 5_000,
  });
  return adapter;
}

describe("DevicesPage unified mobile card layout & single-row overflow menu", () => {
  it("folds secondary actions into an accessible overflow menu at 375px mobile while keeping primary & quick actions inline", async () => {
    setViewportWidth(375);
    const user = userEvent.setup();
    const adapter = await seedRichDevices("mobile");
    await renderApp(adapter, "#/devices");

    const lanSection = await screen.findByRole("region", { name: "局域网在线" });
    const bookSection = screen.getByRole("region", { name: "地址簿" });
    const recentsSection = screen.getByRole("region", { name: "最近连接" });

    // Unified card classes on all sections
    expect(lanSection.querySelector(".iwr-device-card--unified")).not.toBeNull();
    expect(bookSection.querySelector(".iwr-device-card--unified")).not.toBeNull();
    expect(recentsSection.querySelector(".iwr-device-card--unified")).not.toBeNull();

    // LAN (4 quick icons + Connect): no overflow menu needed
    expect(within(lanSection).queryByRole("button", { name: "更多操作" })).not.toBeInTheDocument();
    expect(within(lanSection).getByRole("button", { name: "文件传输" })).toBeInTheDocument();
    expect(within(lanSection).getByRole("button", { name: "终端" })).toBeInTheDocument();
    expect(within(lanSection).getByRole("button", { name: "以自适应虚拟屏连接" })).toBeInTheDocument();
    expect(within(lanSection).getByRole("button", { name: "收藏至地址簿" })).toBeInTheDocument();
    expect(within(lanSection).getByRole("button", { name: "连接" })).toBeInTheDocument();

    // Address Book at 375px: Wake stays inline as icon button; Edit & Delete fold into More menu
    expect(within(bookSection).getByRole("button", { name: "唤醒" })).toBeInTheDocument();
    expect(within(bookSection).queryByRole("button", { name: "编辑" })).not.toBeInTheDocument();
    expect(within(bookSection).queryByRole("button", { name: "删除" })).not.toBeInTheDocument();

    const bookMoreBtn = within(bookSection).getByRole("button", { name: "更多操作" });
    expect(bookMoreBtn).toHaveAttribute("aria-haspopup", "menu");
    expect(bookMoreBtn).toHaveAttribute("aria-expanded", "false");

    await user.click(bookMoreBtn);
    expect(bookMoreBtn).toHaveAttribute("aria-expanded", "true");
    const bookMenu = screen.getByRole("menu", { name: "更多操作" });
    expect(within(bookMenu).getByRole("menuitem", { name: "编辑" })).toBeInTheDocument();
    expect(within(bookMenu).getByRole("menuitem", { name: "删除" })).toBeInTheDocument();

    // Escape closes menu and restores focus to trigger
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect(bookMoreBtn).toHaveFocus();

    // Reopen and invoke Edit -> opens Edit Device dialog
    await user.click(bookMoreBtn);
    await user.click(within(screen.getByRole("menu", { name: "更多操作" })).getByRole("menuitem", { name: "编辑" }));
    const editDialog = await screen.findByRole("dialog", { name: "编辑设备" });
    await user.click(within(editDialog).getByRole("button", { name: "关闭弹窗" }));

    // Recents at 375px: Bookmark & Remove fold into More menu and invoke properly
    expect(within(recentsSection).queryByRole("button", { name: "移除" })).not.toBeInTheDocument();
    const recentsMoreBtn = within(recentsSection).getByRole("button", { name: "更多操作" });
    await user.click(recentsMoreBtn);
    const recentsMenu = screen.getByRole("menu", { name: "更多操作" });
    expect(within(recentsMenu).getByRole("menuitem", { name: "收藏至地址簿" })).toBeInTheDocument();
    await user.click(within(recentsMenu).getByRole("menuitem", { name: "移除" }));
    await waitFor(async () => expect(await adapter.listRecents()).toHaveLength(0));
  });

  it("folds Wake into the overflow menu on 320px ultra-compact widths and still dispatches Wake-on-LAN", async () => {
    setViewportWidth(320);
    const user = userEvent.setup();
    const adapter = await seedRichDevices("mobile");
    await adapter.updateSettings({ language: "en" });
    await renderApp(adapter, "#/devices");

    const bookSection = await screen.findByRole("region", { name: "Address book" });

    // At 320px, Wake folds into More actions so left action count never exceeds 4 icons
    expect(within(bookSection).queryByRole("button", { name: "Wake" })).not.toBeInTheDocument();
    const moreBtn = within(bookSection).getByRole("button", { name: "More actions" });
    await user.click(moreBtn);

    const menu = screen.getByRole("menu", { name: "More actions" });
    const wakeItem = within(menu).getByRole("menuitem", { name: "Wake" });
    await user.click(wakeItem);

    expect(adapter.mock.wakeOnLanCalls).toEqual([
      { mac: "AA:BB:CC:DD:EE:FF", broadcastAddr: "198.51.100.90" },
    ]);
  });

  it("expands all actions directly onto Row 2 on 768px tablet and adapts dynamically on narrow web vs wide desktop", async () => {
    // 768px mobile tablet: unified card without overflow menu
    setViewportWidth(768);
    const mobileAdapter = await seedRichDevices("mobile");
    await renderApp(mobileAdapter, "#/devices");

    const tabletBook = await screen.findByRole("region", { name: "地址簿" });
    expect(tabletBook.querySelector(".iwr-device-card--unified")).not.toBeNull();
    expect(within(tabletBook).queryByRole("button", { name: "更多操作" })).not.toBeInTheDocument();
    expect(within(tabletBook).getByRole("button", { name: "唤醒" })).toBeInTheDocument();
    expect(within(tabletBook).getByRole("button", { name: "编辑" })).toBeInTheDocument();
    expect(within(tabletBook).getByRole("button", { name: "删除" })).toBeInTheDocument();
    cleanupApp();

    // Narrow web (375px): unified card + overflow menu; resizing to 1280px switches back to desktop inline layout
    setViewportWidth(375);
    const webAdapter = await seedRichDevices("web");
    await renderApp(webAdapter, "#/devices");

    const webBook = await screen.findByRole("region", { name: "地址簿" });
    expect(webBook.querySelector(".iwr-device-card--unified")).not.toBeNull();
    expect(within(webBook).getByRole("button", { name: "更多操作" })).toBeInTheDocument();

    act(() => setViewportWidth(1280));
    await waitFor(() => {
      expect(webBook.querySelector(".iwr-device-card--unified")).toBeNull();
    });
    expect(within(webBook).queryByRole("button", { name: "更多操作" })).not.toBeInTheDocument();
    expect(within(webBook).getByRole("button", { name: "编辑" })).toBeInTheDocument();
    expect(within(webBook).getByRole("button", { name: "删除" })).toBeInTheDocument();
  });
});
