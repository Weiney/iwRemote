import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { CloseReasons, type ViewerParams } from "@iwr/protocol";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { ViewerPage } from "../../src/viewer/ViewerPage";

const TARGET_FP = "f1e2d3c4b5a69788";

function makeParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-esc",
    addr: "192.168.1.88:21120",
    expectedFingerprint: TARGET_FP,
    targetName: "Office-Mac",
    targetPlatform: "macos",
    mode: "control",
    ...patch,
  };
}

async function renderConnected(opts: { adapter?: MockAdapter; params?: ViewerParams } = {}) {
  const adapter = opts.adapter ?? createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? makeParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-esc" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0];
  if (!peer) throw new Error("Expected peer");
  act(() => void peer.connect());
  return { adapter, peer, peers, ...utils };
}

afterEach(() => {
  cleanup();
  delete window.__IWR_IOS_KB_STATE__;
  document.documentElement.style.removeProperty("--iwr-kb-inset");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("Mobile Viewer escape hatch & lock-screen keyboard isolation", () => {
  it("always renders disconnect on RemoteLockOverlay in control mode, blurs password on hide-keyboard and backdrop", async () => {
    const { adapter, peer } = await renderConnected();
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    const overlay = await screen.findByTestId("remote-lock-overlay");
    const pwInput = screen.getByLabelText("系统解锁密码");
    fireEvent.focus(pwInput);

    const hideKbBtn = await screen.findByTestId("remote-lock-hide-keyboard");
    expect(hideKbBtn).toHaveTextContent("收起键盘");
    const blurSpy = vi.spyOn(pwInput, "blur");

    fireEvent.click(hideKbBtn);
    expect(blurSpy).toHaveBeenCalled();

    fireEvent.focus(pwInput);
    fireEvent.pointerDown(overlay);
    expect(blurSpy).toHaveBeenCalledTimes(2);

    const disconnectBtn = screen.getByTestId("remote-lock-disconnect");
    expect(disconnectBtn).toHaveTextContent("断开");
    fireEvent.click(disconnectBtn);
    expect(peer.closedWith).toBe("user_hangup");
    expect(adapter.mock.closeViewerCalls).toBe(1);
  });

  it("keeps keysink inert on mobile wake-direct, blurs stray input on stage tap, and lifts dock above orphan keyboard", async () => {
    const { container, peer } = await renderConnected();
    const keysink = container.querySelector<HTMLInputElement>(".iwr-keysink");
    if (!keysink) throw new Error("Expected keysink input");
    expect(keysink).toHaveAttribute("inputmode", "none");
    expect(keysink).toHaveAttribute("readonly");

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    const wakeDirect = await screen.findByTestId("remote-lock-wake-direct");
    fireEvent.click(wakeDirect);
    expect(document.activeElement).not.toBe(keysink);
    expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument();

    // Stray focus on an input while SoftKeyboardBar is closed blurs on VideoStage touchstart
    const strayInput = document.createElement("input");
    document.body.appendChild(strayInput);
    strayInput.focus();
    expect(document.activeElement).toBe(strayInput);

    const stage = screen.getByTestId("viewer-stage");
    fireEvent.touchStart(stage, {
      touches: [{ identifier: 0, clientX: 120, clientY: 200 }],
      changedTouches: [{ identifier: 0, clientX: 120, clientY: 200 }],
    });
    expect(document.activeElement).not.toBe(strayInput);
    strayInput.remove();

    // Orphan native iOS keyboard (keyboardOpen === false) lifts island and dock above inset
    act(() => {
      window.__IWR_IOS_KB_STATE__ = { insetBottom: 320, visible: true, durationMs: 250 };
      window.dispatchEvent(new Event("iwr:keyboard-frame"));
    });
    const island = screen.getByTestId("mobile-dynamic-island");
    const dockBar = screen.getByTestId("mobile-dock-bar");
    expect(island.style.bottom).toContain("320px");
    expect(dockBar.style.bottom).toContain("320px");
  });

  it("defers initial configureVirtualDisplay while remoteLocked is true and runs it once unlocked", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(makeParams({ virtualDisplay: "auto" }));
    render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-esc" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );
    await waitFor(() => expect(peers.length).toBeGreaterThan(0));
    const peer = peers[0];
    if (!peer) throw new Error("Expected peer");

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
      peer.connect();
    });
    expect(peer.virtualDisplayRequests).toHaveLength(0);

    act(() => {
      peer.emit("screen-lock-changed", { locked: false, canUnlock: true });
    });
    await waitFor(() => expect(peer.virtualDisplayRequests).toHaveLength(1));
    expect(peer.virtualDisplayRequests[0]).toMatchObject({ action: "ensure", preset: "auto" });
  });

  it("unblocks deferred initial configureVirtualDisplay when the user minimizes the lock card to pill mode", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(makeParams({ virtualDisplay: "auto" }));
    render(
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-esc" />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>,
    );
    await waitFor(() => expect(peers.length).toBeGreaterThan(0));
    const peer = peers[0];
    if (!peer) throw new Error("Expected peer");

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
      peer.connect();
    });
    expect(peer.virtualDisplayRequests).toHaveLength(0);

    const minBtn = document.querySelector(".iwr-lock-card__min");
    if (!(minBtn instanceof HTMLElement)) throw new Error("Expected .iwr-lock-card__min");
    fireEvent.click(minBtn);
    await waitFor(() => expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument());
    await waitFor(() => expect(peer.virtualDisplayRequests).toHaveLength(1));
    expect(peer.virtualDisplayRequests[0]).toMatchObject({ action: "ensure", preset: "auto" });
  });

  it("renders viewer-reconnecting-disconnect in reconnecting state and disconnects immediately on tap", async () => {
    const { adapter, peer, peers } = await renderConnected();
    vi.useFakeTimers();
    act(() => {
      peer.close(CloseReasons.peerGone);
    });

    const banner = screen.getByTestId("viewer-reconnecting-banner");
    expect(banner).toHaveTextContent("网络波动，正在重新连接…");
    const disconnectBtn = screen.getByTestId("viewer-reconnecting-disconnect");
    fireEvent.click(disconnectBtn);

    expect(adapter.mock.closeViewerCalls).toBe(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(peers).toHaveLength(1);
  });
});
