import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, ArrowUp } from "lucide-react";
import type { InputEvent } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { usePresence } from "../shared/primitives";
import { resetSentinel, SENTINEL, useSoftKeyboardIme } from "./softKeyboardIme";
import { useKeyboardViewportState } from "./terminal/useVisualViewportOffset";
import { extractClipboardImageFile } from "./useClipboardSync";
import {
  classifyRemoteClipboardShortcut,
  createHardwareKeyTracker,
  FORWARDED_BAR_KEYS,
  MODIFIER_CODES,
  resolveKeyCode,
} from "./useKeyboardCapture";

export interface SoftKeyboardBarProps {
  readonly open: boolean;
  readonly isMacHost: boolean;
  readonly swapCmdCtrl?: boolean;
  readonly inputRef: React.RefObject<HTMLTextAreaElement | null>;
  readonly sendInput: (evt: InputEvent) => void;
  readonly onClose: () => void;
  readonly releaseStickyRef: React.MutableRefObject<(() => void) | null>;
  readonly onOcclusionChange?: (px: number) => void;
  readonly stageLifted?: boolean;
  readonly onToggleStageLift?: () => void;
  readonly onPaste?: (triggerChord: () => void, options?: { explicitLocal?: boolean }) => void;
  readonly onPasteImageBlob?: (blob: Blob, triggerChord: () => void) => void;
  readonly onCopy?: () => void;
  readonly isComposingRef?: React.MutableRefObject<(() => boolean) | null>;
  readonly needsManualFocusTap?: boolean;
  readonly onManualFocusTap?: () => void;
}

const DOUBLE_TAP_LOCK_MS = 350;
const FALLBACK_BAR_HEIGHT_PX = 46;
const STICKY_MODIFIERS = [["Ctrl", "ControlLeft"], ["Alt", "AltLeft"], ["Shift", "ShiftLeft"]] as const;
const MACRO_CHORDS = [
  ["Copy", "viewer.keys.copy", "KeyC"],
  ["Paste", "viewer.keys.paste", "KeyV"],
  ["Undo", "viewer.keys.undo", "KeyZ"],
  ["SelectAll", "viewer.keys.selectAll", "KeyA"],
] as const;
const IMMEDIATE_KEYS: ReadonlyArray<readonly [string, string]> = [
  ["Esc", "Escape"], ["Tab", "Tab"], ["Del", "Delete"], ["←", "ArrowLeft"], ["↑", "ArrowUp"],
  ["↓", "ArrowDown"], ["→", "ArrowRight"], ["Home", "Home"], ["End", "End"], ["PgUp", "PageUp"],
  ["PgDn", "PageDown"], ["F1", "F1"], ["F2", "F2"], ["F3", "F3"], ["F4", "F4"], ["F5", "F5"],
  ["F6", "F6"], ["F7", "F7"], ["F8", "F8"], ["F9", "F9"], ["F10", "F10"], ["F11", "F11"], ["F12", "F12"],
];
const NO_BLUR = {
  onPointerDown: (e: React.SyntheticEvent) => e.preventDefault(),
  onMouseDown: (e: React.SyntheticEvent) => e.preventDefault(),
} as const;

