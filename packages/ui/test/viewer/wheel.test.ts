import { describe, expect, it } from "vitest";
import { createUnitAccumulator, wheelToUnits } from "../../src/viewer/input";

describe("wheelToUnits", () => {
  it("wheelToUnits pixel/line/page modes and sign", () => {
    // pixel mode: 100 px = 120 units; +deltaY (scroll down) => negative dy
    expect(wheelToUnits({ deltaX: 0, deltaY: 100, deltaMode: 0 })).toEqual({ dx: 0, dy: -120 });
    expect(wheelToUnits({ deltaX: 0, deltaY: -50, deltaMode: 0 })).toEqual({ dx: 0, dy: 60 });
    // line mode: 1 line = 40 units
    expect(wheelToUnits({ deltaX: 0, deltaY: 3, deltaMode: 1 })).toEqual({ dx: 0, dy: -120 });
    // page mode: 1 page = 120 units
    expect(wheelToUnits({ deltaX: 0, deltaY: -1, deltaMode: 2 })).toEqual({ dx: 0, dy: 120 });
    // horizontal: +deltaX (scroll right) => +dx
    expect(wheelToUnits({ deltaX: 100, deltaY: 0, deltaMode: 0 })).toEqual({ dx: 120, dy: 0 });
    expect(wheelToUnits({ deltaX: -2, deltaY: 0, deltaMode: 1 })).toEqual({ dx: -80, dy: 0 });
  });
});

describe("createUnitAccumulator", () => {
  it("emits whole units and carries the fraction", () => {
    const acc = createUnitAccumulator();
    expect(acc.push(0.6, -0.4)).toBeNull();
    expect(acc.push(0.6, -0.8)).toEqual({ dx: 1, dy: -1 });
    // remaining 0.2 / -0.2 carried
    expect(acc.push(0.8, 0)).toEqual({ dx: 1, dy: 0 });
  });
});
