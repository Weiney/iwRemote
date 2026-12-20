import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { InputEvent, TouchMode } from "@iwr/protocol";
import {
  createTouchController,
  INERTIAL_HOLD_DRAG_MS,
  LONG_PRESS_MS,
  MAX_ZOOM,
  SCROLL_HAPTIC_MIN_INTERVAL_MS,
  SCROLL_HAPTIC_STEP_PX,
  TOUCHPAD_ACCEL,
  TOUCH_SCROLL_UNITS_PER_PX,
  type TouchHapticKind,
  type ZoomState,
} from "../../src/viewer/input";
import { computeAnchoredZoom, MAX_WHEEL_ZOOM } from "../../src/viewer/input/stageGestures";

function setup(mode: TouchMode) {
  const sent: InputEvent[] = [];
  const zooms: ZoomState[] = [];
  const ctl = createTouchController({
    mode,
    send: (e) => sent.push(e),
    // 1000x1000 video filling a 1000x1000 viewport at the origin
    toNormalized: (x, y) => ({ x: x / 1000, y: y / 1000 }),
    viewport: () => ({ x: 0, y: 0, width: 1000, height: 1000 }),
    onZoom: (z) => zooms.push(z),
  });
  return { sent, zooms, ctl };
}

const p = (id: number, x: number, y: number) => ({ id, x, y });

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe("touch controller — touchpad mode", () => {
  it("tap → md0/mu0", () => {
    const { sent, ctl } = setup("touchpad");
    ctl.start([p(0, 100, 100)]);
    ctl.end([p(0, 102, 101)]);
    expect(sent).toEqual([
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
    ]);
  });

  it("one-finger move → relative mr with acceleration, no click", () => {
    const { sent, ctl } = setup("touchpad");
    ctl.start([p(0, 100, 100)]);
    ctl.move([p(0, 120, 110)]);
    ctl.move([p(0, 124, 110)]);
    ctl.end([p(0, 124, 110)]);
    expect(sent).toEqual([
      { t: "mr", dx: 20 * TOUCHPAD_ACCEL, dy: 10 * TOUCHPAD_ACCEL },
      { t: "mr", dx: 4 * TOUCHPAD_ACCEL, dy: 0 },
    ]);
  });

  it("two-finger tap → right click", () => {
    const { sent, ctl } = setup("touchpad");
    ctl.start([p(0, 100, 100)]);
    ctl.start([p(1, 200, 100)]);
    ctl.end([p(0, 100, 100)]);
    ctl.end([p(1, 200, 100)]);
    expect(sent).toEqual([
      { t: "md", b: 2 },
      { t: "mu", b: 2 },
    ]);
  });

  it("two-finger pan → wh", () => {
    const { sent, ctl } = setup("touchpad");
    ctl.start([p(0, 100, 100), p(1, 200, 100)]);
    ctl.move([p(0, 100, 105), p(1, 200, 105)]);
    ctl.move([p(0, 100, 150), p(1, 200, 150)]);
    ctl.end([p(0, 100, 150), p(1, 200, 150)]);
    expect(sent.every((e) => e.t === "wh")).toBe(true);
    const dy = sent.reduce((s, e) => s + (e.t === "wh" ? e.dy : 0), 0);
    const dx = sent.reduce((s, e) => s + (e.t === "wh" ? e.dx : 0), 0);
    // fingers move down = content follows = scroll up (+dy)
    expect(dy).toBe(50 * TOUCH_SCROLL_UNITS_PER_PX);
    expect(dx).toBe(0);
  });

  it("long-press drag → md0 mr… mu0", () => {
    const { sent, ctl } = setup("touchpad");
    ctl.start([p(0, 100, 100)]);
    vi.advanceTimersByTime(LONG_PRESS_MS);
    expect(sent).toEqual([{ t: "md", b: 0 }]);
    ctl.move([p(0, 130, 100)]);
    ctl.end([p(0, 130, 100)]);
    expect(sent).toEqual([
      { t: "md", b: 0 },
      { t: "mr", dx: 30 * TOUCHPAD_ACCEL, dy: 0 },
      { t: "mu", b: 0 },
    ]);
  });

  it("pinch zooms locally without sending input, two-finger pan then pans the zoom", () => {
    const { sent, zooms, ctl } = setup("touchpad");
    ctl.start([p(0, 400, 500), p(1, 600, 500)]);
    ctl.move([p(0, 300, 500), p(1, 700, 500)]);
    expect(zooms.at(-1)).toEqual({ scale: 2, tx: -500, ty: -500 });
    ctl.end([p(0, 300, 500), p(1, 700, 500)]);
    ctl.start([p(0, 400, 500), p(1, 600, 500)]);
    ctl.move([p(0, 500, 500), p(1, 700, 500)]);
    expect(zooms.at(-1)).toEqual({ scale: 2, tx: -400, ty: -500 });
    ctl.end([p(0, 500, 500), p(1, 700, 500)]);
    expect(sent).toEqual([]);
  });

  it("cancel releases a held drag button", () => {
    const { sent, ctl } = setup("touchpad");
    ctl.start([p(0, 100, 100)]);
    vi.advanceTimersByTime(LONG_PRESS_MS);
    ctl.cancel();
    expect(sent).toEqual([
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
    ]);
  });
});

