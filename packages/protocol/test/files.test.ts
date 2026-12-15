import { describe, expect, it } from "vitest";
import {
  DEFAULT_MEMORY_SINK_MAX_BYTES,
  MemorySinkLimitError,
  memorySink,
} from "../src/files.js";

describe("memorySink", () => {
  it("exposes a 256 MiB default cap and enforces custom maxBytes ceilings with MemorySinkLimitError", async () => {
    expect(DEFAULT_MEMORY_SINK_MAX_BYTES).toBe(256 * 1024 * 1024);

    const sink = memorySink("small.bin", 10);
    await sink.write(new Uint8Array([1, 2, 3, 4, 5, 6]));

    await expect(sink.write(new Uint8Array([7, 8, 9, 10, 11]))).rejects.toSatisfy(
      (err: unknown) =>
        err instanceof MemorySinkLimitError &&
        err.attemptedBytes === 11 &&
        err.maxBytes === 10,
    );

    // Writing up to the exact remaining budget still succeeds
    await sink.write(new Uint8Array([7, 8, 9, 10]));
    await sink.close();
    expect(Array.from(sink.result())).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
  });

  it("assembles contiguous bytes, releases internal chunks on result(), and clears on abort()", async () => {
    const sink = memorySink("artifact.bin", 1024);
    const c1 = new Uint8Array([10, 20, 30]);
    const c2 = new Uint8Array([40, 50]);
    await sink.write(c1);
    await sink.write(c2);
    // Mutating caller buffers after write does not corrupt sink bytes
    c1.fill(0);
    c2.fill(0);

    expect(await sink.close()).toBe("artifact.bin");
    const firstRead = sink.result();
    expect(Array.from(firstRead)).toEqual([10, 20, 30, 40, 50]);
    // Calling result() again returns the exact assembled payload cleanly
    expect(Array.from(sink.result())).toEqual([10, 20, 30, 40, 50]);

    const abortedSink = memorySink("aborted.bin", 1024);
    await abortedSink.write(new Uint8Array([1, 2, 3]));
    await abortedSink.abort();
    expect(abortedSink.aborted).toBe(true);
    expect(abortedSink.result().byteLength).toBe(0);
  });
});
