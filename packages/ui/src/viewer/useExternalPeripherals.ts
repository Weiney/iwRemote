import { useCallback, useEffect, useRef, useState } from "react";
import type { PeripheralState, PlatformAdapter } from "@iwr/protocol";

const EMPTY_STATE: PeripheralState = {
  hasExternalKeyboard: false,
  hasExternalPointer: false,
  hasExternalPeripheral: false,
};
const COARSE_PRIMARY_QUERY = "(pointer: coarse)";
const FINE_POINTER_HOVER_QUERY = "(any-pointer: fine) and (any-hover: hover)";

function normalizeState(raw: unknown): PeripheralState | null {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return null;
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
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return false;
  try {
    return (
      Boolean(window.matchMedia(COARSE_PRIMARY_QUERY)?.matches) &&
      Boolean(window.matchMedia(FINE_POINTER_HOVER_QUERY)?.matches)
    );
  } catch {
    return false;
  }
}

function readDomState(detail?: unknown): PeripheralState {
  if (typeof window === "undefined") return EMPTY_STATE;
  const win = window as Window & { __IWR_PERIPHERAL_STATE__?: unknown };
  const fromGlobal = normalizeState(detail) ?? normalizeState(win.__IWR_PERIPHERAL_STATE__);
  const hasExternalKeyboard = fromGlobal?.hasExternalKeyboard ?? false;
  const hasExternalPointer = (fromGlobal?.hasExternalPointer ?? false) || hasCoarsePrimaryAndFineAny();
  return {
    hasExternalKeyboard,
    hasExternalPointer,
    hasExternalPeripheral: hasExternalKeyboard || hasExternalPointer,
  };
}

export interface ExternalPeripheralsState extends PeripheralState {
  readonly notifyRuntimePeripheral: (kind: "keyboard" | "pointer") => void;
}

export function useExternalPeripherals(opts: {
  readonly adapter: PlatformAdapter;
  readonly enabled: boolean;
}): ExternalPeripheralsState {
  const { adapter, enabled } = opts;
  const [domState, setDomState] = useState<PeripheralState>(() => (enabled ? readDomState() : EMPTY_STATE));
  const [adapterState, setAdapterState] = useState<PeripheralState>(EMPTY_STATE);
  const [runtimeState, setRuntimeState] = useState({ keyboard: false, pointer: false });
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const runtimeSeqRef = useRef(0);

  const clearRuntimeLatches = useCallback((next: PeripheralState) => {
    if (next.hasExternalKeyboard && next.hasExternalPointer) return;
    setRuntimeState((prev) => {
      const keyboard = next.hasExternalKeyboard ? prev.keyboard : false;
      const pointer = next.hasExternalPointer ? prev.pointer : false;
      return prev.keyboard === keyboard && prev.pointer === pointer ? prev : { keyboard, pointer };
    });
  }, []);

  const notifyRuntimePeripheral = useCallback((kind: "keyboard" | "pointer") => {
    if (!enabledRef.current) return;
    runtimeSeqRef.current += 1;
    setRuntimeState((prev) =>
      kind === "keyboard"
        ? prev.keyboard ? prev : { ...prev, keyboard: true }
        : prev.pointer ? prev : { ...prev, pointer: true },
    );
  }, []);

  useEffect(() => {
    if (!enabled) {
      setDomState(EMPTY_STATE);
      setAdapterState(EMPTY_STATE);
      setRuntimeState({ keyboard: false, pointer: false });
      return;
    }

    let alive = true;
    const probeSeq = runtimeSeqRef.current;
    setDomState(readDomState());

    if (typeof adapter.getPeripheralState === "function") {
      void Promise.resolve(adapter.getPeripheralState())
        .then((raw) => {
          if (!alive) return;
          const next = normalizeState(raw);
          if (!next) return;
          setAdapterState(next);
          if (runtimeSeqRef.current === probeSeq) clearRuntimeLatches(next);
        })
        .catch(() => {});
    }

    const offAdapter = adapter.onPeripheralStateChange?.((raw) => {
      if (!alive) return;
      const next = normalizeState(raw);
      if (!next) return;
      setAdapterState(next);
      clearRuntimeLatches(next);
    });

    const onPeripheralChange = (ev: Event) => {
      if (!alive) return;
      const next = readDomState("detail" in ev ? (ev as CustomEvent).detail : undefined);
      setDomState(next);
      clearRuntimeLatches(next);
    };
    const onMediaChange = () => {
      if (!alive) return;
      const next = readDomState();
      setDomState(next);
      clearRuntimeLatches(next);
    };
    const onIndirectScroll = () => notifyRuntimePeripheral("pointer");
    const onPointerDown = (ev: PointerEvent) => {
      if (ev.isTrusted && ev.pointerType === "mouse") notifyRuntimePeripheral("pointer");
    };

    window.addEventListener("iwr:peripheral-change", onPeripheralChange);
    window.addEventListener("iwr:indirect-scroll", onIndirectScroll);
    window.addEventListener("pointerdown", onPointerDown, { passive: true });
    let mql: MediaQueryList | null = null;
    try {
      mql = window.matchMedia?.(FINE_POINTER_HOVER_QUERY) ?? null;
      mql?.addEventListener?.("change", onMediaChange);
    } catch {
      mql = null;
    }

    return () => {
      alive = false;
      offAdapter?.();
      window.removeEventListener("iwr:peripheral-change", onPeripheralChange);
      window.removeEventListener("iwr:indirect-scroll", onIndirectScroll);
      window.removeEventListener("pointerdown", onPointerDown);
      mql?.removeEventListener?.("change", onMediaChange);
    };
  }, [adapter, clearRuntimeLatches, enabled, notifyRuntimePeripheral]);

  if (!enabled) return { ...EMPTY_STATE, notifyRuntimePeripheral };
  const hasExternalKeyboard = domState.hasExternalKeyboard || adapterState.hasExternalKeyboard || runtimeState.keyboard;
  const hasExternalPointer = domState.hasExternalPointer || adapterState.hasExternalPointer || runtimeState.pointer;
  return {
    hasExternalKeyboard,
    hasExternalPointer,
    hasExternalPeripheral: hasExternalKeyboard || hasExternalPointer,
    notifyRuntimePeripheral,
  };
}
