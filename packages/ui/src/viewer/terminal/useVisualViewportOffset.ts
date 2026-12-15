import { useEffect, useState, type RefObject } from "react";

export interface IosKeyboardState {
  readonly insetBottom: number;
  readonly visible: boolean;
  readonly durationMs?: number;
}

declare global {
  interface Window {
    __IWR_IOS_KB_STATE__?: IosKeyboardState;
  }
}

export interface KeyboardViewportState {
  readonly bottomOffset: number;
  readonly keyboardVisible: boolean;
}

const IOS_KB_THRESHOLD_PX = 20;
const VV_KB_THRESHOLD_PX = 24;
const DEFAULT_STATE: KeyboardViewportState = { bottomOffset: 0, keyboardVisible: false };

let activeInsetReaders = 0;

function syncRootKbInset(insetPx: number): void {
  if (typeof document === "undefined") return;
  document.documentElement.style.setProperty("--iwr-kb-inset", `${Math.max(0, insetPx)}px`);
}

function readViewportState(anchorEl: HTMLElement | null): {
  readonly state: KeyboardViewportState;
  readonly kbInsetPx: number;
} {
  if (typeof window === "undefined") {
    return { state: DEFAULT_STATE, kbInsetPx: 0 };
  }
  const iosState = window.__IWR_IOS_KB_STATE__;
  const iosInset =
    iosState && Number.isFinite(iosState.insetBottom)
      ? Math.max(0, Math.floor(iosState.insetBottom))
      : 0;

  const vv = window.visualViewport;
  const vvBottom = vv ? vv.offsetTop + vv.height : window.innerHeight;
  const rawVvInset = Math.max(0, Math.floor(window.innerHeight - vvBottom));

  const container =
    anchorEl?.closest<HTMLElement>(".iwr-viewer") ??
    document.querySelector<HTMLElement>(".iwr-viewer") ??
    document.body;
  const rect = container?.getBoundingClientRect();
  const anchorBottom = rect && rect.height > 0 ? rect.bottom : window.innerHeight;
  const containerGap = Math.max(0, Math.ceil(window.innerHeight - anchorBottom));

  const bottomOffset = Math.max(
    Math.max(0, iosInset - containerGap),
    Math.max(0, rawVvInset - containerGap),
  );
  const keyboardVisible =
    Boolean(iosState?.visible && iosInset > IOS_KB_THRESHOLD_PX) ||
    rawVvInset > VV_KB_THRESHOLD_PX;
  const kbInsetPx = iosInset === 0 && rawVvInset <= VV_KB_THRESHOLD_PX ? 0 : Math.max(iosInset, rawVvInset);

  return {
    state: { bottomOffset, keyboardVisible },
    kbInsetPx,
  };
}

export function useKeyboardViewportState(
  active: boolean,
  anchorRef?: RefObject<HTMLElement | null>,
): KeyboardViewportState {
  const [state, setState] = useState<KeyboardViewportState>(() =>
    active ? readViewportState(anchorRef?.current ?? null).state : DEFAULT_STATE,
  );

  useEffect(() => {
    if (!active || typeof window === "undefined") {
      setState((prev) => (prev.bottomOffset === 0 && !prev.keyboardVisible ? prev : DEFAULT_STATE));
      return;
    }

    activeInsetReaders += 1;
    const vv = window.visualViewport;

    const measure = () => {
      const next = readViewportState(anchorRef?.current ?? null);
      syncRootKbInset(next.kbInsetPx);
      setState((prev) =>
        prev.bottomOffset === next.state.bottomOffset &&
        prev.keyboardVisible === next.state.keyboardVisible
          ? prev
          : next.state,
      );
    };

    measure();
    vv?.addEventListener("resize", measure);
    vv?.addEventListener("scroll", measure);
    window.addEventListener("iwr:keyboard-frame", measure);
    window.addEventListener("resize", measure);
    window.addEventListener("orientationchange", measure);

    const container =
      anchorRef?.current?.closest<HTMLElement>(".iwr-viewer") ??
      document.querySelector<HTMLElement>(".iwr-viewer") ??
      document.body;
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && container) {
      ro = new ResizeObserver(measure);
      ro.observe(container);
    }

    return () => {
      vv?.removeEventListener("resize", measure);
      vv?.removeEventListener("scroll", measure);
      window.removeEventListener("iwr:keyboard-frame", measure);
      window.removeEventListener("resize", measure);
      window.removeEventListener("orientationchange", measure);
      ro?.disconnect();
      activeInsetReaders = Math.max(0, activeInsetReaders - 1);
      if (activeInsetReaders === 0 && !window.__IWR_IOS_KB_STATE__?.visible) {
        syncRootKbInset(0);
      }
    };
  }, [active, anchorRef]);

  return state;
}

export function useVisualViewportOffset(
  active: boolean,
  anchorRef?: RefObject<HTMLElement | null>,
): number {
  return useKeyboardViewportState(active, anchorRef).bottomOffset;
}
