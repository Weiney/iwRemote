import type { PeripheralState, Unsubscribe } from "@iwr/protocol";
import { normalizePeripheralState } from "@iwr/web";
import {
  NATIVE_ORIENTATION_TIMEOUT_MS,
  isNativeBridgeRejection,
  withNativeTimeout,
} from "./native-bridge-utils";

export interface PeripheralsPluginLike {
  readonly getPeripheralState?: () => Promise<Record<string, unknown> | undefined>;
}

export interface CapacitorPeripheralsController {
  getPeripheralState(): Promise<PeripheralState>;
  onPeripheralStateChange(cb: (state: PeripheralState) => void): Unsubscribe;
  dispose(): void;
}

function peripheralStateEquals(a: PeripheralState, b: PeripheralState): boolean {
  return (
    a.hasExternalKeyboard === b.hasExternalKeyboard &&
    a.hasExternalPointer === b.hasExternalPointer &&
    a.hasExternalPeripheral === b.hasExternalPeripheral
  );
}

export function createCapacitorPeripherals(opts: {
  readonly isNativeMobile: boolean;
  readonly plugin: PeripheralsPluginLike | undefined;
  readonly onAppResume: (cb: () => void) => Unsubscribe;
  readonly readFallbackState: () => PeripheralState;
  readonly subscribeFallbackState: (cb: (state: PeripheralState) => void) => Unsubscribe;
}): CapacitorPeripheralsController {
  let disposed = false;

  const getPeripheralState = async (): Promise<PeripheralState> => {
    if (opts.isNativeMobile && typeof opts.plugin?.getPeripheralState === "function") {
      try {
        const res = await withNativeTimeout(
          Promise.resolve(opts.plugin.getPeripheralState()),
          NATIVE_ORIENTATION_TIMEOUT_MS,
          "IwrOrientation.getPeripheralState",
        );
        const normalized = normalizePeripheralState(res);
        if (normalized) {
          return normalized;
        }
      } catch (err: unknown) {
        if (!isNativeBridgeRejection(err)) throw err;
      }
    }
    return opts.readFallbackState();
  };

  const onPeripheralStateChange = (cb: (state: PeripheralState) => void): Unsubscribe => {
    if (disposed) {
      return () => {};
    }
    let active = true;
    let last: PeripheralState | null = null;

    const emitIfChanged = (next: PeripheralState) => {
      if (!active || disposed) return;
      if (last && peripheralStateEquals(last, next)) return;
      last = next;
      cb(next);
    };

    const probeNow = () => {
      void getPeripheralState()
        .then((next) => {
          emitIfChanged(next);
        })
        .catch(() => {
          /* ignore background probe errors */
        });
    };

    const offFallback = opts.subscribeFallbackState((next) => {
      emitIfChanged(next);
    });
    const offResume = opts.onAppResume(() => {
      probeNow();
    });

    probeNow();

    return () => {
      active = false;
      offFallback();
      offResume();
    };
  };

  return {
    getPeripheralState,
    onPeripheralStateChange,
    dispose() {
      disposed = true;
    },
  };
}
