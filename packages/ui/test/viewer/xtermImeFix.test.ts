import { afterEach, describe, expect, it, vi } from "vitest";
import { attachXtermImeInputFallback } from "../../src/viewer/terminal/xtermImeFix";

function createTextareaHarness() {
  const textarea = document.createElement("textarea");
  document.body.appendChild(textarea);
  const recovered: string[] = [];
  const fallback = attachXtermImeInputFallback(textarea, (data) => recovered.push(data));
  return {
    textarea,
    recovered,
    fallback,
    cleanup() {
      fallback.dispose();
      textarea.remove();
    },
  };
}

function fireInsertText(textarea: HTMLTextAreaElement, data: string): void {
  textarea.dispatchEvent(
    new InputEvent("beforeinput", { inputType: "insertText", data, composed: true, isComposing: false, bubbles: true }),
  );
  textarea.dispatchEvent(
    new InputEvent("input", { inputType: "insertText", data, composed: true, isComposing: false, bubbles: true }),
  );
}

afterEach(() => {
  vi.useRealTimers();
});

describe("attachXtermImeInputFallback", () => {
  it("recovers iOS WebKit Chinese IME U+00A0 / ASCII space swallowed by xterm", () => {
    vi.useFakeTimers();
    const h = createTextareaHarness();
    try {
      h.textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "\u00a0", keyCode: 0, bubbles: true }));
      fireInsertText(h.textarea, "\u00a0");
      vi.runAllTimers();
      expect(h.recovered).toEqual([" "]);

      h.textarea.dispatchEvent(new KeyboardEvent("keyup", { key: "\u00a0", keyCode: 0, bubbles: true }));
      h.textarea.dispatchEvent(new KeyboardEvent("keydown", { key: " ", keyCode: 32, bubbles: true }));
      fireInsertText(h.textarea, " ");
      vi.runAllTimers();
      expect(h.recovered).toEqual([" ", " "]);
    } finally {
      h.cleanup();
    }
  });

  it("recovers consecutive virtual-keyboard beforeinput + input spaces without keydown or keyup", () => {
    vi.useFakeTimers();
    const h = createTextareaHarness();
    try {
      fireInsertText(h.textarea, " ");
      fireInsertText(h.textarea, "\u00a0");
      vi.runAllTimers();
      expect(h.recovered).toEqual([" ", " "]);
    } finally {
      h.cleanup();
    }
  });

  it("emits zero duplicates when English keypress notifies data emitted", () => {
    vi.useFakeTimers();
    const h = createTextareaHarness();
    try {
      h.textarea.dispatchEvent(new KeyboardEvent("keydown", { key: " ", keyCode: 32, bubbles: true }));
      h.textarea.dispatchEvent(new KeyboardEvent("keypress", { key: " ", keyCode: 32, bubbles: true }));
      h.fallback.notifyDataEmitted();
      fireInsertText(h.textarea, " ");
      vi.runAllTimers();
      expect(h.recovered).toEqual([]);
    } finally {
      h.cleanup();
    }
  });

  it("emits zero duplicates when keyCode 229 keydown macrotask calls notifyDataEmitted before input timer", () => {
    vi.useFakeTimers();
    const h = createTextareaHarness();
    try {
      h.textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Process", keyCode: 229, bubbles: true }));
      // Simulates xterm CompositionHelper._handleAnyTextareaChanges scheduled on keydown
      window.setTimeout(() => h.fallback.notifyDataEmitted(), 0);
      fireInsertText(h.textarea, " ");
      vi.runAllTimers();
      expect(h.recovered).toEqual([]);
    } finally {
      h.cleanup();
    }
  });

  it("emits zero events during Chinese Pinyin composition and clears stale textarea value after compositionend", () => {
    vi.useFakeTimers();
    const h = createTextareaHarness();
    try {
      h.textarea.dispatchEvent(new CompositionEvent("compositionstart", { data: "", bubbles: true }));
      h.textarea.value = "你好";
      h.textarea.dispatchEvent(
        new InputEvent("input", { inputType: "insertCompositionText", data: "你好", isComposing: true, bubbles: true }),
      );
      h.textarea.dispatchEvent(new CompositionEvent("compositionend", { data: "你好", bubbles: true }));
      vi.runAllTimers();
      expect(h.recovered).toEqual([]);
      expect(h.textarea.value).toBe("");
    } finally {
      h.cleanup();
    }
  });

  it("recovers UIInputViewController-style input with empty/null data & inputType from textarea.value and clears it", () => {
    vi.useFakeTimers();
    const h = createTextareaHarness();
    try {
      h.textarea.value = "\u00A0";
      h.textarea.dispatchEvent(
        new InputEvent("beforeinput", { inputType: "", data: null, composed: true, isComposing: false, bubbles: true }),
      );
      h.textarea.dispatchEvent(
        new InputEvent("input", { inputType: "", data: null, composed: true, isComposing: false, bubbles: true }),
      );
      vi.runAllTimers();
      expect(h.recovered).toEqual([" "]);
      expect(h.textarea.value).toBe("");
    } finally {
      h.cleanup();
    }
  });

  it("preserves textarea.value for pre-registered bubble compositionend (xterm) before clearing", () => {
    vi.useFakeTimers();
    const textarea = document.createElement("textarea");
    document.body.appendChild(textarea);
    const xtermObserved: string[] = [];
    // Registered BEFORE attachXtermImeInputFallback, mirroring term.open(host) bubble listener
    const xtermCompositionEnd = () => {
      window.setTimeout(() => {
        xtermObserved.push(textarea.value);
      }, 0);
    };
    textarea.addEventListener("compositionend", xtermCompositionEnd, false);

    const recovered: string[] = [];
    const fallback = attachXtermImeInputFallback(textarea, (data) => recovered.push(data));
    try {
      textarea.dispatchEvent(new CompositionEvent("compositionstart", { data: "", bubbles: true }));
      textarea.value = "你好";
      textarea.dispatchEvent(
        new InputEvent("input", { inputType: "insertCompositionText", data: "你好", isComposing: true, bubbles: true }),
      );
      textarea.dispatchEvent(new CompositionEvent("compositionend", { data: "你好", bubbles: true }));
      vi.runAllTimers();
      expect(xtermObserved).toEqual(["你好"]);
      expect(textarea.value).toBe("");
      expect(recovered).toEqual([]);
    } finally {
      fallback.dispose();
      textarea.removeEventListener("compositionend", xtermCompositionEnd, false);
      textarea.remove();
    }
  });
});
