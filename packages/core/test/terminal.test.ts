import { afterEach, describe, expect, it } from "vitest";
import { CHAN_TERMINAL, TERMINAL_CHUNK_BYTES, type HostInfo } from "@iwr/protocol";
import { createControllerPeer } from "../src/index.js";
import { TEST_PASSWORD, createMockDirectHost, waitFor } from "./direct-host-harness.js";

const cleanups: Array<() => void> = [];
afterEach(() => {
  while (cleanups.length > 0) cleanups.pop()?.();
});

describe("DirectControllerPeer terminal channel & mode permission clamping", () => {
  it("clamps permissions per SessionMode and rejects captureScreenshot in terminal mode", async () => {
    const modes = ["control", "view", "file", "terminal"] as const;
    const receivedInfos: Partial<Record<(typeof modes)[number], HostInfo>> = {};

    for (const mode of modes) {
      const host = createMockDirectHost({
        rawPermissions: { control: true, clipboard: true, files: true, audio: true, terminal: true },
      });
      const peer = createControllerPeer({
        target: { addr: host.addr },
        client: { id: "0123456789abcdef", name: "Laptop", platform: "macos" },
        mode,
        password: TEST_PASSWORD,
        WebSocketImpl: host.WebSocketImpl,
      });
      cleanups.push(() => peer.close());
      peer.on("host-info", (info) => {
        receivedInfos[mode] = info;
      });
      peer.start();
      await waitFor(() => peer.state === "connected");

      if (mode === "terminal") {
        await expect(peer.captureScreenshot()).rejects.toThrow(/Screenshot capture not available/);
      }
    }

    expect(receivedInfos.control?.permissions).toEqual({
      control: true,
      clipboard: true,
      files: true,
      audio: true,
      terminal: true,
    });
    expect(receivedInfos.view?.permissions).toEqual({
      control: false,
      clipboard: true,
      files: true,
      audio: true,
      terminal: false,
    });
    expect(receivedInfos.file?.permissions).toEqual({
      control: false,
      clipboard: true,
      files: true,
      audio: false,
      terminal: false,
    });
    expect(receivedInfos.terminal?.permissions).toEqual({
      control: false,
      clipboard: true,
      files: true,
      audio: false,
      terminal: true,
    });
  });

  it("opens PTY, chunks >32KB writes over CHAN_TERMINAL, resizes, closes, and dispatches data & exit", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "terminal",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const inboundChunks: Array<{ id: string; text: string }> = [];
    const exits: Array<{ id: string; exitCode: number | null; reason?: string }> = [];
    peer.on("terminal-data", (id, data) => {
      inboundChunks.push({ id, text: new TextDecoder().decode(data) });
    });
    peer.on("terminal-exit", (id, exitCode, reason) => {
      exits.push({ id, exitCode, reason });
    });

    peer.start();
    await waitFor(() => peer.state === "connected");

    const opened = await peer.openTerminal({ id: "pty-main", cols: 120, rows: 36, cwd: "/tmp" });
    expect(opened).toEqual({ id: "pty-main", shell: "/bin/zsh" });
    expect(host.receivedControl).toContainEqual({
      t: "term-open",
      id: "pty-main",
      cols: 120,
      rows: 36,
      cwd: "/tmp",
    });

    // Write a 70KB string -> must split into 3 CHAN_TERMINAL frames (32KB + 32KB + 6KB)
    const bigInput = "A".repeat(TERMINAL_CHUNK_BYTES * 2 + 6144);
    peer.writeTerminal("pty-main", bigInput);
    await waitFor(() => host.receivedTerminal.length === 3);
    expect(host.receivedTerminal.map((c) => c.bytes.byteLength)).toEqual([
      TERMINAL_CHUNK_BYTES,
      TERMINAL_CHUNK_BYTES,
      6144,
    ]);
    const reassembled = host.receivedTerminal.map((c) => c.text).join("");
    expect(reassembled).toBe(bigInput);

    // Resize & close control messages
    peer.resizeTerminal("pty-main", 140, 44);
    await waitFor(() =>
      host.receivedControl.some((m) => m.t === "term-resize" && m.cols === 140 && m.rows === 44),
    );

    // Host streams terminal output and then exits
    host.sendTerminalData("pty-main", "user@mac ~ % ls\r\n");
    await waitFor(() => inboundChunks.length === 1);
    expect(inboundChunks[0]).toEqual({ id: "pty-main", text: "user@mac ~ % ls\r\n" });

    host.sendTerminalExit("pty-main", 0, "eof");
    await waitFor(() => exits.length === 1);
    expect(exits[0]).toEqual({ id: "pty-main", exitCode: 0, reason: "eof" });

    peer.closeTerminal("pty-main");
    await waitFor(() =>
      host.receivedControl.some((m) => m.t === "term-close" && m.id === "pty-main"),
    );
  });

  it("drops malformed CHAN_TERMINAL frames without closing and rejects pending openTerminal on close()", async () => {
    const host = createMockDirectHost({ ignoreTermOpen: true });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "macos" },
      mode: "terminal",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    const closedReasons: string[] = [];
    const chunks: string[] = [];
    peer.on("closed", (r) => closedReasons.push(r));
    peer.on("terminal-data", (_id, bytes) => chunks.push(new TextDecoder().decode(bytes)));

    peer.start();
    await waitFor(() => peer.state === "connected");

    const pendingPromise = peer.openTerminal({ id: "hang-pty", cols: 80, rows: 24 });

    // Malformed CHAN_TERMINAL frame (id_len=0) is dropped without closing the session
    const badFrame = host.sealRaw(CHAN_TERMINAL, new Uint8Array([0]));
    host.sendRawBinary(badFrame);

    // Subsequent valid terminal data still arrives on the same open session
    host.sendTerminalData("pty-ok", "still alive\r\n");
    await waitFor(() => chunks.length === 1);
    expect(chunks).toEqual(["still alive\r\n"]);
    expect(peer.state).toBe("connected");
    expect(closedReasons).toEqual([]);

    // Closing the peer rejects pending openTerminal
    peer.close("user_hangup");
    await expect(pendingPromise).rejects.toThrow(/user_hangup/);
    await waitFor(() => closedReasons.length === 1);
    expect(closedReasons).toEqual(["user_hangup"]);
  });
});
