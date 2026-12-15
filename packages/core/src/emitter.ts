import type { Emitter, Logger, Unsubscribe } from "@iwr/protocol";

/** Default logger: silent. */
export const silentLogger: Logger = {
  debug() {},
  info() {},
  warn() {},
  error() {},
};

/** Minimal typed event emitter; listener exceptions are logged, never propagated to the emitter. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- same constraint as protocol's Emitter
export class TypedEmitter<Events extends { [K in keyof Events]: (...args: any[]) => void }> implements Emitter<Events> {
  private readonly listeners = new Map<keyof Events, Set<Events[keyof Events]>>();

  constructor(protected readonly log: Logger = silentLogger) {}

  on<E extends keyof Events>(event: E, cb: Events[E]): Unsubscribe {
    let set = this.listeners.get(event);
    if (!set) {
      set = new Set();
      this.listeners.set(event, set);
    }
    set.add(cb);
    return () => {
      set.delete(cb);
    };
  }

  emit<E extends keyof Events>(event: E, ...args: Parameters<Events[E]>): void {
    const set = this.listeners.get(event);
    if (!set) return;
    for (const cb of [...set]) {
      try {
        (cb as (...a: Parameters<Events[E]>) => void)(...args);
      } catch (err) {
        this.log.error(`listener for "${String(event)}" threw`, err);
      }
    }
  }
}
