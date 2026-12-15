import { createElement, createRef } from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { InputEvent } from "@iwr/protocol";
import {
  createPenController,
  toNormalized,
  toNormalizedClamped,
  type PenPointerSample,
  type Rect,
} from "../../src/viewer/input";
import { VideoStage } from "../../src/viewer/VideoStage";

const STAGE_RECT: Rect = { x: 100, y: 50, width: 800, height: 400 };

function createHarness() {
  let clockMs = 1000;
  const sent: InputEvent[] = [];
  const ctl = createPenController({
    send: (evt) => sent.push(evt),
    toNormalized: (cx, cy) => toNormalized(cx, cy, STAGE_RECT),
    toNormalizedClamped: (cx, cy) => toNormalizedClamped(cx, cy, STAGE_RECT),
    hoverIntervalMs: 16,
    now: () => clockMs,
  });
  const advance = (ms: number) => {
    clockMs += ms;
  };
  return { sent, ctl, advance };
}

function penEv(overrides: Partial<PenPointerSample> = {}): PenPointerSample {
  return {
    pointerType: "pen",
    pointerId: 7,
    clientX: 500,
    clientY: 250,
    button: 0,
    buttons: 1,
    pressure: 0.6,
    tiltX: 0,
    tiltY: 0,
    twist: 0,
    ...overrides,
  };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("createPenController", () => {
  it("throttles and deduplicates hover events before contact and ignores hover outside picture", () => {
    const { sent, ctl, advance } = createHarness();

    // Outside letterbox (x=20 < STAGE_RECT.x=100) -> ignored
    ctl.move(penEv({ clientX: 20, clientY: 250, buttons: 0, pressure: 0 }));
    expect(sent).toEqual([]);

    // First in-bounds hover emits immediately with pressure 0
    ctl.move(penEv({ clientX: 300, clientY: 150, buttons: 0, pressure: 0.4, tiltX: -12.4, tiltY: 18.6, twist: 45 }));
    expect(sent).toEqual([
      {
        t: "pen",
        phase: "hover",
        x: 0.25,
        y: 0.25,
        pressure: 0,
        tiltX: -12,
        tiltY: 19,
        twist: 45,
        eraser: false,
        barrel: false,
      },
    ]);

    // Within 16ms throttle window -> suppressed
    advance(8);
    ctl.move(penEv({ clientX: 500, clientY: 250, buttons: 0 }));
    expect(sent).toHaveLength(1);

    // After 16ms at identical position & orientation -> deduplicated
    advance(16);
    ctl.move(penEv({ clientX: 300, clientY: 150, buttons: 0, tiltX: -12.1, tiltY: 18.9, twist: 45 }));
    expect(sent).toHaveLength(1);

    // After 16ms at new position -> emitted
    advance(16);
    ctl.move(penEv({ clientX: 700, clientY: 350, buttons: 0 }));
    expect(sent).toHaveLength(2);
    expect(sent[1]).toMatchObject({ t: "pen", phase: "hover", x: 0.75, y: 0.75, pressure: 0 });
  });

  it("maps down -> coalesced move -> up, clamps tilt/twist/pressure, and defaults 0 contact pressure to 0.5", () => {
    const { sent, ctl } = createHarness();

    // Down outside video picture returns false and starts no stroke
    expect(ctl.down(penEv({ clientX: 20, clientY: 10 }))).toBe(false);
    expect(ctl.isActive()).toBe(false);

    // Active down with browser reporting pressure=0 (e.g. Apple Pencil USB-C / coarse stylus) defaults to 0.5
    expect(
      ctl.down(
        penEv({
          clientX: 100,
          clientY: 50,
          pressure: 0,
          tiltX: -120,
          tiltY: 95.4,
          twist: 360,
        }),
      ),
    ).toBe(true);
    expect(ctl.isActive()).toBe(true);

    // Move drains getCoalescedEvents() in order and clamps off-edge coordinates to [0, 1]
    ctl.move(
      penEv({
        clientX: 950,
        clientY: 500,
        getCoalescedEvents: () => [
          penEv({ clientX: 500, clientY: 250, pressure: 0.35, tiltX: -15, tiltY: 25, twist: 90 }),
          penEv({ clientX: 950, clientY: 500, pressure: 1.4, tiltX: -20, tiltY: 30, twist: 359 }),
        ],
      }),
    );

    expect(ctl.up(penEv({ clientX: 950, clientY: 500, buttons: 0, pressure: 0 }))).toBe(true);
    expect(ctl.isActive()).toBe(false);

    expect(sent).toEqual([
      {
        t: "pen",
        phase: "down",
        x: 0,
        y: 0,
        pressure: 0.5,
        tiltX: -90,
        tiltY: 90,
        twist: 0,
        eraser: false,
        barrel: false,
      },
      {
        t: "pen",
        phase: "move",
        x: 0.5,
        y: 0.5,
        pressure: 0.35,
        tiltX: -15,
        tiltY: 25,
        twist: 90,
        eraser: false,
        barrel: false,
      },
      {
        t: "pen",
        phase: "move",
        x: 1,
        y: 1,
        pressure: 1,
        tiltX: -20,
        tiltY: 30,
        twist: 359,
        eraser: false,
        barrel: false,
      },
      {
        t: "pen",
        phase: "up",
        x: 1,
        y: 1,
        pressure: 0,
        tiltX: 0,
        tiltY: 0,
        twist: 0,
        eraser: false,
        barrel: false,
      },
    ]);
  });

  it("detects and latches barrel side button and eraser across active strokes and flushes cancel on dispose", () => {
    const { sent, ctl } = createHarness();

    // Barrel via button=2 + eraser via buttons=32 stays latched through pointerup (when buttons drops to 0)
    ctl.down(penEv({ pointerId: 11, button: 2, buttons: 34, pressure: 0.8 }));
    ctl.move(penEv({ pointerId: 11, button: -1, buttons: 0, clientX: 700, clientY: 250, pressure: 0.7 }));
    ctl.up(penEv({ pointerId: 11, button: 0, buttons: 0, clientX: 700, clientY: 250, pressure: 0 }));

    expect(sent).toEqual([
      expect.objectContaining({ t: "pen", phase: "down", barrel: true, eraser: true, pressure: 0.8 }),
      expect.objectContaining({ t: "pen", phase: "move", barrel: true, eraser: true, pressure: 0.7 }),
      expect.objectContaining({ t: "pen", phase: "up", barrel: true, eraser: true, pressure: 0 }),
    ]);

    // Eraser via button=5 + dispose() mid-stroke flushes phase="cancel" with pressure=0
    sent.length = 0;
    ctl.down(penEv({ pointerId: 12, button: 5, buttons: 0, clientX: 300, clientY: 150, pressure: 0.6 }));
    expect(ctl.isActive()).toBe(true);
    ctl.dispose();
    expect(ctl.isActive()).toBe(false);
    expect(sent).toEqual([
      expect.objectContaining({ t: "pen", phase: "down", x: 0.25, y: 0.25, eraser: true, barrel: false }),
      expect.objectContaining({ t: "pen", phase: "cancel", x: 0.25, y: 0.25, eraser: true, pressure: 0 }),
    ]);

    // Non-pen pointer types are strictly ignored
    sent.length = 0;
    expect(ctl.down(penEv({ pointerType: "mouse" }))).toBe(false);
    expect(ctl.down(penEv({ pointerType: "touch" }))).toBe(false);
    expect(sent).toEqual([]);
  });
});

describe("VideoStage Apple Pencil routing & touch-conflict isolation", () => {
  it("captures pen pointer during contact, suppresses concurrent palm touch scroll/pinch, and flushes cancel on unmount", () => {
    const sent: InputEvent[] = [];
    const stageRef = createRef<HTMLDivElement>();
    const keysinkRef = createRef<HTMLInputElement>();

    const { getByTestId, unmount } = render(
      createElement(VideoStage, {
        peer: null,
        scaleMode: "stretch",
        touchMode: "touchpad",
        canControl: true,
        isMobile: true,
        fallbackSize: { width: 1000, height: 800 },
        gameMode: false,
        onGameModeChange: () => {},
        sendInput: (evt) => sent.push(evt),
        stageRef,
        keysinkRef,
      }),
    );

    const stage = getByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 1000,
      bottom: 800,
      width: 1000,
      height: 800,
      toJSON: () => ({}),
    });
    const captureSpy = vi.fn();
    const releaseSpy = vi.fn();
    stage.setPointerCapture = captureSpy;
    stage.releasePointerCapture = releaseSpy;

    // Start Apple Pencil stroke
    fireEvent.pointerDown(stage, {
      pointerType: "pen",
      pointerId: 42,
      clientX: 250,
      clientY: 200,
      button: 0,
      buttons: 1,
      pressure: 0.75,
      tiltX: 10,
      tiltY: -20,
    });
    expect(captureSpy).toHaveBeenCalledWith(42);

    // Resting palm two-finger touchstart/touchmove while pen is active MUST NOT emit wheel/mouse touch gestures!
    const palmTouch1 = { identifier: 1, clientX: 600, clientY: 600 };
    const palmTouch2 = { identifier: 2, clientX: 700, clientY: 600 };
    fireEvent.touchStart(stage, {
      touches: [palmTouch1, palmTouch2],
      changedTouches: [palmTouch1, palmTouch2],
    });
    fireEvent.touchMove(stage, {
      touches: [
        { identifier: 1, clientX: 600, clientY: 720 },
        { identifier: 2, clientX: 700, clientY: 720 },
      ],
      changedTouches: [
        { identifier: 1, clientX: 600, clientY: 720 },
        { identifier: 2, clientX: 700, clientY: 720 },
      ],
    });
    fireEvent.touchEnd(stage, { touches: [], changedTouches: [palmTouch1, palmTouch2] });

    // Stylus-typed TouchEvent (iOS Safari Touch.touchType === "stylus") after lift is also ignored by touchCtl
    fireEvent.pointerMove(stage, {
      pointerType: "pen",
      pointerId: 42,
      clientX: 500,
      clientY: 400,
      buttons: 1,
      pressure: 0.85,
    });
    fireEvent.pointerUp(stage, {
      pointerType: "pen",
      pointerId: 42,
      clientX: 500,
      clientY: 400,
      button: 0,
      buttons: 0,
      pressure: 0,
    });
    expect(releaseSpy).toHaveBeenCalledWith(42);

    const stylusTouch = { identifier: 9, clientX: 300, clientY: 300, touchType: "stylus" };
    fireEvent.touchStart(stage, { touches: [stylusTouch], changedTouches: [stylusTouch] });
    fireEvent.touchEnd(stage, { touches: [], changedTouches: [stylusTouch] });

    expect(sent).toEqual([
      expect.objectContaining({ t: "pen", phase: "down", x: 0.25, y: 0.25 }),
      expect.objectContaining({ t: "pen", phase: "move", x: 0.5, y: 0.5 }),
      expect.objectContaining({ t: "pen", phase: "up", x: 0.5, y: 0.5, pressure: 0 }),
    ]);

    // Unmounting mid-stroke flushes phase="cancel" cleanly
    sent.length = 0;
    fireEvent.pointerDown(stage, {
      pointerType: "pen",
      pointerId: 55,
      clientX: 800,
      clientY: 600,
      button: 2,
      buttons: 2,
    });
    unmount();
    expect(sent).toEqual([
      expect.objectContaining({ t: "pen", phase: "down", x: 0.8, y: 0.75, barrel: true }),
      expect.objectContaining({ t: "pen", phase: "cancel", x: 0.8, y: 0.75, barrel: true, pressure: 0 }),
    ]);
  });
});
