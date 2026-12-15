import { forwardRef, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
import { toCtrlChar } from "./quickKeys";

// eslint-disable-next-line no-control-regex
const ANSI_ESCAPE_RE = /\u001b\[[0-9;?]*[ -/]*[@-~]|\u001b\][^\u0007]*(\u0007|\u001b\\)/g;

export function stripAnsiForFallback(raw: string): string {
  return raw.replace(ANSI_ESCAPE_RE, "").replace(/\r\n/g, "\n");
}

export function estimateFallbackGrid(kbOffset: number): { readonly cols: number; readonly rows: number } {
  const vw = typeof window !== "undefined" && window.innerWidth > 0 ? window.innerWidth : 800;
  const vh = typeof window !== "undefined" && window.innerHeight > 0 ? window.innerHeight : 600;
  const usableH = Math.max(120, vh - kbOffset - 136);
  return {
    cols: Math.max(20, Math.min(240, Math.floor(vw / 9))),
    rows: Math.max(5, Math.min(120, Math.floor(usableH / 18))),
  };
}

export function applyTextareaSuppression(el: HTMLTextAreaElement | null, suppressed: boolean): void {
  if (!el) return;
  el.readOnly = suppressed;
  if (suppressed) {
    el.setAttribute("inputmode", "none");
  } else {
    el.removeAttribute("readonly");
    el.setAttribute("inputmode", "text");
  }
}

export interface TapOrigin {
  readonly x: number;
  readonly y: number;
  readonly time: number;
  readonly pointerId: number | undefined;
}

export function captureTapOrigin(e: React.PointerEvent<HTMLElement>): TapOrigin | null {
  if (e.pointerType === "mouse" && e.button !== 0) return null;
  const time = Number.isFinite(e.timeStamp) && e.timeStamp > 0 ? e.timeStamp : Date.now();
  return {
    x: typeof e.clientX === "number" ? e.clientX : 0,
    y: typeof e.clientY === "number" ? e.clientY : 0,
    time,
    pointerId: e.pointerId,
  };
}

export function isStationaryTap(
  origin: TapOrigin | null,
  e: React.PointerEvent<HTMLElement>,
): boolean {
  if (!origin || origin.pointerId !== e.pointerId) return false;
  const now = Number.isFinite(e.timeStamp) && e.timeStamp > 0 ? e.timeStamp : Date.now();
  const x = typeof e.clientX === "number" ? e.clientX : 0;
  const y = typeof e.clientY === "number" ? e.clientY : 0;
  return Math.hypot(x - origin.x, y - origin.y) < 10 && now - origin.time < 350;
}

export interface TerminalFallbackHandle {
  write(data: Uint8Array | string): void;
  clear(): void;
  fit(): void;
  focus(): void;
  blur(): void;
  setKeyboardSuppressed(suppressed: boolean): void;
  getSelectedText(): string;
  getBufferText(): string;
  getDimensions(): { readonly cols: number; readonly rows: number };
}

export interface TerminalFallbackProps {
  readonly tabId: string;
  readonly active: boolean;
  readonly isMobile?: boolean;
  readonly kbOffset: number;
  readonly inputLabel: string;
  readonly initialText: string;
  readonly keyboardDismissed?: boolean;
  readonly onInput: (data: string) => void;
  readonly onResize: (cols: number, rows: number) => void;
  readonly onRequestKeyboard?: () => void;
}

const KEY_SEQUENCES: Readonly<Record<string, string>> = {
  Enter: "\r",
  Backspace: "\x7f",
  Tab: "\t",
  ArrowUp: "\x1b[A",
  ArrowDown: "\x1b[B",
  ArrowLeft: "\x1b[D",
  ArrowRight: "\x1b[C",
  Delete: "\x1b[3~",
  Home: "\x1b[H",
  End: "\x1b[F",
};

export const TerminalFallbackView = forwardRef<TerminalFallbackHandle, TerminalFallbackProps>(
  function TerminalFallbackView(
    {
      tabId,
      active,
      isMobile = false,
      kbOffset,
      inputLabel,
      initialText,
      keyboardDismissed = false,
      onInput,
      onResize,
      onRequestKeyboard,
    },
    ref,
  ) {
    const [screenText, setScreenText] = useState<string>(initialText);
    const screenTextRef = useRef<string>(initialText);
    const screenRef = useRef<HTMLDivElement | null>(null);
    const textareaRef = useRef<HTMLTextAreaElement | null>(null);
    const decoderRef = useRef<TextDecoder>(new TextDecoder("utf-8", { fatal: false }));
    const dimsRef = useRef<{ cols: number; rows: number }>(estimateFallbackGrid(kbOffset));
    const onResizeRef = useRef(onResize);
    onResizeRef.current = onResize;
    const tapOriginRef = useRef<TapOrigin | null>(null);

    const suppressedProp = Boolean(isMobile && keyboardDismissed);
    const keyboardSuppressedRef = useRef<boolean>(suppressedProp);
    const prevSuppressedPropRef = useRef<boolean>(suppressedProp);
    if (prevSuppressedPropRef.current !== suppressedProp) {
      prevSuppressedPropRef.current = suppressedProp;
      keyboardSuppressedRef.current = suppressedProp;
    }

    const syncGrid = () => {
      const next = estimateFallbackGrid(kbOffset);
      if (next.cols !== dimsRef.current.cols || next.rows !== dimsRef.current.rows) {
        dimsRef.current = next;
        onResizeRef.current(next.cols, next.rows);
      }
    };

    useLayoutEffect(() => {
      applyTextareaSuppression(textareaRef.current, keyboardSuppressedRef.current);
    }, [active, isMobile, keyboardDismissed]);

    useImperativeHandle(ref, () => ({
      write(data: Uint8Array | string) {
        const decoded =
          typeof data === "string" ? data : decoderRef.current.decode(data, { stream: true });
        const clean = stripAnsiForFallback(decoded);
        const nextText = clean.includes("\u000c")
          ? (clean.split("\u000c").pop() ?? "")
          : (screenTextRef.current + clean).slice(-65_536);
        screenTextRef.current = nextText;
        setScreenText(nextText);
      },
      clear() {
        screenTextRef.current = "";
        setScreenText("");
      },
      fit() {
        syncGrid();
      },
      focus() {
        if (keyboardSuppressedRef.current) return;
        textareaRef.current?.focus({ preventScroll: true });
      },
      blur() {
        textareaRef.current?.blur();
      },
      setKeyboardSuppressed(suppressed: boolean) {
        keyboardSuppressedRef.current = suppressed;
        applyTextareaSuppression(textareaRef.current, suppressed);
      },
      getSelectedText() {
        if (typeof window === "undefined") return "";
        const sel = window.getSelection();
        const screenEl = screenRef.current;
        if (!sel || !screenEl || sel.rangeCount === 0 || sel.isCollapsed) return "";
        const anchor = sel.anchorNode;
        if (anchor && screenEl.contains(anchor)) {
          return sel.toString();
        }
        return "";
      },
      getBufferText() {
        return screenTextRef.current.trimEnd();
      },
      getDimensions() {
        return dimsRef.current;
      },
    }));

    // Effect A: re-fit grid on activation / kbOffset changes without stealing focus
    useEffect(() => {
      if (!active) return;
      syncGrid();
    }, [active, kbOffset]);

    // Effect B: auto-focus only on tab activation when keyboard is not suppressed
    useEffect(() => {
      if (!active) return;
      if (!keyboardSuppressedRef.current) {
        textareaRef.current?.focus({ preventScroll: true });
      }
    }, [active]);

    const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      if (e.nativeEvent.isComposing) return;
      if (e.ctrlKey && !e.metaKey && !e.altKey && e.key.length === 1) {
        const ctrlSeq = toCtrlChar(e.key);
        if (ctrlSeq !== null) {
          e.preventDefault();
          onInput(ctrlSeq);
          return;
        }
      }
      if (e.key === "Escape") {
        onInput("\x1b");
        return;
      }
      const seq = KEY_SEQUENCES[e.key];
      if (seq !== undefined) {
        e.preventDefault();
        onInput(seq);
      }
    };

    const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
      tapOriginRef.current = captureTapOrigin(e);
    };

    const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
      const origin = tapOriginRef.current;
      tapOriginRef.current = null;
      const tap = isStationaryTap(origin, e);
      if (keyboardDismissed) {
        if (tap) {
          onRequestKeyboard?.();
        }
        return;
      }
      if (tap && !keyboardSuppressedRef.current) {
        const hasDomSelection =
          typeof window !== "undefined" && Boolean(window.getSelection()?.toString());
        if (!hasDomSelection) {
          textareaRef.current?.focus({ preventScroll: true });
        }
      }
    };

    return (
      <div
        className="iwr-term-fallback"
        hidden={!active}
        onPointerDown={handlePointerDown}
        onPointerUp={handlePointerUp}
      >
        <div
          ref={screenRef}
          className="iwr-term-fallback__screen"
          data-testid={active ? "terminal-fallback-screen" : `terminal-fallback-screen-${tabId}`}
          role="log"
          aria-live="polite"
        >
          {screenText}
        </div>
        {active ? (
          <textarea
            ref={textareaRef}
            className="iwr-term-fallback__input"
            data-testid="terminal-fallback-input"
            aria-label={inputLabel}
            value=""
            rows={1}
            autoCapitalize="off"
            autoComplete="off"
            autoCorrect="off"
            spellCheck={false}
            onKeyDown={handleKeyDown}
            onChange={(e) => {
              const val = e.target.value;
              if (val) onInput(val);
            }}
          />
        ) : null}
      </div>
    );
  },
);
