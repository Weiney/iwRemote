import { describe, expect, it } from "vitest";
import type { Logger } from "@iwr/protocol";
import { KeyTracker } from "../src/key-tracker.js";
import { TypedEmitter } from "../src/emitter.js";

describe("KeyTracker", () => {
  it("releases what is still pressed, once", () => {
    const k = new KeyTracker();
    k.track({ t: "kd", code: "KeyA" });
    k.track({ t: "kd", code: "ShiftLeft" });
    k.track({ t: "ku", code: "KeyA" });
    k.track({ t: "md", b: 0 });
    k.track({ t: "md", b: 2 });
    k.track({ t: "mu", b: 2 });
    k.track({ t: "mm", x: 0, y: 0 });
    expect(k.releaseAll()).toEqual([
      { t: "ku", code: "ShiftLeft" },
      { t: "mu", b: 0 },
    ]);
    expect(k.releaseAll()).toEqual([]);
  });
});

describe("TypedEmitter", () => {
  it("delivers typed events, supports unsubscribe, and isolates listener errors", () => {
    const errors: unknown[] = [];
    const log: Logger = {
      debug() {},
      info() {},
      warn() {},
      error(_msg, err) {
        errors.push(err);
      },
    };
    const em = new TypedEmitter<{ ping: (n: number) => void }>(log);
    const seen: number[] = [];
    em.on("ping", () => {
      throw new Error("boom");
    });
    const off = em.on("ping", (n) => seen.push(n));
    em.emit("ping", 7);
    off();
    em.emit("ping", 8);
    expect(seen).toEqual([7]);
    expect(errors).toHaveLength(2);
  });
});
