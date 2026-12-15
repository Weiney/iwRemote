import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { LanPeer } from "@iwr/protocol";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";
import { cleanupApp, renderApp } from "./helpers";

afterEach(cleanupApp);

function makePeer(index: number): LanPeer {
  return {
    fingerprint: `f${index}e2d3c4b5a6978${index}`,
    name: `Host-${index}`,
    platform: "windows",
    port: 21120,
    addrs: [`192.168.1.${10 + index}:21120`],
    lastSeen: Date.now(),
  };
}

async function connectAndCollapse(
  user: ReturnType<typeof userEvent.setup>,
  hostName: string,
  peers: FakePeer[],
  expectedCount: number,
): Promise<FakePeer> {
  const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
  await user.click(within(lanSection).getByRole("button", { name: new RegExp(hostName) }));
  await waitFor(() => expect(peers).toHaveLength(expectedCount));
  const peer = peers[expectedCount - 1]!;
  act(() => void peer.connect({ name: hostName, fingerprint: peer.opts.target.expectedFingerprint }));
  await waitFor(() => {
    const activeSlot = screen
      .getByTestId("mobile-session-pool")
      .querySelector(".iwr-mobile-session-slot--active");
    expect(activeSlot).not.toBeNull();
    expect(within(activeSlot as HTMLElement).getByTestId("island-collapse-btn")).toBeInTheDocument();
  });
  const activeSlot = screen
    .getByTestId("mobile-session-pool")
    .querySelector(".iwr-mobile-session-slot--active") as HTMLElement;
  await user.click(within(activeSlot).getByTestId("island-collapse-btn"));
  await waitFor(() => expect(window.location.hash).toBe("#/"));
  return peer;
}

