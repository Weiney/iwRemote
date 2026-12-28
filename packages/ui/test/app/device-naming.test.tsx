import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { cleanupApp, renderApp } from "./helpers";

const SHARED_FP = "f1e2d3c4b5a69788";
const LAN_ADDR = "192.168.1.88:21120";
const OLD_RECENT_ADDR = "192.168.1.40:21120";
const ALIAS = "办公室主力机";

async function seedUnifiedDevice(adapter: ReturnType<typeof createMockAdapter>) {
  await adapter.addRecent({
    addr: OLD_RECENT_ADDR,
    fingerprint: SHARED_FP,
    name: OLD_RECENT_ADDR,
    platform: "windows",
    lastConnected: Date.now() - 10_000,
  });
  await adapter.upsertAddressBook({
    id: "ab-office",
    addr: LAN_ADDR,
    altAddrs: ["100.64.0.88:21120"],
    fingerprint: SHARED_FP,
    alias: ALIAS,
    platform: "windows",
    note: "研发机",
  });
}

afterEach(() => {
  cleanupApp();
  cleanup();
});

describe("unified device naming across all surfaces", () => {
  it("hides duplicate mobile cards on All but keeps management tabs and address-only matches", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    await seedUnifiedDevice(adapter);
    await adapter.addRecent({
      addr: "192.0.2.45:21120", altAddrs: [LAN_ADDR], name: "Alternate", platform: "linux", lastConnected: 1,
    });
    await renderApp(adapter, "#/devices");
    expect(await screen.findByText(ALIAS)).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "地址簿" })).toBeNull();
    expect(screen.queryByRole("region", { name: "最近连接" })).toBeNull();
    expect(screen.getByRole("region", { name: "局域网在线" })).toHaveClass("iwr-devices__card--tall");
    for (const name of ["地址簿", "最近连接"]) {
      await user.click(screen.getByRole("button", { name }));
      expect(within(screen.getByRole("region", { name })).getAllByText(ALIAS).length).toBeGreaterThan(0);
    }
  });
  it("unifies alias across Desktop & Mobile Home ConnectCard (LAN, Recents, manual & QR connect)", async () => {
    const user = userEvent.setup();
    const desktop = createMockAdapter({ kind: "desktop" });
    await seedUnifiedDevice(desktop);
    await renderApp(desktop, "#/");

    const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
    const recentsSection = screen.getByRole("region", { name: "最近连接" });
    expect(within(lanSection).getByText(ALIAS)).toBeInTheDocument();
    expect(within(lanSection).queryByText("Office-PC")).not.toBeInTheDocument();
    expect(within(recentsSection).queryByText(ALIAS)).not.toBeInTheDocument();
    expect(recentsSection.querySelector(".iwr-tag")).toBeNull();
    const online = desktop.mock.lanPeers;
    act(() => desktop.mock.setLanPeers([]));
    expect(await within(recentsSection).findByText(ALIAS)).toBeInTheDocument();

    // Clicking Recent item first forwards unified alias as targetName (before LAN connect overwrites recent addr)
    await user.click(within(recentsSection).getByRole("button", { name: new RegExp(ALIAS) }));
    await waitFor(() => expect(desktop.mock.viewerOpened).toHaveLength(1));
    expect(desktop.mock.viewerOpened[0]).toMatchObject({
      addr: OLD_RECENT_ADDR,
      expectedFingerprint: SHARED_FP,
      targetName: ALIAS,
    });

    // Clicking LAN item forwards unified alias as targetName
    act(() => desktop.mock.setLanPeers(online));
    await user.click(within(lanSection).getByRole("button", { name: new RegExp(ALIAS) }));
    await waitFor(() => expect(desktop.mock.viewerOpened).toHaveLength(2));
    expect(desktop.mock.viewerOpened[1]).toMatchObject({
      addr: LAN_ADDR,
      expectedFingerprint: SHARED_FP,
      targetName: ALIAS,
    });

    // Manual connect by address resolves book alias
    await user.clear(screen.getByLabelText("目标地址"));
    await user.type(screen.getByLabelText("目标地址"), LAN_ADDR);
    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(() => expect(desktop.mock.viewerOpened).toHaveLength(3));
    expect(desktop.mock.viewerOpened[2]).toMatchObject({
      addr: LAN_ADDR,
      targetName: ALIAS,
    });

    cleanupApp();

    // Mobile Home branch + QR scan payload also resolve unified alias
    const mobile = createMockAdapter({ kind: "mobile", canHost: false });
    await seedUnifiedDevice(mobile);
    mobile.mock.setQrScanResult({
      text: `iwr://connect?addr=${LAN_ADDR}&fp=${SHARED_FP}&pwd=123456`,
    });
    await renderApp(mobile, "#/");

    const mobileLan = await screen.findByRole("region", { name: "局域网在线设备" });
    const mobileRecents = screen.getByRole("region", { name: "最近连接" });
    expect(within(mobileLan).getByText(ALIAS)).toBeInTheDocument();
    expect(within(mobileRecents).queryByText(ALIAS)).not.toBeInTheDocument();
    expect(mobileRecents.querySelector(".iwr-m-recents-quiet")).not.toBeNull();

    await user.click(screen.getByTestId("mobile-scan-hero"));
    await waitFor(() => expect(mobile.mock.viewerOpened).toHaveLength(1));
    expect(mobile.mock.viewerOpened[0]).toMatchObject({
      addr: LAN_ADDR,
      expectedFingerprint: SHARED_FP,
      targetName: ALIAS,
    });
  });

  it("unifies alias, note, search, live edit & delete reactivity on DevicesPage", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await seedUnifiedDevice(a);
    await renderApp(a, "#/devices");

    const lanRegion = await screen.findByRole("region", { name: "局域网在线" });
    expect(within(lanRegion).getByText(ALIAS)).toBeInTheDocument();
    expect(within(lanRegion).getByText("研发机")).toBeInTheDocument();
    expect(within(lanRegion).queryByText("Office-PC")).not.toBeInTheDocument();
    expect(screen.getAllByText(ALIAS)).toHaveLength(1);
    for (const name of ["地址簿", "最近连接"]) {
      expect(screen.getByRole("region", { name }).querySelector(".iwr-tag")).toHaveTextContent("0");
    }
    const search = screen.getByLabelText("搜索设备");
    for (const query of [ALIAS, "Office-PC"]) {
      await user.type(search, query);
      expect(within(lanRegion).getByText(ALIAS)).toBeInTheDocument();
      await user.clear(search);
    }
    const select = async (name: string) => {
      await user.click(screen.getByRole("button", { name }));
      return screen.getByRole("region", { name });
    };
    const bookRegion = await select("地址簿");
    expect(within(bookRegion).getByText(ALIAS)).toBeInTheDocument();
    await user.click(within(bookRegion).getByRole("button", { name: "编辑" }));
    const editDialog = await screen.findByRole("dialog", { name: "编辑设备" });
    const aliasInput = within(editDialog).getByLabelText("备注名");
    await user.clear(aliasInput);
    await user.type(aliasInput, "研发工作站-Pro");
    await user.click(within(editDialog).getByRole("button", { name: "保存" }));

    expect(await within(bookRegion).findByText("研发工作站-Pro")).toBeInTheDocument();
    expect(within(await select("局域网在线")).getByText("研发工作站-Pro")).toBeInTheDocument();
    const recentsRegion = await select("最近连接");
    expect(within(recentsRegion).getByText("研发机")).toBeInTheDocument();
    expect(within(recentsRegion).getByText("研发工作站-Pro")).toBeInTheDocument();

    // Connecting from Recents passes unified alias across control & terminal buttons
    await user.click(within(recentsRegion).getByRole("button", { name: "终端" }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: OLD_RECENT_ADDR,
      mode: "terminal",
      targetName: "研发工作站-Pro",
    });

    // Deleting bookmark immediately restores raw LAN & fallback Recent names
    await user.click(within(await select("地址簿")).getByRole("button", { name: "删除" }));
    expect(within(await select("局域网在线")).getByText("Office-PC")).toBeInTheDocument();
    const history = await select("最近连接");
    expect(history.querySelector(".iwr-list__name")).toHaveTextContent("研发工作站-Pro");

    // Re-seeding a recent whose raw hostname was preserved also restores raw hostname on bookmark delete
    await act(async () => {
      await a.addRecent({
        addr: OLD_RECENT_ADDR,
        fingerprint: SHARED_FP,
        name: OLD_RECENT_ADDR,
        platform: "windows",
        lastConnected: Date.now(),
      });
      await a.upsertAddressBook({
        id: "ab-office-2",
        addr: LAN_ADDR,
        fingerprint: SHARED_FP,
        alias: ALIAS,
      });
    });
    expect(await within(history).findByText(ALIAS)).toBeInTheDocument();
    await user.click(within(await select("地址簿")).getByRole("button", { name: "删除" }));
    expect((await select("最近连接")).querySelector(".iwr-list__name")).toHaveTextContent(OLD_RECENT_ADDR);
  });

  it("unifies alias, dual-name search, and manual connect metadata in TrayPopover", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await seedUnifiedDevice(a);
    await renderApp(a, "#/tray");

    const popover = await screen.findByTestId("tray-popover");
    expect(within(popover).getByText(ALIAS)).toBeInTheDocument();
    expect(within(popover).queryByText("Office-PC")).not.toBeInTheDocument();

    // Manual connect by IP resolves address book alias into viewerParams
    await user.type(within(popover).getByLabelText("目标地址"), LAN_ADDR);
    const connectForm = popover.querySelector(".iwr-tray__connect-form") as HTMLElement;
    await user.click(within(connectForm).getByRole("button", { name: "连接" }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: LAN_ADDR,
      targetName: ALIAS,
    });

    // Devices tab search matches BOTH alias and original LAN hostname
    const tabsBar = popover.querySelector(".iwr-tray__tabs") as HTMLElement;
    await user.click(within(tabsBar).getByRole("button", { name: "设备簿" }));
    expect(await within(popover).findByText(ALIAS)).toBeInTheDocument();

    const search = within(popover).getByLabelText("搜索设备");
    await user.type(search, "Office-PC");
    expect(within(popover).getByText(ALIAS)).toBeInTheDocument();
  });

  it("displays unified alias in Viewer ConnectingOverlay & AuthDialog while preserving raw hostname in RecentEntry", async () => {
    const a = createMockAdapter();
    await a.upsertAddressBook({
      id: "ab-viewer",
      addr: LAN_ADDR,
      fingerprint: SHARED_FP,
      alias: ALIAS,
    });
    const { factory, peers } = createFakePeerFactory();
    await a.openViewer({
      sessionId: "s-viewer",
      addr: LAN_ADDR,
      altAddrs: [OLD_RECENT_ADDR, LAN_ADDR],
      expectedFingerprint: SHARED_FP,
      targetName: "Office-PC",
      targetPlatform: "windows",
      mode: "control",
    });

    render(
      <AdapterContext.Provider value={a}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-viewer" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );

    expect(await screen.findByText(`正在连接 ${ALIAS}`)).toBeInTheDocument();
    await waitFor(() => expect(peers).toHaveLength(1));
    const peer = peers[0]!;

    // AuthDialog must show unified alias even when host reports raw hostname
    act(() => {
      peer.emit("auth-required", {
        reason: "initial",
        methods: ["password"],
        host: { fingerprint: SHARED_FP, name: "Office-PC", platform: "windows" },
      });
    });
    expect(await screen.findByRole("heading", { name: `连接 ${ALIAS}` })).toBeInTheDocument();

    // Live address book update reflects immediately inside Viewer AuthDialog & ConnectingOverlay
    await act(async () => {
      await a.upsertAddressBook({
        id: "ab-viewer",
        addr: LAN_ADDR,
        fingerprint: SHARED_FP,
        alias: "新主机别名",
      });
    });
    expect(await screen.findByRole("heading", { name: "连接 新主机别名" })).toBeInTheDocument();

    // Completing handshake records real underlying hostname in RecentEntry.name for clean fallback
    Object.defineProperty(peer, "connectedAddr", { value: OLD_RECENT_ADDR });
    act(() => {
      peer.connect({ fingerprint: SHARED_FP, name: "Office-PC" });
    });
    await waitFor(async () => {
      const recents = await a.listRecents();
      expect(recents[0]?.name).toBe("Office-PC");
      expect(recents[0]).toMatchObject({ addr: OLD_RECENT_ADDR, altAddrs: [LAN_ADDR] });
    });
  });

  it("clears stale altAddrs and scanned savedPassword when AddressDialog address changes to a different host, and prevents duplicate saves", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "desktop" });
    let releaseSave!: () => void;
    const origUpsert = a.upsertAddressBook.bind(a);
    const upsertSpy = vi.spyOn(a, "upsertAddressBook").mockImplementation(async (entry) => {
      await new Promise<void>((resolve) => {
        releaseSave = resolve;
      });
      return origUpsert(entry);
    });

    await renderApp(a, "#/devices");
    await user.click(await screen.findByRole("button", { name: "添加设备" }));
    const dialog = await screen.findByRole("dialog", { name: "添加设备" });

    // Paste a rich connect link that populates altAddrs and savedPassword
    const addrInput = within(dialog).getByLabelText("目标地址");
    fireEvent.change(addrInput, {
      target: {
        value:
          "iwr://connect?addr=192.168.1.50:21120&alt=100.64.0.50:21120&fp=aabbccddeeff0011&pwd=secret123&name=ScannedHost",
      },
    });
    expect(within(dialog).getByText("保存后将同步记住链接中的连接密码")).toBeInTheDocument();

    // Manually edit the address to a completely different host -> stale altAddrs and savedPassword must clear
    await user.clear(addrInput);
    await user.type(addrInput, "10.0.0.77:21120");
    expect(within(dialog).queryByText("保存后将同步记住链接中的连接密码")).toBeNull();

    const saveBtn = within(dialog).getByRole("button", { name: "保存" });
    fireEvent.click(saveBtn);
    fireEvent.click(saveBtn);

    await waitFor(() => expect(upsertSpy).toHaveBeenCalledTimes(1));
    expect(upsertSpy.mock.calls[0]![0]).toMatchObject({
      addr: "10.0.0.77:21120",
      alias: "ScannedHost",
    });
    expect(upsertSpy.mock.calls[0]![0]).not.toHaveProperty("altAddrs");

    releaseSave();
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "添加设备" })).toBeNull());
    expect(await a.getSavedPassword("10.0.0.77:21120")).toBeNull();
  });
});
