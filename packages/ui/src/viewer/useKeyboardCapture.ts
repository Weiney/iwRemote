/**
 * Window-level keyboard capture for the remote session: kd/ku with KeyboardEvent.code
 * (plus iPadOS Magic Keyboard / Safari fallbacks), WebKit Meta stuck-key cleanup,
 * optional Cmd <-> Ctrl swap, preventDefault on remote keys, IME commits as text,
 * and `reset` whenever the window loses focus so no key stays stuck.
 */
import { useEffect, useRef } from "react";
import type { InputEvent } from "@iwr/protocol";

/** Attribute marking the hidden input that receives focus for IME on desktop (its keys are forwarded). */
export const KEYSINK_ATTR = "data-iwr-keysink";
/** Attribute marking the mobile soft-keyboard input (handled directly by SoftKeyboardBar). */
export const SOFTKB_ATTR = "data-iwr-softkb";

export const MODIFIER_CODES = new Set([
  "MetaLeft", "MetaRight", "ShiftLeft", "ShiftRight",
  "ControlLeft", "ControlRight", "AltLeft", "AltRight", "CapsLock",
]);

export const FORWARDED_BAR_KEYS = new Set([
  "Escape", "Tab", "Delete", "ArrowLeft", "ArrowUp", "ArrowDown", "ArrowRight",
  "Home", "End", "PageUp", "PageDown",
  "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
]);

const SHIFTED_DIGIT_MAP: Record<string, string> = {
  "!": "Digit1", "@": "Digit2", "#": "Digit3", $: "Digit4", "%": "Digit5",
  "^": "Digit6", "&": "Digit7", "*": "Digit8", "(": "Digit9", ")": "Digit0",
};

const PUNCTUATION_KEY_MAP: Record<string, string> = {
  "-": "Minus", _: "Minus", "=": "Equal", "+": "Equal",
  "[": "BracketLeft", "{": "BracketLeft", "]": "BracketRight", "}": "BracketRight",
  "\\": "Backslash", "|": "Backslash", ";": "Semicolon", ":": "Semicolon",
  "'": "Quote", '"': "Quote", ",": "Comma", "<": "Comma",
  ".": "Period", ">": "Period", "/": "Slash", "?": "Slash",
  "`": "Backquote", "~": "Backquote",
};

const SPECIAL_KEY_MAP: Record<string, string> = {
  Enter: "Enter", Backspace: "Backspace", Tab: "Tab", " ": "Space",
  Escape: "Escape", UIKeyInputEscape: "Escape",
  ArrowUp: "ArrowUp", UIKeyInputUpArrow: "ArrowUp",
  ArrowDown: "ArrowDown", UIKeyInputDownArrow: "ArrowDown",
  ArrowLeft: "ArrowLeft", UIKeyInputLeftArrow: "ArrowLeft",
  ArrowRight: "ArrowRight", UIKeyInputRightArrow: "ArrowRight",
  CapsLock: "CapsLock", Delete: "Delete", Home: "Home", End: "End",
  PageUp: "PageUp", PageDown: "PageDown",
};

/**
 * Resolves a DOM `KeyboardEvent.code` with full fallbacks for iPadOS Magic Keyboard,
 * Bluetooth keyboards, and WebKit layouts that emit `code === ""` or `"Unidentified"`.
 */
export function resolveKeyCode(e: Pick<KeyboardEvent, "code" | "key" | "location">): string {
  if (e.code && e.code !== "Unidentified") return e.code;
  const k = e.key;
  if (!k) return "";
  if (/^[a-zA-Z]$/.test(k)) return `Key${k.toUpperCase()}`;
  if (/^[0-9]$/.test(k)) return `Digit${k}`;
  if (k in SHIFTED_DIGIT_MAP) return SHIFTED_DIGIT_MAP[k]!;
  if (k in PUNCTUATION_KEY_MAP) return PUNCTUATION_KEY_MAP[k]!;
  if (k in SPECIAL_KEY_MAP) return SPECIAL_KEY_MAP[k]!;
  if (/^F([1-9]|1[0-2])$/.test(k)) return k;
  const isRight = e.location === 2;
  if (k === "Meta") return isRight ? "MetaRight" : "MetaLeft";
  if (k === "Shift") return isRight ? "ShiftRight" : "ShiftLeft";
  if (k === "Control") return isRight ? "ControlRight" : "ControlLeft";
  if (k === "Alt") return isRight ? "AltRight" : "AltLeft";
  return "";
}

