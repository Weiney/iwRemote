import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { DisplayInfo, HapticFeedbackKind, HostInfo, ViewerParams } from "@iwr/protocol";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";

function buildParams(): ViewerParams {
  return {
    sessionId: "s-haptics",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Office-PC",
    targetPlatform: "windows",
    mode: "control",
  };
}

const TWO_DISPLAYS: DisplayInfo[] = [
  { id: "disp-1", name: "Main", width: 1920, height: 1080, scaleFactor: 1, primary: true },
  { id: "disp-2", name: "Side", width: 2560, height: 1440, scaleFactor: 1.5, primary: false },
];

const SINGLE_DISPLAY: DisplayInfo[] = [
  { id: "disp-1", name: "Main", width: 1920, height: 1080, scaleFactor: 1, primary: true },
];

async function renderMobileDockViewer(hostPatch: Partial<HostInfo>) {
  const haptics: HapticFeedbackKind[] = [];
  const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
  adapter.triggerHaptic = (kind) => {
    haptics.push(kind);
  };
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(buildParams());

  render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-haptics" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );

  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0];
  if (!peer) throw new Error("expected fake peer");
  act(() => void peer.connect(hostPatch));

  const dockBar = await screen.findByTestId("mobile-dock-bar");
  fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
  const kbBtn = within(dockBar).getByRole("button", { name: "键盘" });
  return { dockBar, kbBtn, peer, haptics };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("MobileViewerDock two-stage capsule swipe haptics", () => {
  it("fires rigid on arming (>=32px), holds hysteresis inside 22..32px on lift-off roll-back, and commits with medium on pointerup", async () => {
    const { dockBar, kbBtn, peer, haptics } = await renderMobileDockViewer({
      displays: TWO_DISPLAYS,
      activeDisplayId: "disp-1",
    });

    fireEvent.pointerDown(kbBtn, { pointerId: 21, clientX: 200, clientY: 780 });
    fireEvent.pointerMove(kbBtn, { pointerId: 21, clientX: 166, clientY: 780 }); // dx = -34px

    expect(haptics).toEqual(["rigid"]);
    expect(dockBar).toHaveAttribute("data-swipe-armed", "true");
    expect(peer.selectedDisplays).toEqual([]);

    // Capacitive lift-off roll-back to -26px (inside 22..32px hysteresis band)
    fireEvent.pointerMove(kbBtn, { pointerId: 21, clientX: 174, clientY: 781 }); // dx = -26px
    expect(haptics).toEqual(["rigid"]);
    expect(dockBar).toHaveAttribute("data-swipe-armed", "true");
    expect(peer.selectedDisplays).toEqual([]);

    // Release at -26px -> commits display switch and triggers medium commit haptic
    fireEvent.pointerUp(kbBtn, { pointerId: 21, clientX: 174, clientY: 781 });
    expect(peer.selectedDisplays).toEqual(["disp-2"]);
    expect(haptics).toEqual(["rigid", "medium"]);
    expect(dockBar).not.toHaveAttribute("data-swipe-armed");
  });

  it("fires selection retract tick when pulled past 32px then retracted below 22px and cancels without switching", async () => {
    const { dockBar, kbBtn, peer, haptics } = await renderMobileDockViewer({
      displays: TWO_DISPLAYS,
      activeDisplayId: "disp-1",
    });

    fireEvent.pointerDown(kbBtn, { pointerId: 22, clientX: 200, clientY: 780 });
    fireEvent.pointerMove(kbBtn, { pointerId: 22, clientX: 164, clientY: 780 }); // dx = -36px
    expect(haptics).toEqual(["rigid"]);
    expect(dockBar).toHaveAttribute("data-swipe-armed", "true");

    // Retract below disarm threshold (22px)
    fireEvent.pointerMove(kbBtn, { pointerId: 22, clientX: 182, clientY: 780 }); // dx = -18px
    expect(haptics).toEqual(["rigid", "selection"]);
    expect(dockBar).not.toHaveAttribute("data-swipe-armed");

    // Release at -18px -> no display switch, no medium commit haptic
    fireEvent.pointerUp(kbBtn, { pointerId: 22, clientX: 182, clientY: 780 });
    expect(peer.selectedDisplays).toEqual([]);
    expect(haptics).toEqual(["rigid", "selection"]);
  });

  it("emits zero haptics and does not switch when canCycleDisplay is false", async () => {
    const { dockBar, kbBtn, peer, haptics } = await renderMobileDockViewer({
      displays: SINGLE_DISPLAY,
      activeDisplayId: "disp-1",
      capabilities: {
        virtualDisplay: false,
        virtualDisplayDriver: "none",
        privacyCurtain: false,
        windowWorkbench: false,
      },
    });

    fireEvent.pointerDown(kbBtn, { pointerId: 23, clientX: 200, clientY: 780 });
    fireEvent.pointerMove(kbBtn, { pointerId: 23, clientX: 160, clientY: 780 }); // dx = -40px
    expect(haptics).toEqual([]);
    expect(dockBar).not.toHaveAttribute("data-swipe-armed");

    fireEvent.pointerUp(kbBtn, { pointerId: 23, clientX: 160, clientY: 780 });
    expect(haptics).toEqual([]);
    expect(peer.selectedDisplays).toEqual([]);
    expect(peer.virtualDisplayRequests).toEqual([]);
  });

  it("opens Control Center and emits rigid + medium haptics on upward swipe of .iwr-dock-bar (both expanded and collapsed)", async () => {
    const { dockBar, kbBtn, haptics } = await renderMobileDockViewer({
      displays: TWO_DISPLAYS,
      activeDisplayId: "disp-1",
    });

    // 1. Expanded dock bar: upward swipe suppresses button click, emits rigid+medium haptics, opens Control Center
    fireEvent.pointerDown(kbBtn, { pointerId: 31, clientX: 200, clientY: 780 });
    fireEvent.pointerMove(kbBtn, { pointerId: 31, clientX: 204, clientY: 740 }); // dy = -40px
    expect(dockBar).toHaveAttribute("data-swipe-up-armed", "true");
    fireEvent.pointerUp(kbBtn, { pointerId: 31, clientX: 204, clientY: 740 });
    fireEvent.click(kbBtn);

    expect(haptics).toEqual(["rigid", "medium"]);
    expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument();
    const dialog = await screen.findByRole("dialog", { name: "控制中心" });

    // Close Control Center and collapse dock bar back to pebble
    fireEvent.click(within(dialog).getByTitle("关闭"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "控制中心" })).not.toBeInTheDocument());
    fireEvent.click(within(dockBar).getByRole("button", { name: "收起快捷栏" }));
    expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");

    // 2. Collapsed dock bar pebble: upward swipe also opens Control Center without expanding dock bar
    haptics.length = 0;
    const expandBtn = within(dockBar).getByRole("button", { name: "展开快捷栏" });
    fireEvent.pointerDown(expandBtn, { pointerId: 32, clientX: 340, clientY: 780 });
    fireEvent.pointerMove(expandBtn, { pointerId: 32, clientX: 342, clientY: 736 }); // dy = -44px
    fireEvent.pointerUp(expandBtn, { pointerId: 32, clientX: 342, clientY: 736 });
    fireEvent.click(expandBtn);

    expect(haptics).toEqual(["rigid", "medium"]);
    expect(dockBar).toHaveClass("iwr-dock-bar--collapsed");
    expect(await screen.findByRole("dialog", { name: "控制中心" })).toBeInTheDocument();
  });

  it("toggles Stats HUD and resets swipe lift on upward swipe of .iwr-island without opening Control Center", async () => {
    const { haptics } = await renderMobileDockViewer({
      displays: TWO_DISPLAYS,
      activeDisplayId: "disp-1",
    });

    const island = screen.getByTestId("mobile-dynamic-island");
    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    const ccBtn = within(island).getByRole("button", { name: "控制中心" });

    fireEvent.pointerDown(ccBtn, { pointerId: 41, clientX: 196, clientY: 810 });
    fireEvent.pointerMove(ccBtn, { pointerId: 41, clientX: 198, clientY: 760 }); // dy = -50
    expect(island.style.getPropertyValue("--iwr-capsule-swipe-y")).toBe("-16px");
    expect(island).toHaveAttribute("data-swipe-up-armed", "true");
    fireEvent.pointerUp(ccBtn, { pointerId: 41, clientX: 198, clientY: 760 });
    fireEvent.click(ccBtn);

    expect(haptics).toEqual(["rigid", "medium"]);
    expect(island.style.getPropertyValue("--iwr-capsule-swipe-y")).toBe("");
    expect(screen.getByTestId("viewer-stats")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "控制中心" })).not.toBeInTheDocument();
  });

  it("clears suppressClickRef after swipe even if click does not follow and hides island when soft keyboard opens", async () => {
    await renderMobileDockViewer({
      displays: TWO_DISPLAYS,
      activeDisplayId: "disp-1",
    });
    vi.useFakeTimers();

    const island = screen.getByTestId("mobile-dynamic-island");
    fireEvent.click(within(island).getByRole("button", { name: "展开状态胶囊" }));
    const ccBtn = within(island).getByRole("button", { name: "控制中心" });

    // Swipe up on island and release WITHOUT firing click
    fireEvent.pointerDown(ccBtn, { pointerId: 51, clientX: 200, clientY: 800 });
    fireEvent.pointerMove(ccBtn, { pointerId: 51, clientX: 200, clientY: 760 });
    fireEvent.pointerUp(ccBtn, { pointerId: 51, clientX: 200, clientY: 760 });
    expect(screen.getByTestId("viewer-stats")).toBeInTheDocument();

    // Flush the 0ms fallback timer -> fresh tap on ccBtn should NOT be swallowed
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
    });
    fireEvent.pointerDown(ccBtn, { pointerId: 52, clientX: 200, clientY: 800 });
    fireEvent.pointerUp(ccBtn, { pointerId: 52, clientX: 200, clientY: 800 });
    fireEvent.click(ccBtn);
    expect(screen.getByRole("dialog", { name: "控制中心" })).toBeInTheDocument();

    // Open soft keyboard -> island becomes keyboard-hidden
    fireEvent.click(within(screen.getByRole("dialog", { name: "控制中心" })).getByTitle("关闭"));
    const dockBar = screen.getByTestId("mobile-dock-bar");
    fireEvent.click(within(dockBar).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(within(dockBar).getByRole("button", { name: "键盘" }));

    expect(island).toHaveClass("iwr-island--keyboard-hidden");
    expect(island.style.transform).toBe("");
  });
});