describe("touch controller — touch mode", () => {
  it("touch mode tap → mm at point then click", () => {
    const { sent, ctl } = setup("touch");
    ctl.start([p(0, 250, 500)]);
    ctl.end([p(0, 250, 500)]);
    expect(sent).toEqual([
      { t: "mm", x: 0.25, y: 0.5 },
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
    ]);
  });

  it("long-press → right click at point", () => {
    const { sent, ctl } = setup("touch");
    ctl.start([p(0, 250, 500)]);
    vi.advanceTimersByTime(LONG_PRESS_MS);
    ctl.end([p(0, 250, 500)]);
    expect(sent).toEqual([
      { t: "mm", x: 0.25, y: 0.5 },
      { t: "md", b: 2 },
      { t: "mu", b: 2 },
    ]);
  });

  it("one-finger drag → md0 mm… mu0", () => {
    const { sent, ctl } = setup("touch");
    ctl.start([p(0, 100, 100)]);
    ctl.move([p(0, 200, 100)]);
    ctl.move([p(0, 300, 200)]);
    ctl.end([p(0, 300, 200)]);
    expect(sent).toEqual([
      { t: "mm", x: 0.1, y: 0.1 },
      { t: "md", b: 0 },
      { t: "mm", x: 0.2, y: 0.1 },
      { t: "mm", x: 0.3, y: 0.2 },
      { t: "mu", b: 0 },
    ]);
  });

  it("two-finger pan → wheel", () => {
    const { sent, ctl } = setup("touch");
    ctl.start([p(0, 100, 300), p(1, 200, 300)]);
    ctl.move([p(0, 100, 200), p(1, 200, 200)]);
    ctl.end([p(0, 100, 200), p(1, 200, 200)]);
    const dy = sent.reduce((s, e) => s + (e.t === "wh" ? e.dy : 0), 0);
    expect(sent[0]).toEqual({ t: "mm", x: 0.15, y: 0.3 });
    expect(sent.slice(1).every((e) => e.t === "wh")).toBe(true);
    expect(dy).toBe(-100 * TOUCH_SCROLL_UNITS_PER_PX);
  });

  it("edge swipe & App Library bottom pull-up emit clean 1:1 mm + md(0) + continuous mm + mu(0)", () => {
    const { sent, ctl } = setup("touch");
    ctl.start([p(0, 500, 995)]);
    ctl.move([p(0, 500, 900)]);
    ctl.move([p(0, 500, 750)]);
    ctl.move([p(0, 500, 500)]);
    ctl.end([p(0, 500, 500)]);
    expect(sent).toEqual([
      { t: "mm", x: 0.5, y: 0.995 },
      { t: "md", b: 0 },
      { t: "mm", x: 0.5, y: 0.9 },
      { t: "mm", x: 0.5, y: 0.75 },
      { t: "mm", x: 0.5, y: 0.5 },
      { t: "mu", b: 0 },
    ]);
  });

  it("setMode switches behaviour", () => {
    const { sent, ctl } = setup("touchpad");
    ctl.setMode("touch");
    ctl.start([p(0, 500, 500)]);
    ctl.end([p(0, 500, 500)]);
    expect(sent[0]).toEqual({ t: "mm", x: 0.5, y: 0.5 });
  });

  it("double-tap within 24px anchors second tap coordinates to first tap", () => {
    const { sent, ctl } = setup("touch");
    ctl.start([p(0, 200, 300)]);
    ctl.end([p(0, 200, 300)]);
    vi.advanceTimersByTime(120);
    // 10px away (< 24px slop) -> anchored to (200, 300) => (0.2, 0.3)
    ctl.start([p(0, 210, 300)]);
    ctl.end([p(0, 210, 300)]);

    expect(sent).toEqual([
      { t: "mm", x: 0.2, y: 0.3 },
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
      { t: "mm", x: 0.2, y: 0.3 },
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
    ]);

    // Subsequent tap > 24px away uses its own coordinates
    sent.length = 0;
    ctl.start([p(0, 400, 500)]);
    ctl.end([p(0, 400, 500)]);
    vi.advanceTimersByTime(100);
    ctl.start([p(0, 440, 500)]);
    ctl.end([p(0, 440, 500)]);
    expect(sent[3]).toEqual({ t: "mm", x: 0.44, y: 0.5 });
  });
});

function setupWithFrames(
  mode: TouchMode,
  extra?: {
    toNormalized?: (x: number, y: number) => { x: number; y: number } | null;
    toNormalizedClamped?: (x: number, y: number) => { x: number; y: number } | null;
  },
) {
  const sent: InputEvent[] = [];
  const zooms: ZoomState[] = [];
  const haptics: TouchHapticKind[] = [];
  let threeFingerSwipes = 0;
  let nextFrameId = 1;
  const frames = new Map<number, (ts: number) => void>();
  let frameClock = 100;

  const ctl = createTouchController({
    mode,
    send: (e) => sent.push(e),
    toNormalized: extra?.toNormalized ?? ((x, y) => ({ x: x / 1000, y: y / 1000 })),
    toNormalizedClamped: extra?.toNormalizedClamped,
    viewport: () => ({ x: 0, y: 0, width: 1000, height: 1000 }),
    onZoom: (z) => zooms.push(z),
    scheduleFrame: (cb) => {
      const id = nextFrameId++;
      frames.set(id, cb);
      return id;
    },
    cancelFrame: (id) => {
      frames.delete(id);
    },
    onHaptic: (kind) => haptics.push(kind),
    onThreeFingerSwipeUp: () => {
      threeFingerSwipes++;
    },
  });

  const stepFrames = (count = 1) => {
    for (let i = 0; i < count; i++) {
      const batch = [...frames.entries()];
      if (batch.length === 0) break;
      frames.clear();
      frameClock += 16;
      for (const [, cb] of batch) cb(frameClock);
    }
  };

  return { sent, zooms, haptics, getThreeFingerSwipes: () => threeFingerSwipes, frames, stepFrames, ctl };
}

function setupInertial() {
  return setupWithFrames("inertial");
}

