import { describe, expect, it } from "vitest";
import {
  CHAN_TERMINAL,
  DEFAULT_PERMISSIONS,
  TERMINAL_CHUNK_BYTES,
  buildConnectLink,
  decodeTerminalData,
  encodeTerminalData,
  encodeTerminalDataHeader,
  parseConnectLink,
  parseControlMsg,
  parseCtlHello,
} from "../src/index.js";

describe("protocol terminal wire contract", () => {
  it("exports CHAN_TERMINAL = 0x06, TERMINAL_CHUNK_BYTES = 32KB, and DEFAULT_PERMISSIONS.terminal = true", () => {
    expect(CHAN_TERMINAL).toBe(0x06);
    expect(TERMINAL_CHUNK_BYTES).toBe(32 * 1024);
    expect(DEFAULT_PERMISSIONS.terminal).toBe(true);
  });

  it("accepts mode='terminal' in CtlHello and connect links", () => {
    const ctl = parseCtlHello({
      proto: 3,
      t: "ctl-hello",
      ephemeralPk: "NYBy1jZYgNGu6jKa35EhODhR7SGijjt16WXQ0s0WYlQ=",
      nonce: "sLGys7S1tre4ubq7vL2+vw==",
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "terminal",
    });
    expect(ctl?.mode).toBe("terminal");

    const link = buildConnectLink({
      addr: "192.168.1.50:21120",
      fingerprint: "03396219237f75a6",
      mode: "terminal",
    });
    expect(link).toContain("mode=terminal");
    expect(parseConnectLink(link)).toEqual({
      addr: "192.168.1.50:21120",
      fingerprint: "03396219237f75a6",
      mode: "terminal",
    });
  });

  it("defaults omitted permissions.terminal to true for backward compatibility and preserves false", () => {
    const baseHost = {
      t: "host-info",
      fingerprint: "03396219237f75a6",
      name: "DevBox",
      platform: "macos",
      displays: [],
      activeDisplayId: "1",
      quality: { preset: "balanced", codec: "auto" },
      audio: false,
    };

    const legacy = parseControlMsg({
      ...baseHost,
      permissions: { control: true, clipboard: true, files: true, audio: false },
    });
    expect(legacy?.t === "host-info" && legacy.permissions.terminal).toBe(true);

    const explicitFalse = parseControlMsg({
      ...baseHost,
      permissions: { control: true, clipboard: true, files: true, audio: false, terminal: false },
      capabilities: {
        virtualDisplay: true,
        virtualDisplayDriver: "cgvirtual",
        privacyCurtain: true,
        windowWorkbench: true,
        terminal: true,
      },
    });
    expect(explicitFalse?.t === "host-info" && explicitFalse.permissions.terminal).toBe(false);
    expect(explicitFalse?.t === "host-info" && explicitFalse.capabilities?.terminal).toBe(true);

    const invalidType = parseControlMsg({
      ...baseHost,
      permissions: { control: true, clipboard: true, files: true, audio: false, terminal: "yes" },
    });
    expect(invalidType).toBeNull();
  });

  it("encodes and decodes TerminalDataHeader byte-for-byte ([id_len:u8][id_utf8][raw_bytes])", () => {
    const payload = new Uint8Array([0x1b, 0x5b, 0x33, 0x32, 0x6d, 0x6f, 0x6b]);
    const frame = encodeTerminalData("pty-1", payload);

    // Exact wire check: [5, 'p', 't', 'y', '-', '1', ...payload]
    expect(frame[0]).toBe(5);
    expect(new TextDecoder().decode(frame.subarray(1, 6))).toBe("pty-1");
    expect(Array.from(frame.subarray(6))).toEqual(Array.from(payload));

    const decoded = decodeTerminalData(frame);
    expect(decoded.header).toEqual({ id: "pty-1" });
    expect(Array.from(decoded.bytes)).toEqual(Array.from(payload));

    // Empty payload (e.g. header-only frame) is valid when id is valid
    const emptyFrame = encodeTerminalDataHeader({ id: "t1" });
    expect(decodeTerminalData(emptyFrame)).toEqual({
      header: { id: "t1" },
      bytes: new Uint8Array(0),
    });

    // Rejects invalid lengths & truncated buffers
    expect(() => encodeTerminalData("", payload)).toThrow(/1\.\.=255/);
    expect(() => encodeTerminalData("x".repeat(256), payload)).toThrow(/1\.\.=255/);
    expect(() => decodeTerminalData(new Uint8Array([]))).toThrow(/Empty/);
    expect(() => decodeTerminalData(new Uint8Array([0, 0x61]))).toThrow(/Truncated/);
    expect(() => decodeTerminalData(new Uint8Array([4, 0x61, 0x62]))).toThrow(/Truncated/);
  });

  it("validates all 5 TermMsg variants and rejects out-of-range dimensions", () => {
    expect(
      parseControlMsg({ t: "term-open", id: "pty-1", cols: 120, rows: 36, cwd: "/Users/dev" }),
    ).toEqual({
      t: "term-open",
      id: "pty-1",
      cols: 120,
      rows: 36,
      cwd: "/Users/dev",
    });
    expect(parseControlMsg({ t: "term-open", id: "pty-1", cols: 0, rows: 24 })).toBeNull();
    expect(parseControlMsg({ t: "term-open", id: "pty-1", cols: 80, rows: 5000 })).toBeNull();

    expect(
      parseControlMsg({ t: "term-ready", id: "pty-1", ok: true, shell: "/bin/zsh", error: null }),
    ).toEqual({
      t: "term-ready",
      id: "pty-1",
      ok: true,
      shell: "/bin/zsh",
      error: null,
    });
    expect(
      parseControlMsg({ t: "term-ready", id: "pty-1", ok: false, error: "permission_denied" }),
    ).toEqual({
      t: "term-ready",
      id: "pty-1",
      ok: false,
      error: "permission_denied",
    });

    expect(parseControlMsg({ t: "term-resize", id: "pty-1", cols: 132, rows: 42 })).toEqual({
      t: "term-resize",
      id: "pty-1",
      cols: 132,
      rows: 42,
    });
    expect(parseControlMsg({ t: "term-close", id: "pty-1" })).toEqual({
      t: "term-close",
      id: "pty-1",
    });
    expect(
      parseControlMsg({ t: "term-exit", id: "pty-1", exitCode: 0, reason: "eof" }),
    ).toEqual({
      t: "term-exit",
      id: "pty-1",
      exitCode: 0,
      reason: "eof",
    });
  });
});
