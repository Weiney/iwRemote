import { afterEach, describe, expect, it, vi } from "vitest";
import {
  AUDIO_CODEC_IMA_ADPCM,
  CHAN_AUDIO,
  CHAN_CLIPBOARD_IMAGE,
  CHAN_CONTROL,
  CHAN_FILE,
  CHAN_SCREENSHOT,
  CHAN_VIDEO,
  CLIPBOARD_IMAGE_MAX_BYTES,
  DirectionalCipher,
  PROTOCOL_VERSION,
  H264_FLAG_KEYFRAME,
  TILE_FLAG_KEYFRAME,
  TILE_FLAG_LOSSLESS_SETTLE,
  VIDEO_CODEC_H264,
  VIDEO_CODEC_JPEG,
  VIDEO_CODEC_TILED,
  computePasswordProof,
  computeTranscriptHash,
  decodeClipboardImageChunk,
  derivePasswordKey,
  deriveSessionKeys,
  encodeAudioFrameHeader,
  encodeFileChunk,
  encodeH264VideoPayload,
  encodeImaAdpcmStereo,
  encodeTiledVideoPayload,
  encodeVideoFrame,
  encodeVideoFrameHeader,
  fileSourceFromBytes,
  fromBase64,
  memorySink,
  parseControlMsg,
  parseCtlHello,
  parseJson,
  randomBytes,
  timingSafeEqual,
  toBase64,
  x25519Keypair,
  x25519SharedSecret,
  type AuthFailReason,
  type ClipboardImageChunkHeader,
  type ConnectionStats,
  type ControlMsg,
  type DecodedAudioFrame,
  type DirectVideoFrame,
  type FileSink,
  type FileSource,
  type HostInfo,
  type RemoteCursorShape,
  type ScreenLockStatePayload,
  type TextInputFocusState,
  type TransferInfo,
} from "@iwr/protocol";
import { createControllerPeer } from "../src/index.js";
import {
  DirectWsNetwork,
  TEST_ITERATIONS,
  TEST_PASSWORD,
  createMockDirectHost,
  makeEd25519Signer,
  waitFor,
} from "./direct-host-harness.js";

const cleanups: Array<() => void> = [];
afterEach(() => {
  while (cleanups.length > 0) cleanups.pop()!();
  vi.useRealTimers();
});

