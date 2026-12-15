import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";
import { resolveLocalEditableTarget } from "../../src/shared/macosEditShortcuts";
import { cleanupApp, renderApp } from "./helpers";

const ORIG_PLATFORM_DESC = Object.getOwnPropertyDescriptor(Navigator.prototype, "platform");

function setNavigatorPlatform(value: string) {
  Object.defineProperty(navigator, "platform", {
    configurable: true,
    get: () => value,
  });
}

function restoreNavigatorPlatform() {
  if (ORIG_PLATFORM_DESC) {
    Object.defineProperty(Navigator.prototype, "platform", ORIG_PLATFORM_DESC);
  }
  delete (navigator as unknown as { platform?: string }).platform;
}

function setNativeMock(invoke: (method: string, params?: Record<string, unknown>) => Promise<unknown>) {
  Object.defineProperty(window, "__IWR_NATIVE__", {
    configurable: true,
    writable: true,
    value: { invoke, onEvent: () => () => {} },
  });
}

function clearNativeMock() {
  delete (window as unknown as { __IWR_NATIVE__?: unknown }).__IWR_NATIVE__;
}

afterEach(() => {
  cleanupApp();
  restoreNavigatorPlatform();
  clearNativeMock();
  vi.restoreAllMocks();
});

describe("macOS local editable input shortcuts", () => {
  it("Cmd+A selects all text synchronously in ConnectCard address input and calls preventDefault", async () => {
    setNavigatorPlatform("MacIntel");
    const user = userEvent.setup();
    const adapter = createMockAdapter({ lanPeers: [] });
    await renderApp(adapter);

    const addrInput = (await screen.findByLabelText("目标地址")) as HTMLInputElement;
    await user.type(addrInput, "10.5.3.91:21121");
    addrInput.focus();
    addrInput.setSelectionRange(3, 3);
    expect(addrInput.selectionStart).toBe(3);
    expect(addrInput.selectionEnd).toBe(3);

    const evt = new KeyboardEvent("keydown", {
      key: "a",
      code: "KeyA",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    const notCanceled = addrInput.dispatchEvent(evt);
    expect(notCanceled).toBe(false);
    expect(evt.defaultPrevented).toBe(true);
    expect(addrInput.selectionStart).toBe(0);
    expect(addrInput.selectionEnd).toBe("10.5.3.91:21121".length);
  });

  it("Cmd+C/V/X/Z/Shift+Z in ConnectCard address input invoke native perform_edit_action on macOS", async () => {
    setNavigatorPlatform("MacIntel");
    const invoke = vi.fn().mockResolvedValue({ ok: true });
    setNativeMock(invoke);

    const user = userEvent.setup();
    const adapter = createMockAdapter({ lanPeers: [] });
    await renderApp(adapter);

    const addrInput = (await screen.findByLabelText("目标地址")) as HTMLInputElement;
    await user.type(addrInput, "10.5.3.91:21121");
    addrInput.focus();

    const combos: Array<{
      key: string;
      code: string;
      shiftKey?: boolean;
      expectedAction: string;
    }> = [
      { key: "c", code: "KeyC", expectedAction: "copy" },
      { key: "v", code: "KeyV", expectedAction: "paste" },
      { key: "x", code: "KeyX", expectedAction: "cut" },
      { key: "z", code: "KeyZ", expectedAction: "undo" },
      { key: "z", code: "KeyZ", shiftKey: true, expectedAction: "redo" },
    ];

    for (const combo of combos) {
      const evt = new KeyboardEvent("keydown", {
        key: combo.key,
        code: combo.code,
        metaKey: true,
        shiftKey: Boolean(combo.shiftKey),
        bubbles: true,
        cancelable: true,
      });
      addrInput.dispatchEvent(evt);
      expect(evt.defaultPrevented).toBe(true);
    }

    expect(invoke.mock.calls).toEqual([
      ["perform_edit_action", { action: "copy" }],
      ["perform_edit_action", { action: "paste" }],
      ["perform_edit_action", { action: "cut" }],
      ["perform_edit_action", { action: "undo" }],
      ["perform_edit_action", { action: "redo" }],
    ]);
  });

  it("ViewerPage .iwr-keysink still forwards Cmd+A and Cmd+C to remote host without calling perform_edit_action", async () => {
    setNavigatorPlatform("MacIntel");
    const invoke = vi.fn().mockResolvedValue({ ok: true });
    setNativeMock(invoke);

    const adapter = createMockAdapter();
    await adapter.openViewer({
      sessionId: "s-mac-viewer",
      addr: "192.168.1.88:21120",
      expectedFingerprint: "f1e2d3c4b5a69788",
      targetName: "Mac-Host",
      targetPlatform: "macos",
      mode: "control",
    });

    const { factory, peers } = createFakePeerFactory();
    await renderApp(adapter, "#/view/s-mac-viewer", { peerFactory: factory });
    await waitFor(() => expect(peers).toHaveLength(1));
    const peer = peers[0]!;
    act(() => void peer.connect());

    const keysink = await waitFor(() => {
      const el = document.querySelector<HTMLInputElement>("[data-iwr-keysink]");
      if (!el) throw new Error("keysink not mounted");
      return el;
    });
    keysink.focus();
    expect(document.activeElement).toBe(keysink);

    fireEvent.keyDown(keysink, { key: "Meta", code: "MetaLeft", metaKey: true });
    fireEvent.keyDown(keysink, { key: "a", code: "KeyA", metaKey: true });
    fireEvent.keyUp(keysink, { key: "a", code: "KeyA", metaKey: true });
    fireEvent.keyDown(keysink, { key: "c", code: "KeyC", metaKey: true });
    fireEvent.keyUp(keysink, { key: "c", code: "KeyC", metaKey: true });
    fireEvent.keyUp(keysink, { key: "Meta", code: "MetaLeft", metaKey: false });

    expect(invoke).not.toHaveBeenCalledWith("perform_edit_action", expect.anything());
    expect(peer.inputs).toContainEqual({ t: "kd", code: "KeyA" });
    expect(peer.inputs).toContainEqual({ t: "kd", code: "KeyC" });
  });

  it("treats xterm-helper-textarea as xterm (allows Cmd+C/V native dispatch, ignores Cmd+A) and excludes softkb & checkboxes", async () => {
    setNavigatorPlatform("MacIntel");
    const invoke = vi.fn().mockResolvedValue({ ok: true });
    setNativeMock(invoke);

    const adapter = createMockAdapter({ lanPeers: [] });
    await renderApp(adapter);

    const xtermArea = document.createElement("textarea");
    xtermArea.className = "xterm-helper-textarea";
    xtermArea.value = "";
    document.body.appendChild(xtermArea);
    xtermArea.focus();

    const cmdA = new KeyboardEvent("keydown", {
      key: "a",
      code: "KeyA",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    xtermArea.dispatchEvent(cmdA);
    expect(cmdA.defaultPrevented).toBe(false);

    const cmdC = new KeyboardEvent("keydown", {
      key: "c",
      code: "KeyC",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    xtermArea.dispatchEvent(cmdC);
    expect(cmdC.defaultPrevented).toBe(true);
    expect(invoke).toHaveBeenCalledWith("perform_edit_action", { action: "copy" });

    xtermArea.remove();

    // When __iwrXtermCopy is attached (real xterm instance), Cmd+C invokes it & calls preventDefault even without __IWR_NATIVE__
    clearNativeMock();
    const xtermWithCopy = document.createElement("textarea") as HTMLTextAreaElement & {
      __iwrXtermCopy?: () => boolean;
    };
    xtermWithCopy.className = "xterm-helper-textarea";
    const copySpy = vi.fn(() => true);
    xtermWithCopy.__iwrXtermCopy = copySpy;
    document.body.appendChild(xtermWithCopy);
    xtermWithCopy.focus();

    const cmdCWithHook = new KeyboardEvent("keydown", {
      key: "c",
      code: "KeyC",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    xtermWithCopy.dispatchEvent(cmdCWithHook);
    expect(copySpy).toHaveBeenCalledTimes(1);
    expect(cmdCWithHook.defaultPrevented).toBe(true);

    // When __iwrXtermCopy returns false (no selection), Cmd+C does not preventDefault
    copySpy.mockReturnValueOnce(false);
    const cmdCEmptySel = new KeyboardEvent("keydown", {
      key: "c",
      code: "KeyC",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    xtermWithCopy.dispatchEvent(cmdCEmptySel);
    expect(copySpy).toHaveBeenCalledTimes(2);
    expect(cmdCEmptySel.defaultPrevented).toBe(false);
    xtermWithCopy.remove();

    const softKb = document.createElement("textarea");
    softKb.setAttribute("data-iwr-softkb", "");
    const checkbox = document.createElement("input");
    checkbox.type = "checkbox";
    expect(resolveLocalEditableTarget(softKb)).toBeNull();
    expect(resolveLocalEditableTarget(checkbox)).toBeNull();
  });
});
