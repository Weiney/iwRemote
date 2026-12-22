import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { TILE_FLAG_KEYFRAME, type ViewerParams } from "@iwr/protocol";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";

const TARGET_ADDR = "192.168.1.88:21120";
const TARGET_FP = "f1e2d3c4b5a69788";

function params(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s1",
    addr: TARGET_ADDR,
    altAddrs: ["100.64.0.88:21120"],
    expectedFingerprint: TARGET_FP,
    targetName: "Office-PC",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function renderViewer(opts: { params?: ViewerParams | null; adapter?: MockAdapter } = {}) {
  const adapter = opts.adapter ?? createMockAdapter();
  const { factory, peers } = createFakePeerFactory();
  if (opts.params !== null) await adapter.openViewer(opts.params ?? params());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s1" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  return { adapter, peers, ...utils };
}

async function firstPeer(peers: FakePeer[]): Promise<FakePeer> {
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  return peers[0]!;
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("ViewerPage lifecycle & <canvas> DirectVideoFrame stage", () => {
  it("missing params shows 会话已失效", async () => {
    const { adapter, peers } = await renderViewer({ params: null });
    expect(await screen.findByText("会话已失效")).toBeInTheDocument();
    expect(peers).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "关闭" }));
    expect(adapter.mock.closeViewerCalls).toBe(1);
  });

  it("creates and starts DirectControllerPeer with target, clientIdentity, manualVideoAck=true, password & quality", async () => {
    const adapter = createMockAdapter();
    await adapter.updateSettings({ quality: { preset: "hd", codec: "jpeg" } });
    const { peers } = await renderViewer({ adapter, params: params({ password: "pw1234" }) });
    const peer = await firstPeer(peers);
    expect(peer.started).toBe(true);
    expect(peer.sessionId).toBe("s1");
    expect(peer.opts.target).toEqual({
      addr: TARGET_ADDR,
      altAddrs: ["100.64.0.88:21120"],
      expectedFingerprint: TARGET_FP,
      name: "Office-PC",
      platform: "windows",
    });
    expect(peer.opts.client).toEqual(adapter.getClientIdentity());
    expect(peer.opts.manualVideoAck).toBe(true);
    expect(peer.opts.mode).toBe("control");
    expect(peer.opts.password).toBe("pw1234");
    expect(peer.opts.quality).toEqual({ preset: "hd", codec: "jpeg" });
    expect(screen.getByText("验证中")).toHaveAttribute("aria-current", "step");
  });

  it("renders <canvas data-testid='remote-canvas'>, decodes via HTMLImageElement fallback or createImageBitmap, reports stream dimensions, and ALWAYS acks frames", async () => {
    const adapter = createMockAdapter();
    const initialSettings = await adapter.getSettings();
    await adapter.updateSettings({ viewer: { ...initialSettings.viewer, showStats: true } });

    const { peers } = await renderViewer({ adapter });
    const peer = await firstPeer(peers);
    act(() => void peer.connect());

    const canvas = (await screen.findByTestId("remote-canvas")) as HTMLCanvasElement;
    expect(canvas.tagName.toLowerCase()).toBe("canvas");
    expect(canvas).toHaveClass("iwr-video");

    const drawImageSpy = vi.fn();
    vi.spyOn(canvas, "getContext").mockReturnValue({
      drawImage: drawImageSpy,
    } as unknown as CanvasRenderingContext2D);

    const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    const origImage = globalThis.Image;
    const origCreateObjectURL = URL.createObjectURL;
    const origRevokeObjectURL = URL.revokeObjectURL;

    try {
      // 1. Without createImageBitmap: decodes via HTMLImageElement + URL.createObjectURL, draws to 2d context, revokes URL, reports dims, and acks
      delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;

      const createdUrls: string[] = [];
      const revokedUrls: string[] = [];
      URL.createObjectURL = vi.fn(() => {
        const u = `blob:iwr-test/${createdUrls.length + 1}`;
        createdUrls.push(u);
        return u;
      });
      URL.revokeObjectURL = vi.fn((u: string) => {
        revokedUrls.push(u);
      });

      let nextImageOutcome: "load" | "error" = "load";
      let nextImageDelayMs = 60;
      const loadedSrcs: string[] = [];
      class FakeImage {
        width = 1280;
        height = 720;
        onload: (() => void) | null = null;
        onerror: (() => void) | null = null;
        private _src = "";
        get src() {
          return this._src;
        }
        set src(value: string) {
          this._src = value;
          loadedSrcs.push(value);
          const outcome = nextImageOutcome;
          const delayMs = nextImageDelayMs;
          setTimeout(() => {
            if (outcome === "load") this.onload?.();
            else this.onerror?.();
          }, delayMs);
        }
      }
      globalThis.Image = FakeImage as unknown as typeof Image;

      act(() => {
        peer.emit("frame", {
          codec: "jpeg",
          seq: 1,
          width: 1280,
          height: 720,
          timestampMs: 100,
          bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
        });
      });

      await waitFor(() => expect(drawImageSpy).toHaveBeenCalledTimes(1));
      expect(peer.ackedFrames).toEqual([1]);
      expect(canvas.width).toBe(1280);
      expect(canvas.height).toBe(720);
      expect(drawImageSpy).toHaveBeenLastCalledWith(expect.any(FakeImage), 0, 0, 1280, 720);
      expect(createdUrls).toEqual(["blob:iwr-test/1"]);
      expect(revokedUrls).toEqual(["blob:iwr-test/1"]);
      expect(screen.getByTestId("viewer-root")).toHaveAttribute("data-stream-size", "1280x720");
      expect(await screen.findByTestId("viewer-stats")).toHaveTextContent("1280×720");

      // 2. HTMLImageElement onerror: still revokes URL and acks frame without hanging
      nextImageOutcome = "error";
      nextImageDelayMs = 5;
      act(() => {
        peer.emit("frame", {
          codec: "jpeg",
          seq: 2,
          width: 1280,
          height: 720,
          timestampMs: 108,
          bytes: new Uint8Array([0x00]),
        });
      });
      await waitFor(() => expect(revokedUrls).toEqual(["blob:iwr-test/1", "blob:iwr-test/2"]));
      expect(peer.ackedFrames).toContain(2);
      expect(drawImageSpy).toHaveBeenCalledTimes(1);

      // 3. HTMLImageElement data: URL fallback when URL.createObjectURL is unavailable
      nextImageOutcome = "load";
      (URL as { createObjectURL?: unknown }).createObjectURL = undefined;
      act(() => {
        peer.emit("frame", {
          codec: "png",
          seq: 3,
          width: 1024,
          height: 768,
          timestampMs: 112,
          bytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47]),
        });
      });
      await waitFor(() => expect(drawImageSpy).toHaveBeenCalledTimes(2));
      expect(peer.ackedFrames).toContain(3);
      expect(loadedSrcs.at(-1)).toMatch(/^data:image\/png;base64,/);
      expect(screen.getByTestId("viewer-root")).toHaveAttribute("data-stream-size", "1024x768");

      // 4. With createImageBitmap available: decodes Blob, draws to 2d context, closes bitmap, and acks in finally
      URL.createObjectURL = origCreateObjectURL;
      const closeSpy = vi.fn();
      let resolveSlowBitmap!: (b: { width: number; height: number; close: () => void }) => void;
      const slowBitmapPromise = new Promise<{ width: number; height: number; close: () => void }>((res) => {
        resolveSlowBitmap = res;
      });
      const slowCloseSpy = vi.fn();
      const fastBitmap = { width: 1920, height: 1080, close: closeSpy };

      (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
        .fn()
        .mockResolvedValueOnce({ width: 1920, height: 1080, close: closeSpy })
        .mockRejectedValueOnce(new Error("synthetic test bytes"))
        .mockReturnValueOnce(slowBitmapPromise)
        .mockResolvedValueOnce(fastBitmap);

      act(() => {
        peer.emit("frame", {
          codec: "png",
          seq: 4,
          width: 1920,
          height: 1080,
          timestampMs: 116,
          bytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47]),
        });
      });
      await waitFor(() => expect(drawImageSpy).toHaveBeenCalledTimes(3));
      expect(peer.ackedFrames).toContain(4);
      expect(canvas.width).toBe(1920);
      expect(canvas.height).toBe(1080);
      expect(closeSpy).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId("viewer-root")).toHaveAttribute("data-stream-size", "1920x1080");
      expect(screen.getByTestId("viewer-stats")).toHaveTextContent("1920×1080");

      // 5. Even if createImageBitmap rejects on synthetic bytes, finally MUST still call ackFrame(seq)
      act(() => {
        peer.emit("frame", {
          codec: "jpeg",
          seq: 5,
          width: 1920,
          height: 1080,
          timestampMs: 132,
          bytes: new Uint8Array([0x00]),
        });
      });
      await waitFor(() => expect(peer.ackedFrames).toContain(5));

      // 6. Out-of-order async decode guard: seq 6 resolves AFTER seq 7 -> seq 7 draws, stale seq 6 does NOT overwrite canvas, yet still closes & acks
      act(() => {
        peer.emit("frame", {
          codec: "jpeg",
          seq: 6,
          width: 1920,
          height: 1080,
          timestampMs: 148,
          bytes: new Uint8Array([0xff, 0xd8]),
        });
        peer.emit("frame", {
          codec: "jpeg",
          seq: 7,
          width: 1920,
          height: 1080,
          timestampMs: 164,
          bytes: new Uint8Array([0xff, 0xd8]),
        });
      });
      await waitFor(() => expect(drawImageSpy).toHaveBeenCalledTimes(4));
      expect(peer.ackedFrames).toContain(7);
      expect(drawImageSpy).toHaveBeenLastCalledWith(fastBitmap, 0, 0, 1920, 1080);

      await act(async () => {
        resolveSlowBitmap({ width: 1920, height: 1080, close: slowCloseSpy });
        await Promise.resolve();
      });
      await waitFor(() => expect(peer.ackedFrames).toContain(6));
      expect(slowCloseSpy).toHaveBeenCalledTimes(1);
      expect(drawImageSpy).toHaveBeenCalledTimes(4);
    } finally {
      globalThis.Image = origImage;
      URL.createObjectURL = origCreateObjectURL;
      URL.revokeObjectURL = origRevokeObjectURL;
      if (origCreateImageBitmap !== undefined) {
        (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
      } else {
        delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
      }
    }
  });

  it("acks peer.lastFrame on initial VideoStage mount so loopback streams never stall", async () => {
    const adapter = createMockAdapter();
    const { factory: baseFactory, peers } = createFakePeerFactory();
    const earlyFrameFactory = (opts: Parameters<typeof baseFactory>[0]) => {
      const p = baseFactory(opts) as FakePeer;
      const origStart = p.start.bind(p);
      p.start = () => {
        origStart();
        p.connect();
        p.emit("frame", {
          codec: "jpeg",
          seq: 2,
          width: 1280,
          height: 720,
          timestampMs: 25,
          bytes: new Uint8Array([0xff, 0xd8, 0xff, 0xd9]),
        });
      };
      return p;
    };

    const drawImageSpy = vi.fn();
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({
      drawImage: drawImageSpy,
    } as unknown as CanvasRenderingContext2D);

    const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
      .fn()
      .mockResolvedValue({ width: 1280, height: 720, close: vi.fn() });

    try {
      await adapter.openViewer(params());
      render(
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={earlyFrameFactory}>
            <ViewerPage sessionId="s1" />
          </PeerFactoryContext.Provider>
        </AdapterContext.Provider>,
      );

      const peer = await firstPeer(peers);
      const canvas = (await screen.findByTestId("remote-canvas")) as HTMLCanvasElement;
      await waitFor(() => expect(peer.ackedFrames).toEqual([2]));
      expect(drawImageSpy).toHaveBeenCalledTimes(1);
      expect(canvas.width).toBe(1280);
      expect(canvas.height).toBe(720);
    } finally {
      if (origCreateImageBitmap !== undefined) {
        (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
      } else {
        delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
      }
    }
  });

  it("composites tiled frames incrementally without clearing canvas on matching dimensions and syncs cursor shape", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => void peer.connect());

    const stage = await screen.findByTestId("viewer-stage");
    expect(stage.style.cursor).toBe("default");
    act(() => peer.emit("cursor", "pointer"));
    expect(stage.style.cursor).toBe("pointer");
    act(() => peer.emit("cursor", "text"));
    expect(stage.style.cursor).toBe("text");

    const canvas = (await screen.findByTestId("remote-canvas")) as HTMLCanvasElement;
    const drawImageSpy = vi.fn();
    vi.spyOn(canvas, "getContext").mockReturnValue({
      drawImage: drawImageSpy,
    } as unknown as CanvasRenderingContext2D);

    let widthWrites = 0;
    let heightWrites = 0;
    let wVal = canvas.width;
    let hVal = canvas.height;
    Object.defineProperty(canvas, "width", {
      configurable: true,
      get: () => wVal,
      set: (v: number) => {
        widthWrites += 1;
        wVal = v;
      },
    });
    Object.defineProperty(canvas, "height", {
      configurable: true,
      get: () => hVal,
      set: (v: number) => {
        heightWrites += 1;
        hVal = v;
      },
    });

    const bmp1 = { width: 1280, height: 720, close: vi.fn() };
    const bmp2 = { width: 64, height: 64, close: vi.fn() };
    const bmp3 = { width: 128, height: 96, close: vi.fn() };

    const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
      .fn()
      .mockResolvedValueOnce(bmp1)
      .mockResolvedValueOnce(bmp2)
      .mockResolvedValueOnce(bmp3);

    try {
      act(() => {
        peer.emit("frame", {
          codec: "tiled",
          seq: 1,
          width: 1280,
          height: 720,
          timestampMs: 100,
          flags: TILE_FLAG_KEYFRAME,
          bytes: new Uint8Array([0]),
          tiles: [{ x: 0, y: 0, w: 1280, h: 720, codec: "jpeg", bytes: new Uint8Array([0xff, 0xd8]) }],
        });
      });

      await waitFor(() => expect(drawImageSpy).toHaveBeenCalledTimes(1));
      expect(peer.ackedFrames).toEqual([1]);
      expect(drawImageSpy).toHaveBeenCalledWith(bmp1, 0, 0, 1280, 720);
      expect(bmp1.close).toHaveBeenCalledTimes(1);
      expect(widthWrites).toBe(1);
      expect(heightWrites).toBe(1);

      act(() => {
        peer.emit("frame", {
          codec: "tiled",
          seq: 2,
          width: 1280,
          height: 720,
          timestampMs: 116,
          flags: 0,
          bytes: new Uint8Array([0]),
          tiles: [
            { x: 10, y: 20, w: 64, h: 64, codec: "jpeg", bytes: new Uint8Array([0xff, 0xd8]) },
            { x: 200, y: 300, w: 128, h: 96, codec: "png", bytes: new Uint8Array([0x89, 0x50]) },
          ],
        });
      });

      await waitFor(() => expect(drawImageSpy).toHaveBeenCalledTimes(3));
      expect(peer.ackedFrames).toEqual([1, 2]);
      expect(drawImageSpy).toHaveBeenNthCalledWith(2, bmp2, 10, 20, 64, 64);
      expect(drawImageSpy).toHaveBeenNthCalledWith(3, bmp3, 200, 300, 128, 96);
      expect(bmp2.close).toHaveBeenCalledTimes(1);
      expect(bmp3.close).toHaveBeenCalledTimes(1);
      // Matching dimensions must NOT reset canvas.width / canvas.height
      expect(widthWrites).toBe(1);
      expect(heightWrites).toBe(1);
    } finally {
      if (origCreateImageBitmap !== undefined) {
        (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
      } else {
        delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
      }
    }
  });

  it("defers tiled frame ACKs until paint, paints in strict order, and bounds queue safely", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => void peer.connect());

    const canvas = (await screen.findByTestId("remote-canvas")) as HTMLCanvasElement;
    const paintedLog: string[] = [];
    vi.spyOn(canvas, "getContext").mockReturnValue({
      drawImage: (src: { label?: string }) => {
        paintedLog.push(src.label ?? "unknown");
      },
    } as unknown as CanvasRenderingContext2D);

    let resolveFrame1!: (b: { width: number; height: number; label: string; close: () => void }) => void;
    let resolveFrame2!: (b: { width: number; height: number; label: string; close: () => void }) => void;
    const p1 = new Promise<{ width: number; height: number; label: string; close: () => void }>((r) => {
      resolveFrame1 = r;
    });
    const p2 = new Promise<{ width: number; height: number; label: string; close: () => void }>((r) => {
      resolveFrame2 = r;
    });

    const createSpy = vi
      .fn()
      .mockReturnValueOnce(p1)
      .mockReturnValueOnce(p2)
      .mockImplementation(async () => ({
        width: 64,
        height: 64,
        label: "delta",
        close: vi.fn(),
      }));

    const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = createSpy;

    try {
      // Emit tiled frame 1 and tiled frame 2 back-to-back while frame 1 decode is still pending
      act(() => {
        peer.emit("frame", {
          codec: "tiled",
          seq: 1,
          width: 1280,
          height: 720,
          timestampMs: 100,
          flags: TILE_FLAG_KEYFRAME,
          bytes: new Uint8Array([0]),
          tiles: [{ x: 0, y: 0, w: 64, h: 64, codec: "jpeg", bytes: new Uint8Array([1]) }],
        });
        peer.emit("frame", {
          codec: "tiled",
          seq: 2,
          width: 1280,
          height: 720,
          timestampMs: 116,
          flags: 0,
          bytes: new Uint8Array([0]),
          tiles: [{ x: 64, y: 0, w: 64, h: 64, codec: "jpeg", bytes: new Uint8Array([2]) }],
        });
      });

      // Both frame 1 and frame 2 started decoding concurrently (lookahead = 1); neither painted or ACKed yet
      expect(createSpy).toHaveBeenCalledTimes(2);
      expect(peer.ackedFrames).toEqual([]);
      expect(paintedLog).toEqual([]);

      // Even if frame 2 finishes decoding BEFORE frame 1, frame 2 MUST NOT paint or ACK before frame 1!
      await act(async () => {
        resolveFrame2({ width: 64, height: 64, label: "tile-2", close: vi.fn() });
        await Promise.resolve();
      });
      expect(paintedLog).toEqual([]);
      expect(peer.ackedFrames).toEqual([]);

      // Now frame 1 finishes decoding -> frame 1 paints and ACKs, then frame 2 paints and ACKs in strict order
      await act(async () => {
        resolveFrame1({ width: 64, height: 64, label: "tile-1", close: vi.fn() });
        await Promise.resolve();
      });
      await waitFor(() => expect(paintedLog).toEqual(["tile-1", "tile-2"]));
      expect(peer.ackedFrames).toEqual([1, 2]);

      // Queue >8 tiled deltas WITHOUT a following keyframe -> NONE are skipped (all 9 deltas paint & ack)
      paintedLog.length = 0;
      peer.ackedFrames.length = 0;
      act(() => {
        for (let seq = 10; seq < 19; seq++) {
          peer.emit("frame", {
            codec: "tiled",
            seq,
            width: 1280,
            height: 720,
            timestampMs: 200 + seq,
            flags: 0,
            bytes: new Uint8Array([0]),
            tiles: [{ x: 0, y: 0, w: 64, h: 64, codec: "jpeg", bytes: new Uint8Array([seq]) }],
          });
        }
      });
      await waitFor(() => expect(peer.ackedFrames).toEqual([10, 11, 12, 13, 14, 15, 16, 17, 18]));
      await waitFor(() => expect(paintedLog).toHaveLength(9));

      // Queue >8 tiled frames WITH a following keyframe (seq 30) -> intermediate earlier frame(s) skipped safely & acked
      paintedLog.length = 0;
      peer.ackedFrames.length = 0;
      act(() => {
        for (let seq = 20; seq < 30; seq++) {
          peer.emit("frame", {
            codec: "tiled",
            seq,
            width: 1280,
            height: 720,
            timestampMs: 300 + seq,
            flags: 0,
            bytes: new Uint8Array([0]),
            tiles: [{ x: 0, y: 0, w: 64, h: 64, codec: "jpeg", bytes: new Uint8Array([seq]) }],
          });
        }
        peer.emit("frame", {
          codec: "tiled",
          seq: 30,
          width: 1280,
          height: 720,
          timestampMs: 330,
          flags: TILE_FLAG_KEYFRAME,
          bytes: new Uint8Array([0]),
          tiles: [{ x: 0, y: 0, w: 1280, h: 720, codec: "jpeg", bytes: new Uint8Array([30]) }],
        });
      });
      await waitFor(() => expect(peer.ackedFrames).toContain(30));
      expect(peer.ackedFrames).toHaveLength(11);
      expect(paintedLog.length).toBeLessThan(11);
    } finally {
      if (origCreateImageBitmap !== undefined) {
        (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
      } else {
        delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
      }
    }
  });

  it("adds a recent entry once connected and closes the peer on unmount", async () => {
    const { adapter, peers, unmount } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => void peer.connect());
    await waitFor(async () =>
      expect((await adapter.listRecents()).map((r) => r.addr)).toEqual([TARGET_ADDR]),
    );
    unmount();
    await waitFor(() => expect(peer.closedWith).toBe("user_hangup"));
  });
});

