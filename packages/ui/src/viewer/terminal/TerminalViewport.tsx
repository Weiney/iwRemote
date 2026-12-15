import { forwardRef, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState } from "react";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import "./terminal-fonts.css";
import {
  applyTextareaSuppression,
  captureTapOrigin,
  isStationaryTap,
  TerminalFallbackView,
  type TapOrigin,
  type TerminalFallbackHandle,
} from "./TerminalFallbackView";
import { attachXtermImeInputFallback } from "./xtermImeFix";

const DARK_TERMINAL_THEME = {
  background: "#0f141c",
  foreground: "#e6edf3",
  cursor: "#34d399",
  cursorAccent: "#0f141c",
  selectionBackground: "rgba(52, 211, 153, 0.28)",
  selectionForeground: "#ffffff",
  black: "#1f2937",
  red: "#f87171",
  green: "#34d399",
  yellow: "#fbbf24",
  blue: "#60a5fa",
  magenta: "#c084fc",
  cyan: "#22d3ee",
  white: "#e6edf3",
  brightBlack: "#64748b",
  brightRed: "#fca5a5",
  brightGreen: "#6ee7b7",
  brightYellow: "#fde68a",
  brightBlue: "#93c5fd",
  brightMagenta: "#d8b4fe",
  brightCyan: "#67e8f9",
  brightWhite: "#ffffff",
} as const;

function isJsdomEnvironment(): boolean {
  return typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent);
}

export const TERMINAL_FONT_FAMILY =
  'ui-monospace, "JetBrains Mono", "SF Mono", "Cascadia Mono", Menlo, Consolas, "Liberation Mono", "Symbols Nerd Font Mono", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", monospace';

export type TerminalViewportHandle = TerminalFallbackHandle;

type XtermHelperTextarea = HTMLTextAreaElement & { __iwrXtermCopy?: () => boolean };

export interface TerminalViewportProps {
  readonly tabId: string;
  readonly active: boolean;
  readonly isMobile: boolean;
  readonly kbOffset: number;
  readonly inputLabel: string;
  readonly initialChunks: readonly Uint8Array[];
  readonly initialFallbackText: string;
  readonly keyboardDismissed?: boolean;
  readonly onInput: (data: string) => void;
  readonly onResize: (cols: number, rows: number) => void;
  readonly onRequestKeyboard?: () => void;
  readonly onCopyText?: (text: string) => void;
  readonly onPasteRequest?: () => void;
  readonly onSelectionChange?: (hasSelection: boolean) => void;
}

