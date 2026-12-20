import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { InputEvent, ShortcutGrabState, ShortcutGrabUpdate, ViewerParams } from "@iwr/protocol";
import { createHardwareKeyTracker } from "../../src/viewer/useKeyboardCapture";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-grab",
    addr: "127.0.0.1:21120",
    expectedFingerprint: "a1b2c3d4e5f60718",
    targetName: "Remote-Host",
    targetPlatform: "macos",
    mode: "control",
    ...patch,
  };
}

function createDesktopAdapterWithShortcutGrab(platform: "macos" | "windows" = "macos") {
  const base = createMockAdapter({ kind: "desktop", platform, canHost: true });
  const updates: ShortcutGrabUpdate[] = [];
  const listeners = new Set<(state: ShortcutGrabState) => void>();
  const openOsPermissionSettings = vi.fn(async () => {});

  const adapter: MockAdapter = {
    ...base,
    setShortcutGrabState: vi.fn(async (update: ShortcutGrabUpdate) => {
      updates.push(update);
    }),
    onShortcutGrabState: (cb) => {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
    host: base.host
      ? {
          ...base.host,
          openOsPermissionSettings,
        }
      : undefined,
  };

  const emitState = (state: ShortcutGrabState) => {
    for (const cb of [...listeners]) cb(state);
  };

  return { adapter, updates, emitState, openOsPermissionSettings };
}

async function renderDesktopViewer(platform: "macos" | "windows" = "macos") {
  const harness = createDesktopAdapterWithShortcutGrab(platform);
  const { factory, peers } = createFakePeerFactory();
  await harness.adapter.openViewer(buildParams());
  const utils = render(
    <AdapterContext.Provider value={harness.adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-grab" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer: FakePeer = peers[0]!;
  act(() => void peer.connect({ platform: "macos" }));
  return { ...harness, peer, ...utils };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("HardwareKeyTracker native-key bridge integration", () => {
  it("synthesizes missing modifiers from native mods snapshot and deduplicates late DOM echoes", () => {
    let clock = 1_000;
    const sent: InputEvent[] = [];
    const tracker = createHardwareKeyTracker((e) => sent.push(e), () => clock);

    // Native hook delivers Tab before WKWebView DOM delivers MetaLeft
    tracker.handleNativeKey(
      {
        type: "kd",
        code: "Tab",
        repeat: false,
        mods: { meta: true, shift: false, ctrl: false, alt: false },
      },
      false,
    );
    expect(sent).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "Tab" },
    ]);

    // Late DOM keydown for MetaLeft arriving 10ms later must be deduplicated (no double kd)
    clock += 10;
    tracker.pressFromEvent({ code: "MetaLeft", key: "Meta", location: 1, metaKey: true, repeat: false }, false);
    expect(sent).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "Tab" },
    ]);

    // Native releases Tab and MetaLeft; late DOM keyup for MetaLeft must not double-emit ku
    tracker.handleNativeKey({ type: "ku", code: "Tab" }, false);
    tracker.handleNativeKey({ type: "ku", code: "MetaLeft" }, false);
    tracker.releaseFromEvent({ code: "MetaLeft", key: "Meta", location: 1 }, false);
    expect(sent).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "Tab" },
      { t: "ku", code: "Tab" },
      { t: "ku", code: "MetaLeft" },
    ]);
  });

  it("applies swapCmdCtrl consistently to native-captured chords and honors reset", () => {
    const sent: InputEvent[] = [];
    const tracker = createHardwareKeyTracker((e) => sent.push(e));

    tracker.handleNativeKey(
      {
        type: "kd",
        code: "Tab",
        repeat: false,
        mods: { meta: true },
      },
      true,
    );
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "kd", code: "Tab" },
    ]);

    tracker.handleNativeKey({ type: "reset" }, true);
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "kd", code: "Tab" },
      { t: "reset" },
    ]);
    expect(tracker.hasPressed()).toBe(false);
  });
});

describe("ViewerPage desktop shortcut grab pill & eligibility sync", () => {
  it("renders active/paused/permission states on macOS and wires click actions", async () => {
    const { emitState, updates, openOsPermissionSettings, peer, unmount } = await renderDesktopViewer("macos");

    await waitFor(() => {
      expect(updates.some((u) => u.enabled === true && u.captureEligible === true)).toBe(true);
    });

    // Active grabbing state
    act(() => {
      emitState({
        active: true,
        enabled: true,
        pausedByEscape: false,
        permissionMissing: false,
        platformSupported: true,
      });
    });

    const pill = screen.getByTestId("shortcut-grab-pill");
    expect(pill.className).toContain("iwr-shortcut-pill--active");
    expect(pill.getAttribute("title")).toContain("双击右 Option");

    // Native custom key event flows into peer.sendInput
    peer.inputs.length = 0;
    act(() => {
      window.dispatchEvent(
        new CustomEvent("iwr:native-key", {
          detail: { type: "kd", code: "Space", mods: { meta: true } },
        }),
      );
      window.dispatchEvent(
        new CustomEvent("iwr:native-key", {
          detail: { type: "ku", code: "Space" },
        }),
      );
    });
    expect(peer.inputs).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "Space" },
      { t: "ku", code: "Space" },
    ]);

    // Clicking active pill pauses shortcut grab
    fireEvent.click(pill);
    await waitFor(() => {
      expect(updates.some((u) => u.enabled === false && u.pausedByEscape === false)).toBe(true);
    });

    // Escape-paused state -> clicking pill resumes
    act(() => {
      emitState({
        active: false,
        enabled: true,
        pausedByEscape: true,
        permissionMissing: false,
        platformSupported: true,
      });
    });
    expect(pill.className).toContain("iwr-shortcut-pill--paused");
    const beforeResumeLen = updates.length;
    fireEvent.click(pill);
    await waitFor(() => {
      expect(
        updates.slice(beforeResumeLen).some((u) => u.enabled === true && u.pausedByEscape === false),
      ).toBe(true);
    });

    // Missing Accessibility permission -> amber pill opens macOS Settings
    act(() => {
      emitState({
        active: false,
        enabled: true,
        pausedByEscape: false,
        permissionMissing: true,
        platformSupported: true,
      });
    });
    expect(pill.className).toContain("iwr-shortcut-pill--warn");
    fireEvent.click(pill);
    expect(openOsPermissionSettings).toHaveBeenCalledWith("accessibility");

    // Unmount releases native grab eligibility
    unmount();
    expect(updates[updates.length - 1]).toEqual({ captureEligible: false });
  });

  it("shows Windows Right Ctrl escape hint when running on Windows desktop", async () => {
    const { emitState } = await renderDesktopViewer("windows");
    act(() => {
      emitState({
        active: true,
        enabled: true,
        pausedByEscape: false,
        permissionMissing: false,
        platformSupported: true,
      });
    });
    const pill = screen.getByTestId("shortcut-grab-pill");
    expect(pill.getAttribute("title")).toContain("双击右 Ctrl");
  });
});
