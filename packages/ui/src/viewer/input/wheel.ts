import { WHEEL_DELTA } from "@iwr/protocol";

/** DOM WheelEvent.deltaMode values. */
const DOM_DELTA_LINE = 1;
const DOM_DELTA_PAGE = 2;

/** pixel mode: 100 px = one notch; line mode: 3 lines = one notch; page mode: 1 page = one notch. */
const UNITS_PER_PIXEL = WHEEL_DELTA / 100;
const UNITS_PER_LINE = WHEEL_DELTA / 3;
const UNITS_PER_PAGE = WHEEL_DELTA;

/** DOM wheel deltas -> protocol wheel units (+dy = scroll up, +dx = scroll right). May be fractional. */
export function wheelToUnits(e: { deltaX: number; deltaY: number; deltaMode: number }): { dx: number; dy: number } {
  const k = e.deltaMode === DOM_DELTA_LINE ? UNITS_PER_LINE : e.deltaMode === DOM_DELTA_PAGE ? UNITS_PER_PAGE : UNITS_PER_PIXEL;
  return { dx: e.deltaX * k || 0, dy: -e.deltaY * k || 0 };
}

/** Sums fractional 2-D deltas and hands out whole units, carrying the remainder (wheel, relative mouse). */
export function createUnitAccumulator() {
  let ax = 0;
  let ay = 0;
  // Guards against 0.9999999 after float addition.
  const whole = (v: number) => Math.trunc(v + Math.sign(v) * 1e-9) || 0;
  return {
    push(dx: number, dy: number): { dx: number; dy: number } | null {
      ax += dx;
      ay += dy;
      const ix = whole(ax);
      const iy = whole(ay);
      if (ix === 0 && iy === 0) return null;
      ax -= ix;
      ay -= iy;
      return { dx: ix, dy: iy };
    },
    reset() {
      ax = 0;
      ay = 0;
    },
  };
}