export function mapKeyCode(code: string, swapCmdCtrl: boolean): string {
  if (!swapCmdCtrl || !code) return code;
  switch (code) {
    case "MetaLeft":
      return "ControlLeft";
    case "ControlLeft":
      return "MetaLeft";
    case "MetaRight":
      return "ControlRight";
    case "ControlRight":
      return "MetaRight";
    default:
      return code;
  }
}

export function classifyRemoteClipboardShortcut(
  e: Pick<KeyboardEvent, "code" | "key" | "location" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">,
  isMacHost: boolean,
  swapCmdCtrl: boolean,
): "paste" | "copy" | null {
  const code = resolveKeyCode(e);
  const effMeta = swapCmdCtrl ? e.ctrlKey : e.metaKey;
  const effCtrl = swapCmdCtrl ? e.metaKey : e.ctrlKey;
  const isHostPrimaryMod = isMacHost
    ? effMeta && !effCtrl && !e.altKey && !e.shiftKey
    : effCtrl && !effMeta && !e.altKey && !e.shiftKey;
  if (!isHostPrimaryMod) return null;
  if (code === "KeyV") return "paste";
  if (code === "KeyC" || code === "KeyX") return "copy";
  return null;
}

const LOCAL_INTERACTIVE_SELECTOR = [
  ".iwr-drawer",
  ".iwr-sheet",
  ".iwr-modal",
  '[role="dialog"]',
  '[data-iwr-modal="true"]',
  '[contenteditable="true"]',
  "select",
  "input",
  "textarea",
].join(", ");

export function isLocalModalInputTarget(t: EventTarget | null): boolean {
  if (!(t instanceof HTMLElement)) return false;
  if (t.hasAttribute(KEYSINK_ATTR) || t.classList.contains("iwr-keysink") || t.hasAttribute(SOFTKB_ATTR)) {
    return false;
  }
  if (t.isContentEditable) return true;
  return Boolean(t.closest(LOCAL_INTERACTIVE_SELECTOR));
}

function isLocalInteractiveElement(t: EventTarget | null): boolean {
  if (!(t instanceof HTMLElement)) return false;
  if (t.hasAttribute(KEYSINK_ATTR) || t.classList.contains("iwr-keysink")) return false;
  if (t.hasAttribute(SOFTKB_ATTR)) return true;
  if (t.isContentEditable) return true;
  return Boolean(t.closest(LOCAL_INTERACTIVE_SELECTOR));
}

function shouldIgnoreKeyEvent(e: Pick<KeyboardEvent, "target" | "key" | "code" | "metaKey" | "ctrlKey" | "altKey">): boolean {
  if (isLocalInteractiveElement(e.target)) return true;
  if (typeof document !== "undefined" && isLocalInteractiveElement(document.activeElement)) return true;
  if (
    e.target instanceof HTMLElement &&
    e.target.closest("button, a") &&
    !e.metaKey &&
    !e.ctrlKey &&
    !e.altKey &&
    (e.key === " " || e.key === "Enter" || e.code === "Space" || e.code === "Enter")
  ) {
    return true;
  }
  return false;
}

export interface NativeModifierSnapshot {
  readonly shift?: boolean;
  readonly ctrl?: boolean;
  readonly alt?: boolean;
  readonly meta?: boolean;
  readonly shiftRight?: boolean;
  readonly ctrlRight?: boolean;
  readonly altRight?: boolean;
  readonly metaRight?: boolean;
}

export type NativeKeyEventPayload =
  | { readonly type: "kd"; readonly code: string; readonly repeat?: boolean; readonly mods?: NativeModifierSnapshot }
  | { readonly type: "ku"; readonly code: string; readonly mods?: NativeModifierSnapshot }
  | { readonly type: "reset" };