describe("ViewerPage auth & fingerprint verification", () => {
  it("ViewerPage shows auth dialog on auth-required and submits password", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() =>
      peer.emit("auth-required", {
        reason: "bad_password",
        remaining: 3,
        methods: ["password"],
        host: { fingerprint: TARGET_FP, name: "Office-PC", platform: "windows" },
      }),
    );
    expect(await screen.findByText("密码错误")).toBeInTheDocument();
    expect(screen.getByText(/剩余 3 次/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "请求对方同意" })).toBeNull();
    fireEvent.change(screen.getByLabelText("密码"), { target: { value: "abc123" } });
    fireEvent.click(screen.getByRole("button", { name: "连接" }));
    expect(peer.passwords).toEqual(["abc123"]);
    expect(screen.queryByLabelText("密码")).toBeNull();
  });

  it("ViewerPage requestApproval button", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() =>
      peer.emit("auth-required", {
        reason: "initial",
        methods: ["password", "approve"],
        host: { fingerprint: TARGET_FP, name: "Office-PC", platform: "windows" },
      }),
    );
    fireEvent.click(await screen.findByRole("button", { name: "请求对方同意" }));
    expect(peer.approvalRequests).toBe(1);
    expect(screen.queryByRole("button", { name: "请求对方同意" })).toBeNull();
    act(() => peer.setState("awaiting-approval"));
    await waitFor(() => expect(screen.getByText("等待对方同意")).toHaveAttribute("aria-current", "step"));
  });

  it("surfaces localized error alert when closed with fingerprint_mismatch", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => peer.emit("closed", "fingerprint_mismatch"));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/指纹校验失败/);
  });
});

