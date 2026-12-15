import { afterEach, describe, expect, it, vi } from "vitest";
import { CloseReasons } from "@iwr/protocol";
import {
  computeReconnectBackoffMs,
  createReconnectController,
  isReconnectableCloseReason,
} from "../../src/viewer/reconnectPolicy";

afterEach(() => {
  vi.useRealTimers();
});

describe("reconnectPolicy", () => {
  it("classifies network/timeout reasons as reconnectable and user/auth/security reasons as terminal", () => {
    expect(isReconnectableCloseReason(CloseReasons.peerGone)).toBe(true);
    expect(isReconnectableCloseReason(CloseReasons.timeout)).toBe(true);
    expect(isReconnectableCloseReason(CloseReasons.unreachable)).toBe(true);
    expect(isReconnectableCloseReason(CloseReasons.error)).toBe(true);

    expect(isReconnectableCloseReason(CloseReasons.userHangup)).toBe(false);
    expect(isReconnectableCloseReason(CloseReasons.hostDisconnect)).toBe(false);
    expect(isReconnectableCloseReason(CloseReasons.sessionPreempted)).toBe(false);
    expect(isReconnectableCloseReason("peer_hangup")).toBe(false);
    expect(isReconnectableCloseReason("host_kicked")).toBe(false);
    expect(isReconnectableCloseReason(CloseReasons.authFailed)).toBe(false);
    expect(isReconnectableCloseReason(CloseReasons.rejected)).toBe(false);
    expect(isReconnectableCloseReason(CloseReasons.fingerprintMismatch)).toBe(false);
    expect(isReconnectableCloseReason(CloseReasons.protocolError)).toBe(false);
  });

  it("retries with exponential backoff 0.5s -> 1s -> 2s -> 4s -> 8s cap, gives up at 60s, and resets after markConnected", async () => {
    vi.useFakeTimers();

    expect([0, 1, 2, 3, 4, 5].map((i) => computeReconnectBackoffMs(i))).toEqual([
      500, 1_000, 2_000, 4_000, 8_000, 8_000,
    ]);

    const attempts: number[] = [];
    const reconnectingReasons: string[] = [];
    const giveUps: string[] = [];

    const ctrl = createReconnectController({
      onAttempt: (n) => attempts.push(n),
      onReconnecting: (r) => reconnectingReasons.push(r),
      onGiveUp: (r) => giveUps.push(r),
    });

    // Disconnect before ever reaching connected -> terminal
    expect(ctrl.handleDisconnect(CloseReasons.peerGone)).toBe("terminal");
    expect(attempts).toEqual([]);

    ctrl.markConnected();
    expect(ctrl.handleDisconnect(CloseReasons.peerGone)).toBe("reconnecting");
    expect(reconnectingReasons).toEqual([CloseReasons.peerGone]);

    // 500ms -> attempt 1
    await vi.advanceTimersByTimeAsync(499);
    expect(attempts).toEqual([]);
    await vi.advanceTimersByTimeAsync(1);
    expect(attempts).toEqual([1]);

    // Attempt 1 fails -> 1000ms -> attempt 2
    expect(ctrl.handleDisconnect(CloseReasons.unreachable)).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(999);
    expect(attempts).toEqual([1]);
    await vi.advanceTimersByTimeAsync(1);
    expect(attempts).toEqual([1, 2]);

    // Attempt 2 fails -> 2000ms -> attempt 3
    expect(ctrl.handleDisconnect(CloseReasons.unreachable)).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(2_000);
    expect(attempts).toEqual([1, 2, 3]);

    // Attempt 3 fails -> 4000ms -> attempt 4
    expect(ctrl.handleDisconnect(CloseReasons.unreachable)).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(4_000);
    expect(attempts).toEqual([1, 2, 3, 4]);

    // Attempt 4 fails -> 8000ms -> attempt 5
    expect(ctrl.handleDisconnect(CloseReasons.unreachable)).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(8_000);
    expect(attempts).toEqual([1, 2, 3, 4, 5]);

    // Attempt 5 succeeds -> backoff resets!
    ctrl.markConnected();
    expect(ctrl.handleDisconnect(CloseReasons.timeout)).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(500);
    expect(attempts).toEqual([1, 2, 3, 4, 5, 1]);

    // Keep failing until 60s budget expires -> gives up with last reason (and never double-fires)
    for (let i = 0; i < 10; i++) {
      const outcome = ctrl.handleDisconnect(CloseReasons.unreachable);
      if (outcome !== "reconnecting") break;
      await vi.advanceTimersByTimeAsync(8_000);
    }
    expect(ctrl.handleDisconnect(CloseReasons.unreachable)).toBe("terminal");
    expect(giveUps).toEqual([CloseReasons.unreachable]);
    expect(ctrl.phase).toBe("given-up");
  });

  it("triggerNow skips remaining backoff, and cancel halts scheduled retries", async () => {
    vi.useFakeTimers();
    const attempts: number[] = [];
    const ctrl = createReconnectController({
      onAttempt: (n) => attempts.push(n),
      onReconnecting: () => {},
      onGiveUp: () => {},
    });

    ctrl.markConnected();
    ctrl.handleDisconnect(CloseReasons.peerGone);
    expect(attempts).toEqual([]);

    // Trigger immediately skips 500ms backoff
    expect(ctrl.triggerNow()).toBe(true);
    expect(attempts).toEqual([1]);

    // Calling triggerNow while attempting does not duplicate attempt
    expect(ctrl.triggerNow()).toBe(false);
    expect(attempts).toEqual([1]);

    // Next disconnect schedules 1000ms backoff, then cancel() stops it
    ctrl.handleDisconnect(CloseReasons.error);
    ctrl.cancel();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(attempts).toEqual([1]);
  });

  it("pauseDeadline suspends the 60s budget during interactive auth/approval and re-arms remaining budget if the socket drops", async () => {
    vi.useFakeTimers();
    const attempts: number[] = [];
    const giveUps: string[] = [];
    const ctrl = createReconnectController({
      onAttempt: (n) => attempts.push(n),
      onReconnecting: () => {},
      onGiveUp: (r) => giveUps.push(r),
    });

    ctrl.markConnected();
    expect(ctrl.handleDisconnect(CloseReasons.peerGone)).toBe("reconnecting");

    // 500ms -> attempt 1
    await vi.advanceTimersByTimeAsync(500);
    expect(attempts).toEqual([1]);

    // 10s into reconnect budget, enter interactive auth -> pauseDeadline()
    await vi.advanceTimersByTimeAsync(10_000);
    ctrl.pauseDeadline();

    // User takes 90s (> 60s total!) to type password / wait for approval -> MUST NOT give up!
    await vi.advanceTimersByTimeAsync(90_000);
    expect(giveUps).toEqual([]);
    expect(ctrl.phase).toBe("attempting");

    // Socket drops before connected -> re-arms remaining ~49.5s budget and schedules retry
    expect(ctrl.handleDisconnect(CloseReasons.peerGone)).toBe("reconnecting");
    await vi.advanceTimersByTimeAsync(1_000);
    expect(attempts).toEqual([1, 2]);

    // Remaining ~48.5s elapses without connecting -> now gives up
    await vi.advanceTimersByTimeAsync(49_000);
    expect(giveUps).toEqual([CloseReasons.peerGone]);
    expect(ctrl.phase).toBe("given-up");
  });
});
