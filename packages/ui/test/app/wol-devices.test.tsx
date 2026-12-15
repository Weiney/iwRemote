import { afterEach, describe, expect, it } from "vitest";
import { act, cleanup, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

afterEach(() => {
  cleanupApp();
  cleanup();
});

describe("Wake-on-LAN Device Book MAC learning, dialog validation & one-tap wake", () => {
  it("validates, normalizes, edits, and clears optional MAC address in Add/Edit Device dialog", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({ kind: "desktop", lanPeers: [] });
    await renderApp(adapter, "#/devices");

    await user.click(await screen.findByRole("button", { name: "添加设备" }));
    const addDialog = await screen.findByRole("dialog", { name: "添加设备" });

    const aliasInput = within(addDialog).getByLabelText("备注名");
    const addrInput = within(addDialog).getByLabelText("目标地址");
    const macInput = within(addDialog).getByLabelText("MAC 地址");
    expect(macInput).toHaveAttribute("placeholder", expect.stringContaining("格式 AA:BB:CC:DD:EE:FF"));

    await user.type(aliasInput, "主力台式机");
    await user.type(addrInput, "192.168.1.77:21120");
    await user.type(macInput, "00:00:00:00:00:00");
    await user.click(within(addDialog).getByRole("button", { name: "保存" }));

    expect(await within(addDialog).findByText(/格式 AA:BB:CC:DD:EE:FF/)).toBeInTheDocument();
    expect(await adapter.listAddressBook()).toHaveLength(0);

    await user.clear(macInput);
    await user.type(macInput, "a0-b1-c2-d3-e4-f5");
    await user.click(within(addDialog).getByRole("button", { name: "保存" }));

    await waitFor(async () => {
      const book = await adapter.listAddressBook();
      expect(book).toHaveLength(1);
      expect(book[0]?.mac).toBe("A0:B1:C2:D3:E4:F5");
    });

    const bookRegion = screen.getByRole("region", { name: "地址簿" });
    expect(within(bookRegion).getByText("A0:B1:C2:D3:E4:F5")).toBeInTheDocument();

    // Edit existing entry and clear optional MAC
    await user.click(within(bookRegion).getByRole("button", { name: "编辑" }));
    const editDialog = await screen.findByRole("dialog", { name: "编辑设备" });
    const editMacInput = within(editDialog).getByLabelText("MAC 地址");
    expect(editMacInput).toHaveValue("A0:B1:C2:D3:E4:F5");

    await user.clear(editMacInput);
    await user.click(within(editDialog).getByRole("button", { name: "保存" }));

    await waitFor(async () => {
      const book = await adapter.listAddressBook();
      expect(book[0]?.mac).toBeUndefined();
    });
    expect(within(bookRegion).queryByText("A0:B1:C2:D3:E4:F5")).not.toBeInTheDocument();
  });

  it("auto-stores MAC when bookmarking or connecting to a LAN peer and auto-learns MAC by fingerprint", async () => {
    const user = userEvent.setup();
    const fpA = "1122334455667788";
    const fpB = "9988776655443322";
    const adapter = createMockAdapter({
      kind: "desktop",
      lanPeers: [
        {
          fingerprint: fpA,
          name: "Render-Node",
          platform: "linux",
          port: 21120,
          addrs: ["192.168.1.60:21120"],
          mac: "AA:BB:CC:11:22:33",
          lastSeen: Date.now(),
        },
      ],
    });
    // Pre-seed a saved device for fpB without MAC to verify live auto-learning when fpB comes online
    await adapter.upsertAddressBook({
      id: "ab-b",
      addr: "192.168.1.61:21120",
      fingerprint: fpB,
      alias: "渲染二号机",
      platform: "windows",
    });

    await renderApp(adapter, "#/devices");
    const lanRegion = await screen.findByRole("region", { name: "局域网在线" });

    // Connecting to LAN peer A automatically persists MAC into RecentEntry
    await user.click(within(lanRegion).getByRole("button", { name: "连接" }));
    await waitFor(async () => {
      const recents = await adapter.listRecents();
      expect(recents[0]?.mac).toBe("AA:BB:CC:11:22:33");
    });

    // Bookmarking LAN peer A pre-fills its advertised MAC in Add Device dialog
    await user.click(within(lanRegion).getByRole("button", { name: "收藏至地址簿" }));
    const addDialog = await screen.findByRole("dialog", { name: "添加设备" });
    expect(within(addDialog).getByLabelText("MAC 地址")).toHaveValue("AA:BB:CC:11:22:33");
    await user.click(within(addDialog).getByRole("button", { name: "保存" }));

    await waitFor(async () => {
      const book = await adapter.listAddressBook();
      expect(book.find((b) => b.fingerprint === fpA)?.mac).toBe("AA:BB:CC:11:22:33");
    });

    // When peer B broadcasts a LAN beacon with MAC, saved book entry ab-b auto-learns it
    act(() => {
      adapter.mock.setLanPeers([
        ...adapter.mock.lanPeers,
        {
          fingerprint: fpB,
          name: "Node-B",
          platform: "windows",
          port: 21120,
          addrs: ["192.168.1.61:21120"],
          mac: "a0:b1:c2:00:11:22",
          lastSeen: Date.now(),
        },
      ]);
    });

    await waitFor(async () => {
      const book = await adapter.listAddressBook();
      expect(book.find((b) => b.id === "ab-b")?.mac).toBe("A0:B1:C2:00:11:22");
    });
  });

  it("renders one-tap 唤醒 button for offline saved devices with valid MAC and shows toast feedback", async () => {
    const user = userEvent.setup();
    const fp = "f1e2d3c4b5a69788";
    const adapter = createMockAdapter({
      kind: "desktop",
      lanPeers: [
        {
          fingerprint: fp,
          name: "Office-PC",
          platform: "windows",
          port: 21120,
          addrs: ["192.168.1.88:21120"],
          mac: "AA:BB:CC:DD:EE:FF",
          lastSeen: Date.now(),
        },
      ],
    });
    await adapter.upsertAddressBook({
      id: "ab-wake",
      addr: "192.168.1.88:21120",
      fingerprint: fp,
      mac: "AA:BB:CC:DD:EE:FF",
      alias: "书房主机",
      platform: "windows",
    });

    await renderApp(adapter, "#/devices");
    const bookRegion = await screen.findByRole("region", { name: "地址簿" });

    // While online on LAN, Wake button is hidden
    expect(within(bookRegion).queryByRole("button", { name: "唤醒" })).not.toBeInTheDocument();

    // Device goes offline -> one-tap 唤醒 button appears
    act(() => {
      adapter.mock.setLanPeers([]);
    });
    const wakeBtn = await within(bookRegion).findByRole("button", { name: "唤醒" });
    await user.click(wakeBtn);

    expect(adapter.mock.wakeOnLanCalls).toEqual([
      {
        mac: "AA:BB:CC:DD:EE:FF",
        broadcastAddr: "192.168.1.255",
      },
    ]);
    expect(await screen.findByRole("status")).toHaveTextContent("已发送网络唤醒包");

    // Failure path surfaces clear error feedback
    adapter.mock.setWakeOnLanHandler(() => ({ ok: false, error: "ENETUNREACH" }));
    await user.click(within(bookRegion).getByRole("button", { name: "唤醒" }));
    await waitFor(() => {
      expect(screen.getByRole("status")).toHaveTextContent("网络唤醒发送失败: ENETUNREACH");
    });
  });
});
