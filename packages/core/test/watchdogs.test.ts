import { afterEach, describe, expect, it, vi } from "vitest";
import { CHAN_CONTROL, CloseReasons, fileSourceFromBytes, randomBytes } from "@iwr/protocol";
import { createControllerPeer } from "../src/index.js";
import { TEST_PASSWORD, createMockDirectHost, waitFor } from "./direct-host-harness.js";

const cleanups: Array<() => void> = [];
afterEach(() => {
  while (cleanups.length > 0) {
    const fn = cleanups.pop();
    if (fn) fn();
  }
  vi.useRealTimers();
});

describe("DirectControllerPeer watchdogs, liveness probe, and rejection/bounds safety", () => {
  it("closes with timeout after 12s without pong even while inbound video frames keep lastRxAt fresh", async () => {
    const host = createMockDirectHost({
      ignorePing: true,
      methods: ["approve"],
      approve: async () => true,
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const closedReasons: string[] = [];
    peer.on("auth-required", () => peer.requestApproval());
    peer.on("closed", (r) => closedReasons.push(r));

    vi.useFakeTimers();
    peer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(peer.state).toBe("connected");

    // Host continues pushing video frames every 1s (lastRxAt stays < 1s old),
    // but control uplink/pongs are blackholed.
    for (let seq = 1; seq <= 11; seq++) {
      host.sendVideoFrame(seq, 1280, 720, new Uint8Array([0xff, 0xd8, 0xff, 0xd9]));
      await vi.advanceTimersByTimeAsync(1_000);
    }
    expect(peer.state).toBe("connected");
    expect(closedReasons).toEqual([]);

    host.sendVideoFrame(12, 1280, 720, new Uint8Array([0xff, 0xd8, 0xff, 0xd9]));
    await vi.advanceTimersByTimeAsync(2_000);
    expect(peer.state).toBe("closed");
    expect(closedReasons).toEqual([CloseReasons.timeout]);
  });

  it("probeAlive() detects zombie sockets on timeout, stays connected when pong arrives, and fast-fails CLOSED sockets", async () => {
    const silentHost = createMockDirectHost({
      ignorePing: true,
      methods: ["approve"],
      approve: async () => true,
    });
    const zombiePeer = createControllerPeer({
      target: { addr: silentHost.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      WebSocketImpl: silentHost.WebSocketImpl,
    });
    cleanups.push(() => zombiePeer.close());
    const zombieClosed: string[] = [];
    zombiePeer.on("auth-required", () => zombiePeer.requestApproval());
    zombiePeer.on("closed", (r) => zombieClosed.push(r));

    vi.useFakeTimers();
    zombiePeer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(zombiePeer.state).toBe("connected");

    zombiePeer.probeAlive?.(500);
    await vi.advanceTimersByTimeAsync(400);
    expect(zombiePeer.state).toBe("connected");
    await vi.advanceTimersByTimeAsync(200);
    expect(zombiePeer.state).toBe("closed");
    expect(zombieClosed).toEqual([CloseReasons.timeout]);

    // Healthy peer responds with pong -> stays connected after probeAlive timeout elapses
    const healthyHost = createMockDirectHost({
      methods: ["approve"],
      approve: async () => true,
    });
    const healthyPeer = createControllerPeer({
      target: { addr: healthyHost.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      WebSocketImpl: healthyHost.WebSocketImpl,
    });
    cleanups.push(() => healthyPeer.close());
    healthyPeer.on("auth-required", () => healthyPeer.requestApproval());
    healthyPeer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(healthyPeer.state).toBe("connected");

    healthyPeer.probeAlive?.(500);
    await vi.advanceTimersByTimeAsync(700);
    expect(healthyPeer.state).toBe("connected");

    // Socket already in CLOSED state -> probeAlive fast-fails with peer_gone immediately
    type ForcedStateSocket = { setForcedReadyState: (state: number | null) => void };
    let activeWs: ForcedStateSocket | null = null;
    const BaseWs = healthyHost.WebSocketImpl;
    const SpyWs = class extends BaseWs {
      private forcedState: number | null = null;
      private realState = 0;
      constructor(url: string) {
        super(url);
        Object.defineProperty(this, "readyState", {
          configurable: true,
          get: () => this.forcedState ?? this.realState,
          set: (v: number) => {
            this.realState = v;
          },
        });
        activeWs = this;
      }
      setForcedReadyState(state: number | null) {
        this.forcedState = state;
      }
    };
    const deadSockPeer = createControllerPeer({
      target: { addr: healthyHost.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      WebSocketImpl: SpyWs,
    });
    cleanups.push(() => deadSockPeer.close());
    const deadClosed: string[] = [];
    deadSockPeer.on("auth-required", () => deadSockPeer.requestApproval());
    deadSockPeer.on("closed", (r) => deadClosed.push(r));
    deadSockPeer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(deadSockPeer.state).toBe("connected");

    expect(activeWs).not.toBeNull();
    if (activeWs) (activeWs as ForcedStateSocket).setForcedReadyState(3);
    deadSockPeer.probeAlive?.(3_500);
    expect(deadSockPeer.state).toBe("closed");
    expect(deadClosed).toEqual([CloseReasons.peerGone]);
  });

  it("fast-fails submitPassword() with peer_gone immediately when ws.readyState is CLOSED instead of hanging 15s", async () => {
    const host = createMockDirectHost();
    type ForcedStateSocket = { setForcedReadyState: (state: number | null) => void };
    let capturedWs: ForcedStateSocket | null = null;
    const BaseWs = host.WebSocketImpl;
    const SpyWs = class extends BaseWs {
      private forcedState: number | null = null;
      private realState = 0;
      constructor(url: string) {
        super(url);
        Object.defineProperty(this, "readyState", {
          configurable: true,
          get: () => this.forcedState ?? this.realState,
          set: (v: number) => {
            this.realState = v;
          },
        });
        capturedWs = this;
      }
      setForcedReadyState(state: number | null) {
        this.forcedState = state;
      }
    };

    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      authTimeoutMs: 15_000,
      WebSocketImpl: SpyWs,
    });
    cleanups.push(() => peer.close());

    const closedReasons: string[] = [];
    let authRequiredCount = 0;
    peer.on("auth-required", () => {
      authRequiredCount += 1;
    });
    peer.on("closed", (r) => closedReasons.push(r));

    peer.start();
    await waitFor(() => authRequiredCount === 1);
    expect(peer.state).toBe("authenticating");

    // Simulate zombie/closed socket without a WebSocket close event firing
    expect(capturedWs).not.toBeNull();
    if (capturedWs) (capturedWs as ForcedStateSocket).setForcedReadyState(3);
    const t0 = Date.now();
    peer.submitPassword(TEST_PASSWORD);
    await waitFor(() => peer.state === "closed", 2_000);

    expect(Date.now() - t0).toBeLessThan(2_000);
    expect(closedReasons).toEqual([CloseReasons.peerGone]);
  });

  it("bounds pendingShots to 2 concurrent captures and times out stalled upload drain after 15s", async () => {
    const host = createMockDirectHost({
      methods: ["approve"],
      approve: async () => true,
    });
    let stallWrites = false;
    const BaseWs = host.WebSocketImpl;
    const StalledWs = class extends BaseWs {
      constructor(url: string) {
        super(url);
        Object.defineProperty(this, "bufferedAmount", {
          configurable: true,
          get: () => (stallWrites ? 10 * 1024 * 1024 : 0),
          set: () => {},
        });
      }
    };
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      WebSocketImpl: StalledWs,
    });
    cleanups.push(() => peer.close());
    peer.on("auth-required", () => peer.requestApproval());

    vi.useFakeTimers();
    peer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(peer.state).toBe("connected");

    // 1. Concurrent screenshot bound (max 2)
    const p1 = peer.captureScreenshot();
    const p2 = peer.captureScreenshot();
    await expect(peer.captureScreenshot()).rejects.toThrow(/concurrent screenshot/i);
    await vi.advanceTimersByTimeAsync(50);
    await Promise.all([p1, p2]);

    // 2. Stalled upload drain exits after 15_000ms timeout with upload_drain_timeout
    const transfers: Array<{ id: string; state: string; error?: string }> = [];
    peer.on("transfer", (t) => transfers.push({ id: t.id, state: t.state, error: t.error }));
    stallWrites = true;
    const upId = peer.upload(fileSourceFromBytes("big.bin", randomBytes(128 * 1024)), null);
    await vi.advanceTimersByTimeAsync(15_500);
    const errTx = transfers.find((t) => t.id === upId && t.state === "error");
    expect(errTx?.error).toBe("upload_drain_timeout");

    // 3. Concurrent clipboard image transfers bounded to max 2
    stallWrites = false;
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    const c1 = peer.sendClipboardImage?.({ mime: "image/png", bytes: pngBytes });
    const c2 = peer.sendClipboardImage?.({ mime: "image/png", bytes: pngBytes });
    await expect(peer.sendClipboardImage?.({ mime: "image/png", bytes: pngBytes })).rejects.toThrow(
      /concurrent clipboard image/i,
    );
    await vi.advanceTimersByTimeAsync(10);
    const sentStarts = host.receivedControl.filter((m) => m.t === "clipboard-image-start");
    expect(sentStarts).toHaveLength(2);
    for (const m of sentStarts) {
      if (m.t === "clipboard-image-start") {
        host.sendRawBinary(
          host.sealRaw(
            CHAN_CONTROL,
            new TextEncoder().encode(JSON.stringify({ t: "clipboard-image-result", id: m.id, ok: true })),
          ),
        );
      }
    }
    await vi.advanceTimersByTimeAsync(10);
    await Promise.all([c1, c2]);

    // 4. Rejects capture-shot-result with totalChunks > 1024
    const shotHost = createMockDirectHost({
      ignoreCaptureShot: true,
      methods: ["approve"],
      approve: async () => true,
    });
    const shotPeer = createControllerPeer({
      target: { addr: shotHost.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      WebSocketImpl: shotHost.WebSocketImpl,
    });
    cleanups.push(() => shotPeer.close());
    shotPeer.on("auth-required", () => shotPeer.requestApproval());
    shotPeer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(shotPeer.state).toBe("connected");

    const shotPromise = shotPeer.captureScreenshot();
    await vi.advanceTimersByTimeAsync(10);
    const sentShotReq = [...shotHost.receivedControl].reverse().find((m) => m.t === "capture-shot");
    expect(sentShotReq?.t).toBe("capture-shot");
    if (sentShotReq && sentShotReq.t === "capture-shot") {
      shotHost.sendRawBinary(
        shotHost.sealRaw(
          CHAN_CONTROL,
          new TextEncoder().encode(
            JSON.stringify({
              t: "capture-shot-result",
              reqId: sentShotReq.reqId,
              width: 100,
              height: 100,
              totalChunks: 1025,
            }),
          ),
        ),
      );
    }
    await expect(shotPromise).rejects.toThrow(/Malformed capture-shot-result/i);
  });
});
