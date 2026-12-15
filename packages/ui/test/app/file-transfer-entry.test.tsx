import { afterEach, describe, expect, it } from "vitest";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

afterEach(cleanupApp);

describe("File-transfer-only quick-connect entries", () => {
  it("DevicesPage renders 文件传输 quick-connect buttons on LAN, AddressBook, and Recent rows", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter();
    await adapter.upsertAddressBook({
      id: "b-file",
      alias: "NAS-Mac",
      addr: "10.0.0.15:21120",
      fingerprint: "a1b2c3d4e5f60718",
      platform: "macos",
    });
    await adapter.addRecent({
      addr: "10.0.0.77:21120",
      name: "Workstation-Win",
      platform: "windows",
      lastConnected: Date.now() - 3000,
    });
    await renderApp(adapter, "#/devices");

    const lanSection = await screen.findByRole("region", { name: "局域网在线" });
    await user.click(within(lanSection).getByRole("button", { name: "文件传输" }));

    const bookSection = screen.getByRole("region", { name: "地址簿" });
    await user.click(within(bookSection).getByRole("button", { name: "文件传输" }));

    const recentsSection = screen.getByRole("region", { name: "最近连接" });
    const recentRow = within(recentsSection).getByText("Workstation-Win").closest("li");
    if (!recentRow) throw new Error("Expected Workstation-Win recent row");
    await user.click(within(recentRow).getByRole("button", { name: "文件传输" }));

    await waitFor(() => expect(adapter.mock.viewerOpened).toHaveLength(3));
    expect(
      adapter.mock.viewerOpened.map((v) => ({ addr: v.addr, mode: v.mode, vd: v.virtualDisplay })),
    ).toEqual([
      { addr: "192.168.1.88:21120", mode: "file", vd: undefined },
      { addr: "10.0.0.15:21120", mode: "file", vd: undefined },
      { addr: "10.0.0.77:21120", mode: "file", vd: undefined },
    ]);
  });

  it("ConnectCard on mobile and desktop connects LAN and Recent rows in mode='file' without virtualDisplay", async () => {
    const user = userEvent.setup();
    for (const kind of ["mobile", "desktop"] as const) {
      const lanAdapter = createMockAdapter({ kind, canHost: kind === "desktop" });
      await renderApp(lanAdapter, "#/");
      const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
      await user.click(within(lanSection).getByRole("button", { name: "文件传输" }));
      await waitFor(() => expect(lanAdapter.mock.viewerOpened).toHaveLength(1));
      expect(lanAdapter.mock.viewerOpened[0]).toMatchObject({
        addr: "192.168.1.88:21120",
        mode: "file",
      });
      expect(lanAdapter.mock.viewerOpened[0]?.virtualDisplay).toBeUndefined();
      cleanupApp();

      const recentAdapter = createMockAdapter({ kind, canHost: kind === "desktop" });
      await recentAdapter.addRecent({
        addr: "10.0.0.66:21120",
        name: "Studio-Mac",
        platform: "macos",
        lastConnected: Date.now() - 2000,
      });
      await renderApp(recentAdapter, "#/");
      const recentsSection = await screen.findByRole("region", { name: "最近连接" });
      await user.click(within(recentsSection).getByRole("button", { name: "文件传输" }));
      await waitFor(() => expect(recentAdapter.mock.viewerOpened).toHaveLength(1));
      expect(recentAdapter.mock.viewerOpened[0]).toMatchObject({
        addr: "10.0.0.66:21120",
        mode: "file",
      });
      expect(recentAdapter.mock.viewerOpened[0]?.virtualDisplay).toBeUndefined();
      cleanupApp();
    }
  });

  it("TrayPopover connects nearby and devices rows in mode='file' without virtualDisplay and labels active file sessions", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter();
    await adapter.upsertAddressBook({
      id: "b-tray",
      alias: "Archive-PC",
      addr: "10.0.1.22:21120",
      fingerprint: "2233445566778899",
      platform: "windows",
    });
    adapter.mock.setSessions([
      {
        sessionId: "s-file",
        controller: { id: "c-file", name: "iPhone-16", platform: "ios" },
        remoteAddr: "192.168.1.40:51234",
        mode: "file",
        startedAt: Date.now() - 5000,
        state: "connected",
      },
    ]);
    await renderApp(adapter, "#/tray");

    expect(await screen.findByText(/iPhone-16 · 文件传输中/)).toBeInTheDocument();

    // Turn on virtual display pill to prove file-transfer quick connect suppresses virtualDisplay
    await user.click(screen.getByRole("button", { name: "自适应虚拟屏" }));
    const nearbyItem = screen.getByText("192.168.1.88:21120").closest("li");
    if (!nearbyItem) throw new Error("Expected nearby LAN row");
    await user.click(within(nearbyItem).getByRole("button", { name: "文件传输" }));

    await user.click(screen.getByRole("button", { name: "设备簿" }));
    const bookItem = (await screen.findByText("Archive-PC")).closest("li");
    if (!bookItem) throw new Error("Expected Archive-PC row");
    await user.click(within(bookItem).getByRole("button", { name: "文件传输" }));

    await waitFor(() => expect(adapter.mock.viewerOpened).toHaveLength(2));
    expect(
      adapter.mock.viewerOpened.map((v) => ({ addr: v.addr, mode: v.mode, vd: v.virtualDisplay })),
    ).toEqual([
      { addr: "192.168.1.88:21120", mode: "file", vd: undefined },
      { addr: "10.0.1.22:21120", mode: "file", vd: undefined },
    ]);
  });
});
