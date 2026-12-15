import { useCallback, useEffect, useRef, useState } from "react";
import type { HapticFeedbackKind, KeyboardPopupMode, TextInputFocusState } from "@iwr/protocol";

export const TAP_GATE_WINDOW_MS = 950;
export const AUTO_DISMISS_DEBOUNCE_MS = 220;
export const PROMPT_PILL_DURATION_MS = 3500;
export const SAFARI_FOCUS_FALLBACK_DELAY_MS = 260;

export type SoftKeyboardOpenSource = "auto" | "manual";

export interface UseAutoSoftKeyboardOptions {
  readonly enabled: boolean;
  readonly mode: KeyboardPopupMode;
  readonly keyboardOpen: boolean;
  readonly setKeyboardOpen: (open: boolean) => void;
  readonly softInputRef: React.RefObject<HTMLTextAreaElement | null>;
  readonly isComposingRef?: React.MutableRefObject<(() => boolean) | null>;
  readonly blockingOverlayOpen?: boolean;
  readonly isMobileWebFallbackEligible?: boolean;
  readonly onFocusCaretTarget?: (pt: { x: number; y: number } | null) => void;
  readonly onHaptic?: (kind: HapticFeedbackKind) => void;
}

export interface AutoSoftKeyboardController {
  readonly promptPillVisible: boolean;
  readonly needsManualFocusTap: boolean;
  readonly openSource: SoftKeyboardOpenSource;
  readonly handleLocalTap: (normPt?: { x: number; y: number } | null) => void;
  readonly handleTextInputFocus: (state: TextInputFocusState) => void;
  readonly handleHardwareKeyDown: () => void;
  readonly resetHardwareKeyboardSuppression: () => void;
  readonly openKeyboard: (source: SoftKeyboardOpenSource) => void;
  readonly dismissKeyboardManually: () => void;
  readonly toggleKeyboardFromUi: () => void;
  readonly acceptPromptPill: () => void;
  readonly handleManualFocusTap: () => void;
  readonly clearTransientTimers: () => void;
}

function clamp01(v: number): number {
  if (!Number.isFinite(v)) return 0.5;
  return Math.min(1, Math.max(0, v));
}

function hasVisualViewportShrunk(): boolean {
  if (typeof window === "undefined") return false;
  const vv = window.visualViewport;
  if (!vv) return false;
  return Math.floor(window.innerHeight - (vv.offsetTop + vv.height)) > 24;
}

