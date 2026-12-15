import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { MAX_CLIPBOARD_IMAGE_BYTES, type ViewerParams } from "@iwr/protocol";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { LanguageContext } from "../../src/shared/i18n";
import { extractClipboardImageFile, useClipboardSync } from "../../src/viewer/useClipboardSync";
import { ViewerPage } from "../../src/viewer/ViewerPage";

function buildParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-clip",
    addr: "192.168.1.88:21120",
    expectedFingerprint: "f1e2d3c4b5a69788",
    targetName: "Mac-Studio",
    targetPlatform: "macos",
    mode: "control",
    ...patch,
  };
}

async function renderConnectedViewer(opts: {
  params?: ViewerParams;
  adapter?: MockAdapter;
  hostPatch?: Parameters<FakePeer["connect"]>[0];
} = {}) {
  const adapter = opts.adapter ?? createMockAdapter({ kind: "desktop", platform: "macos", canHost: false });
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? buildParams());
  const utils = render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId={(opts.params ?? buildParams()).sessionId} />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0]!;
  act(() => void peer.connect({ platform: opts.params?.targetPlatform ?? "macos", ...opts.hostPatch }));
  return { adapter, peer, ...utils };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Seamless 1-step image & text paste", () => {
  it("releases MetaLeft, uploads local clipboard image, and dispatches Cmd+V chord on Mac host hardware shortcut", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);
    const adapter = createMockAdapter({ kind: "desktop", platform: "macos", canHost: false });
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: pngBytes };

    let resolveUpload!: () => void;
    const uploadGate = new Promise<void>((resolve) => {
      resolveUpload = resolve;
    });

    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
    });

    const events: string[] = [];
    const sendImageSpy = vi.spyOn(peer, "sendClipboardImage").mockImplementation(async (img) => {
      events.push(`img:start:${img.bytes.byteLength}`);
      await uploadGate;
      events.push("img:done");
      peer.clipboardImagesSent.push(img);
    });
    const origSendInput = peer.sendInput.bind(peer);
    vi.spyOn(peer, "sendInput").mockImplementation((evt) => {
      if (evt.t === "kd" || evt.t === "ku") events.push(`${evt.t}:${evt.code}`);
      origSendInput(evt);
    });

    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", metaKey: true });

    await waitFor(() => expect(sendImageSpy).toHaveBeenCalledTimes(1));
    // MetaLeft must be released before upload completes, and KeyV must NOT fire yet
    expect(events).toEqual(["kd:MetaLeft", "ku:MetaLeft", `img:start:${pngBytes.byteLength}`]);

    await act(async () => {
      resolveUpload();
      await uploadGate;
    });

    await waitFor(() =>
      expect(events).toEqual([
        "kd:MetaLeft",
        "ku:MetaLeft",
        `img:start:${pngBytes.byteLength}`,
        "img:done",
        "kd:MetaLeft",
        "kd:KeyV",
        "ku:KeyV",
        "ku:MetaLeft",
      ]),
    );

    fireEvent.keyUp(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });
    // Releasing physical keys afterwards must not emit duplicate ku events
    expect(events).toHaveLength(8);
  });

  it("uploads local clipboard image and dispatches Ctrl+V chord on Windows host hardware shortcut", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 9, 8, 7]);
    const adapter = createMockAdapter({ kind: "desktop", platform: "windows", canHost: false });
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: pngBytes };

    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "windows" }),
      hostPatch: { platform: "windows" },
    });

    fireEvent.keyDown(window, { code: "ControlLeft", key: "Control", ctrlKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", ctrlKey: true });
    fireEvent.keyUp(window, { code: "KeyV", key: "v", ctrlKey: true });
    fireEvent.keyUp(window, { code: "ControlLeft", key: "Control", ctrlKey: false });

    await waitFor(() => expect(peer.clipboardImagesSent).toHaveLength(1));
    expect(peer.clipboardImagesSent[0]?.bytes).toEqual(pngBytes);
    await waitFor(() =>
      expect(peer.inputs).toEqual([
        { t: "kd", code: "ControlLeft" },
        { t: "ku", code: "ControlLeft" },
        { t: "kd", code: "ControlLeft" },
        { t: "kd", code: "KeyV" },
        { t: "ku", code: "KeyV" },
        { t: "ku", code: "ControlLeft" },
      ]),
    );
  });

  it("handles iwr:native-paste by uploading local image and dispatching remote paste chord", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0xaa, 0xbb]);
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: pngBytes };

    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
      hostPatch: { platform: "macos" },
    });

    act(() => {
      window.dispatchEvent(new CustomEvent("iwr:native-paste"));
    });

    await waitFor(() => expect(peer.clipboardImagesSent).toHaveLength(1));
    expect(peer.clipboardImagesSent[0]?.bytes).toEqual(pngBytes);
    await waitFor(() =>
      expect(peer.inputs).toEqual([
        { t: "kd", code: "MetaLeft" },
        { t: "kd", code: "KeyV" },
        { t: "ku", code: "KeyV" },
        { t: "ku", code: "MetaLeft" },
      ]),
    );
  });

  it("ignores iwr:native-paste when a local modal/drawer input is focused", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x11]);
    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: pngBytes };

    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
    });

    const modalInput = document.createElement("input");
    const modal = document.createElement("div");
    modal.className = "iwr-modal";
    modal.appendChild(modalInput);
    document.body.appendChild(modal);
    modalInput.focus();

    try {
      act(() => {
        window.dispatchEvent(new CustomEvent("iwr:native-paste"));
      });
      await new Promise((r) => setTimeout(r, 20));
      expect(peer.clipboardImagesSent).toHaveLength(0);
      expect(peer.inputs).toEqual([]);
    } finally {
      modal.remove();
    }
  });

  it("preserves remote Cmd+C clipboard against unchanged local image on Cmd+V, but uploads once local clipboard changes", async () => {
    const imgA = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 1, 1]);
    const imgB = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 2, 2, 2]);
    const adapter = createMockAdapter({ kind: "desktop", platform: "macos", canHost: false });
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: imgA };

    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
    });

    // 1. User copies on remote host (Cmd+C) while local clipboard still holds imgA
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyC", key: "c", metaKey: true });
    fireEvent.keyUp(window, { code: "KeyC", key: "c", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });
    await new Promise((r) => setTimeout(r, 15));

    // 2. User presses Cmd+V without changing local clipboard -> must NOT overwrite remote clipboard with imgA!
    peer.inputs.length = 0;
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });

    await waitFor(() =>
      expect(peer.inputs).toEqual([
        { t: "kd", code: "MetaLeft" },
        { t: "ku", code: "MetaLeft" },
        { t: "kd", code: "MetaLeft" },
        { t: "kd", code: "KeyV" },
        { t: "ku", code: "KeyV" },
        { t: "ku", code: "MetaLeft" },
      ]),
    );
    expect(peer.clipboardImagesSent).toHaveLength(0);

    // 3. User copies a NEW local image (imgB) and presses Cmd+V -> MUST upload imgB and paste!
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: imgB };
    peer.inputs.length = 0;
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });

    await waitFor(() => expect(peer.clipboardImagesSent).toHaveLength(1));
    expect(peer.clipboardImagesSent[0]?.bytes).toEqual(imgB);

    // 4. Pressing Cmd+V again with the same imgB skips redundant re-upload
    peer.inputs.length = 0;
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });
    await waitFor(() =>
      expect(peer.inputs).toEqual([
        { t: "kd", code: "MetaLeft" },
        { t: "ku", code: "MetaLeft" },
        { t: "kd", code: "MetaLeft" },
        { t: "kd", code: "KeyV" },
        { t: "ku", code: "KeyV" },
        { t: "ku", code: "MetaLeft" },
      ]),
    );
    expect(peer.clipboardImagesSent).toHaveLength(1);
  });

  it("uses peekClipboardMeta changeCount to avoid redundant reads on repeat paste and after markRemoteCopy", async () => {
    const imgA = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 5, 6]);
    const imgB = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 7, 8]);
    let changeCount = 10;

    const baseAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    baseAdapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: imgA };
    baseAdapter.peekClipboardMeta = vi.fn(async () => ({ changeCount, hasImages: true }));
    const readContentSpy = vi.spyOn(baseAdapter, "readClipboardContent");

    const { factory, peers } = createFakePeerFactory();
    const peer = factory({
      target: { addr: "127.0.0.1:21120", expectedFingerprint: "f1e2d3c4b5a69788" },
      client: baseAdapter.getClientIdentity(),
      mode: "control",
    }) as FakePeer;
    peer.connect({ platform: "macos" });
    const notify = vi.fn();
    const onRemoteClipboard = vi.fn();

    const { result } = renderHook(
      () =>
        useClipboardSync({
          connected: true,
          autoSync: true,
          permitted: true,
          peer,
          onRemoteClipboard,
          notify,
        }),
      {
        wrapper: ({ children }) => (
          <LanguageContext.Provider value="zh-CN">
            <AdapterContext.Provider value={baseAdapter}>{children}</AdapterContext.Provider>
          </LanguageContext.Provider>
        ),
      },
    );

    // 1. Remote Cmd+C snapshots changeCount=10 -> Cmd+V must NOT call readClipboardContent at all!
    act(() => result.current.markRemoteCopy());
    const chord = vi.fn();
    await act(async () => {
      await result.current.pasteToRemote(chord, { explicitLocal: false });
    });
    expect(readContentSpy).not.toHaveBeenCalled();
    expect(peer.clipboardImagesSent).toHaveLength(0);
    expect(chord).toHaveBeenCalledTimes(1);

    // 2. Explicit local paste (iwr:native-paste / keybar 粘贴) ignores superseded and uploads imgA
    await act(async () => {
      await result.current.pasteToRemote(chord, { explicitLocal: true });
    });
    expect(readContentSpy).toHaveBeenCalledTimes(1);
    expect(peer.clipboardImagesSent).toHaveLength(1);
    expect(chord).toHaveBeenCalledTimes(2);

    // 3. Repeat Cmd+V with same changeCount=10 skips readClipboardContent and re-upload!
    await act(async () => {
      await result.current.pasteToRemote(chord, { explicitLocal: false });
    });
    expect(readContentSpy).toHaveBeenCalledTimes(1);
    expect(peer.clipboardImagesSent).toHaveLength(1);
    expect(chord).toHaveBeenCalledTimes(3);

    // 4. Local clipboard changes (changeCount=11, imgB) -> reads and uploads imgB
    changeCount = 11;
    baseAdapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: imgB };
    await act(async () => {
      await result.current.pasteToRemote(chord, { explicitLocal: false });
    });
    expect(readContentSpy).toHaveBeenCalledTimes(2);
    expect(peer.clipboardImagesSent).toHaveLength(2);
    expect(peer.clipboardImagesSent[1]?.bytes).toEqual(imgB);
    expect(chord).toHaveBeenCalledTimes(4);
    expect(peers).toHaveLength(1);
  });

  it("emits a warn notification when pasting an oversized image (> MAX_CLIPBOARD_IMAGE_BYTES)", async () => {
    const adapter = createMockAdapter({ kind: "desktop", platform: "macos", canHost: false });
    const oversized = new Uint8Array(MAX_CLIPBOARD_IMAGE_BYTES + 1);
    adapter.mock.clipboardContent = { kind: "image", mime: "image/png", bytes: oversized };

    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
    });

    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", metaKey: true });

    expect(await screen.findByText("剪贴板图片过大（上限 16 MB）")).toBeInTheDocument();
    expect(peer.clipboardImagesSent).toHaveLength(0);
  });

  it("handles window ClipboardEvent('paste') with image file when stage is active", async () => {
    const adapter = createMockAdapter({ kind: "desktop", platform: "windows", canHost: false });
    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "windows" }),
      hostPatch: { platform: "windows" },
    });

    const bytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0xde, 0xad, 0xbe, 0xef]);
    const file = new File([bytes], "paste.png", { type: "image/png" });
    Object.defineProperty(file, "arrayBuffer", {
      value: async () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
    });
    const pasteEvent = new Event("paste", { bubbles: true, cancelable: true }) as unknown as ClipboardEvent;
    Object.defineProperty(pasteEvent, "clipboardData", {
      value: {
        items: [{ kind: "file", type: "image/png", getAsFile: () => file }],
        files: [file],
      },
    });

    await act(async () => {
      window.dispatchEvent(pasteEvent);
    });

    expect(pasteEvent.defaultPrevented).toBe(true);
    await waitFor(() => expect(peer.clipboardImagesSent).toHaveLength(1));
    expect(peer.clipboardImagesSent[0]?.bytes).toEqual(bytes);
    await waitFor(() =>
      expect(peer.inputs).toEqual([
        { t: "kd", code: "ControlLeft" },
        { t: "kd", code: "KeyV" },
        { t: "ku", code: "KeyV" },
        { t: "ku", code: "ControlLeft" },
      ]),
    );
  });

  it("pushes pre-connect local clipboard text on first Cmd+V while still skipping background focus auto-sync", async () => {
    const adapter = createMockAdapter({ kind: "desktop", platform: "macos", canHost: false });
    adapter.mock.clipboard = "copied-before-connect";

    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
    });

    // Wait for initial seed, fire focus -> must NOT push stale pre-connect text automatically
    await new Promise((r) => setTimeout(r, 15));
    act(() => void window.dispatchEvent(new Event("focus")));
    await new Promise((r) => setTimeout(r, 15));
    expect(peer.clipboardSent).toEqual([]);

    // Explicit Cmd+V after connect MUST push pre-connect text on the first try
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });

    await waitFor(() => expect(peer.clipboardSent).toEqual(["copied-before-connect"]));
    await waitFor(() =>
      expect(peer.inputs).toEqual([
        { t: "kd", code: "MetaLeft" },
        { t: "ku", code: "MetaLeft" },
        { t: "kd", code: "MetaLeft" },
        { t: "kd", code: "KeyV" },
        { t: "ku", code: "KeyV" },
        { t: "ku", code: "MetaLeft" },
      ]),
    );
  });

  it("prefers image/png or image/jpeg over other image/* types in extractClipboardImageFile", () => {
    const webp = new File([new Uint8Array([1, 2])], "img.webp", { type: "image/webp" });
    const jpeg = new File([new Uint8Array([3, 4])], "img.jpg", { type: "image/jpeg" });
    const data = {
      items: [
        { kind: "file", type: "image/webp", getAsFile: () => webp },
        { kind: "file", type: "image/jpeg", getAsFile: () => jpeg },
      ],
      files: [webp, jpeg],
    } as unknown as DataTransfer;

    expect(extractClipboardImageFile(data)).toBe(jpeg);

    const webpOnly = {
      items: [{ kind: "file", type: "image/webp", getAsFile: () => webp }],
      files: [webp],
    } as unknown as DataTransfer;
    expect(extractClipboardImageFile(webpOnly)).toBe(webp);
  });

  it("emits clipboardImageUnsupported warning instead of mislabeling image/webp as image/png when transcoding is unavailable", async () => {
    const adapter = createMockAdapter({ kind: "desktop", platform: "macos", canHost: false });
    const { peer } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
    });

    const webpBytes = new Uint8Array([0x52, 0x49, 0x46, 0x46]);
    const file = new File([webpBytes], "sticker.webp", { type: "image/webp" });
    const pasteEvent = new Event("paste", { bubbles: true, cancelable: true }) as unknown as ClipboardEvent;
    Object.defineProperty(pasteEvent, "clipboardData", {
      value: {
        items: [{ kind: "file", type: "image/webp", getAsFile: () => file }],
        files: [file],
      },
    });

    await act(async () => {
      window.dispatchEvent(pasteEvent);
    });

    expect(await screen.findByText("当前连接不支持图片剪贴板同步")).toBeInTheDocument();
    expect(peer.clipboardImagesSent).toHaveLength(0);
  });

  it("notifies webkit iwrPasteSink active state across focusin/focusout and unmount", async () => {
    const postMessage = vi.fn();
    const origWebkit = (window as { webkit?: unknown }).webkit;
    Object.defineProperty(window, "webkit", {
      configurable: true,
      value: { messageHandlers: { iwrPasteSink: { postMessage } } },
    });

    const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const modalInput = document.createElement("input");
    const modal = document.createElement("div");
    modal.className = "iwr-modal";
    modal.appendChild(modalInput);
    document.body.appendChild(modal);

    const softKbInput = document.createElement("input");
    softKbInput.setAttribute("data-testid", "mobile-soft-keyboard-input");
    document.body.appendChild(softKbInput);

    try {
      const { unmount } = await renderConnectedViewer({
        adapter,
        params: buildParams({ targetPlatform: "macos" }),
      });

      expect(postMessage).toHaveBeenLastCalledWith({ active: true });

      act(() => {
        modalInput.focus();
      });
      expect(postMessage).toHaveBeenLastCalledWith({ active: false });

      act(() => {
        modalInput.dispatchEvent(new FocusEvent("focusout", { bubbles: true, relatedTarget: null }));
      });
      expect(postMessage).toHaveBeenLastCalledWith({ active: true });

      act(() => {
        softKbInput.focus();
      });
      expect(postMessage).toHaveBeenLastCalledWith({ active: true });

      unmount();
      expect(postMessage).toHaveBeenLastCalledWith({ active: false });
    } finally {
      modal.remove();
      softKbInput.remove();
      if (origWebkit === undefined) {
        delete (window as { webkit?: unknown }).webkit;
      } else {
        Object.defineProperty(window, "webkit", { configurable: true, value: origWebkit });
      }
    }
  });

  it("writes incoming Host -> Controller clipboardImage to local clipboard, suppresses self-echo on Cmd+V, and supports pullNow()", async () => {
    const hostPng = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x44, 0x55, 0x66]);
    const adapter = createMockAdapter({ kind: "desktop", platform: "macos", canHost: false });
    const { peer, unmount } = await renderConnectedViewer({
      adapter,
      params: buildParams({ targetPlatform: "macos" }),
    });

    // 1. Host emits `clipboardImage` -> written locally via adapter.writeClipboardImage.
    act(() => {
      peer.emit("clipboardImage", { mime: "image/png", bytes: hostPng });
    });
    await waitFor(() => expect(adapter.mock.clipboardImagesWritten).toHaveLength(1));
    expect(adapter.mock.clipboardImagesWritten[0]).toEqual(hostPng);

    // 2. Pressing Cmd+V right after receiving hostPng must NOT echo/re-upload hostPng back to host!
    peer.inputs.length = 0;
    fireEvent.keyDown(window, { code: "MetaLeft", key: "Meta", metaKey: true });
    fireEvent.keyDown(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "KeyV", key: "v", metaKey: true });
    fireEvent.keyUp(window, { code: "MetaLeft", key: "Meta", metaKey: false });
    await waitFor(() => expect(peer.inputs.some((i) => i.t === "kd" && i.code === "KeyV")).toBe(true));
    expect(peer.clipboardImagesSent).toHaveLength(0);
    unmount();

    // 3. Manual pullNow() when autoSync is false writes incoming host image streamed during pullClipboard().
    const pulledPng = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x99, 0xaa]);
    peer.pullClipboard = vi.fn(async () => {
      peer.emit("clipboardImage", { mime: "image/png", bytes: pulledPng });
      return "";
    });
    const notify = vi.fn();
    const { result } = renderHook(
      () =>
        useClipboardSync({
          connected: true,
          autoSync: false,
          permitted: true,
          peer,
          onRemoteClipboard: () => {},
          notify,
        }),
      {
        wrapper: ({ children }) => (
          <LanguageContext.Provider value="zh-CN">
            <AdapterContext.Provider value={adapter}>{children}</AdapterContext.Provider>
          </LanguageContext.Provider>
        ),
      },
    );

    await act(async () => {
      await result.current.pullNow();
    });
    expect(adapter.mock.clipboardImagesWritten).toHaveLength(2);
    expect(adapter.mock.clipboardImagesWritten[1]).toEqual(pulledPng);
  });
});