describe("DirectControllerPeer features, video-ack, AEAD monotonic guard, screenshot & files", () => {
  it("Review Focus #2: tampered Poly1305 tag or replayed/out-of-order seq immediately closes with protocol_error", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    const closed: string[] = [];
    peer.on("closed", (r) => closed.push(r));
    peer.start();
    await waitFor(() => peer.state === "connected");

    // Send a frame with tampered authentication tag
    const validSealed = host.sealRaw(
      CHAN_CONTROL,
      new TextEncoder().encode('{"t":"privacy-state","enabled":true}'),
    );
    const tampered = validSealed.slice();
    tampered[tampered.length - 1]! ^= 0x01;
    host.sendRawBinary(tampered);

    await waitFor(() => closed.length === 1);
    expect(closed).toEqual(["protocol_error"]);

    // Second connection: test skipped/replayed sequence number
    const host2 = createMockDirectHost();
    const peer2 = createControllerPeer({
      target: { addr: host2.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host2.WebSocketImpl,
    });
    cleanups.push(() => peer2.close());
    const closed2: string[] = [];
    peer2.on("closed", (r) => closed2.push(r));
    peer2.start();
    await waitFor(() => peer2.state === "connected");

    // Seal two frames, drop the first, send the second -> out-of-order seq!
    const _dropped = host2.sealRaw(
      CHAN_CONTROL,
      new TextEncoder().encode('{"t":"privacy-state","enabled":false}'),
    );
    void _dropped;
    const skippedSeq = host2.sealRaw(
      CHAN_CONTROL,
      new TextEncoder().encode('{"t":"privacy-state","enabled":true}'),
    );
    host2.sendRawBinary(skippedSeq);

    await waitFor(() => closed2.length === 1);
    expect(closed2).toEqual(["protocol_error"]);
  });

  it("emits DirectVideoFrame on 0x03, sends video-ack (auto & manual), and emits direct ConnectionStats", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      quality: { preset: "hd", codec: "jpeg" },
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const frames: DirectVideoFrame[] = [];
    const stats: ConnectionStats[] = [];
    peer.on("frame", (f) => frames.push(f));
    peer.on("stats", (s) => stats.push(s));
    peer.start();
    await waitFor(() => peer.state === "connected");

    await waitFor(() => host.receivedControl.some((m) => m.t === "set-quality"));

    host.sendVideoFrame(1, 1280, 720, new Uint8Array(2048).fill(0xaa));
    host.sendVideoFrame(2, 1280, 720, new Uint8Array(2048).fill(0xbb));

    await waitFor(() => frames.length === 2);
    expect(frames[0]?.seq).toBe(1);
    expect(frames[0]?.codec).toBe("jpeg");
    expect(frames[1]?.seq).toBe(2);

    await waitFor(() => host.receivedControl.filter((m) => m.t === "video-ack").length === 2);
    expect(host.receivedControl.filter((m) => m.t === "video-ack")).toEqual([
      { t: "video-ack", seq: 1 },
      { t: "video-ack", seq: 2 },
    ]);

    const st = await waitFor(() => stats.find((s) => s.rttMs !== null && s.width === 1280));
    expect(st.route).toBe("direct");
    expect(st.codec).toBe("JPEG");
    expect(st.fps).toBeGreaterThanOrEqual(0);
    expect(st.bitrateKbps).toBeGreaterThanOrEqual(0);

    // Also verify manualVideoAck: true waits for peer.ackFrame(seq)
    const hostManual = createMockDirectHost();
    const peerManual = createControllerPeer({
      target: { addr: hostManual.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      manualVideoAck: true,
      WebSocketImpl: hostManual.WebSocketImpl,
    });
    cleanups.push(() => peerManual.close());
    const manualFrames: DirectVideoFrame[] = [];
    peerManual.on("frame", (f) => manualFrames.push(f));
    peerManual.start();
    await waitFor(() => peerManual.state === "connected");

    hostManual.sendVideoFrame(7, 800, 600);
    await waitFor(() => manualFrames.length === 1);
    await new Promise((r) => setTimeout(r, 20));
    expect(hostManual.receivedControl.some((m) => m.t === "video-ack")).toBe(false);
    peerManual.ackFrame(7);
    await waitFor(() =>
      hostManual.receivedControl.some((m) => m.t === "video-ack" && m.seq === 7),
    );
  });

  it("handles input (control vs view), virtual display, privacy curtain, clipboard, notices, and workbench", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const displayChanges: string[] = [];
    const privacyStates: boolean[] = [];
    const clipboards: string[] = [];
    const notices: string[] = [];
    peer.on("display-changed", (_d, active) => displayChanges.push(active));
    peer.on("privacy-state", (e) => privacyStates.push(e));
    peer.on("clipboard", (t) => clipboards.push(t));
    peer.on("notice", (n) => notices.push(n.code));

    peer.start();
    await waitFor(() => peer.state === "connected");

    peer.sendInput({ t: "mm", x: 0.25, y: 0.75 });
    peer.sendInput({ t: "kd", code: "KeyA" });
    await waitFor(() => host.receivedInput.length === 2);
    expect(host.receivedInput).toEqual([
      { t: "mm", x: 0.25, y: 0.75 },
      { t: "kd", code: "KeyA" },
    ]);

    peer.reportViewport?.({ width: 393, height: 852, scaleFactor: 3 });
    await waitFor(() =>
      host.receivedControl.some(
        (m) => m.t === "client-viewport" && m.width === 393 && m.height === 852 && m.scaleFactor === 3,
      ),
    );

    peer.configureVirtualDisplay({
      action: "ensure",
      preset: "phone",
      width: 393,
      height: 852,
      scaleFactor: 2,
    });
    await waitFor(() => displayChanges.includes("vdd-1"));
    expect(peer.hostInfo?.activeDisplayId).toBe("vdd-1");

    peer.setPrivacyCurtain(true);
    await waitFor(() => privacyStates.includes(true));
    expect(peer.hostInfo?.privacyCurtain).toBe(true);

    const windows = await peer.listWindows();
    expect(windows).toEqual([{ id: "hwnd-1", title: "Terminal", appName: "pwsh", minimized: false }]);
    peer.windowAction("hwnd-1", "left-half");
    await waitFor(() =>
      host.receivedControl.some((m) => m.t === "window-action" && m.action === "left-half"),
    );

    peer.sendClipboard("hello host");
    await waitFor(() =>
      host.receivedControl.some((m) => m.t === "clipboard" && m.text === "hello host"),
    );
    host.sendHostControl({ t: "clipboard", text: "from host" });
    host.sendHostControl({ t: "notice", level: "warn", code: "vdd_fallback", text: "Fallback" });
    await waitFor(() => clipboards.includes("from host") && notices.includes("vdd_fallback"));

    // View mode ignores input
    const peerView = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "fedcba9876543210", name: "Viewer", platform: "web" },
      mode: "view",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peerView.close());
    peerView.start();
    await waitFor(() => peerView.state === "connected");
    const countBefore = host.receivedInput.length;
    peerView.sendInput({ t: "kd", code: "KeyZ" });
    await new Promise((r) => setTimeout(r, 25));
    expect(host.receivedInput.length).toBe(countBefore);
  });

  it("reassembles multi-chunk 0x05 lossless PNG screenshots in both result-first and slices-first order", async () => {
    for (const slicesBeforeResult of [false, true]) {
      const host = createMockDirectHost({ slicesBeforeResult });
      const peer = createControllerPeer({
        target: { addr: host.addr },
        client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
        mode: "control",
        password: TEST_PASSWORD,
        WebSocketImpl: host.WebSocketImpl,
      });
      cleanups.push(() => peer.close());
      peer.start();
      await waitFor(() => peer.state === "connected");

      const shot = await peer.captureScreenshot();
      expect(shot.width).toBe(393);
      expect(shot.height).toBe(852);
      expect(fromBase64(shot.dataB64)).toEqual(host.screenshotBytes);
    }
  });

  it("streams multi-chunk >64 KiB file upload and download byte-identically on 0x04 + 0x01", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    const transfers: TransferInfo[] = [];
    peer.on("transfer", (t) => transfers.push({ ...t }));
    peer.start();
    await waitFor(() => peer.state === "connected");

    const listing = await peer.listFiles(null);
    expect(listing.path).toBe("C:\\Downloads");

    // Upload 150 KiB (3 chunks)
    const uploadBytes = randomBytes(150 * 1024 + 19);
    const upId = peer.upload(fileSourceFromBytes("..\\report.bin", uploadBytes), "C:\\Inbox");
    const upDone = await waitFor(() => transfers.find((t) => t.id === upId && t.state === "done"));
    expect(upDone.path).toBe("C:\\Downloads\\report.bin");
    const savedOnHost = host.uploadedFiles.get(upId)!;
    expect(savedOnHost.name).toBe("report.bin");
    expect(savedOnHost.targetDir).toBe("C:\\Inbox");
    expect(savedOnHost.bytes).toEqual(uploadBytes);

    // Download 180 KiB (3 chunks)
    const downloadBytes = randomBytes(180 * 1024 + 7);
    host.downloadableFiles.set("C:\\Downloads\\archive.bin", downloadBytes);
    const sink = memorySink("C:\\Local\\archive.bin");
    const dlId = peer.download("C:\\Downloads\\archive.bin", sink);
    const dlDone = await waitFor(() => transfers.find((t) => t.id === dlId && t.state === "done"));
    expect(dlDone.path).toBe("C:\\Local\\archive.bin");
    expect(sink.closed).toBe(true);
    expect(sink.result()).toEqual(downloadBytes);
  });

  it("sends file-ack on CHAN_CONTROL only after dl.sink.write() resolves for each download chunk", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    const transfers: TransferInfo[] = [];
    peer.on("transfer", (t) => transfers.push({ ...t }));
    peer.start();
    await waitFor(() => peer.state === "connected");

    const payload = randomBytes(130 * 1024 + 11); // 3 chunks (64 KiB, 64 KiB, 2 KiB + 11 B)
    host.downloadableFiles.set("C:\\Downloads\\windowed.bin", payload);

    const pendingWrites: Array<{ len: number; release: () => void }> = [];
    const chunks: Uint8Array[] = [];
    const gatedSink: FileSink = {
      write(chunk) {
        chunks.push(chunk.slice());
        return new Promise<void>((resolve) => {
          pendingWrites.push({ len: chunk.byteLength, release: resolve });
        });
      },
      async close() {
        return "C:\\Local\\windowed.bin";
      },
      async abort() {},
    };

    const dlId = peer.download("C:\\Downloads\\windowed.bin", gatedSink);
    await waitFor(() => pendingWrites.length === 1);
    await new Promise((r) => setTimeout(r, 20));
    // First sink.write() has NOT resolved yet -> zero file-ack sent!
    expect(host.receivedControl.filter((m) => m.t === "file-ack")).toEqual([]);

    // Release chunks one by one and confirm file-ack matches each written byte count
    while (true) {
      const next = pendingWrites.shift();
      if (next) {
        next.release();
      }
      if (transfers.some((t) => t.id === dlId && t.state === "done")) break;
      await new Promise((r) => setTimeout(r, 5));
    }

    const acks = host.receivedControl.filter((m) => m.t === "file-ack" && m.id === dlId);
    expect(acks).toHaveLength(3);
    const totalAcked = acks.reduce((sum, m) => sum + (m.t === "file-ack" ? m.bytes : 0), 0);
    expect(totalAcked).toBe(payload.byteLength);
  });

  it("supports createDirectory() and pullClipboard() success, error, and close rejection", async () => {
    const host = createMockDirectHost({ remoteClipboard: "remote-secret-text" });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    peer.start();
    await waitFor(() => peer.state === "connected");

    const createdPath = await peer.createDirectory!("C:\\Users\\alice", "Projects");
    expect(createdPath).toBe("C:\\Users\\alice\\Projects");
    expect(host.receivedControl).toContainEqual(
      expect.objectContaining({ t: "fs-mkdir", parent: "C:\\Users\\alice", name: "Projects" }),
    );

    const pulled = await peer.pullClipboard!();
    expect(pulled).toBe("remote-secret-text");
    expect(host.receivedControl).toContainEqual(expect.objectContaining({ t: "clipboard-pull" }));

    // Error responses reject cleanly
    const errHost = createMockDirectHost({
      mkdirError: "Permission denied",
      remoteClipboardError: "Clipboard locked",
    });
    const errPeer = createControllerPeer({
      target: { addr: errHost.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: errHost.WebSocketImpl,
    });
    cleanups.push(() => errPeer.close());
    errPeer.start();
    await waitFor(() => errPeer.state === "connected");

    await expect(errPeer.createDirectory!("C:\\Windows", "Blocked")).rejects.toThrow("Permission denied");
    await expect(errPeer.pullClipboard!()).rejects.toThrow("Clipboard locked");
  });

  it("closes with timeout after 12s when host ignores pings in connected state", async () => {
    const host = createMockDirectHost({
      ignorePing: true,
      methods: ["approve"],
      approve: async () => true,
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const closedReasons: string[] = [];
    peer.on("auth-required", () => peer.requestApproval());
    peer.on("closed", (r) => closedReasons.push(r));

    vi.useFakeTimers();
    peer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(peer.state).toBe("connected");

    // Still alive at 11s (below 12s pong watchdog threshold)
    await vi.advanceTimersByTimeAsync(11_000);
    expect(peer.state).toBe("connected");
    expect(closedReasons).toEqual([]);

    // Exceeds 12s pong watchdog threshold -> closes with "timeout"
    await vi.advanceTimersByTimeAsync(2_000);
    expect(peer.state).toBe("closed");
    expect(closedReasons).toEqual(["timeout"]);
  });

  it("emits auth-failed('timeout') and closes with 'timeout' if approval hangs for 35s", async () => {
    const host = createMockDirectHost({
      methods: ["approve"],
      approve: () => new Promise<boolean>(() => {}), // never resolves
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPad", platform: "ios" },
      mode: "control",
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const authFailed: AuthFailReason[] = [];
    const closedReasons: string[] = [];
    peer.on("auth-required", () => peer.requestApproval());
    peer.on("auth-failed", (r) => authFailed.push(r));
    peer.on("closed", (r) => closedReasons.push(r));

    vi.useFakeTimers();
    peer.start();
    await vi.advanceTimersByTimeAsync(100);
    expect(peer.state).toBe("awaiting-approval");

    await vi.advanceTimersByTimeAsync(34_000);
    expect(peer.state).toBe("awaiting-approval");
    expect(authFailed).toEqual([]);

    await vi.advanceTimersByTimeAsync(1_500);
    expect(authFailed).toEqual(["timeout"]);
    expect(closedReasons).toEqual(["timeout"]);
    expect(peer.state).toBe("closed");
  });

  it("negotiates stream-caps on connect, decodes VIDEO_CODEC_TILED frames, and emits cursor shapes", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const frames: DirectVideoFrame[] = [];
    const stats: ConnectionStats[] = [];
    const cursors: RemoteCursorShape[] = [];
    peer.on("frame", (f) => frames.push(f));
    peer.on("stats", (s) => stats.push(s));
    peer.on("cursor", (c) => cursors.push(c));
    peer.start();
    await waitFor(() => peer.state === "connected");

    await waitFor(() => host.receivedControl.some((m) => m.t === "stream-caps"));
    expect(host.receivedControl.filter((m) => m.t === "stream-caps")).toEqual([
      {
        t: "stream-caps",
        tiledCodec: true,
        maxInflight: 8,
        losslessSettle: true,
        cursorShape: true,
      },
    ]);

    const tiledPayload = encodeTiledVideoPayload({
      flags: TILE_FLAG_KEYFRAME,
      tiles: [{ x: 0, y: 0, w: 640, h: 480, codec: "jpeg", bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]) }],
    });
    host.sendRawBinary(
      host.sealRaw(
        CHAN_VIDEO,
        encodeVideoFrame(
          { codec: VIDEO_CODEC_TILED, frameSeq: 10, width: 1280, height: 720, timestampMs: 1000 },
          tiledPayload,
        ),
      ),
    );
    await waitFor(() => frames.length === 1);
    expect(frames[0]?.codec).toBe("tiled");
    expect(frames[0]?.flags).toBe(TILE_FLAG_KEYFRAME);
    expect(frames[0]?.tiles).toHaveLength(1);
    expect(frames[0]?.tiles?.[0]).toEqual({
      x: 0,
      y: 0,
      w: 640,
      h: 480,
      codec: "jpeg",
      bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
    });

    const settlePayload = encodeTiledVideoPayload({
      flags: TILE_FLAG_LOSSLESS_SETTLE,
      tiles: [{ x: 10, y: 20, w: 128, h: 128, codec: "png", bytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47]) }],
    });
    host.sendRawBinary(
      host.sealRaw(
        CHAN_VIDEO,
        encodeVideoFrame(
          { codec: VIDEO_CODEC_TILED, frameSeq: 11, width: 1280, height: 720, timestampMs: 1050 },
          settlePayload,
        ),
      ),
    );
    await waitFor(() => frames.length === 2);
    const st = await waitFor(() => stats.find((s) => s.codec === "LOSSLESS"));
    expect(st.codec).toBe("LOSSLESS");

    host.sendHostControl({ t: "cursor-shape", shape: "text" });
    await waitFor(() => cursors.includes("text"));
    expect(peer.cursorShape).toBe("text");

    // Dynamic setCursorShapeEnabled sends updated stream-caps when changed, skips redundant calls
    expect(typeof peer.setCursorShapeEnabled).toBe("function");
    peer.setCursorShapeEnabled?.(true);
    peer.setCursorShapeEnabled?.(false);
    await waitFor(() => host.receivedControl.filter((m) => m.t === "stream-caps").length === 2);
    expect(host.receivedControl.filter((m) => m.t === "stream-caps").at(-1)).toEqual({
      t: "stream-caps",
      tiledCodec: true,
      maxInflight: 8,
      losslessSettle: true,
      cursorShape: false,
    });
    peer.setCursorShapeEnabled?.(true);
    await waitFor(() => host.receivedControl.filter((m) => m.t === "stream-caps").length === 3);
    expect(host.receivedControl.filter((m) => m.t === "stream-caps").at(-1)).toEqual({
      t: "stream-caps",
      tiledCodec: true,
      maxInflight: 8,
      losslessSettle: true,
      cursorShape: true,
    });
  });

  it("supports enableTextFocus / setTextFocusEnabled in stream-caps and emits text-input-focus events", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      enableCursorShape: false,
      enableTextFocus: true,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const focusEvents: TextInputFocusState[] = [];
    peer.on("text-input-focus", (s) => focusEvents.push(s));
    peer.start();
    await waitFor(() => peer.state === "connected");

    await waitFor(() => host.receivedControl.some((m) => m.t === "stream-caps"));
    expect(host.receivedControl.filter((m) => m.t === "stream-caps")).toEqual([
      {
        t: "stream-caps",
        tiledCodec: true,
        maxInflight: 8,
        losslessSettle: true,
        cursorShape: false,
        textFocus: true,
      },
    ]);

    host.sendHostControl({
      t: "text-input-focus",
      editable: true,
      elementId: "ax-1",
      caretRect: { x: 0.1, y: 0.72, width: 0.5, height: 0.06 },
    });
    host.sendHostControl({ t: "text-input-focus", editable: false });

    await waitFor(() => focusEvents.length === 2);
    expect(focusEvents).toEqual([
      {
        editable: true,
        elementId: "ax-1",
        caretRect: { x: 0.1, y: 0.72, width: 0.5, height: 0.06 },
      },
      { editable: false },
    ]);

    // Redundant call does not resend; toggling sends updated stream-caps
    peer.setTextFocusEnabled?.(true);
    peer.setTextFocusEnabled?.(false);
    await waitFor(() => host.receivedControl.filter((m) => m.t === "stream-caps").length === 2);
    expect(host.receivedControl.filter((m) => m.t === "stream-caps").at(-1)).toEqual({
      t: "stream-caps",
      tiledCodec: true,
      maxInflight: 8,
      losslessSettle: true,
      cursorShape: false,
      textFocus: false,
    });
  });

  it("supports outputScalePermille option & setOutputScalePermille, omitting when default 1000 unless explicitly set", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPad", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      outputScalePermille: 500,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    peer.start();
    await waitFor(() => peer.state === "connected");
    await waitFor(() => host.receivedControl.some((m) => m.t === "stream-caps"));

    expect(host.receivedControl.filter((m) => m.t === "stream-caps")).toEqual([
      {
        t: "stream-caps",
        tiledCodec: true,
        maxInflight: 8,
        losslessSettle: true,
        cursorShape: true,
        outputScalePermille: 500,
      },
    ]);

    // Redundant call does not resend; changing to 1000 resends explicitly
    peer.setOutputScalePermille?.(500);
    peer.setOutputScalePermille?.(1000);
    await waitFor(() => host.receivedControl.filter((m) => m.t === "stream-caps").length === 2);
    expect(host.receivedControl.filter((m) => m.t === "stream-caps").at(-1)).toEqual({
      t: "stream-caps",
      tiledCodec: true,
      maxInflight: 8,
      losslessSettle: true,
      cursorShape: true,
      outputScalePermille: 1000,
    });
  });

  it("drops malformed video/screenshot frames with video-ack without closing, and fails only affected file transfer on corrupt chunk", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      manualVideoAck: true,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const frames: DirectVideoFrame[] = [];
    const closedReasons: string[] = [];
    const transfers: TransferInfo[] = [];
    const statsList: ConnectionStats[] = [];
    peer.on("frame", (f) => frames.push(f));
    peer.on("closed", (r) => closedReasons.push(r));
    peer.on("transfer", (t) => transfers.push({ ...t }));
    peer.on("stats", (s) => statsList.push(s));

    peer.start();
    await waitFor(() => peer.state === "connected");

    // 1. Malformed tiled video frame (header valid, tiled payload truncated) -> dropped, ack sent for seq 91, session stays connected
    const badTiledHeader = encodeVideoFrameHeader({
      codec: VIDEO_CODEC_TILED,
      frameSeq: 91,
      width: 1280,
      height: 720,
      timestampMs: 1000,
    });
    const badTiledFrame = new Uint8Array(badTiledHeader.length + 1);
    badTiledFrame.set(badTiledHeader, 0);
    badTiledFrame[badTiledHeader.length] = 0x01; // < 3 byte tiled header
    host.sendRawBinary(host.sealRaw(CHAN_VIDEO, badTiledFrame));

    // 2. Malformed video frame with invalid codec 99 (seq 92) -> dropped, ack sent for seq 92
    const badCodecHdr = encodeVideoFrameHeader({
      codec: VIDEO_CODEC_JPEG,
      frameSeq: 92,
      width: 1280,
      height: 720,
      timestampMs: 1001,
    });
    badCodecHdr[0] = 99;
    host.sendRawBinary(host.sealRaw(CHAN_VIDEO, badCodecHdr));

    // 3. Malformed screenshot chunk -> dropped without closing
    host.sendRawBinary(host.sealRaw(CHAN_SCREENSHOT, new Uint8Array([0])));

    // 4. Subsequent valid video frame still arrives normally
    host.sendVideoFrame(93, 1280, 720, new Uint8Array([0xff, 0xd8, 0xff, 0xd9]));

    await waitFor(() => frames.some((f) => f.seq === 93));
    expect(frames.map((f) => f.seq)).toEqual([93]);
    await waitFor(() =>
      host.receivedControl.some((m) => m.t === "video-ack" && m.seq === 91) &&
      host.receivedControl.some((m) => m.t === "video-ack" && m.seq === 92),
    );
    await waitFor(() => statsList.some((s) => (s.framesDropped ?? 0) >= 2));
    expect(statsList.at(-1)?.framesDropped).toBe(2);
    expect(peer.state).toBe("connected");
    expect(closedReasons).toEqual([]);

    // 5. Corrupt file chunk fails ONLY that download transfer; a concurrent/subsequent download still succeeds
    const okBytes = randomBytes(1024);
    host.downloadableFiles.set("C:\\Downloads\\good.bin", okBytes);
    const badSink = memorySink("C:\\Local\\bad.bin");
    const badDlId = peer.download("C:\\Downloads\\good.bin", badSink);
    await waitFor(() => transfers.some((t) => t.id === badDlId && t.state === "done"));

    // Start another download whose sink we'll corrupt by injecting a truncated file chunk with its transfer id
    const gatedPayload = randomBytes(2048);
    host.downloadableFiles.set("C:\\Downloads\\gated.bin", gatedPayload);
    const corruptSink: FileSink = {
      async write() {
        await new Promise((r) => setTimeout(r, 30));
      },
      async close() {
        return "C:\\Local\\corrupt.bin";
      },
      async abort() {},
    };
    const corruptDlId = peer.download("C:\\Downloads\\gated.bin", corruptSink);
    await waitFor(() => transfers.some((t) => t.id === corruptDlId && t.state === "active"));

    const idBytes = new TextEncoder().encode(corruptDlId);
    const truncatedChunk = new Uint8Array(1 + idBytes.length + 2); // missing 8-byte offset
    truncatedChunk[0] = idBytes.length;
    truncatedChunk.set(idBytes, 1);
    host.sendRawBinary(host.sealRaw(CHAN_FILE, truncatedChunk));

    const errTransfer = await waitFor(() =>
      transfers.find((t) => t.id === corruptDlId && t.state === "error"),
    );
    expect(errTransfer.error).toBe("corrupted_chunk");
    expect(peer.state).toBe("connected");
    expect(closedReasons).toEqual([]);

    // Normal download right after still succeeds on the same session
    const goodSink2 = memorySink("C:\\Local\\good2.bin");
    const goodDlId2 = peer.download("C:\\Downloads\\good.bin", goodSink2);
    const done2 = await waitFor(() => transfers.find((t) => t.id === goodDlId2 && t.state === "done"));
    expect(done2.state).toBe("done");
    expect(goodSink2.result()).toEqual(okBytes);

    // unused helper import check
    void encodeFileChunk;
  });

  it("caps upload bufferedAmount at 64 KiB in control mode and yields between chunks so input interleaves", async () => {
    const host = createMockDirectHost();
    let stallUploadWrites = true;
    let maxBufferedSeen = 0;
    const sockets: Array<{ simBufferedAmount: number }> = [];
    const BaseWs = host.WebSocketImpl;
    const TrackedWs = class extends BaseWs {
      simBufferedAmount = 0;
      constructor(url: string) {
        super(url);
        Object.defineProperty(this, "bufferedAmount", {
          get: () => this.simBufferedAmount,
          configurable: true,
        });
        sockets.push(this);
      }
      override send(data: string | ArrayBufferLike | Blob | ArrayBufferView): void {
        if (stallUploadWrites && typeof data !== "string" && ArrayBuffer.isView(data) && data.byteLength > 4096) {
          this.simBufferedAmount += data.byteLength;
          maxBufferedSeen = Math.max(maxBufferedSeen, this.simBufferedAmount);
        }
        super.send(data);
      }
    };

    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: TrackedWs,
    });
    cleanups.push(() => peer.close());

    const transfers: TransferInfo[] = [];
    peer.on("transfer", (t) => transfers.push({ ...t }));
    peer.start();
    await waitFor(() => peer.state === "connected");

    // Part 1: 192 KiB upload stalls immediately after chunk 1 (> 64 KiB) instead of bursting to 256 KiB.
    const stalledPayload = randomBytes(192 * 1024);
    const stalledId = peer.upload(fileSourceFromBytes("stalled.bin", stalledPayload), null);
    await waitFor(() => transfers.some((t) => t.id === stalledId && t.transferred >= 64 * 1024));
    await new Promise((r) => setTimeout(r, 40));
    const mid = transfers.filter((t) => t.id === stalledId).at(-1);
    expect(mid?.transferred).toBe(64 * 1024);
    expect(maxBufferedSeen).toBeLessThan(128 * 1024);

    stallUploadWrites = false;
    const activeSock = sockets[0];
    if (!activeSock) throw new Error("expected active socket");
    activeSock.simBufferedAmount = 0;
    await waitFor(() => transfers.some((t) => t.id === stalledId && t.state === "done"));
    expect(host.uploadedFiles.get(stalledId)?.bytes).toEqual(stalledPayload);

    // Part 2: Synchronous 5-chunk upload yields every 2 chunks so a macrotask sendInput runs before EOF.
    const bigPayload = randomBytes(5 * 64 * 1024);
    let readCount = 0;
    let readsWhenInputFired: number | null = null;
    const syncSource: FileSource = {
      name: "interleave.bin",
      size: bigPayload.byteLength,
      async read(offset: number, length: number): Promise<Uint8Array> {
        readCount += 1;
        if (readCount === 1) {
          setTimeout(() => {
            readsWhenInputFired = readCount;
            peer.sendInput({ t: "mm", x: 0.4, y: 0.6 });
          }, 0);
        }
        return bigPayload.subarray(offset, offset + length);
      },
      async close() {},
    };

    const bigId = peer.upload(syncSource, null);
    await waitFor(() => transfers.some((t) => t.id === bigId && t.state === "done"));
    expect(readsWhenInputFired).toBe(2);
    expect(host.receivedInput).toContainEqual({ t: "mm", x: 0.4, y: 0.6 });
    expect(host.uploadedFiles.get(bigId)?.bytes).toEqual(bigPayload);
  });

  it("tracks screen-lock-changed and handles DirectControllerPeer.unlockOs success, failure, permission_denied, timeout, and close", async () => {
    const host = createMockDirectHost({ osUnlockPassword: "os-secret-password" });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    // Disconnected peer rejects with permission_denied
    expect(await peer.unlockOs!("os-secret-password")).toEqual({
      ok: false,
      locked: true,
      remainingAttempts: 0,
      error: "permission_denied",
    });
    expect(peer.getScreenLockState!()).toBeNull();

    const lockEvents: ScreenLockStatePayload[] = [];
    peer.on("screen-lock-changed", (s) => lockEvents.push(s));

    peer.start();
    await waitFor(() => peer.state === "connected");

    host.sendHostControl({
      t: "screen-lock-state",
      locked: true,
      canUnlock: true,
      requiresService: false,
      remainingAttempts: 3,
    });
    await waitFor(() => lockEvents.length === 1);
    expect(lockEvents[0]).toEqual({
      locked: true,
      canUnlock: true,
      requiresService: false,
      remainingAttempts: 3,
    });
    expect(peer.getScreenLockState!()).toEqual(lockEvents[0]);

    // Wrong password
    const badRes = await peer.unlockOs!("wrong-password");
    expect(badRes).toEqual({
      ok: false,
      locked: true,
      remainingAttempts: 2,
      error: "bad_credentials",
    });
    expect(peer.getScreenLockState!()).toEqual({
      locked: true,
      canUnlock: true,
      requiresService: false,
      remainingAttempts: 2,
    });

    // Correct password
    const okRes = await peer.unlockOs!("os-secret-password");
    expect(okRes).toEqual({
      ok: true,
      locked: false,
      remainingAttempts: 5,
    });
    expect(peer.getScreenLockState!()).toEqual({
      locked: false,
      canUnlock: true,
      requiresService: false,
      remainingAttempts: 5,
    });
    expect(lockEvents.length).toBe(3);

    // View mode resolves permission_denied without sending unlock-os
    const viewPeer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "fedcba9876543210", name: "Viewer", platform: "web" },
      mode: "view",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => viewPeer.close());
    viewPeer.start();
    await waitFor(() => viewPeer.state === "connected");
    const unlockCountBefore = host.receivedControl.filter((m) => m.t === "unlock-os").length;
    expect(await viewPeer.unlockOs!("os-secret-password")).toEqual({
      ok: false,
      locked: true,
      remainingAttempts: 0,
      error: "permission_denied",
    });
    expect(host.receivedControl.filter((m) => m.t === "unlock-os").length).toBe(unlockCountBefore);

    // Timeout after 10000ms
    const silentHost = createMockDirectHost({ ignoreUnlockOs: true });
    const timeoutPeer = createControllerPeer({
      target: { addr: silentHost.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: silentHost.WebSocketImpl,
    });
    cleanups.push(() => timeoutPeer.close());
    timeoutPeer.start();
    await waitFor(() => timeoutPeer.state === "connected");

    vi.useFakeTimers();
    const timeoutPromise = timeoutPeer.unlockOs!("os-secret-password");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(await timeoutPromise).toEqual({
      ok: false,
      locked: true,
      remainingAttempts: 0,
      error: "timeout",
    });

    // Pending unlockOs resolves cleanly when peer.close() is called
    const closePromise = timeoutPeer.unlockOs!("os-secret-password");
    timeoutPeer.close();
    expect(await closePromise).toEqual({
      ok: false,
      locked: true,
      remainingAttempts: 0,
      error: "closed",
    });
  });

  it("discards late post-timeout unlock-os-result so it never misroutes to a subsequent unlockOs call", async () => {
    const delayedHost = createMockDirectHost({ ignoreUnlockOs: true });
    const peer = createControllerPeer({
      target: { addr: delayedHost.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: delayedHost.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    peer.start();
    await waitFor(() => peer.state === "connected");

    vi.useFakeTimers();
    const firstPromise = peer.unlockOs!("stale-pw");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(await firstPromise).toEqual({
      ok: false,
      locked: true,
      remainingAttempts: 0,
      error: "timeout",
    });

    // Second request is in flight when the late response for the first request arrives
    let secondResolved: unknown = null;
    const secondPromise = peer.unlockOs!("fresh-pw").then((res) => {
      secondResolved = res;
      return res;
    });

    // Late response from timed-out first call -> MUST be discarded
    delayedHost.sendHostControl({
      t: "unlock-os-result",
      ok: false,
      locked: true,
      remainingAttempts: 4,
      error: "bad_credentials",
    });
    vi.useRealTimers();
    await new Promise((r) => setTimeout(r, 25));
    expect(secondResolved).toBeNull();

    // Actual response for second call -> resolves secondPromise cleanly
    delayedHost.sendHostControl({
      t: "unlock-os-result",
      ok: true,
      locked: false,
      remainingAttempts: 5,
    });
    expect(await secondPromise).toEqual({
      ok: true,
      locked: false,
      remainingAttempts: 5,
    });
  });

  it("sends wake-display when connected and allows unlockOs in terminal & file modes (rejecting when capability disabled)", async () => {
    const host = createMockDirectHost({ osUnlockPassword: "os-secret-password" });
    const termPeer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "TermClient", platform: "macos" },
      mode: "terminal",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => termPeer.close());

    // wakeDisplay before connected is ignored
    termPeer.wakeDisplay!();
    expect(host.receivedControl.filter((m) => m.t === "wake-display")).toHaveLength(0);

    termPeer.start();
    await waitFor(() => termPeer.state === "connected");

    termPeer.wakeDisplay!();
    await waitFor(() => host.receivedControl.some((m) => m.t === "wake-display"));
    expect(host.receivedControl.filter((m) => m.t === "wake-display")).toHaveLength(1);

    expect(await termPeer.unlockOs!("os-secret-password")).toEqual({
      ok: true,
      locked: false,
      remainingAttempts: 5,
    });

    const filePeer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "1122334455667788", name: "FileClient", platform: "ios" },
      mode: "file",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => filePeer.close());
    filePeer.start();
    await waitFor(() => filePeer.state === "connected");

    expect(await filePeer.unlockOs!("os-secret-password")).toEqual({
      ok: true,
      locked: false,
      remainingAttempts: 5,
    });

    // If host denies files permission in file mode, unlockOs is rejected with permission_denied
    const restrictedHost = createMockDirectHost({
      osUnlockPassword: "os-secret-password",
      rawPermissions: { control: true, clipboard: true, files: false, audio: false, terminal: true },
    });
    const deniedFilePeer = createControllerPeer({
      target: { addr: restrictedHost.addr },
      client: { id: "2233445566778899", name: "DeniedFileClient", platform: "web" },
      mode: "file",
      password: TEST_PASSWORD,
      WebSocketImpl: restrictedHost.WebSocketImpl,
    });
    cleanups.push(() => deniedFilePeer.close());
    deniedFilePeer.start();
    await waitFor(() => deniedFilePeer.state === "connected");

    expect(await deniedFilePeer.unlockOs!("os-secret-password")).toEqual({
      ok: false,
      locked: true,
      remainingAttempts: 0,
      error: "permission_denied",
    });
  });
});