export function useAutoSoftKeyboard(
  opts: UseAutoSoftKeyboardOptions,
): AutoSoftKeyboardController {
  const [promptPillVisible, setPromptPillVisible] = useState(false);
  const [needsManualFocusTap, setNeedsManualFocusTap] = useState(false);
  const [openSourceState, setOpenSourceState] = useState<SoftKeyboardOpenSource>("manual");

  const enabledRef = useRef(opts.enabled);
  enabledRef.current = opts.enabled;
  const modeRef = useRef(opts.mode);
  modeRef.current = opts.mode;
  const keyboardOpenRef = useRef(opts.keyboardOpen);
  keyboardOpenRef.current = opts.keyboardOpen;
  const setKeyboardOpenRef = useRef(opts.setKeyboardOpen);
  setKeyboardOpenRef.current = opts.setKeyboardOpen;
  const blockingRef = useRef(Boolean(opts.blockingOverlayOpen));
  blockingRef.current = Boolean(opts.blockingOverlayOpen);
  const mobileWebFallbackRef = useRef(Boolean(opts.isMobileWebFallbackEligible));
  mobileWebFallbackRef.current = Boolean(opts.isMobileWebFallbackEligible);
  const focusCaretCbRef = useRef(opts.onFocusCaretTarget);
  focusCaretCbRef.current = opts.onFocusCaretTarget;
  const hapticCbRef = useRef(opts.onHaptic);
  hapticCbRef.current = opts.onHaptic;
  const promptPillVisibleRef = useRef(promptPillVisible);
  promptPillVisibleRef.current = promptPillVisible;

  const openSourceRef = useRef<SoftKeyboardOpenSource>("manual");
  const lastTapAtRef = useRef<number>(0);
  const manualDismissedAtRef = useRef<number>(0);
  const everConfirmedEditableRef = useRef<boolean>(false);
  const hardwareKeyboardActiveRef = useRef<boolean>(false);

  const dismissTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pillTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const safariFallbackTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearDismissTimer = useCallback(() => {
    if (dismissTimerRef.current !== null) {
      clearTimeout(dismissTimerRef.current);
      dismissTimerRef.current = null;
    }
  }, []);

  const clearPillTimer = useCallback(() => {
    if (pillTimerRef.current !== null) {
      clearTimeout(pillTimerRef.current);
      pillTimerRef.current = null;
    }
  }, []);

  const clearSafariFallbackTimer = useCallback(() => {
    if (safariFallbackTimerRef.current !== null) {
      clearTimeout(safariFallbackTimerRef.current);
      safariFallbackTimerRef.current = null;
    }
  }, []);

  const clearTransientTimers = useCallback(() => {
    clearDismissTimer();
    clearPillTimer();
    clearSafariFallbackTimer();
    promptPillVisibleRef.current = false;
    setPromptPillVisible(false);
    setNeedsManualFocusTap(false);
  }, [clearDismissTimer, clearPillTimer, clearSafariFallbackTimer]);

  const openKeyboard = useCallback(
    (source: SoftKeyboardOpenSource) => {
      const wasOpen = keyboardOpenRef.current;
      keyboardOpenRef.current = true;
      clearDismissTimer();
      clearPillTimer();
      clearSafariFallbackTimer();
      promptPillVisibleRef.current = false;
      setPromptPillVisible(false);
      setNeedsManualFocusTap(false);

      openSourceRef.current = source;
      setOpenSourceState(source);
      everConfirmedEditableRef.current = source === "auto";
      setKeyboardOpenRef.current(true);
      opts.softInputRef.current?.focus({ preventScroll: true });
      if (source === "auto" && !wasOpen) {
        hapticCbRef.current?.("light");
      }

      if (source === "auto" && mobileWebFallbackRef.current) {
        safariFallbackTimerRef.current = setTimeout(() => {
          safariFallbackTimerRef.current = null;
          if (!keyboardOpenRef.current || openSourceRef.current !== "auto") return;
          if (typeof window !== "undefined" && window.__IWR_IOS_KB_STATE__) return;
          const activeEl = typeof document !== "undefined" ? document.activeElement : null;
          const isFocused = activeEl === opts.softInputRef.current;
          if (!isFocused || !hasVisualViewportShrunk()) {
            setNeedsManualFocusTap(true);
          }
        }, SAFARI_FOCUS_FALLBACK_DELAY_MS);
      }
    },
    [clearDismissTimer, clearPillTimer, clearSafariFallbackTimer, opts.softInputRef],
  );

  const dismissKeyboardManually = useCallback(() => {
    clearDismissTimer();
    clearPillTimer();
    clearSafariFallbackTimer();
    manualDismissedAtRef.current = Date.now();
    everConfirmedEditableRef.current = false;
    keyboardOpenRef.current = false;
    promptPillVisibleRef.current = false;
    setPromptPillVisible(false);
    setNeedsManualFocusTap(false);
    opts.softInputRef.current?.blur();
    setKeyboardOpenRef.current(false);
  }, [clearDismissTimer, clearPillTimer, clearSafariFallbackTimer, opts.softInputRef]);

  const toggleKeyboardFromUi = useCallback(() => {
    if (keyboardOpenRef.current) {
      dismissKeyboardManually();
    } else {
      openKeyboard("manual");
    }
  }, [dismissKeyboardManually, openKeyboard]);

  const acceptPromptPill = useCallback(() => {
    openKeyboard("manual");
  }, [openKeyboard]);

  const handleManualFocusTap = useCallback(() => {
    clearSafariFallbackTimer();
    setNeedsManualFocusTap(false);
    opts.softInputRef.current?.focus({ preventScroll: true });
  }, [clearSafariFallbackTimer, opts.softInputRef]);

  const handleLocalTap = useCallback((_normPt?: { x: number; y: number } | null) => {
    if (!enabledRef.current || blockingRef.current) return;
    lastTapAtRef.current = Date.now();
  }, []);

  const handleHardwareKeyDown = useCallback(() => {
    if (!enabledRef.current) return;
    hardwareKeyboardActiveRef.current = true;
    clearPillTimer();
    promptPillVisibleRef.current = false;
    setPromptPillVisible(false);
  }, [clearPillTimer]);

  const resetHardwareKeyboardSuppression = useCallback(() => {
    hardwareKeyboardActiveRef.current = false;
  }, []);

  const handleTextInputFocus = useCallback(
    (state: TextInputFocusState) => {
      if (!enabledRef.current || blockingRef.current) return;

      const tapAt = lastTapAtRef.current;
      const now = Date.now();
      if (tapAt <= 0 || now - tapAt > TAP_GATE_WINDOW_MS) return;
      if (tapAt <= manualDismissedAtRef.current) return;

      const mode = modeRef.current;
      if (mode === "manual") {
        if (state.editable && state.caretRect && keyboardOpenRef.current) {
          focusCaretCbRef.current?.({
            x: clamp01(state.caretRect.x + state.caretRect.width * 0.5),
            y: clamp01(state.caretRect.y + state.caretRect.height),
          });
        }
        return;
      }

      if (state.editable) {
        clearDismissTimer();

        if (state.caretRect) {
          focusCaretCbRef.current?.({
            x: clamp01(state.caretRect.x + state.caretRect.width * 0.5),
            y: clamp01(state.caretRect.y + state.caretRect.height),
          });
        }

        if (keyboardOpenRef.current) {
          everConfirmedEditableRef.current = true;
          return;
        }

        if (mode === "auto" && hardwareKeyboardActiveRef.current) {
          return;
        }

        if (mode === "pill") {
          if (hardwareKeyboardActiveRef.current) return;
          const wasPillVisible = promptPillVisibleRef.current;
          promptPillVisibleRef.current = true;
          clearPillTimer();
          setPromptPillVisible(true);
          if (!wasPillVisible) {
            hapticCbRef.current?.("selection");
          }
          pillTimerRef.current = setTimeout(() => {
            pillTimerRef.current = null;
            promptPillVisibleRef.current = false;
            setPromptPillVisible(false);
          }, PROMPT_PILL_DURATION_MS);
          return;
        }

        openKeyboard("auto");
        return;
      }

      // state.editable === false
      if (promptPillVisibleRef.current) {
        clearPillTimer();
        promptPillVisibleRef.current = false;
        setPromptPillVisible(false);
      }

      if (!keyboardOpenRef.current) return;

      if (openSourceRef.current === "manual" && !everConfirmedEditableRef.current) {
        return;
      }

      if (opts.isComposingRef?.current?.()) {
        clearDismissTimer();
        return;
      }

      clearDismissTimer();
      dismissTimerRef.current = setTimeout(() => {
        dismissTimerRef.current = null;
        if (!keyboardOpenRef.current) return;
        if (modeRef.current === "manual") return;
        if (openSourceRef.current === "manual" && !everConfirmedEditableRef.current) return;
        if (opts.isComposingRef?.current?.()) return;
        keyboardOpenRef.current = false;
        opts.softInputRef.current?.blur();
        setKeyboardOpenRef.current(false);
      }, AUTO_DISMISS_DEBOUNCE_MS);
    },
    [clearDismissTimer, clearPillTimer, openKeyboard, opts.isComposingRef, opts.softInputRef],
  );

  // Clear timers & transient state when blocking overlay opens or hook is disabled
  useEffect(() => {
    if (!opts.enabled) {
      clearTransientTimers();
      lastTapAtRef.current = 0;
      manualDismissedAtRef.current = 0;
      everConfirmedEditableRef.current = false;
      hardwareKeyboardActiveRef.current = false;
      return;
    }
    if (opts.blockingOverlayOpen) {
      clearTransientTimers();
    }
  }, [clearTransientTimers, opts.blockingOverlayOpen, opts.enabled]);

  // Reset open-cycle tracking when keyboard closes
  useEffect(() => {
    if (!opts.keyboardOpen) {
      clearDismissTimer();
      clearSafariFallbackTimer();
      setNeedsManualFocusTap(false);
      everConfirmedEditableRef.current = false;
    }
  }, [clearDismissTimer, clearSafariFallbackTimer, opts.keyboardOpen]);

  // Changing mode to manual clears any pending auto timers/pills
  useEffect(() => {
    if (opts.mode === "manual") {
      clearTransientTimers();
    } else if (opts.mode === "auto") {
      clearPillTimer();
      promptPillVisibleRef.current = false;
      setPromptPillVisible(false);
    }
  }, [clearPillTimer, clearTransientTimers, opts.mode]);

  useEffect(() => () => clearTransientTimers(), [clearTransientTimers]);

  return {
    promptPillVisible,
    needsManualFocusTap,
    openSource: openSourceState,
    handleLocalTap,
    handleTextInputFocus,
    handleHardwareKeyDown,
    resetHardwareKeyboardSuppression,
    openKeyboard,
    dismissKeyboardManually,
    toggleKeyboardFromUi,
    acceptPromptPill,
    handleManualFocusTap,
    clearTransientTimers,
  };
}
