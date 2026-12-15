import { afterEach, describe, expect, it, vi } from "vitest";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import {
  LIFECYCLE_RESUME_COALESCE_MS,
  subscribeSessionLifecycle,
} from "../../src/viewer/sessionLifecycle";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("sessionLifecycle", () => {
  it("coalesces visibilitychange, online, and onAppResume within the leading-edge window", async () => {
    vi.useFakeTimers();
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const fired: number[] = [];

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => "visible",
    });

    const off = subscribeSessionLifecycle(adapter, () => {
      fired.push(Date.now());
    });

    // First trigger fires immediately (leading-edge)
    document.dispatchEvent(new Event("visibilitychange"));
    expect(fired).toHaveLength(1);

    // Duplicates within the coalesce window are dropped
    await vi.advanceTimersByTimeAsync(100);
    adapter.mock.triggerAppResume();
    window.dispatchEvent(new Event("online"));
    await vi.advanceTimersByTimeAsync(LIFECYCLE_RESUME_COALESCE_MS - 150);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(fired).toHaveLength(1);

    // Hidden visibilitychange is ignored and does not reset the window
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => "hidden",
    });
    await vi.advanceTimersByTimeAsync(100);
    document.dispatchEvent(new Event("visibilitychange"));
    expect(fired).toHaveLength(1);

    // Next trigger after the coalesce window fires immediately
    window.dispatchEvent(new Event("online"));
    expect(fired).toHaveLength(2);

    off();
  });
});
