import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { DEFAULT_QUALITY, type HapticFeedbackKind, type ViewerParams } from "@iwr/protocol";
import { MobileViewerDock, type MobileViewerDockProps } from "../../src/viewer/MobileViewerDock";
import { RemoteLockOverlay } from "../../src/viewer/RemoteLockOverlay";
import { AuthDialog } from "../../src/viewer/ViewerOverlays";
import { ViewerPage, type ViewerPooledSessionItem, type ViewerSessionLiveSnapshot } from "../../src/viewer/ViewerPage";
import { FileDrawer } from "../../src/viewer/files/FileDrawer";
import { formatBytes } from "../../src/viewer/format";
import { TerminalDrawer } from "../../src/viewer/terminal/TerminalDrawer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeer, createFakePeerFactory } from "../../src/dev/mock-viewer";

const POOLED_SESSIONS: readonly ViewerPooledSessionItem[] = [
  {
    sessionId: "s1", targetKey: "fp-1::control", title: "Office-PC", addr: "192.168.1.88:21120",
    platform: "windows", mode: "control", peerState: "connected", rttMs: 18,
    displayLabel: "Main", resolutionLabel: "1920×1080", virtualDisplayActive: false,
    thumbnailDataUrl: null, transfer: null,
  },
  {
    sessionId: "s2", targetKey: "fp-2::file", title: "Mac-Studio", addr: "192.168.1.99:21120",
    platform: "macos", mode: "file", peerState: "connected", rttMs: 12,
    displayLabel: null, resolutionLabel: null, virtualDisplayActive: false,
    thumbnailDataUrl: null, transfer: { activeCount: 1, progressPct: 68, primaryFileName: "build.zip" },
  },
];

function buildDockProps(overrides: Partial<MobileViewerDockProps> = {}): MobileViewerDockProps {
  return {
    canControl: true, hostPlatform: "windows", activeDisplayId: "1", canCycleDisplay: false,
    displays: [{ id: "1", name: "Main", width: 1920, height: 1080, scaleFactor: 1, primary: true }],
    virtualDisplayActive: false, privacyCurtain: false, quality: DEFAULT_QUALITY, scaleMode: "fit",
    touchMode: "inertial", audioEnabled: false, audioPermitted: true, clipboardPermitted: true,
    showStats: false, fullscreen: true, keyboardOpen: false, filesOpen: false, workbenchOpen: false,
    capturingScreenshot: false, activeTransfersCount: 0, stats: null, currentSessionId: "s1",
    pooledSessions: POOLED_SESSIONS, onCycleDisplay: vi.fn(), onToggleVirtualDisplay: vi.fn(),
    onTogglePrivacy: vi.fn(), onChangeQuality: vi.fn(), onChangeScaleMode: vi.fn(),
    onChangeTouchMode: vi.fn(), onToggleAudio: vi.fn(), onSyncClipboard: vi.fn(),
    onSpecialAction: vi.fn(), onToggleKeyboard: vi.fn(), onToggleFiles: vi.fn(),
    onToggleWorkbench: vi.fn(), onCaptureScreenshot: vi.fn(), onToggleStats: vi.fn(),
    onToggleFullscreen: vi.fn(), onDisconnect: vi.fn(), ...overrides,
  };
}

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s1", addr: "192.168.1.88:21120", expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Office-PC", targetPlatform: "windows", mode: "control", ...patch,
  };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    writable: true,
    value: "visible",
  });
  Object.defineProperty(navigator, "wakeLock", {
    configurable: true,
    writable: true,
    value: undefined,
  });
});