describe("touch controller — inertial mode", () => {
  it("single-finger swipe emits wh deltas and decays smoothly via scheduleFrame after end()", () => {
    const { sent, frames, stepFrames, ctl } = setupInertial();
    ctl.start([p(0, 500, 500)]);
    vi.advanceTimersByTime(16);
    ctl.move([p(0, 500, 460)]);
    vi.advanceTimersByTime(16);
    ctl.move([p(0, 500, 400)]);
    ctl.end([p(0, 500, 400)]);

    const duringSwipeCount = sent.length;
    expect(duringSwipeCount).toBeGreaterThan(1);
    expect(sent[0]).toEqual({ t: "mm", x: 0.5, y: 0.5 });
    expect(sent.slice(1).every((e) => e.t === "wh" && e.dy < 0)).toBe(true);
    expect(frames.size).toBe(1);

    // Step momentum frames; velocity decays smoothly and eventually stops on its own
    stepFrames(5);
    expect(sent.length).toBeGreaterThan(duringSwipeCount);
    expect(sent.slice(1).every((e) => e.t === "wh" && e.dy < 0)).toBe(true);

    const firstMomentumDy = Math.abs((sent[duringSwipeCount] as Extract<InputEvent, { t: "wh" }>).dy);
    const laterMomentumDy = Math.abs((sent.at(-1) as Extract<InputEvent, { t: "wh" }>).dy);
    expect(laterMomentumDy).toBeLessThanOrEqual(firstMomentumDy);

    stepFrames(120);
    expect(frames.size).toBe(0);
  });

  it("halts inertial momentum immediately on start(), cancel(), setMode(), or dispose() with zero stray wh events", () => {
    // 1. Halted by next start() (e.g. tap during momentum coasting)
    {
      const { sent, frames, ctl } = setupInertial();
      ctl.start([p(0, 500, 600)]);
      ctl.move([p(0, 500, 520)]);
      ctl.move([p(0, 500, 420)]);
      ctl.end([p(0, 500, 420)]);
      expect(frames.size).toBe(1);
      const staleCb = [...frames.values()][0]!;

      sent.length = 0;
      ctl.start([p(0, 300, 300)]);
      expect(frames.size).toBe(0);
      // Even if a stale frame callback fires late, zero wh events may be emitted
      staleCb(200);
      expect(sent.filter((e) => e.t === "wh")).toEqual([]);
      ctl.end([p(0, 300, 300)]);
      expect(sent).toEqual([
        { t: "mm", x: 0.3, y: 0.3 },
        { t: "md", b: 0 },
        { t: "mu", b: 0 },
      ]);
    }

    // 2. Halted by cancel()
    {
      const { sent, frames, ctl } = setupInertial();
      ctl.start([p(0, 500, 600)]);
      ctl.move([p(0, 500, 450)]);
      ctl.end([p(0, 500, 450)]);
      expect(frames.size).toBe(1);
      sent.length = 0;
      ctl.cancel();
      expect(frames.size).toBe(0);
      expect(sent).toEqual([]);
    }

    // 3. Halted by setMode()
    {
      const { sent, frames, ctl } = setupInertial();
      ctl.start([p(0, 500, 600)]);
      ctl.move([p(0, 500, 450)]);
      ctl.end([p(0, 500, 450)]);
      expect(frames.size).toBe(1);
      sent.length = 0;
      ctl.setMode("touchpad");
      expect(frames.size).toBe(0);
      expect(sent).toEqual([]);
    }

    // 4. Halted by dispose()
    {
      const { sent, frames, ctl } = setupInertial();
      ctl.start([p(0, 500, 600)]);
      ctl.move([p(0, 500, 450)]);
      ctl.end([p(0, 500, 450)]);
      expect(frames.size).toBe(1);
      sent.length = 0;
      ctl.dispose();
      expect(frames.size).toBe(0);
      expect(sent).toEqual([]);
    }
  });

  it("tap emits mm + left click and double-tap emits two clicks", () => {
    const { sent, ctl } = setupInertial();
    ctl.start([p(0, 250, 400)]);
    ctl.end([p(0, 252, 401)]);
    expect(sent).toEqual([
      { t: "mm", x: 0.25, y: 0.4 },
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
    ]);

    vi.advanceTimersByTime(120);
    ctl.start([p(0, 256, 404)]);
    ctl.end([p(0, 256, 404)]);
    expect(sent.filter((e) => e.t === "md" && e.b === 0)).toHaveLength(2);
    expect(sent.filter((e) => e.t === "mu" && e.b === 0)).toHaveLength(2);
  });

  it("350ms hold-then-move emits left drag (md 0 .. mu 0) + light haptic", () => {
    const { sent, haptics, ctl } = setupInertial();
    ctl.start([p(0, 200, 300)]);
    vi.advanceTimersByTime(INERTIAL_HOLD_DRAG_MS);
    expect(sent).toEqual([]);

    ctl.move([p(0, 260, 340)]);
    ctl.move([p(0, 320, 380)]);
    ctl.end([p(0, 320, 380)]);

    expect(haptics).toEqual(["light"]);
    expect(sent).toEqual([
      { t: "mm", x: 0.2, y: 0.3 },
      { t: "md", b: 0 },
      { t: "mm", x: 0.26, y: 0.34 },
      { t: "mm", x: 0.32, y: 0.38 },
      { t: "mu", b: 0 },
    ]);
  });

  it("500ms stationary long-press emits right click (md 2 + mu 2) + medium haptic", () => {
    const { sent, haptics, ctl } = setupInertial();
    ctl.start([p(0, 600, 700)]);
    vi.advanceTimersByTime(LONG_PRESS_MS);
    ctl.end([p(0, 600, 700)]);

    expect(haptics).toEqual(["medium"]);
    expect(sent).toEqual([
      { t: "mm", x: 0.6, y: 0.7 },
      { t: "md", b: 2 },
      { t: "mu", b: 2 },
    ]);
  });

  it("2-finger pinch/pan zooms and pans stage without sending remote events, and fires onThreeFingerSwipeUp on 3-finger upward swipe without leaking input", () => {
    const { sent, zooms, getThreeFingerSwipes, ctl } = setupInertial();

    // 2-finger pinch zoom
    ctl.start([p(0, 400, 500), p(1, 600, 500)]);
    ctl.move([p(0, 300, 500), p(1, 700, 500)]);
    ctl.end([p(0, 300, 500), p(1, 700, 500)]);
    expect(zooms.at(-1)?.scale).toBe(2);
    expect(sent).toEqual([]);

    // 3-finger upward swipe fires onThreeFingerSwipeUp once without leaking input
    ctl.start([p(0, 300, 600), p(1, 500, 600), p(2, 700, 600)]);
    ctl.move([p(0, 300, 560), p(1, 500, 560), p(2, 700, 560)]);
    ctl.move([p(0, 300, 510), p(1, 500, 510), p(2, 700, 510)]);
    ctl.end([p(0, 300, 460), p(1, 500, 460), p(2, 700, 460)]);
    expect(getThreeFingerSwipes()).toBe(1);
    expect(sent).toEqual([]);
  });

  it("at 1x zoom 2-finger parallel swipe emits wh scroll events with inertia, and when zoomed (>1x) 2-finger drag pans stage without wh", () => {
    const { sent, zooms, frames, stepFrames, ctl } = setupInertial();

    // 1x zoom: 2-finger parallel swipe up emits remote wh scroll and schedules momentum frames
    ctl.start([p(0, 400, 500), p(1, 600, 500)]);
    vi.advanceTimersByTime(16);
    ctl.move([p(0, 400, 460), p(1, 600, 460)]);
    vi.advanceTimersByTime(16);
    ctl.move([p(0, 400, 400), p(1, 600, 400)]);
    ctl.end([p(0, 400, 400), p(1, 600, 400)]);

    const duringSwipeCount = sent.length;
    expect(duringSwipeCount).toBeGreaterThan(1);
    expect(sent[0]).toEqual({ t: "mm", x: 0.5, y: 0.5 });
    expect(sent.slice(1).every((e) => e.t === "wh" && e.dy < 0)).toBe(true);
    expect(frames.size).toBe(1);

    stepFrames(5);
    expect(sent.length).toBeGreaterThan(duringSwipeCount);
    expect(sent.slice(1).every((e) => e.t === "wh" && e.dy < 0)).toBe(true);
    stepFrames(120);
    expect(frames.size).toBe(0);

    // Pinch to 2x zoom -> 2-finger parallel drag pans stage locally without sending remote wh
    sent.length = 0;
    ctl.start([p(0, 400, 500), p(1, 600, 500)]);
    ctl.move([p(0, 300, 500), p(1, 700, 500)]);
    ctl.end([p(0, 300, 500), p(1, 700, 500)]);
    expect(zooms.at(-1)).toEqual({ scale: 2, tx: -500, ty: -500 });

    ctl.start([p(0, 400, 500), p(1, 600, 500)]);
    ctl.move([p(0, 500, 550), p(1, 700, 550)]);
    ctl.end([p(0, 500, 550), p(1, 700, 550)]);
    expect(zooms.at(-1)).toEqual({ scale: 2, tx: -400, ty: -450 });
    expect(sent).toEqual([]);
  });

  it("syncs remote cursor before first wh on inertial 1-finger drag (including letterbox clamping) and leaves touchpad scroll parked", () => {
    // Letterboxed content rect: x in [100, 900], y in [0, 1000] inside 1000x1000 stage
    const sent: InputEvent[] = [];
    const contentRect = { x: 100, y: 0, width: 800, height: 1000 };
    const ctl = createTouchController({
      mode: "inertial",
      send: (e) => sent.push(e),
      toNormalized: (cx, cy) => {
        const nx = (cx - contentRect.x) / contentRect.width;
        const ny = (cy - contentRect.y) / contentRect.height;
        return nx >= 0 && nx <= 1 && ny >= 0 && ny <= 1 ? { x: nx, y: ny } : null;
      },
      toNormalizedClamped: (cx, cy) => ({
        x: Math.min(1, Math.max(0, (cx - contentRect.x) / contentRect.width)),
        y: Math.min(1, Math.max(0, (cy - contentRect.y) / contentRect.height)),
      }),
      viewport: () => ({ x: 0, y: 0, width: 1000, height: 1000 }),
    });

    // Touch starting inside letterbox left margin clamps cursor to x=0 and still emits wh
    ctl.start([p(0, 40, 400)]);
    ctl.move([p(0, 40, 350)]);
    ctl.end([p(0, 40, 350)]);
    expect(sent[0]).toEqual({ t: "mm", x: 0, y: 0.4 });
    expect(sent[1]).toMatchObject({ t: "wh" });
    expect(sent.filter((e) => e.t === "mm")).toHaveLength(1);

    // Empty content rect never aborts inertial-scroll
    sent.length = 0;
    const emptyCtl = createTouchController({
      mode: "inertial",
      send: (e) => sent.push(e),
      toNormalized: () => null,
      toNormalizedClamped: () => null,
      viewport: () => ({ x: 0, y: 0, width: 0, height: 0 }),
    });
    emptyCtl.start([p(1, 200, 300)]);
    emptyCtl.move([p(1, 200, 260)]);
    emptyCtl.end([p(1, 200, 260)]);
    expect(sent.some((e) => e.t === "wh")).toBe(true);
    expect(sent.some((e) => e.t === "mm")).toBe(false);

    // Touchpad 2-finger scroll keeps cursor parked (no mm emitted)
    const tp = setup("touchpad");
    tp.ctl.start([p(0, 100, 300), p(1, 200, 300)]);
    tp.ctl.move([p(0, 100, 250), p(1, 200, 250)]);
    tp.ctl.end([p(0, 100, 250), p(1, 200, 250)]);
    expect(tp.sent.every((e) => e.t === "wh")).toBe(true);
  });

  it("self-heals ghost touches when activeTouches omits dropped touchend/touchcancel IDs", () => {
    const { sent, ctl } = setupInertial();

    // Wedge into "done" via 4 simultaneous touches, then drop their touchend events
    ctl.start([p(0, 100, 100), p(1, 200, 100), p(2, 300, 100), p(3, 400, 100)]);
    // Next real touch arrives with activeTouches containing only the new touch -> prunes ghosts & recovers
    ctl.start([p(4, 300, 400)], [p(4, 300, 400)]);
    ctl.end([p(4, 300, 400)], []);
    expect(sent).toEqual([
      { t: "mm", x: 0.3, y: 0.4 },
      { t: "md", b: 0 },
      { t: "mu", b: 0 },
    ]);

    // Held drag releases button when end() sees activeTouches.length === 0 with ghost still in map
    sent.length = 0;
    ctl.start([p(5, 200, 200)], [p(5, 200, 200)]);
    vi.advanceTimersByTime(INERTIAL_HOLD_DRAG_MS);
    ctl.move([p(5, 250, 200)]);
    expect(sent).toEqual([
      { t: "mm", x: 0.2, y: 0.2 },
      { t: "md", b: 0 },
      { t: "mm", x: 0.25, y: 0.2 },
    ]);
    ctl.end([p(99, 0, 0)], []);
    expect(sent.at(-1)).toEqual({ t: "mu", b: 0 });
  });

  it("emits selection haptic ticks during finger-down scroll (step >= 36px, throttle >= 48ms) and never during post-lift inertia", () => {
    const { sent, haptics, frames, stepFrames, ctl } = setupInertial();

    ctl.start([p(0, 500, 500)]);
    // First move 20px (< 36px step): 0 haptics
    vi.advanceTimersByTime(SCROLL_HAPTIC_MIN_INTERVAL_MS);
    ctl.move([p(0, 500, 480)]);
    expect(haptics).toEqual([]);

    // Next move 20px (cumulative 40px >= 36px) after >= 48ms: 1 selection tick
    vi.advanceTimersByTime(SCROLL_HAPTIC_MIN_INTERVAL_MS);
    ctl.move([p(0, 500, 460)]);
    expect(haptics).toEqual(["selection"]);

    // Large move 100px within 16ms (< 48ms throttle): throttled, zero additional ticks
    vi.advanceTimersByTime(16);
    ctl.move([p(0, 500, 360)]);
    expect(haptics).toEqual(["selection"]);

    // After >= 48ms, another >= 36px finger move fires exactly 1 more tick
    vi.advanceTimersByTime(SCROLL_HAPTIC_MIN_INTERVAL_MS);
    ctl.move([p(0, 500, 310)]);
    expect(haptics).toEqual(["selection", "selection"]);

    // Lift finger: post-lift inertia emits wh frames, zero haptics
    const preLiftWhCount = sent.filter((e) => e.t === "wh").length;
    ctl.end([p(0, 500, 310)]);
    expect(frames.size).toBe(1);
    vi.advanceTimersByTime(500);
    stepFrames(30);
    expect(sent.filter((e) => e.t === "wh").length).toBeGreaterThan(preLiftWhCount);
    expect(haptics).toEqual(["selection", "selection"]);

    // 2-finger direct-touch scroll also emits selection haptic at >= 36px
    haptics.length = 0;
    vi.advanceTimersByTime(SCROLL_HAPTIC_MIN_INTERVAL_MS);
    ctl.start([p(1, 400, 500), p(2, 600, 500)]);
    ctl.move([p(1, 400, 485), p(2, 600, 485)]); // enters scroll (15px)
    vi.advanceTimersByTime(SCROLL_HAPTIC_MIN_INTERVAL_MS);
    ctl.move([p(1, 400, 440), p(2, 600, 440)]); // +45px -> selection
    ctl.end([p(1, 400, 440), p(2, 600, 440)]);
    expect(haptics).toEqual(["selection"]);
  });
});

