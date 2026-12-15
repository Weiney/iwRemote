import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { HostAuthDialogStatePayload, ViewerParams } from "@iwr/protocol";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { ViewerPage } from "../../src/viewer/ViewerPage";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-auth-dlg",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Mac-Studio",
    targetPlatform: "macos",
    mode: "terminal",
    ...patch,
  };
}

async function renderTerminalWithPeer(opts: { params?: ViewerParams; adapter?: MockAdapter } = {}) {
  const adapter = opts.adapter ?? createMockAdapter({ kind: "mobile", canHost: false });
  const { factory, peers } = createFakePeerFactory();
  const params = opts.params ?? buildParams();
  await adapter.openViewer(params);
  const view = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId={params.sessionId} />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0];
  if (!peer) throw new Error("Expected FakePeer instance");
  act(() => void peer.connect());
  return { adapter, peer, ...view };
}

function emitDialog(peer: FakePeer, state: HostAuthDialogStatePayload): void {
  act(() => {
    peer.emit("host-auth-dialog-changed", state);
  });
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Terminal host auth dialog banner & cropped mini-view card", () => {
  it("auto-expands and triggers medium haptic on host-auth-dialog-changed(active: true)", async () => {
    const adapter = createMockAdapter({ kind: "mobile", canHost: false });
    const hapticSpy = vi.fn();
    adapter.triggerHaptic = hapticSpy;
    const { peer } = await renderTerminalWithPeer({ adapter });

    await screen.findByTestId("viewer-terminal-drawer");
    expect(screen.queryByTestId("terminal-host-auth-banner")).not.toBeInTheDocument();

    emitDialog(peer, {
      active: true,
      dialogId: 101,
      owner: "coreautha",
      width: 400,
      height: 200,
      imageJpegBase64: "AQID",
      canInteract: true,
    });

    const banner = await screen.findByTestId("terminal-host-auth-banner");
    expect(banner).toHaveTextContent("coreautha");
    expect(await screen.findByTestId("terminal-host-auth-card")).toBeInTheDocument();
    expect(hapticSpy).toHaveBeenCalledWith("medium");
  });

  it("maps image click coordinates to normalized (nx, ny) and forwards dialogId", async () => {
    const { peer } = await renderTerminalWithPeer();
    await screen.findByTestId("viewer-terminal-drawer");

    emitDialog(peer, {
      active: true,
      dialogId: 55,
      owner: "SecurityAgent",
      imageJpegBase64: "AQID",
      canInteract: true,
    });

    const img = (await screen.findByTestId("terminal-host-auth-image")) as HTMLImageElement;
    vi.spyOn(img, "getBoundingClientRect").mockReturnValue({
      left: 0, top: 0, right: 200, bottom: 100, width: 200, height: 100, x: 0, y: 0,
      toJSON: () => ({}),
    });

    fireEvent.click(img, { clientX: 100, clientY: 75 });

    await waitFor(() => expect(peer.hostAuthDialogActions).toHaveLength(1));
    expect(peer.hostAuthDialogActions[0]).toEqual({ dialogId: 55, op: { kind: "click", nx: 0.5, ny: 0.75 } });
  });

  it("shows distinct fallback for missing permission vs loading preview, submits password, and clears on ok:true", async () => {
    const { peer } = await renderTerminalWithPeer();
    await screen.findByTestId("viewer-terminal-drawer");

    emitDialog(peer, { active: true, dialogId: 87, canInteract: true, screenRecordingPermitted: true });
    expect(await screen.findByTestId("terminal-host-auth-loading-preview")).toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-no-preview")).not.toBeInTheDocument();

    emitDialog(peer, { active: true, dialogId: 88, canInteract: true, screenRecordingPermitted: false });
    expect(await screen.findByTestId("terminal-host-auth-no-preview")).toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-loading-preview")).not.toBeInTheDocument();

    const pwInput = screen.getByTestId("terminal-host-auth-password-input") as HTMLInputElement;
    const submitBtn = screen.getByTestId("terminal-host-auth-submit-btn");
    expect(submitBtn).toBeDisabled();

    peer.hostAuthDialogActionHandler = async () => ({ reqId: "r1", ok: false, active: true, error: "bad_password" });
    fireEvent.change(pwInput, { target: { value: "wrongpass" } });
    if (!pwInput.form) throw new Error("Expected password form");
    fireEvent.submit(pwInput.form);

    await waitFor(() => expect(screen.getByTestId("terminal-host-auth-error")).toBeInTheDocument());
    expect(pwInput.value).toBe("wrongpass");

    peer.hostAuthDialogActionHandler = async () => ({ reqId: "r2", ok: true, active: true });
    fireEvent.change(pwInput, { target: { value: "macpass" } });
    fireEvent.click(submitBtn);

    await waitFor(() => expect(pwInput.value).toBe(""));
    expect(peer.hostAuthDialogActions[1]).toEqual({
      dialogId: 88,
      op: { kind: "submitText", text: "macpass", pressEnter: true },
    });
  });

  it("handles Esc/Enter/Tab actions, minimize/re-expand via button & Escape, and auto-dismisses on active:false", async () => {
    const adapter = createMockAdapter({ kind: "desktop", canHost: true });
    const { peer } = await renderTerminalWithPeer({ adapter, params: buildParams({ mode: "control" }) });

    // Dialog already active before user opens in-session TerminalDrawer -> auto-shows expanded card
    emitDialog(peer, { active: true, dialogId: 12, imageJpegBase64: "AQID", canInteract: true });

    const toolbar = await screen.findByTestId("viewer-toolbar");
    fireEvent.click(within(toolbar).getByRole("button", { name: "远程终端" }));
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    expect(await screen.findByTestId("terminal-host-auth-card")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("terminal-host-auth-enter-btn"));
    await waitFor(() => expect(peer.hostAuthDialogActions).toHaveLength(1));
    fireEvent.click(screen.getByTestId("terminal-host-auth-tab-btn"));
    await waitFor(() => expect(peer.hostAuthDialogActions).toHaveLength(2));
    fireEvent.click(screen.getByTestId("terminal-host-auth-esc-btn"));
    await waitFor(() => expect(peer.hostAuthDialogActions).toHaveLength(3));
    expect(peer.hostAuthDialogActions.map((a) => a.op)).toEqual([
      { kind: "key", key: "enter" },
      { kind: "key", key: "tab" },
      { kind: "key", key: "escape" },
    ]);

    peer.terminalWrites.length = 0;
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true }));
    });
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();
    expect(screen.getByTestId("viewer-terminal-drawer")).toBeInTheDocument();
    expect(peer.terminalWrites).toEqual([]);

    fireEvent.click(screen.getByTestId("terminal-host-auth-toggle-btn"));
    expect(await screen.findByTestId("terminal-host-auth-card")).toBeInTheDocument();

    emitDialog(peer, { active: false, canInteract: false });
    expect(screen.queryByTestId("terminal-host-auth-banner")).not.toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();
  });

  it("renders read-only notice when canInteract is false", async () => {
    const { peer } = await renderTerminalWithPeer();
    await screen.findByTestId("viewer-terminal-drawer");

    emitDialog(peer, { active: true, dialogId: 9, canInteract: false });

    expect(await screen.findByTestId("terminal-host-auth-readonly")).toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-password-input")).not.toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-esc-btn")).not.toBeInTheDocument();
  });

  it("minimizes card and sends zero \\x1b when Escape is pressed on focused terminal textarea", async () => {
    const { peer } = await renderTerminalWithPeer();
    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    const termTextarea = within(drawer).getByTestId("terminal-fallback-input") as HTMLTextAreaElement;
    termTextarea.focus();
    expect(document.activeElement).toBe(termTextarea);

    emitDialog(peer, { active: true, dialogId: 21, imageJpegBase64: "AQID", canInteract: true });

    expect(await screen.findByTestId("terminal-host-auth-card")).toBeInTheDocument();
    expect(document.activeElement).not.toBe(termTextarea);

    termTextarea.focus();
    peer.terminalWrites.length = 0;
    const escEvt = new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true, cancelable: true });
    act(() => {
      termTextarea.dispatchEvent(escEvt);
    });

    expect(escEvt.defaultPrevented).toBe(true);
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();
    expect(screen.getByTestId("viewer-terminal-drawer")).toBeInTheDocument();
    expect(peer.terminalWrites).toEqual([]);
  });

  it("syncs TerminalHostAuthCard BlinkyMark to shy on password focus and error on failed submit", async () => {
    const { peer } = await renderTerminalWithPeer();
    await screen.findByTestId("viewer-terminal-drawer");

    emitDialog(peer, { active: true, dialogId: 33, imageJpegBase64: "AQID", canInteract: true });

    const banner = await screen.findByTestId("terminal-host-auth-banner");
    const bannerMark = within(banner).getByTestId("blinky-mark");
    expect(bannerMark).toHaveClass("iwr-blinky-mark--calm");
    expect(bannerMark).toHaveAttribute("data-blinky-mood", "active");

    const card = await screen.findByTestId("terminal-host-auth-card");
    const cardMark = within(card).getByTestId("blinky-mark");
    const pwInput = screen.getByTestId("terminal-host-auth-password-input");

    expect(cardMark).toHaveClass("iwr-blinky-mark--calm");
    expect(cardMark).toHaveAttribute("data-blinky-mood", "ready");

    fireEvent.focus(pwInput);
    expect(cardMark).toHaveAttribute("data-blinky-mood", "shy");

    fireEvent.blur(pwInput);
    expect(cardMark).toHaveAttribute("data-blinky-mood", "ready");

    peer.hostAuthDialogActionHandler = async () => ({ reqId: "r-err", ok: false, active: true, error: "bad_password" });
    fireEvent.focus(pwInput);
    fireEvent.change(pwInput, { target: { value: "wrong" } });
    fireEvent.click(screen.getByTestId("terminal-host-auth-submit-btn"));
    await screen.findByTestId("terminal-host-auth-error");
    expect(cardMark).toHaveAttribute("data-blinky-mood", "error");

    fireEvent.change(pwInput, { target: { value: "better" } });
    expect(cardMark).toHaveAttribute("data-blinky-mood", "shy");
  });

  it("suppresses auto-re-expansion across new dialogIds after minimize until a new terminal command is submitted", async () => {
    const { peer } = await renderTerminalWithPeer();
    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    const termTextarea = within(drawer).getByTestId("terminal-fallback-input") as HTMLTextAreaElement;

    emitDialog(peer, { active: true, dialogId: 101, owner: "coreautha", imageJpegBase64: "AQID", canInteract: true });
    expect(await screen.findByTestId("terminal-host-auth-card")).toBeInTheDocument();

    termTextarea.focus();
    expect(document.activeElement).toBe(termTextarea);
    act(() => {
      termTextarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", code: "Escape", bubbles: true, cancelable: true }));
    });
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();
    expect(screen.getByTestId("terminal-host-auth-banner")).toBeInTheDocument();
    expect(document.activeElement).toBe(termTextarea);

    // Rapid new dialogId retry for the same owner keeps banner visible without re-expanding card or blurring textarea
    emitDialog(peer, { active: true, dialogId: 102, owner: "coreautha", imageJpegBase64: "AQID", canInteract: true });
    expect(screen.getByTestId("terminal-host-auth-banner")).toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();
    expect(document.activeElement).toBe(termTextarea);

    // Submitting a new terminal command (\r) clears the auto-expand cooldown for subsequent new dialogs
    fireEvent.keyDown(termTextarea, { key: "Enter", code: "Enter", bubbles: true, cancelable: true });
    emitDialog(peer, { active: true, dialogId: 103, owner: "coreautha", imageJpegBase64: "AQID", canInteract: true });
    expect(await screen.findByTestId("terminal-host-auth-card")).toBeInTheDocument();
  });

  it("ignores current and subsequent dialogIds for the same owner until a new command triggers a new dialogId", async () => {
    const { peer } = await renderTerminalWithPeer();
    const drawer = await screen.findByTestId("viewer-terminal-drawer");
    await waitFor(() => expect(peer.terminalOpens).toHaveLength(1));

    const termTextarea = within(drawer).getByTestId("terminal-fallback-input") as HTMLTextAreaElement;

    emitDialog(peer, { active: true, dialogId: 201, owner: "coreautha", imageJpegBase64: "AQID", canInteract: true });
    expect(await screen.findByTestId("terminal-host-auth-banner")).toBeInTheDocument();
    expect(screen.getByTestId("terminal-host-auth-card")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("terminal-host-auth-ignore-btn"));
    expect(screen.queryByTestId("terminal-host-auth-banner")).not.toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();
    await waitFor(() => expect(peer.hostAuthDialogActions).toHaveLength(1));
    expect(peer.hostAuthDialogActions[0]).toEqual({ dialogId: 201, op: { kind: "key", key: "escape" } });

    // Subsequent dialogId for the same owner stays ignored
    emitDialog(peer, { active: true, dialogId: 202, owner: "coreautha", imageJpegBase64: "AQID", canInteract: true });
    expect(screen.queryByTestId("terminal-host-auth-banner")).not.toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();

    // Pressing Enter in terminal keeps the exact same still-open dialogId (202) ignored
    fireEvent.keyDown(termTextarea, { key: "Enter", code: "Enter", bubbles: true, cancelable: true });
    expect(screen.queryByTestId("terminal-host-auth-banner")).not.toBeInTheDocument();
    expect(screen.queryByTestId("terminal-host-auth-card")).not.toBeInTheDocument();

    // A brand-new dialogId (203) spawned after the command surfaces and auto-expands
    emitDialog(peer, { active: true, dialogId: 203, owner: "coreautha", imageJpegBase64: "AQID", canInteract: true });
    expect(await screen.findByTestId("terminal-host-auth-banner")).toBeInTheDocument();
    expect(await screen.findByTestId("terminal-host-auth-card")).toBeInTheDocument();
  });
});
