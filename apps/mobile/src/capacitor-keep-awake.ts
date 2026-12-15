import type { Unsubscribe } from "@iwr/protocol";
import {
  NATIVE_ORIENTATION_TIMEOUT_MS,
  isNativeBridgeRejection,
  withNativeTimeout,
} from "./native-bridge-utils";

export interface KeepAwakePluginLike {
  readonly setKeepAwake?: (opts: { enabled: boolean }) => Promise<{ enabled?: boolean } | unknown>;
}

export interface KeepAwakeController {
  setKeepAwake(enabled: boolean): Promise<void>;
  dispose(): void;
}

export function createCapacitorKeepAwake(opts: {
  readonly isNativeMobile?: boolean;
  readonly isIos?: boolean;
  readonly plugin: KeepAwakePluginLike | undefined;
  readonly onAppResume: (cb: () => void) => Unsubscribe;
}): KeepAwakeController {
  const useNative = Boolean(opts.isNativeMobile ?? opts.isIos);
  let desiredKeepAwake = false;
  let disposed = false;
  let pendingSync = false;
  let inFlight: Promise<void> | null = null;

  const invokeNative = async (enabled: boolean): Promise<void> => {
    if (!useNative || typeof opts.plugin?.setKeepAwake !== "function") {
      return;
    }
    try {
      await withNativeTimeout(
        Promise.resolve(opts.plugin.setKeepAwake({ enabled })),
        NATIVE_ORIENTATION_TIMEOUT_MS,
        "IwrOrientation.setKeepAwake",
      );
    } catch (err: unknown) {
      if (!isNativeBridgeRejection(err)) throw err;
    }
  };

  const sync = (): Promise<void> => {
    if (inFlight) {
      pendingSync = true;
      return inFlight;
    }
    inFlight = (async () => {
      try {
        do {
          pendingSync = false;
          const target = desiredKeepAwake && !disposed;
          await invokeNative(target);
        } while (pendingSync && !disposed);
      } finally {
        inFlight = null;
      }
    })();
    return inFlight;
  };

  const offResume = opts.onAppResume(() => {
    if (disposed || !desiredKeepAwake) return;
    void sync();
  });

  return {
    async setKeepAwake(enabled: boolean): Promise<void> {
      if (disposed) return;
      desiredKeepAwake = enabled;
      await sync();
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      desiredKeepAwake = false;
      pendingSync = false;
      offResume();
      if (useNative && typeof opts.plugin?.setKeepAwake === "function") {
        void Promise.resolve(opts.plugin.setKeepAwake({ enabled: false })).catch((err: unknown) => {
          if (!isNativeBridgeRejection(err)) throw err;
        });
      }
    },
  };
}