describe("Viewer collapse, zero-bandwidth hibernation & in-viewer switcher", () => {
  it("MobileViewerDock renders Dynamic Island collapse button & Control Center session switcher without hanging up", async () => {
    const haptics: HapticFeedbackKind[] = [];
    const onCollapseToHome = vi.fn(), onSelectPooledSession = vi.fn(), onDisconnect = vi.fn();
    render(
      <AdapterContext.Provider value={createMockAdapter({ kind: "mobile", platform: "ios" })}>
        <MobileViewerDock
          {...buildDockProps({ onCollapseToHome, onSelectPooledSession, onDisconnect, onHaptic: (k) => haptics.push(k) })}
        />
      </AdapterContext.Provider>,
    );

    fireEvent.click(screen.getByTestId("island-collapse-btn"));
    expect(onCollapseToHome).toHaveBeenCalledTimes(1);
    expect(onDisconnect).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
    const sheet = await screen.findByRole("dialog", { name: "控制中心" });
    expect(within(sheet).getByRole("button", { name: /Office-PC/ })).toHaveTextContent("当前控制");
    expect(within(sheet).getByRole("button", { name: /Mac-Studio/ })).toHaveTextContent("传文件 68%");

    fireEvent.click(within(sheet).getByTestId("cc-session-pill-s2"));
    expect(onSelectPooledSession).toHaveBeenCalledWith("s2");
    expect(haptics).toContain("selection");
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "控制中心" })).not.toBeInTheDocument());

    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
    const reopened = await screen.findByRole("dialog", { name: "控制中心" });
    fireEvent.click(within(reopened).getByTestId("cc-collapse-home"));
    expect(onCollapseToHome).toHaveBeenCalledTimes(2);
    expect(onDisconnect).not.toHaveBeenCalled();
  });

  it("standalone FileDrawer & TerminalDrawer show collapse and disconnect actions when onCollapse is provided", () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios" });
    const fileCollapse = vi.fn(), fileDisconnect = vi.fn(), termCollapse = vi.fn(), termDisconnect = vi.fn();
    render(
      <AdapterContext.Provider value={adapter}>
        <FileDrawer
          open standalone permitted peer={null} currentDir={null}
          transfers={[{ id: "t1", direction: "upload", name: "a.bin", size: 1024, transferred: 512, bytesPerSec: Number.NaN, state: "active" }]}
          onCurrentDirChange={vi.fn()} onUploadFiles={vi.fn()} onClose={vi.fn()} onCollapse={fileCollapse} onDisconnect={fileDisconnect}
        />
        <TerminalDrawer open standalone permitted peer={null} onClose={vi.fn()} onCollapse={termCollapse} onDisconnect={termDisconnect} />
      </AdapterContext.Provider>,
    );

    expect(formatBytes(Number.NaN)).toBe("0 B");
    expect(screen.getByText("传输中")).toBeInTheDocument();
    expect(screen.queryByText(/NaN/)).not.toBeInTheDocument();
    expect(screen.getByTestId("terminal-keyboard-toggle-btn")).toHaveTextContent("收起键盘");

    fireEvent.click(screen.getByTestId("file-standalone-collapse-btn"));
    expect(fileCollapse).toHaveBeenCalledTimes(1);
    expect(fileDisconnect).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("file-standalone-disconnect-btn"));
    expect(fileDisconnect).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId("terminal-standalone-collapse-btn"));
    expect(termCollapse).toHaveBeenCalledTimes(1);
    expect(termDisconnect).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("terminal-standalone-disconnect-btn"));
    expect(termDisconnect).toHaveBeenCalledTimes(1);
  });

  it("ViewerPage hibernates video ack & remote audio on backgrounding, sends reset, and resumes cleanly on foreground", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios" });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(buildParams());
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi.fn(async () => ({
      width: 1280, height: 720, close: vi.fn(),
    }));

    const snapshots: ViewerSessionLiveSnapshot[] = [];
    const handlers = new Map<string, (() => void) | null>();
    const renderTree = (isActiveForeground: boolean) => (
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage
            sessionId="s1" isActiveForeground={isActiveForeground}
            onLiveSnapshotChange={(s) => snapshots.push(s)}
            registerHangupHandler={(id, fn) => { handlers.set(id, fn); }}
          />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>
    );

    const { rerender } = render(renderTree(true));
    await waitFor(() => expect(peers.length).toBeGreaterThan(0));
    const peer = peers[0];
    if (!peer) throw new Error("expected fake peer");
    act(() => { peer.connect({ audio: true }); });

    const frame1 = {
      codec: "jpeg" as const, seq: 1, width: 1280, height: 720,
      timestampMs: 100, bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
    };
    act(() => peer.emit("frame", frame1));
    await waitFor(() => expect(peer.ackedFrames).toEqual([1]));

    rerender(renderTree(false));
    const root = screen.getByTestId("viewer-root");
    expect(root).toHaveClass("iwr-viewer--backgrounded");
    expect(root).toHaveAttribute("aria-hidden", "true");
    expect(peer.inputs).toContainEqual({ t: "reset" });
    expect(peer.audio.at(-1)).toBe(false);
    expect(adapter.mock.closeViewerCalls).toBe(0);

    act(() => peer.emit("frame", { ...frame1, seq: 2, timestampMs: 200 }));
    act(() => peer.emit("frame", { ...frame1, seq: 3, timestampMs: 300 }));
    const writeClipSpy = vi.spyOn(adapter, "writeClipboard");
    act(() => peer.emit("clipboard", "secret-bg-clip"));
    await act(async () => { await Promise.resolve(); await Promise.resolve(); });
    expect(peer.ackedFrames).toEqual([1]);
    expect(writeClipSpy).not.toHaveBeenCalled();

    rerender(renderTree(true));
    expect(root).not.toHaveClass("iwr-viewer--backgrounded");
    expect(peer.ackedFrames).toEqual([1, 3]);
    expect(peer.audio.at(-1)).toBe(true);
    expect(snapshots.at(-1)?.targetKey).toBe("f1e2d3c4b5a69788::control");
    act(() => peer.emit("clipboard", "fg-clip"));
    await waitFor(() => expect(writeClipSpy).toHaveBeenCalledWith("fg-clip"));

    const silentHangup = handlers.get("s1");
    expect(silentHangup).toBeTypeOf("function");
    act(() => silentHangup?.());
    expect(peer.closedWith).toBe("user_hangup");
    expect(adapter.mock.closeViewerCalls).toBe(0);
  });

  it.each(["file", "terminal", "control"] as const)(
    "collapsing %s session with zero painted video frames emits thumbnailDataUrl: null",
    async (mode) => {
      const adapter = createMockAdapter({ kind: "mobile", platform: "ios" });
      const { factory, peers } = createFakePeerFactory();
      const sid = `s-${mode}`;
      await adapter.openViewer(buildParams({ sessionId: sid, mode }));

      vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ fillStyle: "", fillRect: vi.fn(), drawImage: vi.fn() } as unknown as CanvasRenderingContext2D);
      const toDataUrlSpy = vi.spyOn(HTMLCanvasElement.prototype, "toDataURL").mockReturnValue("data:image/jpeg;base64,blank");
      const snapshots: ViewerSessionLiveSnapshot[] = [];
      const renderTree = (isActiveForeground: boolean) => (
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>
            <ViewerPage sessionId={sid} isActiveForeground={isActiveForeground} onLiveSnapshotChange={(s) => snapshots.push(s)} />
          </PeerFactoryContext.Provider>
        </AdapterContext.Provider>
      );
      const { rerender } = render(renderTree(true));
      await waitFor(() => expect(peers.length).toBeGreaterThan(0));
      act(() => { peers[0]?.connect(); });
      rerender(renderTree(false));
      expect(snapshots.at(-1)?.thumbnailDataUrl).toBeNull();
      expect(toDataUrlSpy).not.toHaveBeenCalled();
    },
  );

  it("MissingParamsScreen emits closedReason: missing_params, and backgrounded overlays/TerminalDrawer ignore Escape & resizeTerminal", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios" });
    const { factory } = createFakePeerFactory();
    const missingSnaps: ViewerSessionLiveSnapshot[] = [];
    const onAuthCancel = vi.fn();
    const onLockMode = vi.fn();
    const fakeTermPeer = createFakePeer({
      sessionId: "term-bg",
      target: { addr: "192.168.1.88:21120" },
      client: adapter.getClientIdentity(),
      mode: "terminal",
    });
    const resizeSpy = vi.spyOn(fakeTermPeer, "resizeTerminal");

    const renderOverlayAndTerm = (termActive: boolean) => (
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="unknown-id" onLiveSnapshotChange={(s) => missingSnaps.push(s)} />
          <AuthDialog
            active={false}
            auth={{ methods: ["password"], reason: "initial", host: { name: "PC", platform: "windows", fingerprint: "a".repeat(16) } }}
            onSubmitPassword={vi.fn()} onRequestApproval={vi.fn()} onCancel={onAuthCancel}
          />
          <RemoteLockOverlay
            active={false} peer={null} sessionMode="control" onModeChange={onLockMode}
            screenLockState={{ locked: true, canUnlock: true, requiresService: false }}
          />
          <TerminalDrawer open active={termActive} standalone permitted peer={fakeTermPeer} onClose={vi.fn()} />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>
    );

    const { rerender } = render(renderOverlayAndTerm(true));
    await waitFor(() => expect(missingSnaps.at(-1)?.closedReason).toBe("missing_params"));
    await waitFor(() => expect(fakeTermPeer.terminalOpens.length).toBe(1));
    const esc = new KeyboardEvent("keydown", { key: "Escape", code: "Escape", cancelable: true });
    window.dispatchEvent(esc);
    expect(esc.defaultPrevented).toBe(false);
    expect(onAuthCancel).not.toHaveBeenCalled();
    expect(onLockMode).not.toHaveBeenCalled();

    resizeSpy.mockClear();
    rerender(renderOverlayAndTerm(false));
    act(() => {
      Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 390 });
      window.dispatchEvent(new Event("resize"));
    });
    expect(resizeSpy).not.toHaveBeenCalled();
  });

  it("acquires native keep-awake & Web WakeLock when connected in foreground, and releases on collapse, visibility hidden, or disconnect", async () => {
    const releaseWakeLock = vi.fn(async () => {});
    const requestWakeLock = vi.fn(async (_type: "screen") => ({
      release: releaseWakeLock,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    }));
    Object.defineProperty(navigator, "wakeLock", {
      configurable: true,
      writable: true,
      value: { request: requestWakeLock },
    });

    const adapter = createMockAdapter({ kind: "mobile", platform: "ios" });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(buildParams({ sessionId: "s-wake" }));

    const renderViewer = (isActiveForeground: boolean) => (
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          <ViewerPage sessionId="s-wake" isActiveForeground={isActiveForeground} />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>
    );

    const { rerender } = render(renderViewer(true));
    await waitFor(() => expect(peers.length).toBeGreaterThan(0));
    const peer = peers[0];
    if (!peer) throw new Error("expected fake peer");

    // Before connection completes, keep-awake is not enabled
    expect(adapter.mock.setKeepAwakeCalls).toEqual([]);

    // Connecting in foreground enables both native keep-awake and Web WakeLock
    act(() => { peer.connect(); });
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls).toEqual([true]));
    expect(requestWakeLock).toHaveBeenCalledTimes(1);
    expect(requestWakeLock).toHaveBeenCalledWith("screen");

    // Collapsing to background immediately releases keep-awake and Web WakeLock
    rerender(renderViewer(false));
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls).toEqual([true, false]));
    await waitFor(() => expect(releaseWakeLock).toHaveBeenCalledTimes(1));

    // Restoring to foreground re-acquires both
    rerender(renderViewer(true));
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls).toEqual([true, false, true]));
    expect(requestWakeLock).toHaveBeenCalledTimes(2);

    // Document visibility hidden releases keep-awake; visible re-acquires
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      writable: true,
      value: "hidden",
    });
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls).toEqual([true, false, true, false]));
    await waitFor(() => expect(releaseWakeLock).toHaveBeenCalledTimes(2));

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      writable: true,
      value: "visible",
    });
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls).toEqual([true, false, true, false, true]));
    expect(requestWakeLock).toHaveBeenCalledTimes(3);

    // Disconnecting/closing releases keep-awake
    act(() => { peer.close("user_hangup"); });
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls).toEqual([true, false, true, false, true, false]));
    await waitFor(() => expect(releaseWakeLock).toHaveBeenCalledTimes(3));
  });

  it("maintains keep-awake across pooled sessions when a background session closes while another stays in foreground", async () => {
    const releaseWakeLock = vi.fn(async () => {});
    const requestWakeLock = vi.fn(async (_type: "screen") => ({
      release: releaseWakeLock,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    }));
    Object.defineProperty(navigator, "wakeLock", {
      configurable: true,
      writable: true,
      value: { request: requestWakeLock },
    });

    const adapter = createMockAdapter({ kind: "mobile", platform: "ios" });
    const { factory, peers } = createFakePeerFactory();
    await adapter.openViewer(buildParams({ sessionId: "pool-s1" }));
    await adapter.openViewer(buildParams({ sessionId: "pool-s2", addr: "192.168.1.99:21120" }));

    const renderPool = (opts: { mountS1: boolean; activeId: "pool-s1" | "pool-s2" | null }) => (
      <AdapterContext.Provider value={adapter}>
        <PeerFactoryContext.Provider value={factory}>
          {opts.mountS1 ? (
            <ViewerPage sessionId="pool-s1" isActiveForeground={opts.activeId === "pool-s1"} />
          ) : null}
          <ViewerPage sessionId="pool-s2" isActiveForeground={opts.activeId === "pool-s2"} />
        </PeerFactoryContext.Provider>
      </AdapterContext.Provider>
    );

    const { rerender } = render(renderPool({ mountS1: true, activeId: "pool-s1" }));
    await waitFor(() => expect(peers).toHaveLength(2));
    act(() => {
      peers[0]?.connect();
      peers[1]?.connect();
    });
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls).toEqual([true]));

    // Switch foreground from s1 to s2; s2 keeps wake lock active
    rerender(renderPool({ mountS1: true, activeId: "pool-s2" }));
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls.at(-1)).toBe(true));

    // Close/unmount backgrounded s1: keep-awake MUST stay true for foreground s2
    const callsBeforeClose = adapter.mock.setKeepAwakeCalls.length;
    act(() => { peers[0]?.close("user_hangup"); });
    rerender(renderPool({ mountS1: false, activeId: "pool-s2" }));
    await act(async () => { await Promise.resolve(); });
    expect(adapter.mock.setKeepAwakeCalls.slice(callsBeforeClose)).toEqual([]);
    expect(adapter.mock.setKeepAwakeCalls.at(-1)).toBe(true);

    // Only when foreground s2 collapses or disconnects does keep-awake turn false
    rerender(renderPool({ mountS1: false, activeId: null }));
    await waitFor(() => expect(adapter.mock.setKeepAwakeCalls.at(-1)).toBe(false));
  });
});