export function SoftKeyboardBar({
  open,
  isMacHost,
  swapCmdCtrl = false,
  inputRef,
  sendInput,
  onClose,
  releaseStickyRef,
  onOcclusionChange,
  stageLifted = false,
  onToggleStageLift,
  onPaste,
  onPasteImageBlob,
  onCopy,
  isComposingRef,
  needsManualFocusTap = false,
  onManualFocusTap,
}: SoftKeyboardBarProps) {
  const t = useT();
  const { present: barPresent, closing: barClosing } = usePresence(open, 170);
  const barRef = useRef<HTMLDivElement | null>(null);
  const { bottomOffset, keyboardVisible } = useKeyboardViewportState(open, barRef);
  const [mods, setMods] = useState<{ armed: string[]; locked: string[] }>({ armed: [], locked: [] });
  const modRef = useRef({
    armed: new Set<string>(),
    locked: new Set<string>(),
    lastTap: null as { code: string; at: number } | null,
  });
  const sendRef = useRef(sendInput);
  sendRef.current = sendInput;
  const occlusionCbRef = useRef(onOcclusionChange);
  occlusionCbRef.current = onOcclusionChange;
  const onPasteRef = useRef(onPaste);
  onPasteRef.current = onPaste;
  const onPasteImageBlobRef = useRef(onPasteImageBlob);
  onPasteImageBlobRef.current = onPasteImageBlob;
  const onCopyRef = useRef(onCopy);
  onCopyRef.current = onCopy;
  const hwTrackerRef = useRef<ReturnType<typeof createHardwareKeyTracker> | null>(null);
  if (!hwTrackerRef.current) hwTrackerRef.current = createHardwareKeyTracker((evt) => sendRef.current(evt));

  const syncMods = useCallback((toRelease: readonly string[] = []) => {
    setMods({ armed: [...modRef.current.armed], locked: [...modRef.current.locked] });
    for (const code of toRelease) sendRef.current({ t: "ku", code });
  }, []);

  const releaseHardwareKeys = useCallback(() => hwTrackerRef.current?.releaseAll(false), []);

  const releaseModifiers = useCallback((includeLocked: boolean) => {
    if (includeLocked) releaseHardwareKeys();
    const { armed, locked } = modRef.current;
    if (armed.size === 0) return;
    const list = (includeLocked ? [...armed] : [...armed].filter((c) => !locked.has(c))).reverse();
    if (list.length === 0) return;
    if (includeLocked) { armed.clear(); locked.clear(); } else { for (const c of list) armed.delete(c); }
    modRef.current.lastTap = null;
    syncMods(list);
  }, [releaseHardwareKeys, syncMods]);

  const releaseAllModifiers = useCallback(() => releaseModifiers(true), [releaseModifiers]);
  const releaseOneShotModifiers = useCallback(() => releaseModifiers(false), [releaseModifiers]);
  const triggerChord = useCallback((keyCode: string) => {
    const modCode = isMacHost ? "MetaLeft" : "ControlLeft";
    const held = modRef.current.armed.has(modCode);
    if (!held) sendRef.current({ t: "kd", code: modCode });
    sendRef.current({ t: "kd", code: keyCode });
    sendRef.current({ t: "ku", code: keyCode });
    if (!held) sendRef.current({ t: "ku", code: modCode });
    releaseOneShotModifiers();
  }, [isMacHost, releaseOneShotModifiers]);
  const triggerChordRef = useRef(triggerChord);
  triggerChordRef.current = triggerChord;

  const tapKey = useCallback((code: string) => {
    const primaryMod = isMacHost ? "MetaLeft" : "ControlLeft";
    if (modRef.current.armed.size === 1 && modRef.current.armed.has(primaryMod)) {
      if (code === "KeyV" && onPasteRef.current) {
        releaseOneShotModifiers();
        onPasteRef.current(() => triggerChordRef.current("KeyV"), { explicitLocal: false });
        return;
      }
      if (code === "KeyC" || code === "KeyX") {
        onCopyRef.current?.();
      }
    }
    sendRef.current({ t: "kd", code });
    sendRef.current({ t: "ku", code });
    releaseOneShotModifiers();
  }, [isMacHost, releaseOneShotModifiers]);

  const imeOptions = useMemo(() => ({
    sendText: (text: string) => sendRef.current({ t: "tx", text }),
    tapKey,
    hasArmedModifiers: () => modRef.current.armed.size > 0,
    releaseOneShotModifiers,
    releaseHardwareKeys,
  }), [releaseHardwareKeys, releaseOneShotModifiers, tapKey]);
  const ime = useSoftKeyboardIme(imeOptions);
  const imeRef = useRef(ime);
  imeRef.current = ime;

  const prevOpenRef = useRef(false);

  useEffect(() => {
    releaseStickyRef.current = releaseAllModifiers;
    return () => { releaseStickyRef.current = null; };
  }, [releaseAllModifiers, releaseStickyRef]);

  useEffect(() => {
    if (!isComposingRef) return;
    isComposingRef.current = () => imeRef.current.isComposing();
    return () => {
      isComposingRef.current = null;
    };
  }, [isComposingRef]);

  useLayoutEffect(() => {
    const wasOpen = prevOpenRef.current;
    prevOpenRef.current = open;
    if (open && !wasOpen) {
      if (typeof document !== "undefined" && document.activeElement !== inputRef.current) {
        inputRef.current?.focus({ preventScroll: true });
      }
    }
  }, [inputRef, open]);

  useEffect(() => {
    if (open) {
      if (!imeRef.current.isComposing()) resetSentinel(inputRef.current);
      return;
    }
    inputRef.current?.blur();
    imeRef.current.resetIme(inputRef.current);
    releaseAllModifiers();
  }, [inputRef, open, releaseAllModifiers]);

  useEffect(() => {
    if (!open) return;
    const releaseOnLeave = () => {
      imeRef.current.resetIme(inputRef.current);
      releaseAllModifiers();
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") releaseOnLeave();
    };
    window.addEventListener("blur", releaseOnLeave);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("blur", releaseOnLeave);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [inputRef, open, releaseAllModifiers]);

  useEffect(() => () => {
    imeRef.current.resetIme(null);
    releaseAllModifiers();
    occlusionCbRef.current?.(0);
  }, [releaseAllModifiers]);

  useEffect(() => {
    if (!open || !barPresent) { occlusionCbRef.current?.(0); return; }
    const report = () => occlusionCbRef.current?.(bottomOffset + (barRef.current?.offsetHeight || FALLBACK_BAR_HEIGHT_PX));
    report();
    const el = barRef.current;
    if (typeof ResizeObserver === "undefined" || !el) return;
    const ro = new ResizeObserver(report);
    ro.observe(el);
    return () => ro.disconnect();
  }, [open, barPresent, bottomOffset]);

  const handleClose = () => {
    inputRef.current?.blur();
    if (typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
    ime.resetIme(inputRef.current);
    releaseAllModifiers();
    onClose();
  };

  const toggleModifier = (code: string) => {
    const now = Date.now();
    const m = modRef.current;
    if (m.locked.has(code) || (m.armed.has(code) && !(m.lastTap?.code === code && now - m.lastTap.at <= DOUBLE_TAP_LOCK_MS))) {
      m.locked.delete(code);
      m.armed.delete(code);
      m.lastTap = null;
      syncMods([code]);
      return;
    }
    if (m.armed.has(code)) {
      m.locked.add(code);
      m.lastTap = null;
      syncMods();
      return;
    }
    m.armed.add(code);
    m.lastTap = { code, at: now };
    syncMods();
    sendInput({ t: "kd", code });
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (ime.shouldBlockKeyDown(e)) return;
    const clipAction = !e.nativeEvent.repeat
      ? classifyRemoteClipboardShortcut(e.nativeEvent, isMacHost, swapCmdCtrl)
      : null;
    if (clipAction === "paste" && onPasteRef.current) {
      e.preventDefault();
      hwTrackerRef.current?.releaseAll(false);
      releaseOneShotModifiers();
      onPasteRef.current(() => triggerChord("KeyV"), { explicitLocal: false });
      resetSentinel(e.currentTarget);
      return;
    }
    if (clipAction === "copy") {
      onCopyRef.current?.();
    }
    const rawCode = resolveKeyCode(e.nativeEvent);
    if (rawCode && (MODIFIER_CODES.has(rawCode) || e.metaKey || e.ctrlKey || e.altKey)) {
      e.preventDefault();
      hwTrackerRef.current?.pressFromEvent(e.nativeEvent, swapCmdCtrl);
      resetSentinel(e.currentTarget);
      return;
    }
    const special = e.key === "Backspace" || e.code === "Backspace" ? "Backspace" : e.key === "Enter" || e.code === "Enter" ? "Enter" : null;
    const code = special ?? (FORWARDED_BAR_KEYS.has(e.code) ? e.code : FORWARDED_BAR_KEYS.has(e.key) ? e.key : null);
    if (!code) return;
    e.preventDefault();
    if (code === "Escape") { handleClose(); return; }
    tapKey(code);
    resetSentinel(e.currentTarget);
  };

  const onInput = (e: React.FormEvent<HTMLTextAreaElement>) => {
    const native = e.nativeEvent;
    const inputType = "inputType" in native && typeof native.inputType === "string" ? native.inputType : undefined;
    ime.onInput(e.currentTarget, inputType, "isComposing" in native && native.isComposing === true);
  };

  const onPasteEvent = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const imageFile = extractClipboardImageFile(e.clipboardData);
    if (imageFile && onPasteImageBlobRef.current) {
      e.preventDefault();
      e.stopPropagation();
      resetSentinel(e.currentTarget);
      onPasteImageBlobRef.current(imageFile, () => triggerChord("KeyV"));
    }
  };

  const allModifiers: ReadonlyArray<readonly [string, string]> = [...STICKY_MODIFIERS, [isMacHost ? "Cmd" : "Win", "MetaLeft"]];
  const barCls = ["iwr-keybar", keyboardVisible ? "iwr-keybar--kb-open" : "", barClosing ? "iwr-keybar--closing" : ""].filter(Boolean).join(" ");
  const kbOffsetStyle = bottomOffset > 0 ? ({ "--iwr-keybar-kb-offset": `${bottomOffset}px` } as React.CSSProperties) : undefined;
  const tapBtn = ([label, code]: readonly [string, string]) => (
    <button key={code} type="button" className="iwr-keybtn" {...NO_BLUR} onClick={() => tapKey(code)}>{label}</button>
  );

  return (
    <>
      <textarea
        ref={inputRef} data-testid="viewer-soft-input" data-iwr-softkb="" className="iwr-soft-input" rows={1} defaultValue={SENTINEL}
        autoCapitalize="off" autoComplete="off" autoCorrect="off" spellCheck={false} aria-label={t("viewer.keys.inputPlaceholder")}
        onFocus={(e) => { if (!ime.isComposing()) resetSentinel(e.currentTarget); }}
        onKeyDown={onKeyDown}
        onBlur={(e) => {
          ime.resetIme(e.currentTarget);
          releaseAllModifiers();
        }}
        onInput={onInput} onPaste={onPasteEvent}
        onKeyUp={(e) => { if (hwTrackerRef.current?.releaseFromEvent(e.nativeEvent, swapCmdCtrl)) e.preventDefault(); }}
        onCompositionStart={(e) => ime.onCompositionStart(e.currentTarget)}
        onCompositionUpdate={(e) => ime.onCompositionUpdate(e.data)}
        onCompositionEnd={(e) => ime.onCompositionEnd(e.currentTarget, e.data)}
      />
      {barPresent && (
        <div ref={barRef} className={barCls} data-testid="viewer-keybar" aria-hidden={barClosing || undefined} style={kbOffsetStyle}>
          {ime.composingPreview.trim().length > 0 && (
            <div className="iwr-keybar__ime-preview" data-testid="viewer-ime-preview" aria-live="polite">{ime.composingPreview}</div>
          )}
          <div className="iwr-keybar__scroll">
            {IMMEDIATE_KEYS.slice(0, 2).map(tapBtn)}
            {allModifiers.map(([label, code]) => {
              const active = mods.armed.includes(code);
              const isLocked = mods.locked.includes(code);
              return (
                <button key={code} type="button" className={`iwr-keybtn iwr-keybtn--mod ${active ? "iwr-keybtn--active" : ""} ${isLocked ? "iwr-keybtn--locked" : ""}`} aria-pressed={active} data-locked={isLocked ? "true" : undefined} {...NO_BLUR} onClick={() => toggleModifier(code)}>{label}</button>
              );
            })}
            <span className="iwr-keybar__sep" aria-hidden="true" />
            {MACRO_CHORDS.map(([id, labelKey, code]) => (
              <button
                key={id}
                type="button"
                data-chord={id}
                className="iwr-keybtn iwr-keybtn--chord"
                {...NO_BLUR}
                onClick={() => {
                  if (id === "Paste" && onPasteRef.current) {
                    onPasteRef.current(() => triggerChord(code), { explicitLocal: true });
                    return;
                  }
                  if (id === "Copy") {
                    onCopyRef.current?.();
                  }
                  triggerChord(code);
                }}
              >
                {t(labelKey)}
              </button>
            ))}
            <span className="iwr-keybar__sep" aria-hidden="true" />
            {IMMEDIATE_KEYS.slice(2).map(tapBtn)}
          </div>
          {needsManualFocusTap && (
            <button
              type="button"
              data-testid="viewer-keybar-focus-tap"
              className="iwr-keybtn iwr-keybtn--chord iwr-keybtn--focus-chip"
              onClick={() => {
                inputRef.current?.focus({ preventScroll: true });
                onManualFocusTap?.();
              }}
            >
              {t("viewer.keys.tapToType")}
            </button>
          )}
          {onToggleStageLift && (
            <button type="button" data-testid="viewer-keybar-lift" className={`iwr-keybtn iwr-keybtn--lift ${stageLifted ? "iwr-keybtn--active" : ""}`} aria-pressed={stageLifted} aria-label={t(stageLifted ? "viewer.keys.resetView" : "viewer.keys.liftView")} title={t(stageLifted ? "viewer.keys.resetView" : "viewer.keys.liftView")} {...NO_BLUR} onClick={onToggleStageLift}>
              {stageLifted ? <ArrowDown size={13} aria-hidden="true" /> : <ArrowUp size={13} aria-hidden="true" />}
              <span>{t(stageLifted ? "viewer.keys.resetShort" : "viewer.keys.liftShort")}</span>
            </button>
          )}
          <button type="button" className="iwr-keybtn iwr-keybtn--hide" onClick={handleClose}>{t("viewer.keys.hide")}</button>
        </div>
      )}
    </>
  );
}