describe("ViewerPage input", () => {
  it("keyboard events map to kd/ku with code and blur sends reset", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => void peer.connect());
    const ev = new KeyboardEvent("keydown", { code: "KeyA", key: "a", bubbles: true, cancelable: true });
    act(() => void window.dispatchEvent(ev));
    expect(ev.defaultPrevented).toBe(true);
    fireEvent.keyUp(window, { code: "KeyA", key: "a" });
    fireEvent.blur(window);
    expect(peer.inputs).toEqual([{ t: "kd", code: "KeyA" }, { t: "ku", code: "KeyA" }, { t: "reset" }]);
  });

  it("does not forward keys typed into a viewer input", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => void peer.connect());
    const input = document.createElement("input");
    document.querySelector("[data-testid=viewer-root]")!.appendChild(input);
    fireEvent.keyDown(input, { code: "KeyB", key: "b" });
    expect(peer.inputs).toEqual([]);
  });

  it("file drop calls peer.upload", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => void peer.connect());
    const file = new File(["hello"], "a.txt", { type: "text/plain" });
    fireEvent.drop(screen.getByTestId("viewer-root"), { dataTransfer: { files: [file], types: ["Files"] } });
    await waitFor(() => expect(peer.uploads).toHaveLength(1));
    expect(peer.uploads[0]!.source.name).toBe("a.txt");
    expect(peer.uploads[0]!.source.size).toBe(5);
    expect(peer.uploads[0]!.targetDir).toBeNull();
  });
});

