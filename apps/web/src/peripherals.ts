import type { PeripheralState, Unsubscribe } from "@iwr/protocol";

export const EMPTY_PERIPHERAL_STATE: PeripheralState = {
  hasExternalKeyboard: false,
  hasExternalPointer: false,
  hasExternalPeripheral: false,
};

const COARSE_PRIMARY_QUERY = "(pointer: coarse)";
const FINE_POINTER_HOVER_QUERY = "(any-pointer: fine) and (any-hover: hover)";

declare global {
  interface Window {
    __IWR_PERIPHERAL_STATE__?: unknown;
  }
}

export function normalizePeripheralState(raw: unknown): PeripheralState | null {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  if (
    typeof obj.hasExternalKeyboard !== "boolean" &&
    typeof obj.hasExternalPointer !== "boolean" &&
    typeof obj.hasExternalPeripheral !== "boolean"
  ) {
    return null;
  }
  const hasExternalKeyboard = obj.hasExternalKeyboard === true;
  const hasExternalPointer = obj.hasExternalPointer === true;
  return {
    hasExternalKeyboard,
    hasExternalPointer,
    hasExternalPeripheral: hasExternalKeyboard || hasExternalPointer,
  };
}

function hasCoarsePrimaryAndFineAny(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  try {
    const coarse = Boolean(window.matchMedia(COARSE_PRIMARY_QUERY)?.matches);
    if (!coarse) return false;
    return Boolean(window.matchMedia(FINE_POINTER_HOVER_QUERY)?.matches);
  } catch {
    return false;
  }
}

function combineState(base: PeripheralState | null): PeripheralState {
  const hasExternalKeyboard = base?.hasExternalKeyboard ?? false;
  const hasExternalPointer = (base?.hasExternalPointer ?? false) || hasCoarsePrimaryAndFineAny();
  return {
    hasExternalKeyboard,
    hasExternalPointer,
    hasExternalPeripheral: hasExternalKeyboard || hasExternalPointer,
  };
}

export function readDomPeripheralState(): PeripheralState {
  if (typeof window === "undefined") {
    return EMPTY_PERIPHERAL_STATE;
  }
  return combineState(normalizePeripheralState(window.__IWR_PERIPHERAL_STATE__));
}

function peripheralStateEquals(a: PeripheralState, b: PeripheralState): boolean {
  return (
    a.hasExternalKeyboard === b.hasExternalKeyboard &&
    a.hasExternalPointer === b.hasExternalPointer &&
    a.hasExternalPeripheral === b.hasExternalPeripheral
  );
}

export function subscribeDomPeripheralState(cb: (state: PeripheralState) => void): Unsubscribe {
  if (typeof window === "undefined") {
    return () => {};
  }

  let last = readDomPeripheralState();
  const emitIfChanged = (next: PeripheralState) => {
    if (peripheralStateEquals(last, next)) return;
    last = next;
    cb(next);
  };

  const onPeripheralEvent = (ev: Event) => {
    const detail = "detail" in ev ? normalizePeripheralState((ev as CustomEvent).detail) : null;
    emitIfChanged(detail ? combineState(detail) : readDomPeripheralState());
  };

  const onMediaChange = () => {
    emitIfChanged(readDomPeripheralState());
  };

  const hasAddEventListener = typeof window.addEventListener === "function";
  if (hasAddEventListener) {
    window.addEventListener("iwr:peripheral-change", onPeripheralEvent);
  }

  let mql: MediaQueryList | null = null;
  if (typeof window.matchMedia === "function") {
    try {
      mql = window.matchMedia(FINE_POINTER_HOVER_QUERY) ?? null;
      mql?.addEventListener?.("change", onMediaChange);
    } catch {
      mql = null;
    }
  }

  return () => {
    if (hasAddEventListener && typeof window.removeEventListener === "function") {
      window.removeEventListener("iwr:peripheral-change", onPeripheralEvent);
    }
    mql?.removeEventListener?.("change", onMediaChange);
  };
}
