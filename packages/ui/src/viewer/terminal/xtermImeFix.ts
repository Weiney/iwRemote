import { normalizeImeSpaces } from "../softKeyboardIme";

export interface XtermImeInputFallback {
  readonly notifyDataEmitted: () => void;
  readonly dispose: () => void;
}

const ALLOWED_INPUT_TYPES = new Set(["insertText", "insertReplacementText", ""]);

function readInputFields(ev: Event): {
  readonly inputType: string;
  readonly data: string;
  readonly isComposing: boolean;
} {
  const inputType =
    "inputType" in ev && typeof ev.inputType === "string" ? ev.inputType : "";
  const data = "data" in ev && typeof ev.data === "string" ? ev.data : "";
  const isComposing =
    "isComposing" in ev && typeof ev.isComposing === "boolean" ? ev.isComposing : false;
  return { inputType, data, isComposing };
}

export function attachXtermImeInputFallback(
  textarea: HTMLTextAreaElement,
  onRecoveredInput: (data: string) => void,
): XtermImeInputFallback {
  // Attach capture listeners on parentElement so stroke tracking runs BEFORE xterm's capture listeners on textarea.
  const captureRoot: EventTarget = textarea.parentElement ?? textarea;
  let disposed = false;
  let composing = false;
  let currentStrokeId = 0;
  let inStroke = false;
  let lastKeyCode = 0;
  let lastEmittedStrokeId = 0;
  const pendingTimers = new Set<number>();

  const scheduleTimer = (fn: () => void) => {
    const timerId = window.setTimeout(() => {
      pendingTimers.delete(timerId);
      fn();
    }, 0);
    pendingTimers.add(timerId);
  };

  const onCompositionStart = (ev: Event) => {
    if (ev.target !== textarea) return;
    composing = true;
  };

  const onCompositionEnd = () => {
    composing = false;
    lastEmittedStrokeId = currentStrokeId;
    scheduleTimer(() => {
      if (!disposed && !composing) {
        textarea.value = "";
      }
    });
  };

  const onKeyDown = (ev: Event) => {
    if (ev.target !== textarea || !(ev instanceof KeyboardEvent)) return;
    if (!composing && !ev.isComposing) {
      currentStrokeId += 1;
      inStroke = true;
      lastKeyCode = ev.keyCode;
    }
  };

  const onBeforeInput = (ev: Event) => {
    if (ev.target !== textarea) return;
    const { isComposing } = readInputFields(ev);
    if (!composing && !isComposing && !inStroke) {
      currentStrokeId += 1;
      inStroke = true;
      lastKeyCode = 0;
    }
  };

  const onKeyUp = (ev: Event) => {
    if (ev.target !== textarea) return;
    inStroke = false;
    lastKeyCode = 0;
  };

  const onInput = (ev: Event) => {
    const strokeId = currentStrokeId;
    const strokeKeyCode = lastKeyCode;
    inStroke = false;
    lastKeyCode = 0;
    const { inputType, data: evData, isComposing } = readInputFields(ev);
    if (composing || isComposing || !ALLOWED_INPUT_TYPES.has(inputType)) return;
    if (lastEmittedStrokeId === strokeId) return;
    const rawData = evData.length > 0 ? evData : textarea.value;
    if (rawData.length === 0) return;
    const normalized = normalizeImeSpaces(rawData);
    if (normalized.length === 0) return;

    const deliver = () => {
      if (disposed) return;
      if (lastEmittedStrokeId !== strokeId) {
        onRecoveredInput(normalized);
      }
      if (!composing) textarea.value = "";
    };

    if (strokeKeyCode === 229) {
      scheduleTimer(deliver);
    } else {
      deliver();
    }
  };

  captureRoot.addEventListener("compositionstart", onCompositionStart, true);
  textarea.addEventListener("compositionend", onCompositionEnd, false);
  captureRoot.addEventListener("keydown", onKeyDown, true);
  captureRoot.addEventListener("beforeinput", onBeforeInput, true);
  captureRoot.addEventListener("keyup", onKeyUp, true);
  textarea.addEventListener("input", onInput);

  return {
    notifyDataEmitted() {
      lastEmittedStrokeId = currentStrokeId;
    },
    dispose() {
      disposed = true;
      for (const timerId of pendingTimers) {
        window.clearTimeout(timerId);
      }
      pendingTimers.clear();
      captureRoot.removeEventListener("compositionstart", onCompositionStart, true);
      textarea.removeEventListener("compositionend", onCompositionEnd, false);
      captureRoot.removeEventListener("keydown", onKeyDown, true);
      captureRoot.removeEventListener("beforeinput", onBeforeInput, true);
      captureRoot.removeEventListener("keyup", onKeyUp, true);
      textarea.removeEventListener("input", onInput);
    },
  };
}
