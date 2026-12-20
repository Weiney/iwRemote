import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ActiveHostSession, LanPeer } from "@iwr/protocol";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { isReconnectableCloseReason } from "../../src/viewer/reconnectPolicy";
import { cleanupApp, renderApp } from "./helpers";

afterEach(cleanupApp);

const LOCAL_FP = "0f1e2d3c4b5a6978";
const PEER_B_FP = "1122334455667788";
const PEER_C_FP = "8877665544332211";

function createGuardedMockAdapter(sessions: ActiveHostSession[]) {
  const base = createMockAdapter({ kind: "desktop", platform: "macos" });
  const openedViewers: unknown[] = [];
  const sessionListeners = new Set<(s: ActiveHostSession[]) => void>();
  let liveSessions = [...sessions];

  const lanPeers: LanPeer[] = [
    {
      fingerprint: PEER_B_FP,
      name: "Peer-B-Workstation",
      platform: "windows",
      port: 21120,
      addrs: ["192.0.2.20:21120"],
      lastSeen: Date.now(),
    },
    {
      fingerprint: LOCAL_FP,
      name: "Local-Self-Host",
      platform: "macos",
      port: 21120,
      addrs: ["192.0.2.10:21120"],
      lastSeen: Date.now(),
    },
    {
      fingerprint: PEER_C_FP,
      name: "Peer-C-Server",
      platform: "linux",
      port: 21120,
      addrs: ["192.0.2.30:21120"],
      lastSeen: Date.now(),
    },
  ];

  const adapter = {
    ...base,
    getClientIdentity: () => ({
      ...base.getClientIdentity(),
      hostFingerprint: LOCAL_FP,
    }),
    getHostListenStatus: async () => ({
      listening: true,
      port: 21120,
      fingerprint: LOCAL_FP,
      addrs: ["192.0.2.10:21120"],
    }),
    onHostListenStatus: () => () => {},
    listLanPeers: async () => lanPeers,
    onLanPeers: () => () => {},
    listRecents: async () => [],
    listAddressBook: async () => [],
    openViewer: vi.fn(async (params) => {
      openedViewers.push(params);
    }),
    host: {
      ...base.host!,
      listSessions: async () => liveSessions,
      onSessions: (cb: (s: ActiveHostSession[]) => void) => {
        sessionListeners.add(cb);
        return () => sessionListeners.delete(cb);
      },
    },
  };

  const pushSessions = (next: ActiveHostSession[]) => {
    liveSessions = next;
    for (const cb of sessionListeners) cb(next);
  };

  return { adapter, openedViewers, pushSessions };
}

