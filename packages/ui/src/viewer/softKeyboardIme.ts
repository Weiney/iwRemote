import { useCallback, useEffect, useRef, useState } from "react";

export const SENTINEL = "\u200B";
const WEBKIT_POST_COMP_GUARD_MS = 80;

/** Normalizes IME non-breaking / typographic spaces to ASCII 0x20 while preserving U+3000. */
export function normalizeImeSpaces(text: string): string {
  return text.replace(/[\u00A0\u2000-\u200A\u202F\u205F]/g, " ");
}

const ASCII_PUNCTUATION_CODES: ReadonlyMap<string, string> = new Map([
  [" ", "Space"],
  ["-", "Minus"],
  ["=", "Equal"],
  ["[", "BracketLeft"],
  ["]", "BracketRight"],
  ["\\", "Backslash"],
  [";", "Semicolon"],
  ["'", "Quote"],
  ["`", "Backquote"],
  [",", "Comma"],
  [".", "Period"],
  ["/", "Slash"],
]);

export function asciiToCode(ch: string): string | null {
  if (/^[a-zA-Z]$/.test(ch)) return `Key${ch.toUpperCase()}`;
  if (/^[0-9]$/.test(ch)) return `Digit${ch}`;
  return ASCII_PUNCTUATION_CODES.get(ch) ?? null;
}

export function resetSentinel(el: HTMLTextAreaElement | null): void {
  if (!el) return;
  if (el.value !== SENTINEL) el.value = SENTINEL;
  if (typeof document !== "undefined" && document.activeElement === el && typeof el.setSelectionRange === "function") {
    try {
      el.setSelectionRange(SENTINEL.length, SENTINEL.length);
    } catch (err) {
      if (err instanceof DOMException) return;
      throw err;
    }
  }
}

function stripSentinel(raw: string): string {
  return normalizeImeSpaces(raw.replaceAll(SENTINEL, ""));
}

function extractDelta(value: string, alreadySentPrefix: string): string {
  const clean = stripSentinel(value);
  return alreadySentPrefix && clean.startsWith(alreadySentPrefix) ? clean.slice(alreadySentPrefix.length) : clean;
}

function normalizeCompositionDelta(rawDelta: string, fallback: string): string {
  if (fallback && rawDelta === `${fallback} `) return fallback;
  return rawDelta.replace(/([\p{Script=Han}\u3000-\u303F\uFF00-\uFFEF]) $/u, "$1");
}

export interface SoftKeyboardImeOptions {
  readonly sendText: (text: string) => void;
  readonly tapKey: (code: string) => void;
  readonly hasArmedModifiers: () => boolean;
  readonly releaseOneShotModifiers: () => void;
  readonly releaseHardwareKeys: () => void;
}

export interface SoftKeyboardImeController {
  readonly composingPreview: string;
  readonly isComposing: () => boolean;
  readonly onCompositionStart: (el: HTMLTextAreaElement) => void;
  readonly onCompositionUpdate: (data: string) => void;
  readonly onCompositionEnd: (el: HTMLTextAreaElement, data: string) => void;
  readonly onInput: (el: HTMLTextAreaElement, inputType: string | undefined, nativeIsComposing: boolean) => void;
  readonly shouldBlockKeyDown: (e: React.KeyboardEvent<HTMLTextAreaElement>) => boolean;
  readonly resetIme: (el: HTMLTextAreaElement | null) => void;
}

