import { describe, expect, it } from "vitest";
import { computeContentRect, toNormalized } from "../../src/viewer/input";

describe("computeContentRect", () => {
  it("computeContentRect letterboxes correctly (fit/original/stretch)", () => {
    // 16:9 video in a 4:3 container -> bars top/bottom
    expect(computeContentRect(800, 600, 1920, 1080, "fit")).toEqual({ x: 0, y: 75, width: 800, height: 450 });
    // tall video in a wide container -> bars left/right
    expect(computeContentRect(1000, 500, 1000, 1000, "fit")).toEqual({ x: 250, y: 0, width: 500, height: 500 });
    // fit also upscales a small video
    expect(computeContentRect(1000, 1000, 500, 250, "fit")).toEqual({ x: 0, y: 250, width: 1000, height: 500 });
    // stretch fills the container regardless of aspect
    expect(computeContentRect(800, 600, 1920, 1080, "stretch")).toEqual({ x: 0, y: 0, width: 800, height: 600 });
    // original: native size, centred when smaller than the container
    expect(computeContentRect(1000, 800, 640, 480, "original")).toEqual({ x: 180, y: 160, width: 640, height: 480 });
    // original: anchored at 0,0 when larger (container scrolls)
    expect(computeContentRect(800, 600, 1920, 1080, "original")).toEqual({ x: 0, y: 0, width: 1920, height: 1080 });
  });

  it("returns an empty rect while the video size is unknown", () => {
    expect(computeContentRect(800, 600, 0, 0, "fit")).toEqual({ x: 0, y: 0, width: 0, height: 0 });
  });
});

describe("toNormalized", () => {
  const rect = { x: 100, y: 50, width: 400, height: 200 };

  it("toNormalized maps corners to 0/1 and returns null outside", () => {
    expect(toNormalized(100, 50, rect)).toEqual({ x: 0, y: 0 });
    expect(toNormalized(500, 250, rect)).toEqual({ x: 1, y: 1 });
    expect(toNormalized(500, 50, rect)).toEqual({ x: 1, y: 0 });
    expect(toNormalized(300, 150, rect)).toEqual({ x: 0.5, y: 0.5 });
    expect(toNormalized(99, 150, rect)).toBeNull();
    expect(toNormalized(300, 251, rect)).toBeNull();
    expect(toNormalized(501, 49, rect)).toBeNull();
  });

  it("returns null for an empty rect", () => {
    expect(toNormalized(0, 0, { x: 0, y: 0, width: 0, height: 0 })).toBeNull();
  });
});
