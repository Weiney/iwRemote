import { afterEach, describe, expect, it } from "vitest";
import type { HostAuthDialogActionMsg, HostAuthDialogStatePayload } from "@iwr/protocol";
import { createControllerPeer } from "../src/index.js";
import { TEST_PASSWORD, createMockDirectHost, waitFor } from "./direct-host-harness.js";

const cleanups: Array<() => void> = [];
afterEach(() => {
  while (cleanups.length > 0) cleanups.pop()?.();
});

describe("DirectControllerPeer host auth dialog wiring", () => {
  it("tracks host-auth-dialog-state, caches imageJpegBase64 per dialogId, and clears on active:false", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "terminal",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    expect(peer.hostAuthDialog).toEqual({ active: false, canInteract: false });
    const events: HostAuthDialogStatePayload[] = [];
    peer.on("host-auth-dialog-changed", (s) => events.push(s));

    peer.start();
    await waitFor(() => peer.state === "connected");

    host.sendHostAuthDialogState({
      active: true,
      dialogId: 42,
      owner: "coreautha",
      width: 420,
      height: 240,
      imageJpegBase64: "img-first",
      canInteract: true,
      screenRecordingPermitted: true,
    });
    await waitFor(() => events.length === 1);
    expect(peer.hostAuthDialog).toEqual({
      active: true,
      dialogId: 42,
      owner: "coreautha",
      width: 420,
      height: 240,
      imageJpegBase64: "img-first",
      canInteract: true,
      screenRecordingPermitted: true,
    });

    // Metadata update for same dialogId without image preserves cached imageJpegBase64 & screenRecordingPermitted
    host.sendHostAuthDialogState({
      active: true,
      dialogId: 42,
      owner: "SecurityAgent",
      width: 430,
      height: 250,
      canInteract: true,
    });
    await waitFor(() => events.length === 2);
    expect(events[1]).toEqual({
      active: true,
      dialogId: 42,
      owner: "SecurityAgent",
      width: 430,
      height: 250,
      imageJpegBase64: "img-first",
      canInteract: true,
      screenRecordingPermitted: true,
    });

    // Different dialogId without image must NOT inherit previous dialog's cached image or screenRecordingPermitted
    host.sendHostAuthDialogState({
      active: true,
      dialogId: 99,
      owner: "SecurityAgent",
      canInteract: false,
      screenRecordingPermitted: false,
    });
    await waitFor(() => events.length === 3);
    expect(events[2]).toEqual({
      active: true,
      dialogId: 99,
      owner: "SecurityAgent",
      canInteract: false,
      screenRecordingPermitted: false,
    });

    // active: false clears dialog state and forwards optional screenRecordingPermitted
    host.sendHostAuthDialogState({ active: false, canInteract: true, screenRecordingPermitted: true });
    await waitFor(() => events.length === 4);
    expect(events[3]).toEqual({ active: false, canInteract: true, screenRecordingPermitted: true });
    expect(peer.hostAuthDialog).toEqual({ active: false, canInteract: true, screenRecordingPermitted: true });
  });

  it("round-trips click, submitText, and key actions in terminal & control modes and rejects pending on close", async () => {
    const actionsSeen: HostAuthDialogActionMsg[] = [];
    const host = createMockDirectHost({
      onHostAuthDialogAction: (msg) => {
        actionsSeen.push(msg);
        if (msg.op.kind === "submitText" && msg.op.text === "wrong") {
          return { ok: false, active: true, error: "bad_password" };
        }
        return { ok: true, active: msg.op.kind !== "key" };
      },
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "terminal",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    peer.start();
    await waitFor(() => peer.state === "connected");

    const clickRes = await peer.performHostAuthDialogAction?.({ kind: "click", nx: 0.5, ny: 0.75 }, 7);
    expect(clickRes).toMatchObject({ ok: true, active: true });

    const failSubmit = await peer.performHostAuthDialogAction?.(
      { kind: "submitText", text: "wrong", pressEnter: true },
      7,
    );
    expect(failSubmit).toMatchObject({ ok: false, active: true, error: "bad_password" });

    const keyRes = await peer.performHostAuthDialogAction?.({ kind: "key", key: "escape" }, 7);
    expect(keyRes).toMatchObject({ ok: true, active: false });

    expect(actionsSeen.map((a) => ({ dialogId: a.dialogId, op: a.op }))).toEqual([
      { dialogId: 7, op: { kind: "click", nx: 0.5, ny: 0.75 } },
      { dialogId: 7, op: { kind: "submitText", text: "wrong", pressEnter: true } },
      { dialogId: 7, op: { kind: "key", key: "escape" } },
    ]);

    // Pending action rejects cleanly when peer closes
    const hangHost = createMockDirectHost({ ignoreHostAuthDialogAction: true });
    const hangPeer = createControllerPeer({
      target: { addr: hangHost.addr },
      client: { id: "0123456789abcdef", name: "Mac", platform: "macos" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: hangHost.WebSocketImpl,
    });
    cleanups.push(() => hangPeer.close());
    hangPeer.start();
    await waitFor(() => hangPeer.state === "connected");
    const pending = hangPeer.performHostAuthDialogAction?.({ kind: "key", key: "enter" });
    hangPeer.close("user_hangup");
    await expect(pending).rejects.toThrow(/user_hangup/);
  });

  it("allows performHostAuthDialogAction in control mode when only terminal permission is granted", async () => {
    const host = createMockDirectHost({
      rawPermissions: { control: false, clipboard: true, files: true, audio: false, terminal: true },
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Mac", platform: "macos" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    peer.start();
    await waitFor(() => peer.state === "connected");

    const res = await peer.performHostAuthDialogAction?.({ kind: "key", key: "enter" }, 11);
    expect(res).toMatchObject({ ok: true, active: true });
    expect(host.receivedAuthDialogActions).toHaveLength(1);
    expect(host.receivedAuthDialogActions[0]).toMatchObject({
      dialogId: 11,
      op: { kind: "key", key: "enter" },
    });
  });

  it("rejects performHostAuthDialogAction in view and file modes", async () => {
    for (const mode of ["view", "file"] as const) {
      const host = createMockDirectHost({
        rawPermissions: { control: true, clipboard: true, files: true, audio: true, terminal: true },
      });
      const peer = createControllerPeer({
        target: { addr: host.addr },
        client: { id: "0123456789abcdef", name: "Mac", platform: "macos" },
        mode,
        password: TEST_PASSWORD,
        WebSocketImpl: host.WebSocketImpl,
      });
      cleanups.push(() => peer.close());

      peer.start();
      await waitFor(() => peer.state === "connected");

      await expect(
        peer.performHostAuthDialogAction?.({ kind: "key", key: "escape" }),
      ).rejects.toThrow(/permission/i);
      expect(host.receivedAuthDialogActions).toEqual([]);
    }
  });
});
