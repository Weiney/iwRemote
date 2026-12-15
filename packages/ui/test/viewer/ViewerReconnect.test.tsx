import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { CloseReasons, type ViewerParams } from "@iwr/protocol";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { useViewerSession } from "../../src/viewer/useViewerSession";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { LanguageContext } from "../../src/shared/i18n";
import { ClosedOverlay } from "../../src/viewer/ViewerOverlays";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";

const TARGET_ADDR = "192.168.1.88:21120";
const TARGET_FP = "f1e2d3c4b5a69788";

function params(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s1",
    addr: TARGET_ADDR,
    altAddrs: ["100.64.0.88:21120"],
    expectedFingerprint: TARGET_FP,
    targetName: "Office-PC",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve();
  }
}

async function renderReconnectViewer(opts: { params?: ViewerParams; adapter?: MockAdapter } = {}) {
  const adapter = opts.adapter ?? createMockAdapter();
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? params());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s1" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await act(async () => {
    await flushMicrotasks();
  });
  return { adapter, peers, ...utils };
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("ViewerPage auto-reconnect, resumeToken & lifecycle triggers", () => {
  it("enters reconnecting on peer_gone after connected, uses resumeToken + fallback password, and re-applies session params on success", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter();
    await adapter.updateSettings({ quality: { preset: "hd", codec: "jpeg" } });
    const { peers } = await renderReconnectViewer({
      adapter,
      params: params({
        password: "secret",
        virtualDisplay: "phone",
        privacy: true,
      }),
    });

    const p1 = peers[0]!;
    const resumeTok = "a".repeat(64);
    act(() => {
      p1.connect();
      p1.emit("resume-token", resumeTok, TARGET_FP);
    });
    expect(p1.virtualDisplayRequests).toHaveLength(1);
    expect(p1.privacyCurtainCalls).toEqual([true]);

    // Network drop -> enters reconnecting banner (NOT ClosedOverlay)
    act(() => {
      p1.close(CloseReasons.peerGone);
    });
    expect(screen.getByText("网络波动，正在重新连接…")).toBeInTheDocument();
    expect(screen.queryByText("连接已结束")).toBeNull();
    expect(peers).toHaveLength(1);

    // 500ms backoff -> creates attempt peer with resumeToken, pinned fingerprint, and password
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(peers).toHaveLength(2);
    const p2 = peers[1]!;
    expect(p2.opts.resumeToken).toBe(resumeTok);
    expect(p2.opts.target.expectedFingerprint).toBe(TARGET_FP);
    expect(p2.opts.target.altAddrs).toEqual(["100.64.0.88:21120"]);
    expect(p2.opts.password).toBe("secret");

    // Simulate resume rejected before network drops again -> resumeToken cleared on next attempt
    act(() => {
      p2.emit("resume-rejected");
      p2.close(CloseReasons.timeout);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(peers).toHaveLength(3);
    const p3 = peers[2]!;
    expect(p3.opts.resumeToken).toBeUndefined();
    expect(p3.opts.password).toBe("secret");

    // Attempt 3 succeeds -> banner clears and session params (quality, virtual display, privacy) re-apply
    act(() => {
      p3.connect();
    });
    expect(screen.queryByText("网络波动，正在重新连接…")).toBeNull();
    expect(p3.virtualDisplayRequests).toHaveLength(1);
    expect(p3.privacyCurtainCalls).toEqual([true]);
    expect(p3.qualities.at(-1)).toMatchObject({ preset: "hd", codec: "jpeg" });
  });

  it("triggers immediate retry on visibilitychange, online, and Capacitor onAppResume, and supports user hangup during reconnect", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter();
    const { peers } = await renderReconnectViewer({ adapter });
    const p1 = peers[0]!;
    act(() => {
      p1.connect();
      p1.close(CloseReasons.timeout);
    });
    expect(screen.getByText("网络波动，正在重新连接…")).toBeInTheDocument();

    // Online event skips 500ms backoff immediately
    act(() => {
      window.dispatchEvent(new Event("online"));
    });
    expect(peers).toHaveLength(2);

    // Attempt 2 drops -> 1000ms backoff; advance past 800ms coalesce window (still < 1000ms backoff),
    // then visibilitychange -> visible skips remaining backoff immediately
    act(() => {
      peers[1]!.close(CloseReasons.peerGone);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(850);
    });
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => "visible",
    });
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    expect(peers).toHaveLength(3);

    // Attempt 3 drops -> 2000ms backoff; advance past 800ms coalesce window (still < 2000ms backoff),
    // then adapter.mock.triggerAppResume() skips remaining backoff immediately
    act(() => {
      peers[2]!.close(CloseReasons.peerGone);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(850);
    });
    act(() => {
      adapter.mock.triggerAppResume();
    });
    expect(peers).toHaveLength(4);

    // User clicks Disconnect during reconnect -> cancels reconnect and closes viewer
    fireEvent.click(screen.getByRole("button", { name: "断开" }));
    expect(adapter.mock.closeViewerCalls).toBe(1);
    expect(peers[3]!.closedWith).toBe("user_hangup");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    expect(peers).toHaveLength(4);
  });

  it("never auto-reconnects after user hangup, host_disconnect, auth rejection, or protocol_error", async () => {
    vi.useFakeTimers();
    for (const reason of [
      CloseReasons.hostDisconnect,
      CloseReasons.rejected,
      CloseReasons.protocolError,
    ]) {
      const { peers } = await renderReconnectViewer();
      const p1 = peers[0]!;
      act(() => {
        p1.connect();
        p1.close(reason);
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5_000);
      });
      expect(peers).toHaveLength(1);
      expect(screen.getByText("连接已结束")).toBeInTheDocument();
      cleanup();
    }
  });

  it("pauses the 60s reconnect deadline during interactive auth-required / awaiting-approval and recovers on connect", async () => {
    vi.useFakeTimers();
    const { peers } = await renderReconnectViewer();
    const p1 = peers[0]!;
    act(() => {
      p1.connect();
      p1.close(CloseReasons.peerGone);
    });

    // 500ms -> attempt 1
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(peers).toHaveLength(2);
    const p2 = peers[1]!;

    // Reconnect attempt enters auth-required -> user takes 90s -> session stays alive (not killed at 60s)
    act(() => {
      p2.emit("auth-required", {
        reason: "initial",
        methods: ["password", "approve"],
        host: { fingerprint: TARGET_FP, name: "Office-PC", platform: "windows" },
      });
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(90_000);
    });
    expect(screen.queryByText("连接已结束")).toBeNull();
    expect(screen.getByLabelText("密码")).toBeInTheDocument();

    // User switches to awaiting-approval and waits another 40s -> still alive
    fireEvent.click(screen.getByRole("button", { name: "请求对方同意" }));
    act(() => {
      p2.setState("awaiting-approval");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(40_000);
    });
    expect(screen.queryByText("连接已结束")).toBeNull();

    // Socket drops before connected -> re-arms remaining budget and spawns attempt 3
    act(() => {
      p2.close(CloseReasons.peerGone);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    expect(peers).toHaveLength(3);
    act(() => {
      peers[2]!.connect();
    });
    expect(screen.queryByText("网络波动，正在重新连接…")).toBeNull();
  });

  it("closes in-flight reconnect attemptPeer on manual reconnect and removes recent entries sequentially on fingerprint_mismatch", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter();
    const removeOrder: string[] = [];
    let releaseFirst!: () => void;
    const origRemoveRecent = adapter.removeRecent.bind(adapter);
    vi.spyOn(adapter, "removeRecent").mockImplementation(async (addr) => {
      removeOrder.push(`start:${addr}`);
      if (removeOrder.length === 1) {
        await new Promise<void>((resolve) => {
          releaseFirst = resolve;
        });
      }
      await origRemoveRecent(addr);
      removeOrder.push(`end:${addr}`);
    });

    const { peers } = await renderReconnectViewer({ adapter });
    const p1 = peers[0]!;
    act(() => {
      p1.connect();
      p1.close(CloseReasons.peerGone);
    });

    // Spawn attemptPeer p2
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(peers).toHaveLength(2);
    const p2 = peers[1]!;

    // Trigger manual retry/reconnect via ClosedOverlay after giving up? Or test reconnect via auth-failed / retry:
    // Simulate p2 emitting auth-required, then user clicks retry or reconnect via p2 closing with fingerprint_mismatch
    // First test sequential removeRecent on fingerprint_mismatch when connectedAddr differs from params.addr:
    Object.defineProperty(p2, "connectedAddr", {
      value: "100.64.0.88:21120",
      configurable: true,
    });
    act(() => {
      p2.close("fingerprint_mismatch");
    });
    await act(async () => {
      await flushMicrotasks();
    });
    expect(removeOrder).toEqual([`start:${TARGET_ADDR}`]);
    releaseFirst();
    await act(async () => {
      await flushMicrotasks();
    });
    expect(removeOrder).toEqual([
      `start:${TARGET_ADDR}`,
      `end:${TARGET_ADDR}`,
      "start:100.64.0.88:21120",
      "end:100.64.0.88:21120",
    ]);

    // Now test reconnect() while an attemptPeer is genuinely open & in-flight:
    const adapter2 = createMockAdapter();
    const { factory: factory2, peers: peers2 } = createFakePeerFactory();
    await adapter2.openViewer(params());
    const { result } = renderHook(() => useViewerSession("s1"), {
      wrapper: ({ children }) => (
        <AdapterContext.Provider value={adapter2}>
          <PeerFactoryContext.Provider value={factory2}>{children}</PeerFactoryContext.Provider>
        </AdapterContext.Provider>
      ),
    });
    await act(async () => {
      await flushMicrotasks();
    });

    const firstPeer = peers2[0]!;
    act(() => {
      firstPeer.connect();
      firstPeer.close(CloseReasons.peerGone);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(500);
    });
    expect(peers2).toHaveLength(2);
    const inFlightAttempt = peers2[1]!;
    expect(inFlightAttempt.closedWith).toBeNull();

    await act(async () => {
      await result.current.reconnect();
      await flushMicrotasks();
    });
    expect(peers2).toHaveLength(3);
    expect(inFlightAttempt.closedWith).toBe("user_hangup");
  });

  it("transitions immediately to closed with zero auto-reconnects on session_preempted (including on app resume)", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter();
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(params());
    const { result } = renderHook(() => useViewerSession("s1"), {
      wrapper: ({ children }) => (
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>{children}</PeerFactoryContext.Provider>
        </AdapterContext.Provider>
      ),
    });
    await act(async () => {
      await flushMicrotasks();
    });

    const p1 = peers[0]!;
    act(() => {
      p1.connect();
    });
    expect(result.current.peerState).toBe("connected");

    act(() => {
      p1.close(CloseReasons.sessionPreempted);
    });
    expect(result.current.peerState).toBe("closed");
    expect(result.current.closedReason).toBe(CloseReasons.sessionPreempted);
    expect(peers).toHaveLength(1);

    // Neither backoff timers nor mobile/web resume triggers may start a reconnect loop.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(15_000);
    });
    act(() => {
      window.dispatchEvent(new Event("online"));
      Object.defineProperty(document, "visibilityState", {
        configurable: true,
        get: () => "visible",
      });
      document.dispatchEvent(new Event("visibilitychange"));
      adapter.mock.triggerAppResume();
    });
    await act(async () => {
      await flushMicrotasks();
    });
    expect(peers).toHaveLength(1);
    expect(result.current.peerState).toBe("closed");
    expect(result.current.closedReason).toBe(CloseReasons.sessionPreempted);
  });

  it("renders session_preempted in zh-CN and en with calm paused Blinky mood and a working manual Reconnect button", async () => {
    vi.useFakeTimers();
    const { peers, adapter } = await renderReconnectViewer();
    const p1 = peers[0]!;
    act(() => {
      p1.connect();
      p1.close(CloseReasons.sessionPreempted);
    });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
    });
    expect(peers).toHaveLength(1);

    expect(screen.getByText("连接已结束")).toBeInTheDocument();
    expect(screen.getByText("控制权已被另一台设备接管")).toBeInTheDocument();
    expect(screen.getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "paused");
    expect(screen.queryByRole("alert")).toBeNull();

    // Clicking manual Reconnect creates a new peer attempt
    fireEvent.click(screen.getByRole("button", { name: "重新连接" }));
    await act(async () => {
      await flushMicrotasks();
    });
    expect(peers).toHaveLength(2);
    expect(adapter.mock.closeViewerCalls).toBe(0);

    // English ClosedOverlay check
    const onReconnect = vi.fn();
    cleanup();
    render(
      <LanguageContext.Provider value="en">
        <ClosedOverlay
          closedReason={CloseReasons.sessionPreempted}
          authFail={null}
          reconnectError={null}
          onReconnect={onReconnect}
          onClose={() => {}}
        />
      </LanguageContext.Provider>,
    );
    expect(screen.getByText("Session ended")).toBeInTheDocument();
    expect(screen.getByText("Control was taken over by another device")).toBeInTheDocument();
    expect(screen.getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "paused");
    expect(screen.queryByRole("alert")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Reconnect" }));
    expect(onReconnect).toHaveBeenCalledTimes(1);
  });

  it("carries resumeToken and verified pinned fingerprint on manual/retry reconnect after peer closes", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter();
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(params({ expectedFingerprint: undefined, password: "secret" }));
    const { result } = renderHook(() => useViewerSession("s1"), {
      wrapper: ({ children }) => (
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>{children}</PeerFactoryContext.Provider>
        </AdapterContext.Provider>
      ),
    });
    await act(async () => {
      await flushMicrotasks();
    });

    const p1 = peers[0]!;
    const resumeTok = "b".repeat(64);
    act(() => {
      p1.connect();
      p1.emit("resume-token", resumeTok, TARGET_FP);
    });
    expect(p1.opts.resumeToken).toBeUndefined();

    // Connection drops and reconnect budget expires -> peerState becomes "closed"
    act(() => {
      p1.close(CloseReasons.timeout);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(result.current.peerState).toBe("closed");

    // Retry/reconnect from closed state must carry the existing resumeToken and verified fingerprint
    await act(async () => {
      await result.current.reconnect();
      await flushMicrotasks();
    });
    expect(peers.length).toBeGreaterThanOrEqual(2);
    const retryPeer = peers.at(-1)!;
    expect(retryPeer.opts.resumeToken).toBe(resumeTok);
    expect(retryPeer.opts.target.expectedFingerprint).toBe(TARGET_FP);
  });

  it("coalesces simultaneous visibilitychange, appResume, and online triggers into a single resume attempt", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(params({ password: "secret" }));
    renderHook(() => useViewerSession("s1"), {
      wrapper: ({ children }) => (
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>{children}</PeerFactoryContext.Provider>
        </AdapterContext.Provider>
      ),
    });
    await act(async () => {
      await flushMicrotasks();
    });

    const p1 = peers[0]!;
    const resumeTok = "c".repeat(64);
    act(() => {
      p1.connect();
      p1.emit("resume-token", resumeTok, TARGET_FP);
      p1.close(CloseReasons.peerGone);
    });
    expect(peers).toHaveLength(1);

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => "visible",
    });
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50);
    });
    act(() => {
      adapter.mock.triggerAppResume();
      window.dispatchEvent(new Event("online"));
    });

    // Exactly one attempt created, carrying the resume token, and not aborted
    expect(peers).toHaveLength(2);
    expect(peers[1]!.opts.resumeToken).toBe(resumeTok);
    expect(peers[1]!.closedWith).toBeNull();
  });

  it("never force-aborts an in-flight attempt in auth stage on a second lifecycle trigger, while still aborting pre-handshake stuck attempts", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(params({ password: "secret" }));
    renderHook(() => useViewerSession("s1"), {
      wrapper: ({ children }) => (
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>{children}</PeerFactoryContext.Provider>
        </AdapterContext.Provider>
      ),
    });
    await act(async () => {
      await flushMicrotasks();
    });

    const p1 = peers[0]!;
    const resumeTok = "d".repeat(64);
    act(() => {
      p1.connect();
      p1.emit("resume-token", resumeTok, TARGET_FP);
      p1.close(CloseReasons.peerGone);
    });

    // Trigger 1 launches p2 (FakePeer.start() enters "authenticating" -> auth in flight)
    act(() => {
      adapter.mock.triggerAppResume();
    });
    expect(peers).toHaveLength(2);
    const p2 = peers[1]!;
    expect(p2.state).toBe("authenticating");
    expect(p2.opts.resumeToken).toBe(resumeTok);

    // Past coalescing window, a second lifecycle trigger MUST NOT abort p2 while in auth stage
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    act(() => {
      window.dispatchEvent(new Event("online"));
    });
    expect(peers).toHaveLength(2);
    expect(p2.closedWith).toBeNull();

    // Contrast: if an attempt is stuck pre-handshake ("connecting", socket not open), a later trigger CAN abort & retry
    act(() => {
      p2.setState("connecting");
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
    });
    act(() => {
      adapter.mock.triggerAppResume();
    });
    expect(peers).toHaveLength(3);
    expect(p2.closedWith).toBe(CloseReasons.userHangup);
    expect(peers[2]!.opts.resumeToken).toBe(resumeTok);
  });

  it("never reuses a resumeToken after explicit hangup", async () => {
    const adapter = createMockAdapter();
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(params({ password: "secret" }));
    const { result } = renderHook(() => useViewerSession("s1"), {
      wrapper: ({ children }) => (
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>{children}</PeerFactoryContext.Provider>
        </AdapterContext.Provider>
      ),
    });
    await act(async () => {
      await flushMicrotasks();
    });

    const p1 = peers[0]!;
    const resumeTok = "e".repeat(64);
    act(() => {
      p1.connect();
      p1.emit("resume-token", resumeTok, TARGET_FP);
    });

    act(() => {
      result.current.hangup();
    });
    expect(p1.closedWith).toBe(CloseReasons.userHangup);

    // Even if reconnect() is called afterwards, the hung-up session's token must not be reused
    await act(async () => {
      await result.current.reconnect();
      await flushMicrotasks();
    });
    expect(peers).toHaveLength(2);
    expect(peers[1]!.opts.resumeToken).toBeUndefined();
  });
});