export function parseNativeKeyPayload(raw: unknown): NativeKeyEventPayload | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (obj.type === "reset") return { type: "reset" };
  if (obj.type !== "kd" && obj.type !== "ku") return null;
  if (typeof obj.code !== "string" || !obj.code) return null;
  const rawMods = obj.mods;
  const mods: NativeModifierSnapshot | undefined =
    rawMods && typeof rawMods === "object"
      ? {
          shift: Boolean((rawMods as Record<string, unknown>).shift),
          ctrl: Boolean((rawMods as Record<string, unknown>).ctrl),
          alt: Boolean((rawMods as Record<string, unknown>).alt),
          meta: Boolean((rawMods as Record<string, unknown>).meta),
          shiftRight: Boolean((rawMods as Record<string, unknown>).shiftRight),
          ctrlRight: Boolean((rawMods as Record<string, unknown>).ctrlRight),
          altRight: Boolean((rawMods as Record<string, unknown>).altRight),
          metaRight: Boolean((rawMods as Record<string, unknown>).metaRight),
        }
      : undefined;
  if (obj.type === "kd") {
    return {
      type: "kd",
      code: obj.code,
      repeat: Boolean(obj.repeat),
      ...(mods ? { mods } : {}),
    };
  }
  return {
    type: "ku",
    code: obj.code,
    ...(mods ? { mods } : {}),
  };
}

export interface HardwareKeyTracker {
  readonly pressFromEvent: (e: Pick<KeyboardEvent, "code" | "key" | "location" | "metaKey" | "repeat">, swapCmdCtrl: boolean) => string;
  readonly releaseFromEvent: (e: Pick<KeyboardEvent, "code" | "key" | "location">, swapCmdCtrl: boolean) => boolean;
  readonly handleNativeKey: (evt: NativeKeyEventPayload, swapCmdCtrl: boolean) => boolean;
  readonly releaseAll: (emitReset?: boolean) => void;
  readonly hasPressed: () => boolean;
}

const NATIVE_DOM_DEDUP_MS = 80;

export function createHardwareKeyTracker(
  send: (e: InputEvent) => void,
  now: () => number = () => Date.now(),
): HardwareKeyTracker {
  const pressed = new Set<string>();
  const rawMetaPressed = new Set<string>();
  const nativeRecentDown = new Map<string, number>();

  const consumeRecentNativeDown = (rawCode: string): boolean => {
    const ts = nativeRecentDown.get(rawCode);
    if (ts === undefined) return false;
    nativeRecentDown.delete(rawCode);
    return now() - ts <= NATIVE_DOM_DEDUP_MS;
  };

  const synthesizeMissingModifier = (
    leftRaw: string,
    rightRaw: string,
    preferRight: boolean | undefined,
    evtRawCode: string,
    swapCmdCtrl: boolean,
  ) => {
    if (evtRawCode === leftRaw || evtRawCode === rightRaw) return;
    const mappedLeft = mapKeyCode(leftRaw, swapCmdCtrl);
    const mappedRight = mapKeyCode(rightRaw, swapCmdCtrl);
    if (pressed.has(mappedLeft) || pressed.has(mappedRight)) return;
    const rawMod = preferRight ? rightRaw : leftRaw;
    const mappedMod = mapKeyCode(rawMod, swapCmdCtrl);
    if (rawMod === "MetaLeft" || rawMod === "MetaRight") rawMetaPressed.add(rawMod);
    pressed.add(mappedMod);
    nativeRecentDown.set(rawMod, now());
    send({ t: "kd", code: mappedMod });
  };

  const releaseCode = (rawCode: string, swapCmdCtrl: boolean): boolean => {
    if (!rawCode) return false;
    const isRawMeta = rawCode === "MetaLeft" || rawCode === "MetaRight";
    if (isRawMeta) rawMetaPressed.delete(rawCode);
    const code = mapKeyCode(rawCode, swapCmdCtrl);
    const released = pressed.delete(code);
    if (released) send({ t: "ku", code });
    const isMappedMeta = code === "MetaLeft" || code === "MetaRight";
    if (
      (isRawMeta && rawMetaPressed.size === 0) ||
      (isMappedMeta && !pressed.has("MetaLeft") && !pressed.has("MetaRight"))
    ) {
      for (const stuck of [...pressed]) {
        if (!MODIFIER_CODES.has(stuck)) {
          pressed.delete(stuck);
          send({ t: "ku", code: stuck });
        }
      }
    }
    return released;
  };

  return {
    pressFromEvent(e, swapCmdCtrl) {
      const rawCode = resolveKeyCode(e);
      if (!rawCode) return "";
      const code = mapKeyCode(rawCode, swapCmdCtrl);
      if (!e.repeat && pressed.has(code) && consumeRecentNativeDown(rawCode)) {
        return code;
      }
      if (rawCode === "MetaLeft" || rawCode === "MetaRight") rawMetaPressed.add(rawCode);
      if (e.metaKey && !e.repeat && !MODIFIER_CODES.has(code) && pressed.has(code)) send({ t: "ku", code });
      pressed.add(code);
      send({ t: "kd", code });
      return code;
    },
    releaseFromEvent(e, swapCmdCtrl) {
      const rawCode = resolveKeyCode(e);
      return releaseCode(rawCode, swapCmdCtrl);
    },
    handleNativeKey(evt, swapCmdCtrl) {
      if (evt.type === "reset") {
        pressed.clear();
        rawMetaPressed.clear();
        nativeRecentDown.clear();
        send({ t: "reset" });
        return false;
      }
      const rawCode = evt.code;
      if (!rawCode) return false;
      if (evt.type === "ku") {
        nativeRecentDown.delete(rawCode);
        return releaseCode(rawCode, swapCmdCtrl);
      }
      const mods = evt.mods;
      if (mods) {
        if (mods.meta) synthesizeMissingModifier("MetaLeft", "MetaRight", mods.metaRight, rawCode, swapCmdCtrl);
        if (mods.ctrl) synthesizeMissingModifier("ControlLeft", "ControlRight", mods.ctrlRight, rawCode, swapCmdCtrl);
        if (mods.alt) synthesizeMissingModifier("AltLeft", "AltRight", mods.altRight, rawCode, swapCmdCtrl);
        if (mods.shift) synthesizeMissingModifier("ShiftLeft", "ShiftRight", mods.shiftRight, rawCode, swapCmdCtrl);
      }
      if (rawCode === "MetaLeft" || rawCode === "MetaRight") rawMetaPressed.add(rawCode);
      const code = mapKeyCode(rawCode, swapCmdCtrl);
      if (!evt.repeat && !MODIFIER_CODES.has(code) && pressed.has(code)) {
        send({ t: "ku", code });
      }
      pressed.add(code);
      if (!evt.repeat) nativeRecentDown.set(rawCode, now());
      send({ t: "kd", code });
      return false;
    },
    releaseAll(emitReset = false) {
      nativeRecentDown.clear();
      if (emitReset) {
        pressed.clear();
        rawMetaPressed.clear();
        send({ t: "reset" });
        return;
      }
      if (pressed.size === 0 && rawMetaPressed.size === 0) return;
      const codes = [...pressed].reverse();
      pressed.clear();
      rawMetaPressed.clear();
      for (const code of codes) send({ t: "ku", code });
    },
    hasPressed: () => pressed.size > 0,
  };
}

