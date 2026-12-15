import { useEffect } from "react";

export type EditMenuActionName = "undo" | "redo" | "cut" | "copy" | "paste" | "selectAll";

export type LocalEditableTarget =
  | { kind: "textControl"; el: HTMLInputElement | HTMLTextAreaElement }
  | { kind: "xterm"; el: HTMLTextAreaElement }
  | { kind: "contentEditable"; el: HTMLElement };

type NativeEditBridge = {
  invoke?: (method: string, params?: Record<string, unknown>) => Promise<unknown>;
};

const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

export function isMacOsPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  return /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || "");
}

function getNativeBridge(): NativeEditBridge | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { __IWR_NATIVE__?: NativeEditBridge }).__IWR_NATIVE__;
}

/**
 * Resolves a local editable DOM target for macOS editing shortcuts while excluding
 * remote-desktop key capture sinks (`data-iwr-keysink`) and mobile soft-keyboard IME slots.
 */
export function resolveLocalEditableTarget(target: EventTarget | null): LocalEditableTarget | null {
  const el =
    target instanceof HTMLElement
      ? target
      : typeof document !== "undefined" && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;
  if (!el) return null;

  if (
    el.hasAttribute("data-iwr-keysink") ||
    el.classList.contains("iwr-keysink") ||
    el.hasAttribute("data-iwr-softkb") ||
    el.hasAttribute("data-iwr-softkb-input")
  ) {
    return null;
  }

  if (el instanceof HTMLTextAreaElement) {
    if (el.disabled) return null;
    if (el.classList.contains("xterm-helper-textarea")) {
      return { kind: "xterm", el };
    }
    return { kind: "textControl", el };
  }

  if (el instanceof HTMLInputElement) {
    if (el.disabled) return null;
    const inputType = (el.type || "text").toLowerCase();
    if (NON_TEXT_INPUT_TYPES.has(inputType)) return null;
    return { kind: "textControl", el };
  }

  if (el.isContentEditable) {
    return { kind: "contentEditable", el };
  }

  return null;
}

function selectAllContentEditable(el: HTMLElement, native: NativeEditBridge | undefined): void {
  if (typeof native?.invoke === "function") {
    void native.invoke("perform_edit_action", { action: "selectAll" }).catch(() => {});
    return;
  }
  if (typeof document === "undefined" || typeof window === "undefined") return;
  const sel = window.getSelection();
  if (!sel) return;
  const range = document.createRange();
  range.selectNodeContents(el);
  sel.removeAllRanges();
  sel.addRange(range);
}

/**
 * Handles macOS `Cmd+A/C/V/X/Z/Shift+Z` shortcuts inside local editable controls,
 * compensating for `wry`'s `WKWebView::performKeyEquivalent:` suppressing `NSApp.mainMenu`.
 */
export function handleMacosEditKeyDown(e: KeyboardEvent): boolean {
  if (!isMacOsPlatform()) return false;
  if (e.defaultPrevented) return false;
  if (!e.metaKey || e.ctrlKey || e.altKey || e.isComposing || e.keyCode === 229) return false;

  const resolved = resolveLocalEditableTarget(e.target);
  if (!resolved) return false;

  const code = e.code;
  const key = typeof e.key === "string" ? e.key.toLowerCase() : "";
  const native = getNativeBridge();

  if (!e.shiftKey && (code === "KeyA" || key === "a")) {
    if (resolved.kind === "textControl") {
      e.preventDefault();
      resolved.el.select();
      try {
        resolved.el.setSelectionRange(0, resolved.el.value.length);
      } catch {
        // Certain input types disallow setSelectionRange in some DOM engines
      }
      return true;
    }
    if (resolved.kind === "contentEditable") {
      e.preventDefault();
      selectAllContentEditable(resolved.el, native);
      return true;
    }
    return false;
  }

  if (resolved.kind === "xterm" && !e.shiftKey && (code === "KeyC" || key === "c")) {
    const customCopy = (resolved.el as HTMLTextAreaElement & { __iwrXtermCopy?: () => boolean }).__iwrXtermCopy;
    if (typeof customCopy === "function") {
      if (customCopy()) {
        e.preventDefault();
        return true;
      }
      return false;
    }
  }

  if (typeof native?.invoke !== "function") {
    return false;
  }

  let action: EditMenuActionName | null = null;
  if (!e.shiftKey && (code === "KeyC" || key === "c")) {
    action = "copy";
  } else if (!e.shiftKey && (code === "KeyV" || key === "v")) {
    action = "paste";
  } else if (resolved.kind !== "xterm") {
    if (!e.shiftKey && (code === "KeyX" || key === "x")) {
      action = "cut";
    } else if (!e.shiftKey && (code === "KeyZ" || key === "z")) {
      action = "undo";
    } else if (e.shiftKey && (code === "KeyZ" || key === "z")) {
      action = "redo";
    }
  }

  if (!action) return false;

  e.preventDefault();
  void native.invoke("perform_edit_action", { action }).catch(() => {});
  return true;
}

export function useMacosEditShortcuts(): void {
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      handleMacosEditKeyDown(e);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, []);
}
