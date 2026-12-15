import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { InputEvent } from "@iwr/protocol";
import { SoftKeyboardBar } from "../../src/viewer/SoftKeyboardBar";
import { SENTINEL } from "../../src/viewer/softKeyboardIme";
import { LanguageContext } from "../../src/shared/i18n";

function renderKeybar(isMacHost = false) {
  const sent: InputEvent[] = [];
  const inputRef: { current: HTMLTextAreaElement | null } = { current: null };
  const releaseStickyRef: { current: (() => void) | null } = { current: null };

  render(
    <LanguageContext.Provider value="zh-CN">
      <div className="iwr-viewer">
        <SoftKeyboardBar
          open
          isMacHost={isMacHost}
          inputRef={inputRef}
          sendInput={(evt) => sent.push(evt)}
          onClose={vi.fn()}
          releaseStickyRef={releaseStickyRef}
        />
      </div>
    </LanguageContext.Provider>,
  );

  const softInput = screen.getByTestId("viewer-soft-input");
  if (!(softInput instanceof HTMLTextAreaElement)) {
    throw new Error("Expected viewer-soft-input to be an HTMLTextAreaElement");
  }
  const bar = screen.getByTestId("viewer-keybar");
  return { sent, softInput, bar };
}

function fireSoftInput(ta: HTMLTextAreaElement, ch: string): void {
  ta.value = `${SENTINEL}${ch}`;
  act(() => {
    ta.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText" }));
  });
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("SoftKeyboardBar armed modifier chords with Space and US-ANSI punctuation", () => {
  it.each([
    { label: "ASCII space", input: " " },
    { label: "IME NBSP U+00A0", input: "\u00A0" },
    { label: "IME six-per-em space U+2006", input: "\u2006" },
  ])("emits ControlLeft+Space chord when Ctrl is armed and $label is input", ({ input }) => {
    const { sent, softInput, bar } = renderKeybar();
    const ctrlBtn = within(bar).getByRole("button", { name: "Ctrl" });

    fireEvent.click(ctrlBtn);
    fireSoftInput(softInput, input);

    expect(ctrlBtn).toHaveAttribute("aria-pressed", "false");
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "kd", code: "Space" },
      { t: "ku", code: "Space" },
      { t: "ku", code: "ControlLeft" },
    ]);
  });

  it.each([
    { isMacHost: false, modLabel: "Ctrl", modCode: "ControlLeft", key: "[", expectedCode: "BracketLeft" },
    { isMacHost: false, modLabel: "Ctrl", modCode: "ControlLeft", key: "]", expectedCode: "BracketRight" },
    { isMacHost: false, modLabel: "Ctrl", modCode: "ControlLeft", key: "\\", expectedCode: "Backslash" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: ",", expectedCode: "Comma" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: "-", expectedCode: "Minus" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: "=", expectedCode: "Equal" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: ";", expectedCode: "Semicolon" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: "'", expectedCode: "Quote" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: "`", expectedCode: "Backquote" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: ".", expectedCode: "Period" },
    { isMacHost: true, modLabel: "Cmd", modCode: "MetaLeft", key: "/", expectedCode: "Slash" },
  ])(
    "emits $modCode+$expectedCode chord and releases one-shot modifier for $modLabel+$key",
    ({ isMacHost, modLabel, modCode, key, expectedCode }) => {
      const { sent, softInput, bar } = renderKeybar(isMacHost);
      const modBtn = within(bar).getByRole("button", { name: modLabel });

      fireEvent.click(modBtn);
      fireSoftInput(softInput, key);

      expect(modBtn).toHaveAttribute("aria-pressed", "false");
      expect(sent).toEqual([
        { t: "kd", code: modCode },
        { t: "kd", code: expectedCode },
        { t: "ku", code: expectedCode },
        { t: "ku", code: modCode },
      ]);
    },
  );

  it("emits text events for unarmed Space and punctuation", () => {
    const { sent, softInput } = renderKeybar();

    fireSoftInput(softInput, " ");
    fireSoftInput(softInput, "[");

    expect(sent).toEqual([
      { t: "tx", text: " " },
      { t: "tx", text: "[" },
    ]);
  });
});