export function useSoftKeyboardIme(opts: SoftKeyboardImeOptions): SoftKeyboardImeController {
  const [composingPreview, setComposingPreview] = useState("");
  const composingRef = useRef(false);
  const finalizeTimerRef = useRef<number | null>(null);
  const alreadySentPrefixRef = useRef("");
  const pendingFallbackRef = useRef("");
  const justEndedAtRef = useRef(0);
  const suppressedPostCompSpaceRef = useRef(false);
  const optsRef = useRef(opts);
  optsRef.current = opts;

  const isComposing = useCallback(() => composingRef.current, []);

  const commitText = (text: string) => {
    const normalized = normalizeImeSpaces(text);
    if (!normalized) return;
    optsRef.current.sendText(normalized);
    optsRef.current.releaseOneShotModifiers();
  };

  const clearTimer = () => {
    if (finalizeTimerRef.current !== null) {
      window.clearTimeout(finalizeTimerRef.current);
      finalizeTimerRef.current = null;
    }
  };

  const onCompositionStart = useCallback((el: HTMLTextAreaElement) => {
    if (finalizeTimerRef.current !== null) {
      clearTimer();
      const fallback = stripSentinel(pendingFallbackRef.current);
      const chunk = fallback || extractDelta(el.value, alreadySentPrefixRef.current);
      pendingFallbackRef.current = "";
      if (chunk) {
        alreadySentPrefixRef.current += chunk;
        commitText(chunk);
      }
    }
    composingRef.current = true;
    justEndedAtRef.current = 0;
    suppressedPostCompSpaceRef.current = false;
  }, []);

  const onCompositionUpdate = useCallback((data: string) => {
    composingRef.current = true;
    setComposingPreview(data);
  }, []);

  const onCompositionEnd = useCallback((el: HTMLTextAreaElement, data: string) => {
    composingRef.current = false;
    justEndedAtRef.current = Date.now();
    suppressedPostCompSpaceRef.current = false;
    setComposingPreview("");
    pendingFallbackRef.current = data;
    clearTimer();
    finalizeTimerRef.current = window.setTimeout(() => {
      finalizeTimerRef.current = null;
      const fallback = stripSentinel(pendingFallbackRef.current);
      if (composingRef.current) {
        pendingFallbackRef.current = "";
        if (fallback) {
          alreadySentPrefixRef.current += fallback;
          commitText(fallback);
        }
        return;
      }
      const text =
        normalizeCompositionDelta(extractDelta(el.value, alreadySentPrefixRef.current), fallback) || fallback;
      alreadySentPrefixRef.current = "";
      pendingFallbackRef.current = "";
      commitText(text);
      resetSentinel(el);
    }, 0);
  }, []);

  const onInput = useCallback((el: HTMLTextAreaElement, inputType: string | undefined, nativeIsComposing: boolean) => {
    if (
      composingRef.current ||
      nativeIsComposing ||
      inputType === "insertCompositionText" ||
      inputType === "deleteCompositionText" ||
      finalizeTimerRef.current !== null
    ) {
      return;
    }
    if (inputType === "deleteContentBackward" || el.value === "") {
      justEndedAtRef.current = 0;
      suppressedPostCompSpaceRef.current = false;
      optsRef.current.tapKey("Backspace");
      resetSentinel(el);
      return;
    }
    if (inputType === "insertLineBreak" || inputType === "insertParagraph" || el.value === `${SENTINEL}\n` || el.value === "\n") {
      justEndedAtRef.current = 0;
      suppressedPostCompSpaceRef.current = false;
      optsRef.current.tapKey("Enter");
      resetSentinel(el);
      return;
    }
    const raw = el.value;
    if (raw === SENTINEL) {
      justEndedAtRef.current = 0;
      suppressedPostCompSpaceRef.current = false;
      return;
    }
    const text = stripSentinel(raw);
    const inPostCompWindow =
      justEndedAtRef.current > 0 && Date.now() - justEndedAtRef.current < WEBKIT_POST_COMP_GUARD_MS;
    if (text === " " && (inPostCompWindow || suppressedPostCompSpaceRef.current)) {
      justEndedAtRef.current = 0;
      suppressedPostCompSpaceRef.current = false;
      resetSentinel(el);
      return;
    }
    justEndedAtRef.current = 0;
    suppressedPostCompSpaceRef.current = false;
    resetSentinel(el);
    if (!text) return;
    if (optsRef.current.hasArmedModifiers() && text.length === 1) {
      const code = asciiToCode(text);
      if (code) {
        optsRef.current.tapKey(code);
        return;
      }
    }
    commitText(text);
  }, []);

  const shouldBlockKeyDown = useCallback((e: React.KeyboardEvent<HTMLTextAreaElement>): boolean => {
    if (e.nativeEvent.isComposing || composingRef.current || e.keyCode === 229 || e.key === "Unidentified") return true;
    const isPostCompConfirmKey = e.key === "Enter" || e.code === "Enter" || e.key === " " || e.code === "Space";
    if (
      isPostCompConfirmKey &&
      justEndedAtRef.current > 0 &&
      Date.now() - justEndedAtRef.current < WEBKIT_POST_COMP_GUARD_MS
    ) {
      e.preventDefault();
      justEndedAtRef.current = 0;
      suppressedPostCompSpaceRef.current = e.key === " " || e.code === "Space";
      return true;
    }
    justEndedAtRef.current = 0;
    suppressedPostCompSpaceRef.current = false;
    return false;
  }, []);

  const resetIme = useCallback((el: HTMLTextAreaElement | null) => {
    const wasPendingCommit = finalizeTimerRef.current !== null && !composingRef.current;
    clearTimer();
    if (wasPendingCommit && el) {
      const fallback = stripSentinel(pendingFallbackRef.current);
      commitText(
        normalizeCompositionDelta(extractDelta(el.value, alreadySentPrefixRef.current), fallback) || fallback,
      );
    }
    composingRef.current = false;
    alreadySentPrefixRef.current = "";
    pendingFallbackRef.current = "";
    justEndedAtRef.current = 0;
    suppressedPostCompSpaceRef.current = false;
    setComposingPreview("");
    optsRef.current.releaseHardwareKeys();
    resetSentinel(el);
  }, []);

  useEffect(() => () => clearTimer(), []);

  return {
    composingPreview,
    isComposing,
    onCompositionStart,
    onCompositionUpdate,
    onCompositionEnd,
    onInput,
    shouldBlockKeyDown,
    resetIme,
  };
}