describe("two-finger swipe, right-click & zoom parity across touch modes", () => {
  it.each(["touchpad", "touch"] as const)(
    "2-finger swipe in %s mode emits wh and continues with decaying post-lift momentum inertia",
    (mode) => {
      const { sent, frames, stepFrames, ctl } = setupWithFrames(mode);
      ctl.start([p(0, 400, 500), p(1, 600, 500)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 400, 460), p(1, 600, 460)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 400, 400), p(1, 600, 400)]);
      ctl.end([p(0, 400, 400), p(1, 600, 400)]);

      const duringSwipeCount = sent.length;
      expect(duringSwipeCount).toBeGreaterThan(mode === "touch" ? 1 : 0);
      if (mode === "touch") {
        expect(sent[0]).toEqual({ t: "mm", x: 0.5, y: 0.5 });
      } else {
        expect(sent.every((e) => e.t === "wh")).toBe(true);
      }
      expect(frames.size).toBe(1);

      stepFrames(5);
      expect(sent.length).toBeGreaterThan(duringSwipeCount);
      const wheelEvents = sent.filter((e): e is Extract<InputEvent, { t: "wh" }> => e.t === "wh");
      expect(wheelEvents.every((e) => e.dy < 0)).toBe(true);

      stepFrames(120);
      expect(frames.size).toBe(0);
    },
  );

  it.each(["inertial", "touch", "touchpad"] as const)(
    "2-finger swipe in %s mode preserves post-lift momentum inertia across staggered touchend (~12ms apart)",
    (mode) => {
      const { sent, frames, stepFrames, ctl } = setupWithFrames(mode);
      ctl.start([p(0, 400, 500), p(1, 600, 500)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 400, 460), p(1, 600, 460)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 400, 400), p(1, 600, 400)]);

      // First finger lifts (remaining === 1)
      ctl.end([p(0, 400, 400)]);
      expect(frames.size).toBe(0);
      vi.advanceTimersByTime(12);
      // Slight jitter on remaining finger before lifting must be ignored
      ctl.move([p(1, 605, 398)]);
      // Second finger lifts 12ms later (remaining === 0) -> inertia starts!
      ctl.end([p(1, 605, 398)]);
      expect(frames.size).toBe(1);

      const countAtLift = sent.length;
      stepFrames(5);
      expect(sent.length).toBeGreaterThan(countAtLift);
      expect(sent.slice(countAtLift).every((e) => e.t === "wh" && e.dy < 0)).toBe(true);
    },
  );

  it("2-finger swipe does not coast when second finger stays down > 100ms before lifting", () => {
    const { sent, frames, ctl } = setupWithFrames("inertial");
    ctl.start([p(0, 400, 500), p(1, 600, 500)]);
    vi.advanceTimersByTime(16);
    ctl.move([p(0, 400, 400), p(1, 600, 400)]);

    ctl.end([p(0, 400, 400)]);
    vi.advanceTimersByTime(110);
    const countBeforeSecondLift = sent.length;
    ctl.end([p(1, 600, 400)]);

    expect(frames.size).toBe(0);
    expect(sent).toHaveLength(countBeforeSecondLift);
  });

  it.each(["inertial", "touch", "touchpad"] as const)(
    "2-finger quick tap in %s mode emits right click (md 2 + mu 2) + medium haptic",
    (mode) => {
      const { sent, haptics, ctl } = setupWithFrames(mode);
      ctl.start([p(0, 200, 300), p(1, 400, 300)]);
      ctl.end([p(0, 200, 300), p(1, 400, 300)]);

      expect(haptics).toEqual(["medium"]);
      if (mode === "touchpad") {
        expect(sent).toEqual([
          { t: "md", b: 2 },
          { t: "mu", b: 2 },
        ]);
      } else {
        expect(sent).toEqual([
          { t: "mm", x: 0.3, y: 0.3 },
          { t: "md", b: 2 },
          { t: "mu", b: 2 },
        ]);
      }

      // Expired two-finger hold (> LONG_PRESS_MS) does not emit right-click on release
      sent.length = 0;
      haptics.length = 0;
      ctl.start([p(2, 200, 300), p(3, 400, 300)]);
      vi.advanceTimersByTime(LONG_PRESS_MS);
      ctl.end([p(2, 200, 300), p(3, 400, 300)]);
      expect(sent).toEqual([]);
      expect(haptics).toEqual([]);
    },
  );

  it.each(["inertial", "touch", "touchpad"] as const)(
    "2-finger parallel vertical/diagonal scroll in %s mode locks scroll despite 35..60px finger-spacing drift (scale stays 1)",
    (mode) => {
      const { sent, zooms, ctl } = setupWithFrames(mode);
      ctl.start([p(0, 420, 600), p(1, 540, 600)]); // d0 = 120
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 424, 570), p(1, 548, 568)]); // parallel upward scroll (cosTheta ~ 1)
      vi.advanceTimersByTime(16);
      // Natural spacing drift of +40px then +60px over a long diagonal scroll must NEVER hijack into pinch
      ctl.move([p(0, 430, 480), p(1, 590, 475)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 435, 360), p(1, 615, 355)]); // d = 180 (+60px drift)
      ctl.end([p(0, 435, 360), p(1, 615, 355)]);

      expect(zooms).toEqual([]);
      expect(ctl.zoom.scale).toBe(1);
      expect(sent.filter((e) => e.t === "wh").length).toBeGreaterThanOrEqual(3);
    },
  );

  it.each(["inertial", "touch", "touchpad"] as const)(
    "asymmetric 2-finger scroll launch in %s mode (20px vs 6px same direction) commits to scroll, not pinch",
    (mode) => {
      const { sent, zooms, ctl } = setupWithFrames(mode);
      ctl.start([p(0, 420, 500), p(1, 540, 500)]); // d0 = 120
      ctl.move([p(0, 420, 520), p(1, 540, 506)]); // +20px down, +6px down (cosTheta = 1.0)
      ctl.move([p(0, 420, 560), p(1, 540, 540)]);
      ctl.end([p(0, 420, 560), p(1, 540, 540)]);

      expect(zooms).toEqual([]);
      expect(ctl.zoom.scale).toBe(1);
      expect(sent.some((e) => e.t === "wh" && e.dy > 0)).toBe(true);
    },
  );

  it("deliberate opposing pinch & anchored spread zoom smoothly, and pinching back down near 1.0x snaps cleanly to scale === 1", () => {
    const { sent, zooms, ctl } = setupWithFrames("inertial");

    // 1. Anchored spread (1 finger stationary, 1 finger moves away > pinchThreshold)
    ctl.start([p(0, 400, 500), p(1, 600, 500)]); // d0 = 200, pinchThreshold = 32
    ctl.move([p(0, 400, 500), p(1, 700, 500)]); // d = 300 => scale = 1.5
    expect(ctl.zoom.scale).toBe(1.5);
    ctl.end([p(0, 400, 500), p(1, 700, 500)]);

    // 2. Deliberate opposing pinch-in back down to 1.02x snaps cleanly to { scale: 1, tx: 0, ty: 0 }
    ctl.start([p(0, 350, 500), p(1, 650, 500)]); // d0 = 300, zoom0 = 1.5
    ctl.move([p(0, 398, 500), p(1, 602, 500)]); // d = 204 => rawScale = 1.02 <= 1.035 -> snap to 1!
    expect(ctl.zoom).toEqual({ scale: 1, tx: 0, ty: 0 });
    expect(zooms.at(-1)).toEqual({ scale: 1, tx: 0, ty: 0 });
    ctl.end([p(0, 398, 500), p(1, 602, 500)]);

    // Also verify setZoom(< 1.05) deadband directly (1.03..1.04x snaps cleanly back to 1.0x)
    ctl.setZoom({ scale: 1.015, tx: -12, ty: -8 });
    expect(ctl.zoom).toEqual({ scale: 1, tx: 0, ty: 0 });
    ctl.setZoom({ scale: 1.04, tx: -18, ty: -10 });
    expect(ctl.zoom).toEqual({ scale: 1, tx: 0, ty: 0 });

    // 3. Gradual multi-frame opposing pinch on phone-sized spacing (d0 = 60px) zooms smoothly after hysteresis confirmation
    ctl.start([p(4, 470, 500), p(5, 530, 500)]); // d0 = 60
    ctl.move([p(4, 452, 500), p(5, 548, 500)]); // d = 96 (+36px, confirm frame 1)
    ctl.move([p(4, 440, 500), p(5, 560, 500)]); // d = 120 (+60px / frame 2 -> confirmed pinch, scale = 2)
    expect(ctl.zoom.scale).toBe(2);
    ctl.end([p(4, 440, 500), p(5, 560, 500)]);
    ctl.resetZoom();

    // 4. Subsequent 2-finger swipe emits wh scroll instead of getting trapped in pan
    sent.length = 0;
    ctl.start([p(2, 400, 500), p(3, 600, 500)]);
    ctl.move([p(2, 400, 450), p(3, 600, 450)]);
    ctl.end([p(2, 400, 450), p(3, 600, 450)]);
    expect(sent.some((e) => e.t === "wh" && e.dy < 0)).toBe(true);
  });

  it.each(["inertial", "touch", "touchpad"] as const)(
    "small phone finger spacing (d0=50px) 2-finger vertical scroll with ±12..15px spacing jitter in %s mode locks scroll, not pinch",
    (mode) => {
      const { sent, zooms, ctl } = setupWithFrames(mode);
      ctl.start([p(0, 170, 400), p(1, 220, 400)]); // d0 = 50px (typical phone CSS px)
      vi.advanceTimersByTime(16);
      // Both fingers scroll downward while spreading laterally by ±14px (Δd = +28px)
      ctl.move([p(0, 156, 414), p(1, 234, 414)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 155, 455), p(1, 235, 455)]);
      ctl.end([p(0, 155, 455), p(1, 235, 455)]);

      expect(zooms).toEqual([]);
      expect(ctl.zoom.scale).toBe(1);
      expect(sent.some((e) => e.t === "wh" && e.dy > 0)).toBe(true);
    },
  );

  it.each(["inertial", "touch", "touchpad"] as const)(
    "angled 2-finger vertical launch with leading finger jump and slight opposite settle/lag in %s mode commits to scroll, not pinch",
    (mode) => {
      // Case 1: Second finger jitters 4.5px opposite while leading finger scrolls 25px down
      {
        const { sent, zooms, ctl } = setupWithFrames(mode);
        ctl.start([p(0, 180, 400), p(1, 210, 460)]); // angled d0 ~ 67px
        vi.advanceTimersByTime(16);
        ctl.move([p(0, 180, 425), p(1, 210, 455.5)]);
        vi.advanceTimersByTime(16);
        ctl.move([p(0, 180, 460), p(1, 210, 490)]);
        ctl.end([p(0, 180, 460), p(1, 210, 490)]);

        expect(zooms).toEqual([]);
        expect(ctl.zoom.scale).toBe(1);
        expect(sent.some((e) => e.t === "wh" && e.dy > 0)).toBe(true);
      }

      // Case 2: Leading finger bursts 35px while lagging finger only moved 2px (< DIRECTION_MIN_MOVE_PX)
      {
        const { sent, zooms, ctl } = setupWithFrames(mode);
        ctl.start([p(2, 180, 400), p(3, 198, 468)]); // steeply staggered d0 ~ 70px
        vi.advanceTimersByTime(16);
        ctl.move([p(2, 180, 435), p(3, 198, 470)]);
        vi.advanceTimersByTime(16);
        ctl.move([p(2, 180, 470), p(3, 198, 505)]);
        ctl.end([p(2, 180, 470), p(3, 198, 505)]);

        expect(zooms).toEqual([]);
        expect(ctl.zoom.scale).toBe(1);
        expect(sent.some((e) => e.t === "wh" && e.dy > 0)).toBe(true);
      }
    },
  );

  it.each(["inertial", "touch", "touchpad"] as const)(
    "staggered touchdown refreshes existing touch coordinates from activeTouches before beginTwo in %s mode",
    (mode) => {
      const { sent, zooms, ctl } = setupWithFrames(mode);
      // Finger 0 lands first at (180, 400)
      ctl.start([p(0, 180, 400)], [p(0, 180, 400)]);
      vi.advanceTimersByTime(16);
      // Finger 0 already slid down to (180, 424) by the time Finger 1 lands at (230, 424)
      // (delivered via activeTouches without a separate prior touchmove for Finger 0)
      ctl.start([p(1, 230, 424)], [p(0, 180, 424), p(1, 230, 424)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 180, 444), p(1, 230, 444)]);
      vi.advanceTimersByTime(16);
      ctl.move([p(0, 180, 474), p(1, 230, 474)]);
      ctl.end([p(0, 180, 474), p(1, 230, 474)], []);

      expect(zooms).toEqual([]);
      expect(ctl.zoom.scale).toBe(1);
      const whEvents = sent.filter((e): e is Extract<InputEvent, { t: "wh" }> => e.t === "wh");
      expect(whEvents.length).toBeGreaterThanOrEqual(2);
      expect(whEvents.every((e) => e.dy > 0)).toBe(true);
    },
  );

  it.each(["inertial", "touch", "touchpad"] as const)(
    "micro accidental zoom (1.03..1.04x) snaps cleanly to 1.0x so subsequent 2-finger scroll in %s mode is never trapped in pan",
    (mode) => {
      const { sent, ctl } = setupWithFrames(mode);
      ctl.setZoom({ scale: 1.035, tx: -15, ty: -12 });
      expect(ctl.zoom).toEqual({ scale: 1, tx: 0, ty: 0 });

      ctl.start([p(0, 200, 500), p(1, 260, 500)]);
      ctl.move([p(0, 200, 460), p(1, 260, 460)]);
      ctl.end([p(0, 200, 460), p(1, 260, 460)]);

      expect(ctl.zoom.scale).toBe(1);
      expect(sent.some((e) => e.t === "wh" && e.dy < 0)).toBe(true);
    },
  );

  it("matches wheel zoom ceiling (MAX_WHEEL_ZOOM) with touch pinch ceiling (MAX_ZOOM = 5)", () => {
    expect(MAX_WHEEL_ZOOM).toBe(5);
    expect(MAX_WHEEL_ZOOM).toBe(MAX_ZOOM);
    const zoomed = computeAnchoredZoom(
      { scale: 1, tx: 0, ty: 0 },
      { left: 0, top: 0, width: 1000, height: 1000 },
      500,
      500,
      7,
    );
    expect(zoomed.scale).toBe(5);
  });
});