function createClipboardImageHost(
  onControl?: (msg: ControlMsg, sendControl: (reply: ControlMsg) => void) => void,
) {
  const net = new DirectWsNetwork();
  const addr = "192.168.1.99:21120";
  const identity = makeEd25519Signer();
  const salt = randomBytes(16);
  const expectedPwKey = derivePasswordKey(TEST_PASSWORD, salt, TEST_ITERATIONS);
  const enc = new TextEncoder();
  const dec = new TextDecoder();

  const receivedControl: ControlMsg[] = [];
  const receivedImageChunks: Array<{ header: ClipboardImageChunkHeader; data: Uint8Array }> = [];

  net.registerHost(addr, (sock) => {
    let rxCipher: DirectionalCipher | null = null;
    let txCipher: DirectionalCipher | null = null;
    let authToken: Uint8Array | null = null;

    const sendControl = (msg: ControlMsg) => {
      if (!txCipher) return;
      sock.send(txCipher.seal(CHAN_CONTROL, enc.encode(JSON.stringify(msg))));
    };

    sock.onMessage((data, isBinary) => {
      if (!rxCipher) {
        if (isBinary || typeof data !== "string") return;
        const hello = parseCtlHello(parseJson(data));
        if (!hello) return;
        const ctlPk = fromBase64(hello.ephemeralPk);
        const ctlNonce = fromBase64(hello.nonce);
        const hostKp = x25519Keypair();
        const hostNonce = randomBytes(16);
        const shared = x25519SharedSecret(hostKp.secretKey, ctlPk);
        const transcript = computeTranscriptHash(ctlPk, ctlNonce, hostKp.publicKey, hostNonce);
        const keys = deriveSessionKeys(shared, ctlNonce, hostNonce, transcript);
        const sig = identity.sign(transcript);
        rxCipher = new DirectionalCipher(keys.c2hKey);
        txCipher = new DirectionalCipher(keys.h2cKey);
        authToken = keys.authToken;
        sock.send(
          JSON.stringify({
            t: "host-hello",
            proto: PROTOCOL_VERSION,
            ephemeralPk: toBase64(hostKp.publicKey),
            nonce: toBase64(hostNonce),
            identityPk: toBase64(identity.publicKey),
            signature: toBase64(sig),
            host: { fingerprint: identity.fingerprint, name: "Host", platform: "windows" },
            auth: { methods: ["password"], salt: toBase64(salt), iterations: TEST_ITERATIONS },
          }),
        );
        return;
      }
      if (!isBinary || typeof data === "string") return;
      const opened = rxCipher.open(data);
      if (opened.channel === CHAN_CLIPBOARD_IMAGE) {
        const decoded = decodeClipboardImageChunk(opened.payload);
        if (decoded) {
          receivedImageChunks.push({ header: decoded.header, data: decoded.data.slice() });
        }
        return;
      }
      if (opened.channel !== CHAN_CONTROL) return;
      const msg = parseControlMsg(parseJson(dec.decode(opened.payload)));
      if (!msg) return;
      receivedControl.push(msg);
      if (msg.t === "ping") {
        sendControl({ t: "pong", ts: msg.ts });
      } else if (msg.t === "auth-password" && authToken) {
        const expectedProof = computePasswordProof(expectedPwKey, authToken);
        if (timingSafeEqual(expectedProof, fromBase64(msg.proof))) {
          const hostInfo: HostInfo = {
            fingerprint: identity.fingerprint,
            name: "Host",
            platform: "windows",
            displays: [{ id: "1", name: "Primary", width: 1920, height: 1080, scaleFactor: 1, primary: true }],
            activeDisplayId: "1",
            permissions: { control: true, clipboard: true, files: true, audio: false, terminal: true },
            quality: { preset: "balanced", codec: "auto" },
            audio: false,
          };
          sendControl({ t: "auth-result", ok: true, permissions: hostInfo.permissions, hostInfo });
        }
      } else {
        onControl?.(msg, sendControl);
      }
    });
  });

  return { addr, WebSocketImpl: net.WebSocketImpl, receivedControl, receivedImageChunks };
}