describe("Layer 1 reciprocal-control & self-connection UI guard", () => {
  it("marks reciprocal controller and self peers with badges, disables desktop connect, and keeps File/Terminal enabled on DevicesPage", async () => {
    const { adapter } = createGuardedMockAdapter([
      {
        sessionId: "in-b-1",
        controller: {
          id: "b-client-id-0001",
          name: "Peer-B-Workstation",
          platform: "windows",
          hostFingerprint: PEER_B_FP,
        },
        remoteAddr: "192.0.2.20:51000",
        mode: "control",
        startedAt: Date.now() - 5_000,
        state: "connected",
      },
      {
        sessionId: "in-c-file",
        controller: {
          id: "c-client-id-0001",
          name: "Peer-C-Server",
          platform: "linux",
          hostFingerprint: PEER_C_FP,
        },
        remoteAddr: "192.0.2.30:51001",
        mode: "file",
        startedAt: Date.now() - 2_000,
        state: "connected",
      },
    ]);

    await renderApp(adapter, "#/devices");

    // Peer B (actively controlling this device in desktop mode) -> badge + desktop buttons disabled + file/terminal enabled
    const peerBRow = (await screen.findByText("Peer-B-Workstation")).closest("li")!;
    expect(within(peerBRow).getByText("正在控制本机")).toBeTruthy();
    expect((within(peerBRow).getByRole("button", { name: "连接" }) as HTMLButtonElement).disabled).toBe(true);
    expect((within(peerBRow).getByRole("button", { name: "以自适应虚拟屏连接" }) as HTMLButtonElement).disabled).toBe(true);
    const peerBFileBtn = within(peerBRow).getByRole("button", { name: "文件传输" }) as HTMLButtonElement;
    const peerBTermBtn = within(peerBRow).getByRole("button", { name: "终端" }) as HTMLButtonElement;
    expect(peerBFileBtn.disabled).toBe(false);
    expect(peerBTermBtn.disabled).toBe(false);

    // Self device -> "本机" badge + desktop disabled + file/terminal enabled
    const selfRow = screen.getByText("Local-Self-Host").closest("li")!;
    expect(within(selfRow).getByText("本机")).toBeTruthy();
    expect((within(selfRow).getByRole("button", { name: "连接" }) as HTMLButtonElement).disabled).toBe(true);
    expect((within(selfRow).getByRole("button", { name: "文件传输" }) as HTMLButtonElement).disabled).toBe(false);
    expect((within(selfRow).getByRole("button", { name: "终端" }) as HTMLButtonElement).disabled).toBe(false);

    // Peer C (only inbound file transfer, NOT desktop screen) -> no guard badge, Connect enabled!
    const peerCRow = screen.getByText("Peer-C-Server").closest("li")!;
    expect(within(peerCRow).queryByTestId("peer-guard-badge")).toBeNull();
    expect((within(peerCRow).getByRole("button", { name: "连接" }) as HTMLButtonElement).disabled).toBe(false);

    // Clicking File transfer on Peer B opens viewer with mode="file"
    await act(async () => {
      fireEvent.click(peerBFileBtn);
    });
    await waitFor(() => expect(adapter.openViewer).toHaveBeenCalledTimes(1));
    expect(adapter.openViewer).toHaveBeenCalledWith(
      expect.objectContaining({
        expectedFingerprint: PEER_B_FP,
        mode: "file",
      }),
    );
  });

  it("blocks manual desktop submit in ConnectCard via useConnect pre-check while allowing File mode and keeping terminal close reasons non-reconnectable", async () => {
    expect(isReconnectableCloseReason("reciprocal_control")).toBe(false);
    expect(isReconnectableCloseReason("self_connection")).toBe(false);

    const { adapter } = createGuardedMockAdapter([
      {
        sessionId: "in-b-view",
        controller: {
          id: "b-client-id-0002",
          name: "Peer-B-Workstation",
          platform: "windows",
          hostFingerprint: PEER_B_FP,
        },
        remoteAddr: "192.0.2.20:51002",
        mode: "view",
        startedAt: Date.now() - 3_000,
        state: "connected",
      },
    ]);

    await renderApp(adapter, "#/");

    await waitFor(() => expect(document.querySelector(".iwr-lan")).not.toBeNull());
    const lanSection = document.querySelector(".iwr-lan") as HTMLElement;
    const peerBRow = (await within(lanSection).findByText("Peer-B-Workstation")).closest("li")!;
    expect(within(peerBRow).getByText("正在控制本机")).toBeTruthy();
    const rowMainBtn = peerBRow.querySelector("button.iwr-list__main") as HTMLButtonElement;
    expect(rowMainBtn.disabled).toBe(true);
    const rowFileBtn = within(peerBRow).getByRole("button", { name: "文件传输" }) as HTMLButtonElement;
    expect(rowFileBtn.disabled).toBe(false);

    // Manual command bar submit targeting Peer B in default Control mode -> blocked with localized banner, openViewer NOT called
    const addrInput = screen.getByLabelText("目标地址");
    fireEvent.change(addrInput, { target: { value: "192.0.2.20:21120" } });
    const submitBtn = screen.getByRole("button", { name: "连接" });
    await act(async () => {
      fireEvent.click(submitBtn);
    });

    await waitFor(() => {
      expect(screen.getByRole("alert").textContent).toContain("正在控制本机");
    });
    expect(adapter.openViewer).not.toHaveBeenCalled();

    // Switching mode to File allows launching to Peer B cleanly!
    const modeSeg = document.querySelector(".iwr-connect__mode-seg") as HTMLElement;
    fireEvent.click(within(modeSeg).getByRole("button", { name: "文件传输" }));
    expect(rowMainBtn.disabled).toBe(false);
    await act(async () => {
      fireEvent.click(rowFileBtn);
    });
    await waitFor(() => expect(adapter.openViewer).toHaveBeenCalledTimes(1));
    expect(adapter.openViewer).toHaveBeenCalledWith(
      expect.objectContaining({
        expectedFingerprint: PEER_B_FP,
        mode: "file",
      }),
    );
  });
});