describe("ViewerPage closed / reconnect / stats", () => {
  it("closed screen shows reason and reconnect starts a fresh direct peer with same target & password", async () => {
    const { adapter, peers } = await renderViewer({ params: params({ password: "pw1234" }) });
    const peer = await firstPeer(peers);
    act(() => {
      peer.emit("auth-failed", "rejected");
      peer.emit("closed", "rejected");
    });
    expect(await screen.findByText("对方拒绝了请求")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "重新连接" }));
    await waitFor(() => expect(peers).toHaveLength(2));
    const next = peers[1]!;
    expect(next.sessionId).not.toBe("s1");
    expect(next.opts.target.addr).toBe(TARGET_ADDR);
    expect(next.opts.password).toBe("pw1234");
    expect(next.started).toBe(true);

    fireEvent.click(await screen.findByRole("button", { name: "取消" }));
    expect(adapter.mock.closeViewerCalls).toBe(1);
    await waitFor(() => expect(next.closedWith).toBe("user_hangup"));
  });

  it("closed screen Close button closes the viewer", async () => {
    const { adapter, peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => peer.emit("closed", "host_disconnect"));
    fireEvent.click(await screen.findByRole("button", { name: "关闭" }));
    expect(adapter.mock.closeViewerCalls).toBe(1);
  });

  it("stats overlay renders compact pill and expands to structured telemetry HUD", async () => {
    const adapter = createMockAdapter();
    const s = await adapter.getSettings();
    await adapter.updateSettings({ viewer: { ...s.viewer, showStats: true } });
    const { peers } = await renderViewer({ adapter });
    const peer = await firstPeer(peers);
    act(() => void peer.connect());
    const stats = {
      rttMs: 8,
      fps: 45,
      bitrateKbps: 8200,
      width: 1920,
      height: 1080,
      codec: "JPEG",
      route: "direct" as const,
      packetLossPct: 0,
      framesDropped: 0,
      jitterBufferMs: 0,
    };
    act(() => peer.emit("stats", stats));
    const overlay = await screen.findByTestId("viewer-stats");
    expect(overlay).toHaveAttribute("data-rtt", "good");
    expect(overlay).toHaveAttribute("data-expanded", "false");
    expect(overlay.querySelector(".iwr-stats__compact-metrics")).toHaveTextContent(
      "8ms · 45fps · 8.2M · 1920×1080",
    );

    fireEvent.click(screen.getByTestId("stats-expand-btn"));
    expect(overlay).toHaveAttribute("data-expanded", "true");
    expect(overlay).toHaveTextContent("P2P直连");
    expect(overlay).toHaveTextContent("8 ms");
    expect(overlay).toHaveTextContent("45 fps");
    expect(overlay).toHaveTextContent("8.2 Mbps");
    expect(overlay).toHaveTextContent("1920×1080");
    expect(overlay).toHaveTextContent("JPEG");
  });

  it("AuthDialog offers Face ID / saved password unlock button on reconnect when saved password exists", async () => {
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    await adapter.setSavedPassword(TARGET_FP, "saved-reconnect-pw");
    const { peers } = await renderViewer({ adapter, params: params({ password: undefined }) });
    const peer = await firstPeer(peers);

    act(() =>
      peer.emit("auth-required", {
        reason: "initial",
        methods: ["password", "approve"],
        host: { fingerprint: TARGET_FP, name: "Office-PC", platform: "windows" },
      }),
    );

    const savedBtn = await screen.findByTestId("auth-use-saved-password");
    expect(savedBtn).toHaveTextContent("使用面容 ID / 已保存密码验证");

    fireEvent.click(savedBtn);
    await waitFor(() => expect(peer.passwords).toEqual(["saved-reconnect-pw"]));
    expect(adapter.mock.localAuthCalls).toHaveLength(1);
    expect(adapter.mock.localAuthCalls[0]?.sessionScopeId).toBe("s1");
  });

  it("shows host notices as toasts", async () => {
    const { peers } = await renderViewer();
    const peer = await firstPeer(peers);
    act(() => void peer.connect());
    act(() => peer.emit("notice", { level: "warn", code: "x", text: "Accessibility permission missing" }));
    expect(await screen.findByText("Accessibility permission missing")).toBeInTheDocument();
  });

  it("toggles Resolution (清晰度) in toolbar, calls setOutputScalePermille, resizes canvas, and keeps normalized pointer coords accurate", async () => {
    const adapter = createMockAdapter({ kind: "desktop", platform: "windows" });
    const { peers } = await renderViewer({ adapter });
    const peer = await firstPeer(peers);
    act(() => void peer.connect());

    const canvas = (await screen.findByTestId("remote-canvas")) as HTMLCanvasElement;
    const stage = screen.getByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1280,
      bottom: 720,
      width: 1280,
      height: 720,
      toJSON: () => ({}),
    });
    vi.spyOn(canvas, "getContext").mockReturnValue({
      drawImage: vi.fn(),
    } as unknown as CanvasRenderingContext2D);

    const origCreateImageBitmap = (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
    (globalThis as { createImageBitmap?: unknown }).createImageBitmap = vi
      .fn()
      .mockResolvedValueOnce({ width: 1280, height: 720, close: vi.fn() })
      .mockResolvedValueOnce({ width: 640, height: 360, close: vi.fn() });

    try {
      act(() => {
        peer.emit("frame", {
          codec: "jpeg",
          seq: 1,
          width: 1280,
          height: 720,
          timestampMs: 100,
          bytes: new Uint8Array([0xff, 0xd8]),
        });
      });
      await waitFor(() => expect(canvas.width).toBe(1280));
      expect(canvas.height).toBe(720);

      // Open Quality popover and switch Resolution to 流畅 (性能模式) = 500
      fireEvent.click(screen.getByRole("button", { name: "画质" }));
      fireEvent.change(screen.getByLabelText("清晰度"), { target: { value: "500" } });
      await waitFor(() => expect(peer.outputScalePermilleCalls).toEqual([500]));
      await waitFor(async () => expect((await adapter.getSettings()).viewer.outputScalePermille).toBe(500));

      // Host switches stream dimensions to 640x360 -> canvas backing store resizes & pointer remains normalized [0,1]
      act(() => {
        peer.emit("frame", {
          codec: "jpeg",
          seq: 2,
          width: 640,
          height: 360,
          timestampMs: 132,
          bytes: new Uint8Array([0xff, 0xd8]),
        });
      });
      await waitFor(() => expect(canvas.width).toBe(640));
      expect(canvas.height).toBe(360);

      fireEvent.pointerDown(stage, { pointerType: "mouse", button: 0, clientX: 640, clientY: 360 });
      expect(peer.inputs.find((evt) => evt.t === "mm")).toEqual({ t: "mm", x: 0.5, y: 0.5 });
    } finally {
      if (origCreateImageBitmap !== undefined) {
        (globalThis as { createImageBitmap?: unknown }).createImageBitmap = origCreateImageBitmap;
      } else {
        delete (globalThis as { createImageBitmap?: unknown }).createImageBitmap;
      }
    }
  });
});