describe("DirectControllerPeer.sendClipboardImage", () => {
  it("streams 150 KiB (3-chunk) PNG on CHAN_CLIPBOARD_IMAGE and resolves on clipboard-image-result ok=true", async () => {
    const replyRef: { send: ((msg: ControlMsg) => void) | null } = { send: null };
    const host = createClipboardImageHost((msg, sendControl) => {
      if (msg.t === "clipboard-image-start") {
        replyRef.send = sendControl;
      }
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const pngBytes = randomBytes(150 * 1024);
    await expect(peer.sendClipboardImage?.({ mime: "image/png", bytes: pngBytes })).rejects.toThrow(
      "peer_not_connected",
    );

    peer.start();
    await waitFor(() => peer.state === "connected");

    await expect(
      peer.sendClipboardImage?.({ mime: "image/png", bytes: new Uint8Array(0) }),
    ).rejects.toThrow();
    await expect(
      peer.sendClipboardImage?.({
        mime: "image/png",
        bytes: new Uint8Array(CLIPBOARD_IMAGE_MAX_BYTES + 1),
      }),
    ).rejects.toThrow();

    let settled = false;
    const sendPromise = peer.sendClipboardImage?.({ mime: "image/png", bytes: pngBytes });
    if (!sendPromise) throw new Error("sendClipboardImage missing");
    void sendPromise.then(() => {
      settled = true;
    });

    await waitFor(() => host.receivedImageChunks.length === 3 && replyRef.send !== null);
    expect(settled).toBe(false);

    const startMsg = host.receivedControl.find((m) => m.t === "clipboard-image-start");
    expect(startMsg).toBeDefined();
    if (!startMsg || startMsg.t !== "clipboard-image-start") {
      throw new Error("expected clipboard-image-start");
    }
    expect(startMsg.mime).toBe("image/png");
    expect(startMsg.totalBytes).toBe(150 * 1024);
    expect(startMsg.totalChunks).toBe(3);
    expect(startMsg.id).toMatch(/^[A-Za-z0-9_-]{1,64}$/);

    expect(host.receivedImageChunks.map((c) => c.header)).toEqual([
      { id: startMsg.id, chunkIndex: 0, totalChunks: 3 },
      { id: startMsg.id, chunkIndex: 1, totalChunks: 3 },
      { id: startMsg.id, chunkIndex: 2, totalChunks: 3 },
    ]);

    const reassembled = new Uint8Array(150 * 1024);
    let offset = 0;
    for (const chunk of host.receivedImageChunks) {
      reassembled.set(chunk.data, offset);
      offset += chunk.data.byteLength;
    }
    expect(reassembled).toEqual(pngBytes);

    const sendReply = replyRef.send;
    if (!sendReply) throw new Error("expected reply handler");
    sendReply({ t: "clipboard-image-result", id: startMsg.id, ok: true });
    await sendPromise;
    expect(settled).toBe(true);
  });

  it("rejects on clipboard-image-result ok=false and aborts remaining yielded chunks early", async () => {
    const host = createClipboardImageHost((msg, sendControl) => {
      if (msg.t === "clipboard-image-start") {
        sendControl({
          t: "clipboard-image-result",
          id: msg.id,
          ok: false,
          error: "permission_denied",
        });
      }
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());
    peer.start();
    await waitFor(() => peer.state === "connected");

    const pngBytes = randomBytes(150 * 1024);
    const sendPromise = peer.sendClipboardImage?.({ mime: "image/png", bytes: pngBytes });
    if (!sendPromise) throw new Error("sendClipboardImage missing");
    await expect(sendPromise).rejects.toThrow("permission_denied");
    await new Promise((r) => setTimeout(r, 20));
    expect(host.receivedImageChunks.length).toBeLessThan(3);
  });

  it("rejects pending sendClipboardImage on 15s timeout and on peer close", async () => {
    const host = createClipboardImageHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    peer.start();
    await waitFor(() => peer.state === "connected");
    vi.useFakeTimers();

    const timeoutPromise = peer.sendClipboardImage?.({
      mime: "image/jpeg",
      bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
    });
    if (!timeoutPromise) throw new Error("sendClipboardImage missing");
    const timeoutOutcome = timeoutPromise.then(
      () => "resolved",
      (err: unknown) => (err instanceof Error ? err.message : String(err)),
    );
    await vi.advanceTimersByTimeAsync(15_001);
    expect(await timeoutOutcome).toBe("clipboard_image_timeout");

    const closePromise = peer.sendClipboardImage?.({
      mime: "image/jpeg",
      bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
    });
    if (!closePromise) throw new Error("sendClipboardImage missing");
    peer.close();
    await expect(closePromise).rejects.toThrow("Session closed");
  });

  it("decodes CHAN_AUDIO (0x08) IMA ADPCM stereo packets into 'audio' events and suppresses audio when muted", async () => {
    const host = createMockDirectHost({
      rawPermissions: {
        control: true,
        clipboard: true,
        files: true,
        audio: true,
        terminal: true,
      },
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const frames: DecodedAudioFrame[] = [];
    const closed: string[] = [];
    peer.on("audio", (frame) => frames.push(frame));
    peer.on("closed", (r) => closed.push(r));
    peer.start();
    await waitFor(() => peer.state === "connected");

    // Enable audio (sets hostInfo.audio = true and sends { t: "set-audio", enabled: true })
    peer.setAudio(true);
    await waitFor(() => host.receivedControl.some((m) => m.t === "set-audio" && m.enabled === true));

    const frameCount = 16;
    const left = new Int16Array(frameCount);
    const right = new Int16Array(frameCount);
    for (let i = 0; i < frameCount; i++) {
      left[i] = i * 500;
      right[i] = -i * 400;
    }
    const hdr = encodeAudioFrameHeader({
      codec: AUDIO_CODEC_IMA_ADPCM,
      channels: 2,
      sampleRate: 48_000,
      frameCount,
      seq: 42,
    });
    const adpcm = encodeImaAdpcmStereo(left, right);
    const packet = new Uint8Array(hdr.length + adpcm.length);
    packet.set(hdr, 0);
    packet.set(adpcm, hdr.length);

    host.sendRawBinary(host.sealRaw(CHAN_AUDIO, packet));
    await waitFor(() => frames.length === 1);
    expect(frames[0]?.seq).toBe(42);
    expect(frames[0]?.sampleRate).toBe(48_000);
    expect(frames[0]?.channels).toBe(2);
    expect(frames[0]?.frameCount).toBe(frameCount);
    expect(frames[0]?.left[0]).toBe(0);
    expect(frames[0]?.right[0]).toBe(0);

    // Malformed CHAN_AUDIO packet is dropped without closing the session
    host.sendRawBinary(host.sealRaw(CHAN_AUDIO, new Uint8Array([0xff, 0x01])));

    // Muting stops emitting audio frames immediately even if in-flight packets arrive
    peer.setAudio(false);
    await waitFor(() => host.receivedControl.some((m) => m.t === "set-audio" && m.enabled === false));
    host.sendRawBinary(host.sealRaw(CHAN_AUDIO, packet));
    await new Promise((r) => setTimeout(r, 25));
    expect(frames).toHaveLength(1);
    expect(peer.state).toBe("connected");
    expect(closed).toEqual([]);
  });

  it("forwards virtual-display clarity, new WindowWorkbenchAction variants, listApps(), and launchApp()", async () => {
    const host = createMockDirectHost({
      appLauncher: true,
      apps: [
        {
          id: "calc.exe",
          name: "Calculator",
          source: "system",
          iconDataUrl: "data:image/png;base64,AAAA",
        },
        { id: "Code.exe", name: "VS Code", source: "start-menu" },
      ],
      onAppLaunch: (appId) =>
        appId === "calc.exe"
          ? { ok: true, windowId: "hwnd-calc" }
          : { ok: false, error: "launch_failed" },
    });
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "iPhone", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    await expect(peer.listApps!()).rejects.toThrow("Control permission required");
    await expect(peer.launchApp!("calc.exe")).rejects.toThrow("Session is not connected");

    peer.start();
    await waitFor(() => peer.state === "connected");

    peer.configureVirtualDisplay({
      action: "ensure",
      preset: "phone",
      width: 393,
      height: 852,
      scaleFactor: 2,
      clarity: "sharpest",
    });
    await waitFor(() =>
      host.receivedControl.some((m) => m.t === "virtual-display" && m.clarity === "sharpest"),
    );

    for (const action of ["snug-fit", "restore", "close"] as const) {
      peer.windowAction("hwnd-1", action);
    }
    await waitFor(
      () =>
        host.receivedControl.filter(
          (m) =>
            m.t === "window-action" &&
            (m.action === "snug-fit" || m.action === "restore" || m.action === "close"),
        ).length === 3,
    );

    const apps = await peer.listApps!();
    expect(apps).toEqual([
      {
        id: "calc.exe",
        name: "Calculator",
        source: "system",
        iconDataUrl: "data:image/png;base64,AAAA",
      },
      { id: "Code.exe", name: "VS Code", source: "start-menu" },
    ]);

    expect(await peer.launchApp!("calc.exe")).toEqual({ ok: true, windowId: "hwnd-calc" });
    expect(await peer.launchApp!("bad.exe")).toEqual({ ok: false, error: "launch_failed" });
    await expect(peer.launchApp!("")).rejects.toThrow("Invalid appId");

    // Unsupported capability (appLauncher: false) returns [] / { ok: false, error: "unsupported" } without wire requests
    const legacyHost = createMockDirectHost({ appLauncher: false });
    const legacyPeer = createControllerPeer({
      target: { addr: legacyHost.addr },
      client: { id: "1122334455667788", name: "iPad", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: legacyHost.WebSocketImpl,
    });
    cleanups.push(() => legacyPeer.close());
    legacyPeer.start();
    await waitFor(() => legacyPeer.state === "connected");

    expect(await legacyPeer.listApps!()).toEqual([]);
    expect(await legacyPeer.launchApp!("calc.exe")).toEqual({ ok: false, error: "unsupported" });
    expect(legacyHost.receivedControl.some((m) => m.t === "app-list" || m.t === "app-launch")).toBe(
      false,
    );

    // Timeout and close cleanup hygiene for listApps() and launchApp()
    const silentHost = createMockDirectHost({
      appLauncher: true,
      ignoreAppList: true,
      ignoreAppLaunch: true,
    });
    const timeoutPeer = createControllerPeer({
      target: { addr: silentHost.addr },
      client: { id: "2233445566778899", name: "Laptop", platform: "windows" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: silentHost.WebSocketImpl,
    });
    cleanups.push(() => timeoutPeer.close());
    timeoutPeer.start();
    await waitFor(() => timeoutPeer.state === "connected");

    vi.useFakeTimers();
    const listTimeoutP = timeoutPeer.listApps!();
    const launchTimeoutP = timeoutPeer.launchApp!("calc.exe");
    const listOutcome = listTimeoutP.then(
      () => "resolved",
      (err: unknown) => (err instanceof Error ? err.message : String(err)),
    );
    const launchOutcome = launchTimeoutP.then(
      () => "resolved",
      (err: unknown) => (err instanceof Error ? err.message : String(err)),
    );
    await vi.advanceTimersByTimeAsync(15_001);
    expect(await listOutcome).toBe("app-list timed out");
    expect(await launchOutcome).toBe("app-launch timed out");

    const closeListP = timeoutPeer.listApps!();
    const closeLaunchP = timeoutPeer.launchApp!("calc.exe");
    timeoutPeer.close();
    await expect(closeListP).rejects.toThrow("Session closed");
    await expect(closeLaunchP).rejects.toThrow("Session closed");
  });

  it("negotiates h264Codec in stream-caps and delivers VIDEO_CODEC_H264 keyframes, deltas, stats, and malformed-frame ACKs", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "MacBook", platform: "macos" },
      mode: "control",
      password: TEST_PASSWORD,
      enableH264Codec: true,
      manualVideoAck: true,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const frames: DirectVideoFrame[] = [];
    const stats: ConnectionStats[] = [];
    peer.on("frame", (f) => frames.push(f));
    peer.on("stats", (s) => stats.push(s));
    peer.start();
    await waitFor(() => peer.state === "connected");
    await waitFor(() => host.receivedControl.some((m) => m.t === "stream-caps"));

    expect(host.receivedControl.filter((m) => m.t === "stream-caps")).toEqual([
      {
        t: "stream-caps",
        tiledCodec: true,
        h264Codec: true,
        maxInflight: 8,
        losslessSettle: true,
        cursorShape: true,
      },
    ]);

    const keyAnnexB = new Uint8Array([
      0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xe0, 0x1f,
      0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x38, 0x80,
      0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
    ]);
    host.sendRawBinary(
      host.sealRaw(
        CHAN_VIDEO,
        encodeVideoFrame(
          { codec: VIDEO_CODEC_H264, frameSeq: 21, width: 1920, height: 1080, timestampMs: 2100 },
          encodeH264VideoPayload({ flags: H264_FLAG_KEYFRAME, annexB: keyAnnexB }),
        ),
      ),
    );
    await waitFor(() => frames.length === 1);
    expect(frames[0]?.codec).toBe("h264");
    expect(frames[0]?.flags).toBe(H264_FLAG_KEYFRAME);
    expect(frames[0]?.bytes).toEqual(keyAnnexB);
    const h264Stat = await waitFor(() => stats.find((s) => s.codec === "H.264"));
    expect(h264Stat.codec).toBe("H.264");

    const deltaAnnexB = new Uint8Array([0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x22]);
    host.sendRawBinary(
      host.sealRaw(
        CHAN_VIDEO,
        encodeVideoFrame(
          { codec: VIDEO_CODEC_H264, frameSeq: 22, width: 1920, height: 1080, timestampMs: 2116 },
          encodeH264VideoPayload({ flags: 0, annexB: deltaAnnexB }),
        ),
      ),
    );
    await waitFor(() => frames.length === 2);
    expect(frames[1]?.codec).toBe("h264");
    expect(frames[1]?.flags).toBe(0);
    expect(frames[1]?.bytes).toEqual(deltaAnnexB);

    // Malformed H.264 keyframe missing SPS/PPS is dropped and ACKed so host window never stalls
    host.sendRawBinary(
      host.sealRaw(
        CHAN_VIDEO,
        encodeVideoFrame(
          { codec: VIDEO_CODEC_H264, frameSeq: 23, width: 1920, height: 1080, timestampMs: 2132 },
          new Uint8Array([H264_FLAG_KEYFRAME, 0x00, 0x00, 0x00, 0x01, 0x65, 0x88]),
        ),
      ),
    );
    await waitFor(() =>
      host.receivedControl.some((m) => m.t === "video-ack" && m.seq === 23),
    );
    expect(frames).toHaveLength(2);
    expect(peer.state).toBe("connected");

    // Toggling setH264CodecEnabled updates stream-caps; redundant calls do not resend
    peer.setH264CodecEnabled?.(true);
    peer.setH264CodecEnabled?.(false);
    await waitFor(() => host.receivedControl.filter((m) => m.t === "stream-caps").length === 2);
    expect(host.receivedControl.filter((m) => m.t === "stream-caps").at(-1)).toEqual({
      t: "stream-caps",
      tiledCodec: true,
      h264Codec: false,
      maxInflight: 8,
      losslessSettle: true,
      cursorShape: true,
    });
  });

  it("reassembles inbound Host -> Controller CHAN_CLIPBOARD_IMAGE streams and supports pullClipboardImage()", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "MacBook", platform: "macos" },
      mode: "control",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const receivedImages: Array<{ mime: string; bytes: Uint8Array }> = [];
    peer.on("clipboardImage", (img) => receivedImages.push(img));

    peer.start();
    await waitFor(() => peer.state === "connected");

    // 1. Multi-chunk (> 64 KiB) host image push reassembles cleanly and acks with ClipboardImageResult.
    const bigPng = new Uint8Array(140_000);
    bigPng.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
    for (let i = 8; i < bigPng.length; i += 1) bigPng[i] = (i * 31) & 0xff;

    host.sendHostClipboardImage(bigPng, "host_img_1");
    await waitFor(() => receivedImages.length === 1);
    expect(receivedImages[0]?.mime).toBe("image/png");
    expect(receivedImages[0]?.bytes).toEqual(bigPng);
    await waitFor(() =>
      host.receivedControl.some(
        (m) => m.t === "clipboard-image-result" && m.id === "host_img_1" && m.ok === true,
      ),
    );

    // 2. pullClipboardImage returns null when host has no image, and resolves PNG when present.
    expect(await peer.pullClipboardImage!()).toBeNull();
    const smallPng = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);
    host.setHostClipboardImage(smallPng);
    const pulled = await peer.pullClipboardImage!();
    expect(pulled).toEqual({ mime: "image/png", bytes: smallPng });
    expect(receivedImages).toHaveLength(2);
  });

  it("queues recursive folder uploads above concurrency limit and supports offset-based resumable uploads and downloads", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: { addr: host.addr },
      client: { id: "0123456789abcdef", name: "MacBook", platform: "macos" },
      mode: "file",
      password: TEST_PASSWORD,
      WebSocketImpl: host.WebSocketImpl,
    });
    cleanups.push(() => peer.close());

    const doneTransfers: TransferInfo[] = [];
    peer.on("transfer", (t) => {
      if (t.state === "done") doneTransfers.push(t);
    });

    peer.start();
    await waitFor(() => peer.state === "connected");

    // 1. Enqueue 12 nested folder files simultaneously (> MAX_ACTIVE_UPLOADS = 8).
    const ids: string[] = [];
    for (let i = 0; i < 12; i += 1) {
      const data = new Uint8Array(512).fill(i + 1);
      const rel = `Bundle/sub-${i % 3}/item-${i}.bin`;
      ids.push(peer.upload(fileSourceFromBytes(rel, data), "C:\\Target", { relativePath: rel }));
    }
    await waitFor(() => doneTransfers.filter((t) => ids.includes(t.id)).length === 12);
    expect(host.uploadedFiles.size).toBe(12);
    const firstUploaded = host.uploadedFiles.get(ids[0]!);
    expect(firstUploaded?.name).toBe("Bundle/sub-0/item-0.bin");
    expect(firstUploaded?.targetDir).toBe("C:\\Target");

    // 2. Resumable upload skips already-persisted prefix reported in FileAccept.offset!
    const fullUpload = new Uint8Array(120_000);
    for (let i = 0; i < fullUpload.length; i += 1) fullUpload[i] = (i * 17 + 3) & 0xff;
    const partialPrefix = 50_000;
    host.partialResumableUploads.set(
      `::Project/video.bin::${fullUpload.byteLength}`,
      fullUpload.slice(0, partialPrefix),
    );

    const readOffsets: number[] = [];
    const baseSource = fileSourceFromBytes("Project/video.bin", fullUpload);
    const trackedSource: FileSource = {
      name: baseSource.name,
      size: baseSource.size,
      async read(offset, length) {
        readOffsets.push(offset);
        return baseSource.read(offset, length);
      },
      close: () => baseSource.close(),
    };

    const resumeUpId = peer.uploadFileResumable!(trackedSource, null, {
      relativePath: "Project/video.bin",
    });
    await waitFor(() => doneTransfers.some((t) => t.id === resumeUpId));
    expect(readOffsets[0]).toBe(partialPrefix);
    expect(host.uploadedFiles.get(resumeUpId)?.bytes).toEqual(fullUpload);

    // 3. Resumable download from offset requests and appends only suffix bytes!
    const fullDownload = new Uint8Array(110_000);
    for (let i = 0; i < fullDownload.length; i += 1) fullDownload[i] = (255 - (i & 0xff));
    host.downloadableFiles.set("C:\\Downloads\\archive.zip", fullDownload);

    const resumeDlOffset = 45_000;
    const suffixSink = memorySink("archive.zip");
    const resumeDlId = peer.downloadFile!("C:\\Downloads\\archive.zip", suffixSink, {
      offset: resumeDlOffset,
    });
    await waitFor(() => doneTransfers.some((t) => t.id === resumeDlId));
    expect(suffixSink.result()).toEqual(fullDownload.subarray(resumeDlOffset));
  });
});
