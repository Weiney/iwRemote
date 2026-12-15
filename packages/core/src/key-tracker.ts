import type { InputEvent, MouseButton } from "@iwr/protocol";

/** Tracks keys/buttons the host believes are pressed so they can be released on reset / disconnect. */
export class KeyTracker {
  private readonly keys = new Set<string>();
  private readonly buttons = new Set<MouseButton>();

  track(evt: InputEvent): void {
    switch (evt.t) {
      case "kd":
        this.keys.add(evt.code);
        break;
      case "ku":
        this.keys.delete(evt.code);
        break;
      case "md":
        this.buttons.add(evt.b);
        break;
      case "mu":
        this.buttons.delete(evt.b);
        break;
      default:
        break;
    }
  }

  /** Synthetic release events for everything still pressed; clears the state. */
  releaseAll(): InputEvent[] {
    const out: InputEvent[] = [];
    for (const code of this.keys) out.push({ t: "ku", code });
    for (const b of this.buttons) out.push({ t: "mu", b });
    this.keys.clear();
    this.buttons.clear();
    return out;
  }
}
