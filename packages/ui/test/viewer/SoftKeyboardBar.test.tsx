import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { InputEvent, ViewerParams } from "@iwr/protocol";
import { SoftKeyboardBar } from "../../src/viewer/SoftKeyboardBar";
import { SENTINEL } from "../../src/viewer/softKeyboardIme";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { LanguageContext } from "../../src/shared/i18n";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";

async function flushMicroAndMacroTasks(): Promise<void> {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

function renderStandaloneKeybar(opts: { isMacHost?: boolean } = {}) {
  const sent: InputEvent[] = [];
  const inputRef: { current: HTMLTextAreaElement | null } = { current: null };
  const releaseStickyRef: { current: (() => void) | null } = { current: null };
  const onClose = vi.fn();

  const view = render(
    <LanguageContext.Provider value="zh-CN">
      <div className="iwr-viewer">
        <SoftKeyboardBar
          open
          isMacHost={opts.isMacHost ?? false}
          inputRef={inputRef}
          sendInput={(evt) => sent.push(evt)}
          onClose={onClose}
          releaseStickyRef={releaseStickyRef}
        />
      </div>
    </LanguageContext.Provider>,
  );

  const softInput = screen.getByTestId("viewer-soft-input");
  const bar = screen.getByTestId("viewer-keybar");
  return { sent, inputRef, releaseStickyRef, onClose, softInput, bar, ...view };
}

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-ime",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Office-PC",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function renderConnectedMobileViewer() {
  const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(buildParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-ime" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0];
  if (!peer) throw new Error("Expected FakePeer");
  act(() => void peer.connect());
  return { adapter, peer, ...utils };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  delete (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__;
  document.documentElement.style.removeProperty("--iwr-kb-inset");
});

describe("SoftKeyboardBar Chinese IME, iOS keyboard viewport & anti-occlusion", () => {
  it("emits Chinese text once when WebKit fires compositionend before input(insertFromComposition)", async () => {
    const { sent, softInput } = renderStandaloneKeybar();
    expect(softInput.tagName).toBe("TEXTAREA");
    const ta = softInput as HTMLTextAreaElement;

    fireEvent.compositionStart(ta);
    fireEvent.compositionUpdate(ta, { data: "ni hao" });
    expect(screen.getByTestId("viewer-ime-preview")).toHaveTextContent("ni hao");

    ta.value = `${SENTINEL}ni hao`;
    act(() => {
      ta.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertCompositionText" }));
    });

    // WebKit fires compositionend with empty data BEFORE mutating value & firing insertFromComposition
    fireEvent.compositionEnd(ta, { data: "" });
    ta.value = `${SENTINEL}你好`;
    act(() => {
      ta.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertFromComposition" }));
    });

    await flushMicroAndMacroTasks();
    expect(sent).toEqual([{ t: "tx", text: "你好" }]);
    expect(ta.value).toBe(SENTINEL);
    expect(screen.queryByTestId("viewer-ime-preview")).not.toBeInTheDocument();
  });

  it("preserves remaining Pinyin syllables on partial candidate selection (nihao -> 你 + hao -> 好)", async () => {
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    fireEvent.compositionStart(ta);
    ta.value = `${SENTINEL}nihao`;
    fireEvent.compositionUpdate(ta, { data: "nihao" });

    // User taps candidate "你"; WebKit ends first segment and keeps "hao" composing
    ta.value = `${SENTINEL}你hao`;
    fireEvent.compositionEnd(ta, { data: "你" });
    expect(ta.value).toBe(`${SENTINEL}你hao`);

    fireEvent.compositionStart(ta);
    fireEvent.compositionUpdate(ta, { data: "hao" });
    expect(sent).toEqual([{ t: "tx", text: "你" }]);
    expect(ta.value).toBe(`${SENTINEL}你hao`);

    ta.value = `${SENTINEL}你好`;
    fireEvent.compositionEnd(ta, { data: "好" });
    await flushMicroAndMacroTasks();

    expect(sent).toEqual([
      { t: "tx", text: "你" },
      { t: "tx", text: "好" },
    ]);
    expect(ta.value).toBe(SENTINEL);
  });

  it("emits Chinese full-width punctuation via onInput without compositionstart", () => {
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    ta.value = `${SENTINEL}，`;
    fireEvent.input(ta);
    ta.value = `${SENTINEL}。`;
    fireEvent.input(ta);

    expect(sent).toEqual([
      { t: "tx", text: "，" },
      { t: "tx", text: "。" },
    ]);
    expect(ta.value).toBe(SENTINEL);
  });

  it("resets composing state on blur mid-composition so subsequent input is never wedged", async () => {
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    fireEvent.compositionStart(ta);
    fireEvent.compositionUpdate(ta, { data: "zhong" });
    expect(screen.getByTestId("viewer-ime-preview")).toHaveTextContent("zhong");

    fireEvent.blur(ta);
    expect(screen.queryByTestId("viewer-ime-preview")).not.toBeInTheDocument();

    fireEvent.focus(ta);
    ta.value = `${SENTINEL}ok`;
    fireEvent.input(ta);
    expect(sent).toEqual([{ t: "tx", text: "ok" }]);
  });

  it("blocks WebKit Bug 165004 duplicate Enter within 80ms after compositionend", async () => {
    let clock = 10_000;
    vi.spyOn(Date, "now").mockImplementation(() => clock);
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    fireEvent.compositionStart(ta);
    ta.value = `${SENTINEL}nihao`;
    fireEvent.compositionEnd(ta, { data: "nihao" });

    clock += 10;
    fireEvent.keyDown(ta, { key: "Enter", code: "Enter" });
    await flushMicroAndMacroTasks();
    expect(sent).toEqual([{ t: "tx", text: "nihao" }]);

    clock += 80;
    fireEvent.keyDown(ta, { key: "Enter", code: "Enter" });
    expect(sent).toEqual([
      { t: "tx", text: "nihao" },
      { t: "kd", code: "Enter" },
      { t: "ku", code: "Enter" },
    ]);
  });

  it("suppresses phantom Space confirmation right after compositionend while keeping deliberate Space later", async () => {
    let clock = 20_000;
    vi.spyOn(Date, "now").mockImplementation(() => clock);
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    fireEvent.compositionStart(ta);
    ta.value = `${SENTINEL}当前`;
    fireEvent.compositionEnd(ta, { data: "当前" });
    await flushMicroAndMacroTasks();
    expect(sent).toEqual([{ t: "tx", text: "当前" }]);

    // Within 15ms: Space confirmation dispatches keyDown + input(" ") -> suppressed
    clock += 15;
    fireEvent.keyDown(ta, { key: " ", code: "Space" });
    ta.value = `${SENTINEL} `;
    fireEvent.input(ta);
    expect(sent).toEqual([{ t: "tx", text: "当前" }]);
    expect(ta.value).toBe(SENTINEL);

    // 100ms later: intentional Space emits { t: "tx", text: " " }
    clock += 100;
    ta.value = `${SENTINEL} `;
    fireEvent.input(ta);
    expect(sent).toEqual([
      { t: "tx", text: "当前" },
      { t: "tx", text: " " },
    ]);
  });

  it("strips U+200B sentinel cleanly even when caret drifted before sentinel (中文\\u200B)", async () => {
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    fireEvent.compositionStart(ta);
    ta.value = `中文${SENTINEL}`;
    fireEvent.compositionEnd(ta, { data: "中文" });
    await flushMicroAndMacroTasks();

    expect(sent).toEqual([{ t: "tx", text: "中文" }]);
    expect(ta.value).toBe(SENTINEL);
  });

  it("strips phantom trailing space appended synchronously before setTimeout(0) finalizes compositionend", async () => {
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    fireEvent.compositionStart(ta);
    fireEvent.compositionEnd(ta, { data: "" });
    ta.value = `${SENTINEL}每次 `;
    act(() => {
      ta.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertFromComposition" }));
    });
    await flushMicroAndMacroTasks();

    expect(sent).toEqual([{ t: "tx", text: "每次" }]);
    expect(ta.value).toBe(SENTINEL);
  });

  it("tracks native iOS iwr:keyboard-frame inset, updates --iwr-kb-inset, and auto-lifts occluded stage + supports 1-tap lift toggle", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 393 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });

    const { peer, container, unmount } = await renderConnectedMobileViewer();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 393,
      bottom: 852,
      width: 393,
      height: 852,
      toJSON: () => ({}),
    });

    // Emit a portrait 786x1704 frame filling 393x852 stage
    act(() => {
      peer.emit("frame", {
        codec: "jpeg",
        seq: 1,
        width: 786,
        height: 1704,
        timestampMs: 100,
        bytes: new Uint8Array([0xff, 0xd8]),
      });
    });

    // Tap near bottom of screen (y = 767 -> ~0.9 normalized) where a chat input lives
    fireEvent.touchStart(stage, {
      touches: [{ identifier: 0, clientX: 200, clientY: 767 }],
      changedTouches: [{ identifier: 0, clientX: 200, clientY: 767 }],
    });
    fireEvent.touchEnd(stage, {
      touches: [],
      changedTouches: [{ identifier: 0, clientX: 200, clientY: 767 }],
    });

    // Open keyboard & fire native iOS keyboard frame event (368px)
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));

    const bar = await screen.findByTestId("viewer-keybar");
    const softInput = screen.getByTestId("viewer-soft-input");
    const blurSpy = vi.spyOn(softInput, "blur");

    act(() => {
      (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
        insetBottom: 368,
        visible: true,
        durationMs: 250,
      };
      window.dispatchEvent(new Event("iwr:keyboard-frame"));
    });

    expect(bar).toHaveClass("iwr-keybar--kb-open");
    expect(bar.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("368px");
    expect(document.documentElement.style.getPropertyValue("--iwr-kb-inset")).toBe("368px");

    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;
    await waitFor(() => {
      expect(canvasWrap.style.transform).toContain("translate(0px, -");
    });

    // 1-tap lift button toggles stage lift without blurring softInput
    const liftBtn = screen.getByTestId("viewer-keybar-lift");
    expect(liftBtn).toHaveAttribute("aria-pressed", "true");
    const pointerDownEv = new Event("pointerdown", { bubbles: true, cancelable: true });
    liftBtn.dispatchEvent(pointerDownEv);
    expect(pointerDownEv.defaultPrevented).toBe(true);

    fireEvent.click(liftBtn);
    expect(liftBtn).toHaveAttribute("aria-pressed", "false");
    expect(canvasWrap.style.transform).toBe("");
    expect(blurSpy).not.toHaveBeenCalled();

    fireEvent.click(liftBtn);
    expect(liftBtn).toHaveAttribute("aria-pressed", "true");
    expect(canvasWrap.style.transform).toContain("translate(0px, -");

    // Unmounting ViewerPage while native iOS keyboard is visible preserves --iwr-kb-inset
    unmount();
    expect(document.documentElement.style.getPropertyValue("--iwr-kb-inset")).toBe("368px");
  });

  it("clamps first-open auto-lift to 16:9 video contentBottom on 4:3 iPad (zero black letterbox) and re-clamps when keyboard shrinks", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1194 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 834 });

    const { peer, container } = await renderConnectedMobileViewer();
    const stage = await screen.findByTestId("viewer-stage");
    vi.spyOn(stage, "getBoundingClientRect").mockReturnValue({
      x: 0, y: 0, left: 0, top: 0, right: 1194, bottom: 834, width: 1194, height: 834, toJSON: () => ({}),
    });

    // 16:9 remote desktop (1920x1080) on 1194x834 stage => base = { x: 0, y: 81.1875, width: 1194, height: 671.625 }, contentBottom = 752.8125
    act(() => {
      peer.emit("frame", {
        codec: "jpeg",
        seq: 1,
        width: 1920,
        height: 1080,
        timestampMs: 100,
        bytes: new Uint8Array([0xff, 0xd8]),
      });
    });

    // Tap near bottom of remote video (clientY = 730 -> norm.y ~ 0.966)
    fireEvent.touchStart(stage, {
      touches: [{ identifier: 0, clientX: 600, clientY: 730 }],
      changedTouches: [{ identifier: 0, clientX: 600, clientY: 730 }],
    });
    fireEvent.touchEnd(stage, {
      touches: [],
      changedTouches: [{ identifier: 0, clientX: 600, clientY: 730 }],
    });

    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));

    const bar = await screen.findByTestId("viewer-keybar");
    const softInput = screen.getByTestId("viewer-soft-input");
    expect(softInput.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("");
    Object.defineProperty(bar, "offsetHeight", { configurable: true, value: 47 });

    // Chinese IME keyboard: insetBottom = 368 + keybar 47 = occluded 415 => visibleH = 419
    act(() => {
      (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
        insetBottom: 368,
        visible: true,
        durationMs: 250,
      };
      window.dispatchEvent(new Event("iwr:keyboard-frame"));
    });

    const canvasWrap = container.querySelector(".iwr-stage__canvas") as HTMLElement;
    const expectedMinTy = 419 - (81.1875 + 671.625); // -333.8125 (NOT -415!)
    await waitFor(() => {
      expect(canvasWrap.style.transform).toBe(`translate(0px, ${expectedMinTy}px) scale(1)`);
    });

    // Switching from Chinese IME to shorter English keyboard (368 -> 313, occluded 360 => visibleH = 474)
    // immediately re-clamps ty so zero black letterbox appears above the keybar
    act(() => {
      (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
        insetBottom: 313,
        visible: true,
        durationMs: 200,
      };
      window.dispatchEvent(new Event("iwr:keyboard-frame"));
    });

    const shrunkMinTy = 474 - (81.1875 + 671.625); // -278.8125
    await waitFor(() => {
      expect(canvasWrap.style.transform).toBe(`translate(0px, ${shrunkMinTy}px) scale(1)`);
    });
  });

  it("reads already-populated __IWR_IOS_KB_STATE__ synchronously on first open render", () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
      insetBottom: 368,
      visible: true,
    };

    const { bar, softInput } = renderStandaloneKeybar();
    expect(bar).toHaveClass("iwr-keybar--kb-open");
    expect(bar.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("368px");
    expect(softInput.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("");
  });

  it("floors fractional iOS keyboard insets (345.7 -> 345px) and ceils containerGap instead of rounding up and creating a seam", () => {
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 852 });
    (window as unknown as { __IWR_IOS_KB_STATE__?: unknown }).__IWR_IOS_KB_STATE__ = {
      insetBottom: 345.7,
      visible: true,
    };

    const { bar, container } = renderStandaloneKeybar();
    expect(bar).toHaveClass("iwr-keybar--kb-open");
    expect(bar.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("345px");
    expect(document.documentElement.style.getPropertyValue("--iwr-kb-inset")).toBe("345px");

    // Fractional container gap (852 - 851.6 = 0.4 -> ceil 1px) + fractional insetBottom (345.7 -> floor 345px) => 344px (never overestimates)
    const viewerEl = container.querySelector(".iwr-viewer") as HTMLElement;
    vi.spyOn(viewerEl, "getBoundingClientRect").mockReturnValue({
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 393,
      bottom: 851.6,
      width: 393,
      height: 851.6,
      toJSON: () => ({}),
    });
    act(() => {
      window.dispatchEvent(new Event("iwr:keyboard-frame"));
    });
    expect(bar.style.getPropertyValue("--iwr-keybar-kb-offset")).toBe("344px");
    expect(document.documentElement.style.getPropertyValue("--iwr-kb-inset")).toBe("345px");
  });

  it("releases sticky Cmd before awaiting onPaste when typing 'v', then sends paste chord only after image upload resolves", async () => {
    const sent: InputEvent[] = [];
    const inputRef: { current: HTMLTextAreaElement | null } = { current: null };
    const releaseStickyRef: { current: (() => void) | null } = { current: null };
    const events: string[] = [];

    let resolveUpload!: () => void;
    const uploadGate = new Promise<void>((resolve) => {
      resolveUpload = resolve;
    });

    render(
      <LanguageContext.Provider value="zh-CN">
        <div className="iwr-viewer">
          <SoftKeyboardBar
            open
            isMacHost
            inputRef={inputRef}
            sendInput={(evt) => {
              sent.push(evt);
              if (evt.t === "kd" || evt.t === "ku") events.push(`${evt.t}:${evt.code}`);
            }}
            onClose={vi.fn()}
            releaseStickyRef={releaseStickyRef}
            onPaste={(triggerChord, opts) => {
              events.push(`paste:start:explicit=${String(opts?.explicitLocal ?? false)}`);
              void uploadGate.then(() => {
                events.push("paste:done");
                triggerChord();
              });
            }}
          />
        </div>
      </LanguageContext.Provider>,
    );

    const bar = screen.getByTestId("viewer-keybar");
    const softInput = screen.getByTestId("viewer-soft-input") as HTMLTextAreaElement;
    const cmdBtn = within(bar).getByRole("button", { name: "Cmd" });

    // 1. Arm sticky Cmd
    fireEvent.click(cmdBtn);
    expect(cmdBtn).toHaveAttribute("aria-pressed", "true");
    expect(events).toEqual(["kd:MetaLeft"]);

    // 2. Type 'v' on soft keyboard -> must release MetaLeft immediately and start paste before sending KeyV chord
    softInput.value = `${SENTINEL}v`;
    fireEvent.input(softInput);

    expect(cmdBtn).toHaveAttribute("aria-pressed", "false");
    expect(events).toEqual([
      "kd:MetaLeft",
      "ku:MetaLeft",
      "paste:start:explicit=false",
    ]);

    // 3. Once image upload resolves, triggerChord sends kd MetaLeft -> kd KeyV -> ku KeyV -> ku MetaLeft
    await act(async () => {
      resolveUpload();
      await uploadGate;
    });

    expect(events).toEqual([
      "kd:MetaLeft",
      "ku:MetaLeft",
      "paste:start:explicit=false",
      "paste:done",
      "kd:MetaLeft",
      "kd:KeyV",
      "ku:KeyV",
      "ku:MetaLeft",
    ]);
    expect(sent).toEqual([
      { t: "kd", code: "MetaLeft" },
      { t: "ku", code: "MetaLeft" },
      { t: "kd", code: "MetaLeft" },
      { t: "kd", code: "KeyV" },
      { t: "ku", code: "KeyV" },
      { t: "ku", code: "MetaLeft" },
    ]);
  });

  it("handles DOM paste event with image file via onPasteImageBlob without leaking text", () => {
    const sent: InputEvent[] = [];
    const inputRef: { current: HTMLTextAreaElement | null } = { current: null };
    const releaseStickyRef: { current: (() => void) | null } = { current: null };
    const onPasteImageBlob = vi.fn((_blob: Blob, triggerChord: () => void) => triggerChord());

    render(
      <LanguageContext.Provider value="zh-CN">
        <div className="iwr-viewer">
          <SoftKeyboardBar
            open
            isMacHost={false}
            inputRef={inputRef}
            sendInput={(evt) => sent.push(evt)}
            onClose={vi.fn()}
            releaseStickyRef={releaseStickyRef}
            onPasteImageBlob={onPasteImageBlob}
          />
        </div>
      </LanguageContext.Provider>,
    );

    const softInput = screen.getByTestId("viewer-soft-input") as HTMLTextAreaElement;
    const file = new File([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], "clip.png", { type: "image/png" });

    fireEvent.paste(softInput, {
      clipboardData: {
        items: [{ kind: "file", type: "image/png", getAsFile: () => file }],
        files: [file],
      },
    });

    expect(onPasteImageBlob).toHaveBeenCalledTimes(1);
    expect(onPasteImageBlob.mock.calls[0]?.[0]).toBe(file);
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "kd", code: "KeyV" },
      { t: "ku", code: "KeyV" },
      { t: "ku", code: "ControlLeft" },
    ]);
  });

  it("releases armed/locked modifiers and held hardware keys on textarea blur, window blur, and visibilitychange hidden", () => {
    const { sent, softInput, bar } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;
    const ctrlBtn = within(bar).getByRole("button", { name: "Ctrl" });

    // 1. Textarea blur releases armed soft modifiers
    fireEvent.click(ctrlBtn);
    expect(ctrlBtn).toHaveAttribute("aria-pressed", "true");
    expect(sent).toEqual([{ t: "kd", code: "ControlLeft" }]);
    fireEvent.blur(ta);
    expect(ctrlBtn).toHaveAttribute("aria-pressed", "false");
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "ku", code: "ControlLeft" },
    ]);

    // 2. Window blur releases locked soft modifiers and held hardware keys
    sent.length = 0;
    fireEvent.click(ctrlBtn);
    fireEvent.click(ctrlBtn);
    expect(ctrlBtn).toHaveAttribute("data-locked", "true");
    fireEvent.keyDown(ta, { key: "Shift", code: "ShiftLeft" });
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "kd", code: "ShiftLeft" },
    ]);

    act(() => {
      window.dispatchEvent(new Event("blur"));
    });
    expect(ctrlBtn).toHaveAttribute("aria-pressed", "false");
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "kd", code: "ShiftLeft" },
      { t: "ku", code: "ShiftLeft" },
      { t: "ku", code: "ControlLeft" },
    ]);

    // 3. document visibilitychange (hidden) releases armed modifiers
    sent.length = 0;
    fireEvent.click(ctrlBtn);
    expect(ctrlBtn).toHaveAttribute("aria-pressed", "true");
    const origVis = Object.getOwnPropertyDescriptor(document, "visibilityState");
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    try {
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
    } finally {
      if (origVis) Object.defineProperty(document, "visibilityState", origVis);
      else delete (document as { visibilityState?: unknown }).visibilityState;
    }
    expect(ctrlBtn).toHaveAttribute("aria-pressed", "false");
    expect(sent).toEqual([
      { t: "kd", code: "ControlLeft" },
      { t: "ku", code: "ControlLeft" },
    ]);
  });

  it("closes SoftKeyboardBar when remoteLocked transitions false -> true", async () => {
    const { peer } = await renderConnectedMobileViewer();
    fireEvent.click(within(screen.getByTestId("mobile-dock-bar")).getByRole("button", { name: "展开快捷栏" }));
    fireEvent.click(screen.getByRole("button", { name: "键盘" }));

    expect(await screen.findByTestId("viewer-keybar")).toBeInTheDocument();

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    await waitFor(() => expect(screen.queryByTestId("viewer-keybar")).not.toBeInTheDocument());
  });

  it("normalizes IME non-breaking & special spaces (U+00A0/U+2006) to ASCII 0x20 while preserving U+3000", async () => {
    const { sent, softInput } = renderStandaloneKeybar();
    const ta = softInput as HTMLTextAreaElement;

    // Direct input with mixed NBSP and U+3000
    ta.value = `${SENTINEL}ssh\u00A0dev`;
    act(() => {
      ta.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText" }));
    });
    expect(sent).toEqual([{ t: "tx", text: "ssh dev" }]);

    // Standalone U+2006 (iOS Pinyin six-per-em space)
    sent.length = 0;
    ta.value = `${SENTINEL}\u2006`;
    act(() => {
      ta.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText" }));
    });
    expect(sent).toEqual([{ t: "tx", text: " " }]);

    // Composition commit preserving U+3000 while normalizing U+00A0
    sent.length = 0;
    fireEvent.compositionStart(ta);
    ta.value = `${SENTINEL}你好\u3000ssh\u00A0dev`;
    fireEvent.compositionEnd(ta, { data: "你好\u3000ssh\u00A0dev" });
    await flushMicroAndMacroTasks();
    expect(sent).toEqual([{ t: "tx", text: "你好\u3000ssh dev" }]);
  });
});