export interface UseKeyboardCaptureOptions {
  active: boolean;
  send: (e: InputEvent) => void;
  onAfterKey?: () => void;
  swapCmdCtrl?: boolean;
  isMacHost?: boolean;
  onPasteShortcut?: (triggerPasteChord: () => void) => void;
  onCopyShortcut?: () => void;
  onHardwareKeyDown?: (e: KeyboardEvent) => void;
}

export function useKeyboardCapture(options: UseKeyboardCaptureOptions): void;
export function useKeyboardCapture(
  active: boolean,
  send: (e: InputEvent) => void,
  onAfterKey?: () => void,
  swapCmdCtrl?: boolean,
): void;
export function useKeyboardCapture(
  activeOrOpts: boolean | UseKeyboardCaptureOptions,
  sendArg?: (e: InputEvent) => void,
  onAfterKeyArg?: () => void,
  swapCmdCtrlArg = false,
) {
  const active = typeof activeOrOpts === "boolean" ? activeOrOpts : activeOrOpts.active;
  const send = typeof activeOrOpts === "boolean" ? sendArg! : activeOrOpts.send;
  const onAfterKey = typeof activeOrOpts === "boolean" ? onAfterKeyArg : activeOrOpts.onAfterKey;
  const swapCmdCtrl = typeof activeOrOpts === "boolean" ? swapCmdCtrlArg : Boolean(activeOrOpts.swapCmdCtrl);
  const isMacHost = typeof activeOrOpts === "boolean" ? false : Boolean(activeOrOpts.isMacHost);
  const onPasteShortcut = typeof activeOrOpts === "boolean" ? undefined : activeOrOpts.onPasteShortcut;
  const onCopyShortcut = typeof activeOrOpts === "boolean" ? undefined : activeOrOpts.onCopyShortcut;
  const onHardwareKeyDown = typeof activeOrOpts === "boolean" ? undefined : activeOrOpts.onHardwareKeyDown;

  const sendRef = useRef(send);
  sendRef.current = send;
  const afterKeyRef = useRef(onAfterKey);
  afterKeyRef.current = onAfterKey;
  const isMacHostRef = useRef(isMacHost);
  isMacHostRef.current = isMacHost;
  const pasteShortcutRef = useRef(onPasteShortcut);
  pasteShortcutRef.current = onPasteShortcut;
  const copyShortcutRef = useRef(onCopyShortcut);
  copyShortcutRef.current = onCopyShortcut;
  const hardwareKeyDownRef = useRef(onHardwareKeyDown);
  hardwareKeyDownRef.current = onHardwareKeyDown;

  useEffect(() => {
    if (!active) return;
    const tracker = createHardwareKeyTracker((evt) => sendRef.current(evt));
    const releaseAll = () => tracker.releaseAll(true);
    const onKeyDown = (e: KeyboardEvent) => {
      if (shouldIgnoreKeyEvent(e)) return;
      // Let the IME compose; the committed text arrives as compositionend -> tx.
      if (e.isComposing || e.keyCode === 229) return;
      if (resolveKeyCode(e)) {
        hardwareKeyDownRef.current?.(e);
      }
      const clipAction = !e.repeat
        ? classifyRemoteClipboardShortcut(e, isMacHostRef.current, swapCmdCtrl)
        : null;
      if (clipAction === "paste" && pasteShortcutRef.current) {
        e.preventDefault();
        tracker.releaseAll(false);
        pasteShortcutRef.current(() => {
          const mod = isMacHostRef.current ? "MetaLeft" : "ControlLeft";
          sendRef.current({ t: "kd", code: mod });
          sendRef.current({ t: "kd", code: "KeyV" });
          sendRef.current({ t: "ku", code: "KeyV" });
          sendRef.current({ t: "ku", code: mod });
          afterKeyRef.current?.();
        });
        return;
      }
      if (clipAction === "copy") {
        copyShortcutRef.current?.();
      }
      e.preventDefault();
      tracker.pressFromEvent(e, swapCmdCtrl);
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (shouldIgnoreKeyEvent(e)) return;
      e.preventDefault();
      if (tracker.releaseFromEvent(e, swapCmdCtrl)) {
        afterKeyRef.current?.();
      }
    };
    const onCompositionEnd = (e: CompositionEvent) => {
      if (isLocalInteractiveElement(e.target)) return;
      if (typeof document !== "undefined" && isLocalInteractiveElement(document.activeElement)) return;
      if (e.data) {
        sendRef.current({ t: "tx", text: e.data });
        afterKeyRef.current?.();
      }
      if (e.target instanceof HTMLInputElement && e.target.hasAttribute(KEYSINK_ATTR)) {
        e.target.value = "";
      }
    };
    const dispatchNativeKey = (raw: unknown) => {
      const parsed = parseNativeKeyPayload(raw);
      if (!parsed) return;
      if (parsed.type === "reset") {
        tracker.handleNativeKey(parsed, swapCmdCtrl);
        return;
      }
      if (tracker.handleNativeKey(parsed, swapCmdCtrl)) {
        afterKeyRef.current?.();
      }
    };
    const nativeBridge = (
      window as unknown as {
        __IWR_NATIVE__?: {
          onEvent?: (cb: (evt: { event: string; payload: unknown }) => void) => () => void;
        };
      }
    ).__IWR_NATIVE__;
    const offNative = nativeBridge?.onEvent?.(({ event, payload }) => {
      if (event === "viewer:native-key") {
        dispatchNativeKey(payload);
      }
    });
    const onNativeCustomKey = (ev: Event) => {
      dispatchNativeKey((ev as CustomEvent).detail);
    };
    const onBlur = () => releaseAll();
    const onVisibility = () => {
      if (document.visibilityState === "hidden") releaseAll();
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("compositionend", onCompositionEnd);
    window.addEventListener("iwr:native-key", onNativeCustomKey);
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("compositionend", onCompositionEnd);
      window.removeEventListener("iwr:native-key", onNativeCustomKey);
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
      offNative?.();
      if (tracker.hasPressed()) sendRef.current({ t: "reset" });
    };
  }, [active, swapCmdCtrl]);
}
