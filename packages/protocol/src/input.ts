/**
 * Input events sent controller -> host on the `input` datachannel (JSON text frames).
 * Discriminator: `t`.
 *
 * Coordinates for `mm` are normalized to the currently streamed display:
 * x,y in [0,1], (0,0) = top-left of the display, (1,1) = bottom-right.
 * Keys use `KeyboardEvent.code` names ("KeyA", "ShiftLeft", "Enter", "F5", "MetaLeft" ...),
 * which are physical and keyboard-layout independent; the host maps them to native codes.
 */

/** 0 left, 1 middle, 2 right, 3 back, 4 forward (same as MouseEvent.button). */
export type MouseButton = 0 | 1 | 2 | 3 | 4;

export type PenPhase = "hover" | "down" | "move" | "up" | "cancel";

export type InputEvent =
  /** absolute mouse move, normalized */
  | { t: "mm"; x: number; y: number }
  /** relative mouse move in host physical pixels (pointer-lock / game mode, touchpad mode) */
  | { t: "mr"; dx: number; dy: number }
  | { t: "md"; b: MouseButton }
  | { t: "mu"; b: MouseButton }
  /** wheel in WHEEL_DELTA units (120 = one notch). +dy = scroll up / away from user, +dx = scroll right */
  | { t: "wh"; dx: number; dy: number }
  | { t: "kd"; code: string }
  | { t: "ku"; code: string }
  /** type Unicode text (soft keyboards, IME commits) */
  | { t: "tx"; text: string }
  /** stylus / Apple Pencil pressure, tilt, twist, eraser & barrel pass-through */
  | {
      t: "pen";
      phase: PenPhase;
      x: number;
      y: number;
      pressure: number;
      tiltX: number;
      tiltY: number;
      twist: number;
      eraser: boolean;
      barrel: boolean;
    }
  /** release every key/button the host believes is pressed */
  | { t: "reset" };

export type SpecialAction =
  | "ctrl-alt-del" // Windows: best effort (SendSAS needs a service; falls back to Ctrl+Shift+Esc)
  | "lock-screen"
  | "task-manager"
  | "show-desktop"
  | "alt-tab"
  | "win" // Windows key / Cmd on macOS
  | "print-screen";