describe("mobile persistent session pool, mini-dock & multi-session switcher", () => {
  it("collapses live session to mini-dock across shell routes and resumes same peer", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({ kind: "mobile", canHost: false, lanPeers: [makePeer(1)] });
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const peerA = await connectAndCollapse(user, "Host-1", peers, 1);
    expect(peerA.closedWith).toBeNull();
    expect(await screen.findByTestId("mobile-session-mini-dock")).toBeInTheDocument();

    for (const hash of ["#/devices", "#/settings", "#/"]) {
      await act(async () => {
        window.location.hash = hash;
        window.dispatchEvent(new HashChangeEvent("hashchange"));
      });
      expect(screen.getByTestId("mobile-session-mini-dock")).toBeInTheDocument();
    }

    await user.click(screen.getByTestId("mobile-minidock-resume"));
    await waitFor(() => expect(window.location.hash).toBe(`#/view/${peerA.sessionId}`));
    expect(screen.getByTestId("mobile-session-pool")).toHaveClass("iwr-mobile-session-pool--active");
    expect(peers).toHaveLength(1);
    expect(peerA.closedWith).toBeNull();
  });

  it("keeps multiple hosts live concurrently, switches between them, and kills one independently", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({
      kind: "mobile",
      canHost: false,
      lanPeers: [makePeer(1), makePeer(2)],
    });
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const peerA = await connectAndCollapse(user, "Host-1", peers, 1);
    const peerB = await connectAndCollapse(user, "Host-2", peers, 2);

    expect(peerA.closedWith).toBeNull();
    expect(peerB.closedWith).toBeNull();
    expect(screen.getByTestId("mobile-minidock-expand")).toHaveTextContent("2 实例");

    await user.click(screen.getByTestId("mobile-minidock-expand"));
    const sheet = await screen.findByTestId("mobile-session-switcher-sheet");
    expect(within(sheet).getByTestId(`mobile-switcher-card-${peerA.sessionId}`)).toBeInTheDocument();
    expect(within(sheet).getByTestId(`mobile-switcher-card-${peerB.sessionId}`)).toBeInTheDocument();

    await user.click(within(sheet).getByTestId(`mobile-switcher-enter-${peerA.sessionId}`));
    await waitFor(() => expect(window.location.hash).toBe(`#/view/${peerA.sessionId}`));

    const activeSlot = screen
      .getByTestId("mobile-session-pool")
      .querySelector(".iwr-mobile-session-slot--active");
    expect(activeSlot).not.toBeNull();
    await user.click(within(activeSlot as HTMLElement).getByTestId("island-collapse-btn"));
    await waitFor(() => expect(window.location.hash).toBe("#/"));

    await user.click(screen.getByTestId("mobile-minidock-expand"));
    const sheet2 = await screen.findByTestId("mobile-session-switcher-sheet");
    await user.click(within(sheet2).getByTestId(`mobile-switcher-kill-${peerA.sessionId}`));

    await waitFor(() => expect(peerA.closedWith).not.toBeNull());
    expect(peerB.closedWith).toBeNull();
    expect(within(sheet2).queryByTestId(`mobile-switcher-card-${peerA.sessionId}`)).not.toBeInTheDocument();
    expect(within(sheet2).getByTestId(`mobile-switcher-card-${peerB.sessionId}`)).toBeInTheDocument();
  });

  it("resumes existing live session when tapping same host and mode in ConnectCard", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({ kind: "mobile", canHost: false, lanPeers: [makePeer(1)] });
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const peerA = await connectAndCollapse(user, "Host-1", peers, 1);
    expect(adapter.mock.viewerOpened).toHaveLength(1);
    const lanSection = screen.getByRole("region", { name: "局域网在线设备" });
    expect(within(lanSection).getByTestId(`mobile-live-badge-${peerA.sessionId}`)).toHaveTextContent("控制中");

    await user.click(within(lanSection).getByRole("button", { name: /Host-1/ }));
    await waitFor(() => expect(window.location.hash).toBe(`#/view/${peerA.sessionId}`));
    expect(adapter.mock.viewerOpened).toHaveLength(1);
    expect(peers).toHaveLength(1);
  });

  it("opens 4-instance capacity dialog on 5th host and replaces selected session", async () => {
    const user = userEvent.setup();
    const lanPeers = [makePeer(1), makePeer(2), makePeer(3), makePeer(4), makePeer(5)];
    const adapter = createMockAdapter({ kind: "mobile", canHost: false, lanPeers });
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const p1 = await connectAndCollapse(user, "Host-1", peers, 1);
    const p2 = await connectAndCollapse(user, "Host-2", peers, 2);
    const p3 = await connectAndCollapse(user, "Host-3", peers, 3);
    const p4 = await connectAndCollapse(user, "Host-4", peers, 4);

    const lanSection = screen.getByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: /Host-5/ }));
    const dialog = await screen.findByTestId("mobile-session-limit-dialog");
    expect(within(dialog).getByTestId(`mobile-limit-replace-${p1.sessionId}`)).toBeInTheDocument();

    await user.click(within(dialog).getByTestId(`mobile-limit-replace-${p1.sessionId}`));
    await waitFor(() => expect(p1.closedWith).not.toBeNull());
    await waitFor(() => expect(peers).toHaveLength(5));
    expect(adapter.mock.viewerOpened).toHaveLength(5);
    expect(p2.closedWith).toBeNull();
    expect(p3.closedWith).toBeNull();
    expect(p4.closedWith).toBeNull();
    expect(window.location.hash).toBe(`#/view/${peers[4]!.sessionId}`);
  });

  it("shows mode-accurate keepAlive copy without video thumb for terminal and single-pill resume on DevicesPage", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({ kind: "mobile", canHost: false, lanPeers: [makePeer(1)] });
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: "文件传输" }));
    await waitFor(() => expect(peers).toHaveLength(1));
    const filePeer = peers[0]!;
    act(() => void filePeer.connect({ name: "Host-1", fingerprint: filePeer.opts.target.expectedFingerprint }));
    const drawerCollapse = await screen.findByTestId("file-standalone-collapse-btn");
    await user.click(drawerCollapse);
    await waitFor(() => expect(window.location.hash).toBe("#/"));

    const miniDock = await screen.findByTestId("mobile-session-mini-dock");
    expect(miniDock.querySelector("img")).toBeNull();
    await user.click(screen.getByTestId("mobile-minidock-expand"));
    const sheet = await screen.findByTestId("mobile-session-switcher-sheet");
    const card = within(sheet).getByTestId(`mobile-switcher-card-${filePeer.sessionId}`);
    expect(card).toHaveTextContent("后台保活");
    expect(card).not.toHaveTextContent("视频待机");
    expect(card).not.toHaveTextContent("Display 1");
    expect(card.querySelector("img")).toBeNull();

    await user.keyboard("{Escape}");
    await act(async () => {
      window.location.hash = "#/devices";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    const devLan = await screen.findByRole("region", { name: "局域网在线" });
    expect(within(devLan).getByTestId(`mobile-device-resume-${filePeer.sessionId}`)).toHaveClass("iwr-m-connect-pill");
    expect(within(devLan).queryByRole("button", { name: "连接" })).not.toBeInTheDocument();
  });

  it("evicts zombie background ViewerPage slot immediately when peer closes", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({
      kind: "mobile",
      canHost: false,
      lanPeers: [makePeer(1), makePeer(2)],
    });
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const peerA = await connectAndCollapse(user, "Host-1", peers, 1);
    const peerB = await connectAndCollapse(user, "Host-2", peers, 2);
    expect(screen.getByTestId("mobile-session-pool").querySelectorAll(".iwr-mobile-session-slot")).toHaveLength(2);

    act(() => void peerA.close("host_closed"));
    await waitFor(() => {
      expect(screen.getByTestId("mobile-session-pool").querySelectorAll(".iwr-mobile-session-slot")).toHaveLength(1);
    });
    expect(peerB.closedWith).toBeNull();
    expect(screen.getByTestId("mobile-session-mini-dock")).toHaveTextContent("Host-2");
  });

  it("resumes live protected device and opens 4-session limit dialog before prompting local auth", async () => {
    const user = userEvent.setup();
    const lanPeers = [makePeer(1), makePeer(2), makePeer(3), makePeer(4), makePeer(5)];
    const adapter = createMockAdapter({ kind: "mobile", canHost: false, lanPeers });
    await adapter.updateSettings({ requireAuthForSavedPassword: true });
    await adapter.setSavedPassword(makePeer(1).fingerprint, "pw-1");
    await adapter.setSavedPassword(makePeer(5).fingerprint, "pw-5");
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const p1 = await connectAndCollapse(user, "Host-1", peers, 1);
    adapter.mock.localAuthCalls.length = 0;

    // Reconnecting an already-live protected device resumes without triggering Face ID
    const lanSection = screen.getByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: /Host-1/ }));
    await waitFor(() => expect(window.location.hash).toBe(`#/view/${p1.sessionId}`));
    expect(adapter.mock.localAuthCalls).toHaveLength(0);
    const activeSlot = screen
      .getByTestId("mobile-session-pool")
      .querySelector(".iwr-mobile-session-slot--active") as HTMLElement;
    await user.click(within(activeSlot).getByTestId("island-collapse-btn"));
    await waitFor(() => expect(window.location.hash).toBe("#/"));

    await connectAndCollapse(user, "Host-2", peers, 2);
    await connectAndCollapse(user, "Host-3", peers, 3);
    await connectAndCollapse(user, "Host-4", peers, 4);
    adapter.mock.localAuthCalls.length = 0;

    // 5th protected device opens capacity dialog BEFORE Face ID; canceling triggers 0 auth calls
    await user.click(within(screen.getByRole("region", { name: "局域网在线设备" })).getByRole("button", { name: /Host-5/ }));
    const dialog = await screen.findByTestId("mobile-session-limit-dialog");
    expect(adapter.mock.localAuthCalls).toHaveLength(0);

    await user.click(within(dialog).getByRole("button", { name: "取消" }));
    await waitFor(() => expect(screen.queryByTestId("mobile-session-limit-dialog")).not.toBeInTheDocument());
    expect(adapter.mock.localAuthCalls).toHaveLength(0);
    expect(peers).toHaveLength(4);
  });

  it("handles mobile deep links while viewing by collapsing to Home, pre-filling ConnectCard, and confirming or deduping", async () => {
    const user = userEvent.setup();
    const adapter = createMockAdapter({
      kind: "mobile",
      canHost: false,
      lanPeers: [makePeer(1)],
    });
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: /Host-1/ }));
    await waitFor(() => expect(peers).toHaveLength(1));
    const peerA = peers[0]!;
    act(() => void peerA.connect({ name: "Host-1", fingerprint: makePeer(1).fingerprint }));
    await waitFor(() => expect(window.location.hash).toBe(`#/view/${peerA.sessionId}`));

    // Deep link to Host-2 while viewing Host-1 collapses Host-1 into the pool and pre-fills ConnectCard without auto-connecting
    act(() => {
      adapter.mock.pushDeepLink({
        addr: "192.168.1.99:21120",
        fingerprint: "99e2d3c4b5a69788",
        mode: "control",
      });
    });
    await waitFor(() => expect(window.location.hash).toBe("#/"));
    expect(peerA.closedWith).toBeNull();
    expect(peers).toHaveLength(1);
    expect(await screen.findByText(/已识别直连配置/)).toBeInTheDocument();
    expect(screen.getByTestId("mobile-session-mini-dock")).toBeInTheDocument();
    expect(screen.getByLabelText("目标地址")).toHaveValue("192.168.1.99:21120");

    // Confirming ConnectCard opens Host-2 in the pool
    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(() => expect(peers).toHaveLength(2));
    const peerB = peers[1]!;
    act(() => void peerB.connect({ name: "Host-2", fingerprint: "99e2d3c4b5a69788" }));
    await waitFor(() => expect(window.location.hash).toBe(`#/view/${peerB.sessionId}`));

    // Deep link back to Host-1 collapses Host-2, pre-fills Host-1, and confirming resumes Host-1 in 0ms without a 3rd peer
    act(() => {
      adapter.mock.pushDeepLink({
        addr: makePeer(1).addrs[0]!,
        fingerprint: makePeer(1).fingerprint,
        mode: "control",
      });
    });
    await waitFor(() => expect(window.location.hash).toBe("#/"));
    expect(peerB.closedWith).toBeNull();
    expect(await screen.findByText(/已识别直连配置/)).toBeInTheDocument();
    expect(screen.getByLabelText("目标地址")).toHaveValue(makePeer(1).addrs[0]!);

    await user.click(screen.getByRole("button", { name: "连接" }));
    await waitFor(() => expect(window.location.hash).toBe(`#/view/${peerA.sessionId}`));
    expect(peers).toHaveLength(2);
    expect(adapter.mock.viewerOpened).toHaveLength(2);
  });

  it("populates left radial menu with offline/LAN quick-connect devices excluding active sessions and connects with saved password", async () => {
    const user = userEvent.setup();
    const peer1 = makePeer(1);
    const peer2 = makePeer(2);
    const adapter = createMockAdapter({
      kind: "mobile",
      canHost: false,
      lanPeers: [peer1, peer2],
    });
    await adapter.setSavedPassword(peer2.fingerprint, "secret-peer-2");
    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/", { peerFactory: factory });

    const lanSection = await screen.findByRole("region", { name: "局域网在线设备" });
    await user.click(within(lanSection).getByRole("button", { name: /Host-1/ }));
    await waitFor(() => expect(peers).toHaveLength(1));
    const peerA = peers[0];
    if (!peerA) throw new Error("expected peerA");
    act(() => void peerA.connect({ name: "Host-1", fingerprint: peer1.fingerprint }));

    const activeSlot = await waitFor(() => {
      const el = screen.getByTestId("mobile-session-pool").querySelector(".iwr-mobile-session-slot--active");
      expect(el).not.toBeNull();
      return el as HTMLElement;
    });
    const wbDialog = await screen.findByRole("dialog", { name: "应用控制台" });
    await user.click(within(wbDialog).getByRole("button", { name: "关闭弹窗" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "应用控制台" })).not.toBeInTheDocument());

    const island = within(activeSlot).getByTestId("mobile-dynamic-island");
    await user.click(within(island).getByRole("button", { name: "收起状态胶囊" }));
    const pebble = within(island).getByRole("button", { name: "展开状态胶囊" });

    vi.useFakeTimers();
    try {
      fireEvent.pointerDown(pebble, { pointerId: 11, clientX: 39, clientY: 815 });
      await act(async () => { await vi.advanceTimersByTimeAsync(350); });
      fireEvent.pointerUp(pebble, { pointerId: 11, clientX: 39, clientY: 815 });
    } finally {
      vi.useRealTimers();
    }

    const leftMenu = within(activeSlot).getByTestId("mobile-radial-menu-left");
    expect(within(leftMenu).queryByTestId(`mobile-radial-item-device-fp:${peer1.fingerprint}`)).not.toBeInTheDocument();
    const peer2Btn = within(leftMenu).getByTestId(`mobile-radial-item-device-fp:${peer2.fingerprint}`);
    fireEvent.click(peer2Btn);

    await waitFor(() => expect(peers).toHaveLength(2));
    expect(peers[1]?.opts.target.expectedFingerprint).toBe(peer2.fingerprint);
    expect(peers[1]?.opts.password).toBe("secret-peer-2");
  });
});