export const TerminalViewport = forwardRef<TerminalViewportHandle, TerminalViewportProps>(
  function TerminalViewport(
    {
      tabId,
      active,
      isMobile,
      kbOffset,
      inputLabel,
      initialChunks,
      initialFallbackText,
      keyboardDismissed = false,
      onInput,
      onResize,
      onRequestKeyboard,
      onCopyText,
      onPasteRequest,
      onSelectionChange,
    },
    ref,
  ) {
    const [useFallback, setUseFallback] = useState<boolean>(isJsdomEnvironment);
    const hostRef = useRef<HTMLDivElement | null>(null);
    const fallbackRef = useRef<TerminalFallbackHandle | null>(null);
    const termRef = useRef<Terminal | null>(null);
    const fitRef = useRef<FitAddon | null>(null);
    const dimsRef = useRef<{ cols: number; rows: number }>({ cols: 80, rows: 24 });
    const onInputRef = useRef(onInput);
    onInputRef.current = onInput;
    const onResizeRef = useRef(onResize);
    onResizeRef.current = onResize;
    const onCopyTextRef = useRef(onCopyText);
    onCopyTextRef.current = onCopyText;
    const onPasteRequestRef = useRef(onPasteRequest);
    onPasteRequestRef.current = onPasteRequest;
    const onSelectionChangeRef = useRef(onSelectionChange);
    onSelectionChangeRef.current = onSelectionChange;
    const initialChunksRef = useRef(initialChunks);
    const initialFallbackTextRef = useRef(initialFallbackText);
    initialFallbackTextRef.current = initialFallbackText;
    const tapOriginRef = useRef<TapOrigin | null>(null);
    const activeRef = useRef(active);
    activeRef.current = active;

    const suppressedProp = Boolean(isMobile && keyboardDismissed);
    const keyboardSuppressedRef = useRef<boolean>(suppressedProp);
    const prevSuppressedPropRef = useRef<boolean>(suppressedProp);
    if (prevSuppressedPropRef.current !== suppressedProp) {
      prevSuppressedPropRef.current = suppressedProp;
      keyboardSuppressedRef.current = suppressedProp;
    }

    const runXtermFit = () => {
      if (!activeRef.current) return;
      const fitAddon = fitRef.current;
      const host = hostRef.current;
      if (!fitAddon || !host || host.clientWidth <= 0 || host.clientHeight <= 0) return;
      try {
        fitAddon.fit();
      } catch {
        // Ignore transient zero-layout fit errors while animating
      }
    };

    useLayoutEffect(() => {
      if (useFallback) return;
      const helper = hostRef.current?.querySelector<HTMLTextAreaElement>(".xterm-helper-textarea") ?? null;
      applyTextareaSuppression(helper, keyboardSuppressedRef.current);
    }, [active, isMobile, keyboardDismissed, useFallback]);

    useImperativeHandle(ref, () => ({
      write(data: Uint8Array | string) {
        if (useFallback) fallbackRef.current?.write(data);
        else termRef.current?.write(data);
      },
      clear() {
        if (useFallback) fallbackRef.current?.clear();
        else termRef.current?.clear();
      },
      fit() {
        if (useFallback) fallbackRef.current?.fit();
        else runXtermFit();
      },
      focus() {
        if (keyboardSuppressedRef.current) return;
        if (useFallback) fallbackRef.current?.focus();
        else termRef.current?.focus();
      },
      blur() {
        if (useFallback) {
          fallbackRef.current?.blur();
        } else {
          termRef.current?.blur();
          const helper = hostRef.current?.querySelector<HTMLElement>(".xterm-helper-textarea") ?? null;
          helper?.blur();
        }
      },
      setKeyboardSuppressed(suppressed: boolean) {
        keyboardSuppressedRef.current = suppressed;
        if (useFallback) {
          fallbackRef.current?.setKeyboardSuppressed(suppressed);
        } else {
          const helper = hostRef.current?.querySelector<HTMLTextAreaElement>(".xterm-helper-textarea") ?? null;
          applyTextareaSuppression(helper, suppressed);
        }
      },
      getSelectedText() {
        if (useFallback) return fallbackRef.current?.getSelectedText() ?? "";
        return termRef.current?.getSelection() ?? "";
      },
      getBufferText() {
        if (useFallback) return fallbackRef.current?.getBufferText() ?? initialFallbackTextRef.current.trimEnd();
        const term = termRef.current;
        if (!term) return initialFallbackTextRef.current.trimEnd();
        const buf = term.buffer.active;
        const maxRow = Math.min(buf.length - 1, buf.baseY + term.rows - 1);
        const lines: string[] = [];
        for (let i = 0; i <= maxRow; i += 1) {
          const line = buf.getLine(i);
          const text = line ? line.translateToString(true) : "";
          if (i > 0 && line?.isWrapped && lines.length > 0) {
            lines[lines.length - 1] += text;
          } else {
            lines.push(text);
          }
        }
        while (lines.length > 0 && lines[lines.length - 1] === "") {
          lines.pop();
        }
        return lines.join("\n");
      },
      getDimensions() {
        if (useFallback && fallbackRef.current) return fallbackRef.current.getDimensions();
        if (termRef.current) return { cols: termRef.current.cols, rows: termRef.current.rows };
        return dimsRef.current;
      },
    }));

    useEffect(() => {
      if (useFallback) return;
      const host = hostRef.current;
      if (!host) return;

      let disposed = false;
      let term: Terminal;
      let fitAddon: FitAddon;
      try {
        term = new Terminal({
          cursorBlink: true,
          fontSize: isMobile ? 13 : 13.5,
          lineHeight: 1.24,
          fontFamily: TERMINAL_FONT_FAMILY,
          scrollback: 5000,
          theme: DARK_TERMINAL_THEME,
        });
        fitAddon = new FitAddon();
        term.loadAddon(fitAddon);
        term.open(host);
      } catch {
        setUseFallback(true);
        return;
      }

      termRef.current = term;
      fitRef.current = fitAddon;
      for (const chunk of initialChunksRef.current) {
        term.write(chunk);
      }

      const helperTextarea = host.querySelector<XtermHelperTextarea>(".xterm-helper-textarea");
      const imeFallback = helperTextarea
        ? attachXtermImeInputFallback(helperTextarea, (recovered) => {
            onInputRef.current(recovered);
          })
        : null;
      if (helperTextarea) {
        applyTextareaSuppression(helperTextarea, keyboardSuppressedRef.current);
        helperTextarea.__iwrXtermCopy = () => {
          const sel = term.getSelection();
          if (!sel) return false;
          onCopyTextRef.current?.(sel);
          return true;
        };
      }

      term.attachCustomKeyEventHandler((ev) => {
        if (ev.type !== "keydown" || ev.isComposing) return true;
        const keyLower = typeof ev.key === "string" ? ev.key.toLowerCase() : "";
        const isKeyC = ev.code === "KeyC" || keyLower === "c";
        const isKeyV = ev.code === "KeyV" || keyLower === "v";

        if (ev.metaKey && !ev.ctrlKey && !ev.altKey && !ev.shiftKey && isKeyC) {
          if (term.hasSelection()) {
            onCopyTextRef.current?.(term.getSelection());
            ev.preventDefault();
            return false;
          }
          return true;
        }
        if (ev.ctrlKey && ev.shiftKey && !ev.metaKey && !ev.altKey && isKeyC) {
          if (term.hasSelection()) {
            onCopyTextRef.current?.(term.getSelection());
            ev.preventDefault();
            return false;
          }
          return true;
        }
        if (ev.ctrlKey && !ev.shiftKey && !ev.metaKey && !ev.altKey && isKeyC) {
          if (term.hasSelection()) {
            onCopyTextRef.current?.(term.getSelection());
            term.clearSelection();
            ev.preventDefault();
            return false;
          }
          return true;
        }
        if (ev.ctrlKey && ev.shiftKey && !ev.metaKey && !ev.altKey && isKeyV) {
          onPasteRequestRef.current?.();
          ev.preventDefault();
          return false;
        }
        return true;
      });

      const dataSub = term.onData((d) => {
        imeFallback?.notifyDataEmitted();
        onInputRef.current(d);
      });
      const selSub = term.onSelectionChange(() =>
        onSelectionChangeRef.current?.(term.hasSelection()),
      );
      const resizeSub = term.onResize(({ cols, rows }) => {
        dimsRef.current = { cols, rows };
        onResizeRef.current(cols, rows);
      });

      runXtermFit();

      const fontSet = typeof document !== "undefined" ? document.fonts : undefined;
      if (fontSet && typeof fontSet.load === "function") {
        void fontSet
          .load(`${isMobile ? 13 : 13.5}px "Symbols Nerd Font Mono"`, "\ue0a0\ue0b0\uf115")
          .then(() => {
            if (disposed) return;
            term.clearTextureAtlas?.();
            if (term.rows > 0) {
              term.refresh(0, term.rows - 1);
            }
            runXtermFit();
          })
          .catch(() => {
            /* ignore font load errors in headless environments */
          });
      }

      let ro: ResizeObserver | null = null;
      if (typeof ResizeObserver !== "undefined") {
        ro = new ResizeObserver(runXtermFit);
        ro.observe(host);
      }

      return () => {
        disposed = true;
        ro?.disconnect();
        imeFallback?.dispose();
        dataSub.dispose();
        selSub.dispose();
        resizeSub.dispose();
        if (helperTextarea) {
          delete helperTextarea.__iwrXtermCopy;
        }
        term.dispose();
        termRef.current = null;
        fitRef.current = null;
      };
    }, [isMobile, useFallback]);

    // Effect A: fit xterm on activation / kbOffset changes without triggering soft keyboard refocus
    useEffect(() => {
      if (!active || useFallback) return;
      runXtermFit();
    }, [active, kbOffset, useFallback]);

    // Effect B: auto-focus only on tab activation when keyboard is not suppressed
    useEffect(() => {
      if (!active || useFallback) return;
      if (!keyboardSuppressedRef.current) {
        termRef.current?.focus();
      }
    }, [active, useFallback]);

    if (useFallback) {
      return (
        <TerminalFallbackView
          ref={fallbackRef}
          tabId={tabId}
          active={active}
          isMobile={isMobile}
          kbOffset={kbOffset}
          inputLabel={inputLabel}
          initialText={initialFallbackText}
          keyboardDismissed={keyboardDismissed}
          onInput={onInput}
          onResize={onResize}
          onRequestKeyboard={onRequestKeyboard}
        />
      );
    }

    const handleHostPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
      tapOriginRef.current = captureTapOrigin(e);
    };

    const handleHostPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
      const origin = tapOriginRef.current;
      tapOriginRef.current = null;
      if (!keyboardDismissed) return;
      if (isStationaryTap(origin, e)) {
        onRequestKeyboard?.();
      } else {
        termRef.current?.blur();
        hostRef.current?.querySelector<HTMLElement>(".xterm-helper-textarea")?.blur();
      }
    };

    return (
      <div
        ref={hostRef}
        className="iwr-term-xterm-host"
        data-testid={active ? "terminal-xterm-host" : `terminal-xterm-host-${tabId}`}
        hidden={!active}
        onPointerDown={handleHostPointerDown}
        onPointerUp={handleHostPointerUp}
      />
    );
  },
);
