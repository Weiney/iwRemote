import { afterEach, describe, expect, it, vi } from "vitest";
import {
  CHAN_VIDEO,
  H264_FLAG_KEYFRAME,
  VIDEO_CODEC_H264,
  encodeH264VideoPayload,
  encodeVideoFrame,
} from "@iwr/protocol";
import { createControllerPeer } from "../src/index.js";
import { TEST_PASSWORD, createMockDirectHost, waitFor } from "./direct-host-harness.js";

describe("DirectControllerPeer rxQueue time-slice yielding", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("preserves strict FIFO order on ArrayBuffer bursts and yields to macrotasks after exceeding the ~5ms slice budget", async () => {
    const host = createMockDirectHost();
    const peer = createControllerPeer({
      target: {
        addr: host.addr,
        expectedFingerprint: host.identity.fingerprint,
      },
      client: { id: "ctl-yield-test", name: "Tablet", platform: "ios" },
      mode: "control",
      password: TEST_PASSWORD,
      enableH264Codec: true,
      WebSocketImpl: host.WebSocketImpl,
    });

    try {
      peer.start();
      await waitFor(() => peer.state === "connected");

      const receivedSeqs: number[] = [];
      let fakeClockMs = 1_000;
      const nowSpy = vi.spyOn(performance, "now").mockImplementation(() => fakeClockMs);

      peer.on("frame", (frame) => {
        receivedSeqs.push(frame.seq);
        // Simulate each frame taking 2.2ms on a loaded mobile main thread
        fakeClockMs += 2.2;
      });

      const keyAnnexB = new Uint8Array([
        0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xc0, 0x1f, 0x80,
        0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x38, 0x80,
        0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
      ]);
      const deltaAnnexB = new Uint8Array([0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x22]);

      const sealedFrames: Uint8Array[] = [];
      for (let seq = 1; seq <= 8; seq++) {
        const payload = encodeH264VideoPayload({
          flags: seq === 1 ? H264_FLAG_KEYFRAME : 0,
          annexB: seq === 1 ? keyAnnexB : deltaAnnexB,
        });
        const wire = encodeVideoFrame(
          { codec: VIDEO_CODEC_H264, frameSeq: seq, width: 1920, height: 1080, timestampMs: seq * 8 },
          payload,
        );
        sealedFrames.push(host.sealRaw(CHAN_VIDEO, wire));
      }

      // Send all 8 frames in a rapid burst. InMemoryWebSocket delivers them via queueMicrotask;
      // after 3 frames (~6.6ms >= 5ms budget), the peer must yield via a macrotask (setTimeout(0))
      // so touch events / floating capsules / UI rendering are never starved by microtasks!
      for (const raw of sealedFrames) {
        host.sendRawBinary(raw);
      }

      // Flush microtasks only (no macrotask timer has fired yet):
      await Promise.resolve();
      await Promise.resolve();
      expect(receivedSeqs).toEqual([1, 2, 3]);

      // Subsequent macrotask slices drain every remaining frame in strict FIFO order!
      await waitFor(() => receivedSeqs.length === 8);
      expect(receivedSeqs).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);

      nowSpy.mockRestore();
    } finally {
      peer.close();
    }
  });
});