describe("three-finger selection / drag across touch modes", () => {
  it.each(["touch", "inertial", "touchpad"] as const)(
    "%s mode fires onThreeFingerSwipeUp once per 3-finger upward swipe without leaking clicks or drags",
    (mode) => {
      const { sent, haptics, getThreeFingerSwipes, ctl } = setupWithFrames(mode);
      ctl.start([p(0, 300, 600), p(1, 500, 600), p(2, 700, 600)]);
      vi.advanceTimersByTime(120);
      ctl.move([p(0, 300, 550), p(1, 500, 550), p(2, 700, 550)]);
      // Further upward moves in the same gesture must NOT fire again
      ctl.move([p(0, 300, 500), p(1, 500, 500), p(2, 700, 500)]);
      ctl.end([p(0, 300, 500), p(1, 500, 500), p(2, 700, 500)]);

      expect(getThreeFingerSwipes()).toBe(1);
      expect(sent).toEqual([]);
      expect(haptics).toEqual([]);

      // Slow (> 450ms) upward 3-finger gesture does not trigger swipe-up shortcut
      ctl.start([p(3, 300, 600), p(4, 500, 600), p(5, 700, 600)]);
      vi.advanceTimersByTime(500);
      ctl.move([p(3, 300, 540), p(4, 500, 540), p(5, 700, 540)]);
      ctl.end([p(3, 300, 540), p(4, 500, 540), p(5, 700, 540)]);
      expect(getThreeFingerSwipes()).toBe(1);
    },
  );

  it.each([
    { label: "horizontal", dx: 40, dy: 0 },
    { label: "downward", dx: 0, dy: 40 },
  ])(
    "touchpad mode 3-finger $label drag immediately emits md(0) + mr deltas + mu(0) with zero tail jump on 3->2->1->0 lift",
    ({ dx, dy }) => {
      const { sent, haptics, getThreeFingerSwipes, ctl } = setupWithFrames("touchpad");
      ctl.start([p(0, 300, 500), p(1, 500, 500), p(2, 700, 500)]);

      // First move > TAP_SLOP_PX triggers three-drag immediately in any direction
      ctl.move([p(0, 300 + dx, 500 + dy), p(1, 500 + dx, 500 + dy), p(2, 700 + dx, 500 + dy)]);
      // Second 3-finger move continues relative drag
      ctl.move([p(0, 300 + dx * 2, 500 + dy * 2), p(1, 500 + dx * 2, 500 + dy * 2), p(2, 700 + dx * 2, 500 + dy * 2)]);

      expect(getThreeFingerSwipes()).toBe(0);
      expect(haptics).toEqual(["light"]);
      expect(sent).toEqual([
        { t: "md", b: 0 },
        { t: "mr", dx: dx * TOUCHPAD_ACCEL, dy: dy * TOUCHPAD_ACCEL },
        { t: "mr", dx: dx * TOUCHPAD_ACCEL, dy: dy * TOUCHPAD_ACCEL },
      ]);

      // Lift 3 -> 2 -> 1 -> 0: partial lifts must NOT emit mr or mu(0) until remaining === 0
      const countBeforeLift = sent.length;
      ctl.end([p(0, 300 + dx * 2, 500 + dy * 2)]);
      ctl.move([p(1, 700, 700), p(2, 900, 700)]);
      expect(sent).toHaveLength(countBeforeLift);

      ctl.end([p(1, 700, 700)]);
      ctl.move([p(2, 950, 750)]);
      expect(sent).toHaveLength(countBeforeLift);

      ctl.end([p(2, 950, 750)]);
      expect(sent.slice(countBeforeLift)).toEqual([{ t: "mu", b: 0 }]);
    },
  );

  it.each([
    { mode: "inertial" as const, label: "horizontal", dx: 50, dy: 0 },
    { mode: "inertial" as const, label: "downward", dx: 0, dy: 50 },
    { mode: "touch" as const, label: "horizontal", dx: 50, dy: 0 },
    { mode: "touch" as const, label: "downward", dx: 0, dy: 50 },
  ])(
    "$mode mode 3-finger $label drag does NOT enter three-drag (3-finger drag is touchpad-only)",
    ({ mode, dx, dy }) => {
      const { sent, haptics, getThreeFingerSwipes, ctl } = setupWithFrames(mode);

      ctl.start([p(0, 300, 500), p(1, 500, 500), p(2, 700, 500)]);
      ctl.move([p(0, 300 + dx, 500 + dy), p(1, 500 + dx, 500 + dy), p(2, 700 + dx, 500 + dy)]);
      ctl.end([p(0, 300 + dx, 500 + dy), p(1, 500 + dx, 500 + dy), p(2, 700 + dx, 500 + dy)]);

      expect(sent).toEqual([]);
      expect(haptics).toEqual([]);
      expect(getThreeFingerSwipes()).toBe(0);
    },
  );

  it.each(["inertial", "touch"] as const)(
    "%s mode rolls back staggered 3-finger side effects cleanly and triggers onThreeFingerSwipeUp only on quick upward swipe",
    (mode) => {
      const { sent, zooms, haptics, getThreeFingerSwipes, ctl } = setupWithFrames(mode);

      // Simultaneous 3-finger tap (no movement) -> zero swipe, zero zoom, zero clicks
      ctl.start([p(0, 300, 600), p(1, 500, 600), p(2, 700, 600)]);
      ctl.end([p(0, 300, 600), p(1, 500, 600), p(2, 700, 600)]);

      expect(getThreeFingerSwipes()).toBe(0);
      expect(haptics).toEqual([]);
      expect(zooms).toEqual([]);
      expect(sent).toEqual([]);

      // Staggered 3-finger touchdown within 75ms after brief pinch (or drag in touch mode) rolls back side effects
      ctl.start([p(3, 400, 500)]); // t=0
      vi.advanceTimersByTime(20);
      if (mode === "touch") {
        ctl.move([p(3, 415, 500)]); // brief drag in touch mode (md 0)
      }
      ctl.start([p(4, 600, 500)]); // t=20ms
      vi.advanceTimersByTime(15);
      ctl.move([p(3, 370, 500), p(4, 630, 500)]); // brief pinch before 3rd finger arrives
      vi.advanceTimersByTime(20);
      ctl.start([p(5, 500, 520)]); // t=55ms -> rolls back drag/zoom and enters three
      const countAfterThird = sent.length;
      ctl.move([p(3, 370, 420), p(4, 630, 420), p(5, 500, 440)]);
      ctl.end([p(3, 370, 420), p(4, 630, 420), p(5, 500, 440)]);

      expect(getThreeFingerSwipes()).toBe(1);
      expect(ctl.zoom).toEqual({ scale: 1, tx: 0, ty: 0 });
      expect(sent.slice(countAfterThird)).toEqual([]);
      expect(sent.filter((e) => e.t === "wh")).toEqual([]);
      const mds = sent.filter((e) => e.t === "md").length;
      const mus = sent.filter((e) => e.t === "mu").length;
      expect(mds).toBe(mus);
    },
  );

  it("touch mode promotes 1-to-2 finger stagger within 75ms (dragTravel < 28) into 2-finger scroll", () => {
    const { sent, ctl } = setupWithFrames("touch");
    ctl.start([p(0, 400, 500)]); // t=0
    vi.advanceTimersByTime(20);
    ctl.move([p(0, 400, 485)]); // 15px > TAP_SLOP_PX -> briefly enters drag (md 0)
    vi.advanceTimersByTime(25);
    ctl.start([p(1, 560, 485)]); // t=45ms <= 75ms, dragTravel=15 < 28 -> releases mu(0) and begins 2-finger
    expect(sent.at(-1)).toEqual({ t: "mu", b: 0 });

    ctl.move([p(0, 400, 440), p(1, 560, 440)]);
    ctl.end([p(0, 400, 440), p(1, 560, 440)]);
    expect(sent.some((e) => e.t === "wh" && e.dy < 0)).toBe(true);
  });

  it("touchpad mode staggered 3-finger touchdown (t=0, t=20ms + spread, t=55ms) rolls back micro-zoom to 1 and promotes to three-drag", () => {
    const { sent, haptics, ctl } = setupWithFrames("touchpad");
    ctl.start([p(0, 400, 500)]); // t=0
    vi.advanceTimersByTime(20);
    ctl.start([p(1, 600, 500)]); // t=20ms -> beginTwo (d0=200)
    vi.advanceTimersByTime(10);
    // Confirmed 2-frame opposing spread (+42px -> +48px => 1.24x micro-pinch, < 0.35 rollback cap) before 3rd finger arrives
    ctl.move([p(0, 379, 500), p(1, 621, 500)]);
    vi.advanceTimersByTime(10);
    ctl.move([p(0, 376, 500), p(1, 624, 500)]);
    expect(ctl.zoom.scale).toBeCloseTo(1.24, 2);

    vi.advanceTimersByTime(15); // t=55ms (35ms since twoStartAt <= 75ms, delta < 0.35)
    ctl.start([p(2, 500, 520)]);
    expect(ctl.zoom).toEqual({ scale: 1, tx: 0, ty: 0 });

    ctl.move([p(0, 410, 500), p(1, 646, 500), p(2, 528, 520)]);
    ctl.end([p(0, 410, 500), p(1, 646, 500), p(2, 528, 520)]);

    expect(haptics).toEqual(["light"]);
    expect(sent[0]).toEqual({ t: "md", b: 0 });
    expect(sent.some((e) => e.t === "mr")).toBe(true);
    expect(sent.at(-1)).toEqual({ t: "mu", b: 0 });
  });

  it("active 2-finger pinch is NOT hijacked when a 3rd finger touches down mid-pinch (>100ms or scale >= 1.4)", () => {
    // Case A: scale >= 1.4 even quickly
    {
      const { sent, zooms, getThreeFingerSwipes, ctl } = setupWithFrames("touchpad");
      ctl.start([p(0, 400, 500), p(1, 600, 500)]);
      ctl.move([p(0, 300, 500), p(1, 700, 500)]); // committed to "pinch" at 2x
      expect(zooms.at(-1)?.scale).toBe(2);

      // 3rd finger brushes down mid-pinch: must NOT hijack into three-drag or cancel pinch
      ctl.start([p(2, 500, 650)]);
      ctl.move([p(0, 250, 500), p(1, 750, 500), p(2, 500, 600)]);
      expect(zooms.at(-1)?.scale).toBe(2.5);
      expect(sent).toEqual([]);
      expect(getThreeFingerSwipes()).toBe(0);

      ctl.end([p(0, 250, 500), p(1, 750, 500), p(2, 500, 600)]);
      expect(sent).toEqual([]);
    }

    // Case B: > 100ms elapsed even with small scale delta (1.24x)
    {
      const { sent, ctl } = setupWithFrames("touchpad");
      ctl.start([p(0, 400, 500), p(1, 600, 500)]);
      vi.advanceTimersByTime(110);
      ctl.move([p(0, 379, 500), p(1, 621, 500)]); // confirm frame 1 (+42px)
      ctl.move([p(0, 376, 500), p(1, 624, 500)]); // confirm frame 2 (+48px -> 1.24x)
      ctl.start([p(2, 500, 650)]);
      ctl.move([p(0, 350, 500), p(1, 650, 500), p(2, 500, 600)]);
      expect(ctl.zoom.scale).toBe(1.5);
      expect(sent).toEqual([]);
      ctl.end([p(0, 350, 500), p(1, 650, 500), p(2, 500, 600)]);
    }
  });

  it("cancel() and setMode() mid-three-drag safely release mu(0)", () => {
    {
      const { sent, ctl } = setupWithFrames("touchpad");
      ctl.start([p(0, 300, 500), p(1, 500, 500), p(2, 700, 500)]);
      ctl.move([p(0, 330, 500), p(1, 530, 500), p(2, 730, 500)]);
      expect(sent[0]).toEqual({ t: "md", b: 0 });
      ctl.cancel();
      expect(sent.at(-1)).toEqual({ t: "mu", b: 0 });
    }

    {
      const { sent, ctl } = setupWithFrames("touchpad");
      ctl.start([p(0, 300, 500), p(1, 500, 500), p(2, 700, 500)]);
      ctl.move([p(0, 330, 500), p(1, 530, 500), p(2, 730, 500)]);
      expect(sent.some((e) => e.t === "md" && e.b === 0)).toBe(true);
      ctl.setMode("inertial");
      expect(sent.at(-1)).toEqual({ t: "mu", b: 0 });
    }
  });

  it("allows two-finger stage pan at 1x scale when occludedBottom > 0 in inertial/touch modes and clamps back when occlusion clears", () => {
    let occludedBottom = 400;
    const sent: InputEvent[] = [];
    const zooms: ZoomState[] = [];
    const ctl = createTouchController({
      mode: "inertial",
      send: (e) => sent.push(e),
      toNormalized: (x, y) => ({ x: x / 1000, y: y / 1000 }),
      viewport: () => ({ x: 0, y: 0, width: 1000, height: 1000, occludedBottom }),
      onZoom: (z) => zooms.push(z),
    });

    ctl.start([p(0, 300, 500), p(1, 500, 500)]);
    ctl.move([p(0, 300, 250), p(1, 500, 250)]);
    ctl.end([p(0, 300, 250), p(1, 500, 250)]);

    expect(sent).toEqual([]);
    expect(zooms.at(-1)).toEqual({ scale: 1, tx: 0, ty: -250 });

    // Clearing occlusion and re-clamping via setZoom restores ty to 0
    occludedBottom = 0;
    ctl.setZoom(ctl.zoom);
    expect(ctl.zoom).toEqual({ scale: 1, tx: 0, ty: 0 });
  });
});
