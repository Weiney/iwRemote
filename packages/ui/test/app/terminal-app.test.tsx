import { afterEach, describe, expect, it } from "vitest";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

afterEach(cleanupApp);

describe("Terminal mode across Home, Devices, Settings, HostSessions, Approval, ControlBar & Tray", () => {
  it("ConnectCard offers 终端 mode, hides 自适应虚拟屏 toggle, and opens viewer with mode='terminal'", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    await renderApp(a);

    expect(await screen.findByText("自适应虚拟屏")).toBeInTheDocument();

    await user.selectOptions(screen.getByLabelText("连接模式"), "terminal");
    expect(screen.queryByText("自适应虚拟屏")).not.toBeInTheDocument();

    await user.type(screen.getByLabelText("目标地址"), "192.168.1.88:21120");
    await user.click(screen.getByRole("button", { name: "连接" }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      mode: "terminal",
    });
    expect(a.mock.viewerOpened[0]?.virtualDisplay).toBeUndefined();
  });

  it("DevicesPage renders 终端 quick-connect buttons on LAN, AddressBook, and Recent rows", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await a.upsertAddressBook({
      id: "b1",
      alias: "Build-Mac",
      addr: "10.0.0.12:21120",
      fingerprint: "1122334455667788",
      platform: "macos",
    });
    await a.addRecent({
      addr: "10.0.0.99:21120",
      name: "Prod-Linux",
      platform: "linux",
      lastConnected: Date.now() - 5000,
    });
    await renderApp(a, "#/devices");

    const lanSection = await screen.findByRole("region", { name: "局域网在线" });
    await user.click(within(lanSection).getByRole("button", { name: "终端" }));

    const bookSection = screen.getByRole("region", { name: "地址簿" });
    await user.click(within(bookSection).getByRole("button", { name: "终端" }));

    const recentsSection = screen.getByRole("region", { name: "最近连接" });
    const prodRow = within(recentsSection).getByText("Prod-Linux").closest("li");
    if (!prodRow) throw new Error("Expected Prod-Linux recent row");
    await user.click(within(prodRow).getByRole("button", { name: "终端" }));

    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(3));
    expect(
      a.mock.viewerOpened.map((v) => ({ addr: v.addr, mode: v.mode, vd: v.virtualDisplay })),
    ).toEqual([
      { addr: "192.168.1.88:21120", mode: "terminal", vd: undefined },
      { addr: "10.0.0.12:21120", mode: "terminal", vd: undefined },
      { addr: "10.0.0.99:21120", mode: "terminal", vd: undefined },
    ]);
  });

  it("SettingsPage exposes 远程终端 default permission toggle", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/settings");

    await user.click(await screen.findByTestId("settings-advanced-toggle"));
    const termCheckbox = await screen.findByRole("checkbox", { name: "远程终端" });
    expect(termCheckbox).toBeChecked();

    await user.click(termCheckbox);
    await waitFor(async () => {
      const updated = await a.getSettings();
      expect(updated.defaultPermissions.terminal).toBe(false);
    });
  });

  it("renders 终端 / 终端连接中 across HostSessions, ControlBar, ApprovalWindow, and TrayPopover", async () => {
    const a = createMockAdapter();
    a.mock.setSessions([
      {
        sessionId: "s-term",
        controller: { id: "c1", name: "iPhone-Pro", platform: "ios" },
        remoteAddr: "192.168.1.25:54000",
        mode: "terminal",
        startedAt: Date.now() - 4000,
        state: "connected",
      },
    ]);

    await renderApp(a, "#/");
    const sessionsRegion = await screen.findByRole("region", { name: "当前被控连接" });
    expect(within(sessionsRegion).getByText("终端")).toBeInTheDocument();
    cleanupApp();

    await renderApp(a, "#/control-bar");
    expect(await screen.findByText("终端连接中")).toBeInTheDocument();
    cleanupApp();

    await renderApp(a, "#/tray");
    expect(await screen.findByText(/iPhone-Pro · 终端连接中/)).toBeInTheDocument();
    cleanupApp();

    a.mock.pushIncoming({
      sessionId: "inc-term",
      from: { id: "c2", name: "Dev-Pad", platform: "ios" },
      remoteAddr: "192.168.1.30:55000",
      mode: "terminal",
      expiresAt: Date.now() + 25_000,
    });
    await act(async () => {
      await renderApp(a, "#/approve/inc-term");
    });
    expect(await screen.findByText("终端")).toBeInTheDocument();
  });
});
