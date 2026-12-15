import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ViewerParams } from "@iwr/protocol";
import { createMockAdapter, type MockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeerFactory } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { ViewerPage } from "../../src/viewer/ViewerPage";

const TARGET_FP = "f1e2d3c4b5a69788";

function makeParams(patch: Partial<ViewerParams> = {}): ViewerParams {
  return {
    sessionId: "s-lock",
    addr: "192.168.1.88:21120",
    expectedFingerprint: TARGET_FP,
    targetName: "Office-PC",
    targetPlatform: "windows",
    mode: "control",
    ...patch,
  };
}

async function renderConnected(opts: { adapter?: MockAdapter; params?: ViewerParams } = {}) {
  const adapter = opts.adapter ?? createMockAdapter();
  const { factory, peers } = createFakePeerFactory();
  await adapter.openViewer(opts.params ?? makeParams());
  render(
    <AdapterContext.Provider value={adapter}>
      <PeerFactoryContext.Provider value={factory}>
        <ViewerPage sessionId="s-lock" />
      </PeerFactoryContext.Provider>
    </AdapterContext.Provider>,
  );
  await waitFor(() => expect(peers.length).toBeGreaterThan(0));
  const peer = peers[0]!;
  act(() => void peer.connect());
  return { adapter, peer };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("RemoteLockOverlay", () => {
  it("supports manual unlock, saves credential ONLY on success, and suppresses duplicate secure_desktop banner while locked", async () => {
    const { adapter, peer } = await renderConnected();
    peer.unlockOsHandler = async (pw) =>
      pw === "right-pw"
        ? { ok: true, locked: false, remainingAttempts: 5 }
        : { ok: false, locked: true, remainingAttempts: 4, error: "系统密码错误" };

    act(() => {
      peer.emit("notice", { level: "warn", code: "secure_desktop", text: "Secure desktop active" });
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    expect(await screen.findByTestId("remote-lock-overlay")).toBeInTheDocument();
    expect(screen.queryByTestId("viewer-secure-desktop-banner")).not.toBeInTheDocument();

    const input = screen.getByLabelText("系统解锁密码");
    const saveCheck = screen.getByRole("checkbox", { name: /保存此设备的系统解锁密码/ });
    const submitBtn = screen.getByRole("button", { name: "解锁屏幕" });
    expect(submitBtn).toBeDisabled();

    fireEvent.change(input, { target: { value: "wrong-pw" } });
    fireEvent.click(saveCheck);
    fireEvent.click(submitBtn);

    expect(await screen.findByRole("alert")).toHaveTextContent("系统密码错误");
    expect(screen.getByText("剩余 4 次尝试")).toBeInTheDocument();
    expect(await adapter.getSavedUnlockCredential!(TARGET_FP)).toBeNull();

    fireEvent.change(input, { target: { value: "right-pw" } });
    fireEvent.click(screen.getByRole("button", { name: "解锁屏幕" }));

    await waitFor(() => expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument());
    expect(await adapter.getSavedUnlockCredential!(TARGET_FP)).toEqual({
      password: "right-pw",
      autoUnlock: false,
    });

    act(() => {
      peer.emit("notice", { level: "warn", code: "secure_desktop", text: "UAC prompt active" });
    });
    expect(await screen.findByTestId("viewer-secure-desktop-banner")).toHaveTextContent("UAC prompt active");
  });

  it("reads metadata only on mount, gates quick unlock + autoUnlock=true + clear via local auth, and skips auth when disabling autoUnlock", async () => {
    const adapter = createMockAdapter();
    await adapter.setSavedUnlockCredential!(TARGET_FP, { password: "saved-os-pw", autoUnlock: false });
    const metaSpy = vi.spyOn(adapter, "getSavedUnlockMeta");
    const rawReadSpy = vi.spyOn(adapter, "getSavedUnlockCredential");
    const authReadSpy = vi.spyOn(adapter, "readSavedUnlockCredentialAuthenticated");
    const updateAutoSpy = vi.spyOn(adapter, "updateSavedUnlockAuto");
    const removeSpy = vi.spyOn(adapter, "removeSavedUnlockCredential");
    const { peer } = await renderConnected({ adapter });

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    const quickBtn = await screen.findByTestId("remote-lock-quick-unlock");
    expect(quickBtn).toHaveTextContent("验证并一键解锁");
    expect(metaSpy).toHaveBeenCalledWith(TARGET_FP);
    // Zero idle plaintext password read at mount
    expect(rawReadSpy).not.toHaveBeenCalled();
    expect(authReadSpy).not.toHaveBeenCalled();

    const autoSwitch = screen.getByRole("switch", { name: "连入时自动解锁" });
    expect(autoSwitch).toHaveAttribute("aria-checked", "false");
    expect(autoSwitch.querySelector(".iwr-lock-switch__track .iwr-lock-switch__thumb")).toBeTruthy();

    // Toggling autoUnlock ON prompts local auth
    fireEvent.click(autoSwitch);
    await waitFor(async () =>
      expect(await adapter.getSavedUnlockCredential!(TARGET_FP)).toEqual({
        password: "saved-os-pw",
        autoUnlock: true,
      }),
    );
    expect(updateAutoSpy).toHaveBeenCalledWith(
      TARGET_FP,
      true,
      expect.objectContaining({ targetKey: TARGET_FP, sessionScopeId: "s-lock" }),
    );
    expect(adapter.mock.localAuthCalls).toHaveLength(1);

    // Toggling autoUnlock OFF succeeds WITHOUT prompting local auth
    fireEvent.click(autoSwitch);
    await waitFor(() => expect(autoSwitch).toHaveAttribute("aria-checked", "false"));
    expect(adapter.mock.localAuthCalls).toHaveLength(1);

    // Toggling autoUnlock back ON, then clicking 验证并一键解锁 reads secret authenticated & unlocks
    fireEvent.click(autoSwitch);
    await waitFor(() => expect(autoSwitch).toHaveAttribute("aria-checked", "true"));
    fireEvent.click(quickBtn);
    await waitFor(() => expect(peer.unlockOsCalls).toEqual(["saved-os-pw"]));
    expect(authReadSpy).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument());

    // Re-lock triggers autoUnlock automatically via authenticated read
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    await waitFor(() => expect(peer.unlockOsCalls).toHaveLength(2));

    // When locked again with autoUnlock=false, clicking 清除已保存密码 calls removeSavedUnlockCredential and opens manual form
    await adapter.setSavedUnlockCredential!(TARGET_FP, { password: "saved-os-pw", autoUnlock: false });
    act(() => {
      peer.emit("screen-lock-changed", { locked: false, canUnlock: true });
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    const clearBtn = await screen.findByRole("button", { name: "清除已保存密码" });
    fireEvent.click(clearBtn);
    await waitFor(async () => expect(await adapter.getSavedUnlockCredential!(TARGET_FP)).toBeNull());
    expect(removeSpy).toHaveBeenCalled();
    expect(screen.getByLabelText("系统解锁密码")).toBeInTheDocument();
  });

  it("handles canceled/failed/not_configured local auth without calling peer.unlockOs or wiping saved metadata", async () => {
    const adapter = createMockAdapter();
    await adapter.setSavedUnlockCredential!(TARGET_FP, { password: "saved-os-pw", autoUnlock: true });
    let nextAuth: { ok: boolean; error?: "canceled" | "failed" | "not_configured" | "unavailable"; message?: string } = {
      ok: false,
      error: "canceled",
    };
    adapter.mock.setLocalAuthHandler(() => nextAuth);

    const { peer } = await renderConnected({ adapter });
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    // 1. Auto-unlock canceled -> pauses auto-unlock, stays on saved card, 0 host attempts consumed
    expect(await screen.findByText(/已取消本机验证/)).toBeInTheDocument();
    const quickBtn = screen.getByTestId("remote-lock-quick-unlock");
    expect(quickBtn).toBeInTheDocument();
    expect(peer.unlockOsCalls).toEqual([]);
    expect(await adapter.getSavedUnlockMeta!(TARGET_FP)).toEqual({ hasSaved: true, autoUnlock: true });

    // 2. Manual retry with failed auth -> stays on card and shows alert
    nextAuth = { ok: false, error: "failed" };
    fireEvent.click(quickBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(/本机身份验证未通过/);
    expect(peer.unlockOsCalls).toEqual([]);

    // 3.5. Transient unavailable error keeps Face ID saved card visible for retry without falsely saying biometrics is not configured
    nextAuth = { ok: false, error: "unavailable" };
    fireEvent.click(quickBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent(/本机身份验证暂时未能唤起/);
    expect(screen.getByTestId("remote-lock-quick-unlock")).toBeInTheDocument();
    expect(screen.queryByLabelText("系统解锁密码")).not.toBeInTheDocument();
    expect(peer.unlockOsCalls).toEqual([]);

    // 4. Retrying with allow succeeds without switching away from card
    nextAuth = { ok: true };
    fireEvent.click(quickBtn);
    await waitFor(() => expect(peer.unlockOsCalls).toEqual(["saved-os-pw"]));
    await waitFor(() => expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument());

    // 5. Re-lock with not_configured switches straight to manual password entry with clear error
    nextAuth = { ok: false, error: "not_configured" };
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    expect(await screen.findByRole("alert")).toHaveTextContent(/未启用面容\/指纹/);
    expect(screen.getByLabelText("系统解锁密码")).toBeInTheDocument();
    expect(peer.unlockOsCalls).toEqual(["saved-os-pw"]);
  });

  it("defers auto-unlock while document is hidden, triggers on visibilitychange visible, and resets on reconnected peer", async () => {
    const adapter = createMockAdapter();
    await adapter.setSavedUnlockCredential!(TARGET_FP, { password: "saved-os-pw", autoUnlock: true });
    let visState: DocumentVisibilityState = "hidden";
    const origVisDesc = Object.getOwnPropertyDescriptor(document, "visibilityState");
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => visState,
    });

    try {
      const { factory, peers } = createFakePeerFactory();
      await adapter.openViewer(makeParams());
      render(
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>
            <ViewerPage sessionId="s-lock" />
          </PeerFactoryContext.Provider>
        </AdapterContext.Provider>,
      );
      await waitFor(() => expect(peers.length).toBeGreaterThan(0));
      const p1 = peers[0]!;
      act(() => {
        p1.connect();
        p1.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
      });

      await new Promise((r) => setTimeout(r, 20));
      // Must NOT invoke local auth while hidden
      expect(adapter.mock.localAuthCalls).toHaveLength(0);
      expect(p1.unlockOsCalls).toEqual([]);

      // Returning to foreground triggers auto-unlock once
      visState = "visible";
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      await waitFor(() => expect(p1.unlockOsCalls).toEqual(["saved-os-pw"]));

      // Re-lock and simulate transient unavailable error -> paused auto-unlock
      adapter.mock.setLocalAuthHandler(() => ({ ok: false, error: "unavailable" }));
      act(() => {
        p1.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
      });
      await waitFor(() => expect(screen.getByTestId("remote-lock-quick-unlock")).toBeInTheDocument());
      expect(await screen.findByRole("alert")).toHaveTextContent(/暂时未能唤起/);

      // Simulate reconnect to a new peer -> auto-unlock state resets and succeeds automatically on new peer!
      vi.useFakeTimers();
      adapter.mock.setLocalAuthHandler(() => ({ ok: true }));
      act(() => {
        p1.close("peer_gone");
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(500);
      });
      expect(peers).toHaveLength(2);
      const p2 = peers[1]!;
      act(() => {
        p2.connect();
        p2.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
      });
      vi.useRealTimers();
      await waitFor(() => expect(p2.unlockOsCalls).toEqual(["saved-os-pw"]));
    } finally {
      if (origVisDesc) {
        Object.defineProperty(document, "visibilityState", origVisDesc);
      } else {
        delete (document as { visibilityState?: unknown }).visibilityState;
      }
    }
  });

  it("autoUnlock succeeds in 1 shot and halts immediately on 1 failure without retrying, revealing password input", async () => {
    const adapter1 = createMockAdapter();
    await adapter1.setSavedUnlockCredential!(TARGET_FP, { password: "auto-ok-pw", autoUnlock: true });
    const first = await renderConnected({ adapter: adapter1 });
    act(() => {
      first.peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    await waitFor(() => expect(first.peer.unlockOsCalls).toEqual(["auto-ok-pw"]));
    await waitFor(() => expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument());
    cleanup();

    const adapter2 = createMockAdapter();
    await adapter2.setSavedUnlockCredential!(TARGET_FP, { password: "stale-pw", autoUnlock: true });
    const second = await renderConnected({ adapter: adapter2 });
    second.peer.unlockOsHandler = async () => ({
      ok: false,
      locked: true,
      remainingAttempts: 2,
      error: "密码已更改",
    });

    act(() => {
      second.peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 3 });
    });

    expect(await screen.findByRole("alert")).toHaveTextContent("密码已更改");
    expect(screen.getByText("剩余 2 次尝试")).toBeInTheDocument();
    expect(screen.getByLabelText("系统解锁密码")).toBeInTheDocument();
    expect(second.peer.unlockOsCalls).toEqual(["stale-pw"]);
  });

  it("clears local auth session scope on explicit disconnect and falls back cleanly for legacy adapters", async () => {
    const adapter = createMockAdapter();
    await adapter.setSavedUnlockCredential!(TARGET_FP, { password: "pw1", autoUnlock: false });
    const { peer } = await renderConnected({ adapter });

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    fireEvent.click(await screen.findByTestId("remote-lock-quick-unlock"));
    await waitFor(() => expect(peer.unlockOsCalls).toEqual(["pw1"]));
    const usedScope = adapter.mock.localAuthCalls[0]?.sessionScopeId;
    expect(usedScope).toBe("s-lock");
    expect(adapter.mock.clearLocalAuthSessionCalls).toEqual([]);

    // Transient network reconnect (not manual hangup) preserves the viewer auth scope
    act(() => {
      peer.setState("reconnecting");
      peer.setState("connected");
    });
    expect(adapter.mock.clearLocalAuthSessionCalls).toEqual([]);

    // Explicit disconnect via toolbar invalidates the viewer auth scope immediately
    fireEvent.click(screen.getByRole("button", { name: "断开" }));
    expect(adapter.mock.clearLocalAuthSessionCalls).toContain(usedScope);
    cleanup();

    // Legacy adapter without new Wave 2C methods still works via getSavedUnlockCredential fallback
    const legacy = createMockAdapter();
    await legacy.setSavedUnlockCredential!(TARGET_FP, { password: "legacy-pw", autoUnlock: false });
    delete legacy.getSavedUnlockMeta;
    delete legacy.readSavedUnlockCredentialAuthenticated;
    delete legacy.updateSavedUnlockAuto;
    delete legacy.removeSavedUnlockCredential;
    const res = await renderConnected({ adapter: legacy });
    act(() => {
      res.peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    fireEvent.click(await screen.findByTestId("remote-lock-quick-unlock"));
    await waitFor(() => expect(res.peer.unlockOsCalls).toEqual(["legacy-pw"]));
  });

  it("disables unlock when remainingAttempts === 0, renders viewOnly/requiresService/unavailable states, and collapses on Escape", async () => {
    const { peer } = await renderConnected();

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 0 });
    });
    const unlockBtn = await screen.findByRole("button", { name: "解锁屏幕" });
    fireEvent.change(screen.getByLabelText("系统解锁密码"), { target: { value: "any-pw" } });
    expect(unlockBtn).toBeDisabled();
    expect(screen.getByText(/尝试次数已用尽/)).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    expect(await screen.findByTestId("remote-lock-pill")).toBeInTheDocument();
    expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("remote-lock-expand"));
    expect(await screen.findByTestId("remote-lock-overlay")).toBeInTheDocument();

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: false, requiresService: true });
    });
    expect(await screen.findByText(/锁屏穿透服务/)).toBeInTheDocument();

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: false, requiresService: false });
    });
    expect(await screen.findByText(/已关闭远程解锁系统锁屏权限/)).toBeInTheDocument();
    cleanup();

    const viewOnly = await renderConnected({ params: makeParams({ mode: "view" }) });
    act(() => {
      viewOnly.peer.emit("screen-lock-changed", { locked: true, canUnlock: true });
    });
    expect(await screen.findByText(/仅查看模式/)).toBeInTheDocument();
  });

  it("auto-hides lock pill after 3500ms, supports × dismiss & stage tap hide, and re-opens via toolbar & mobile island/CC", async () => {
    const { peer } = await renderConnected();
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    expect(await screen.findByTestId("remote-lock-overlay")).toBeInTheDocument();

    vi.useFakeTimers();
    try {
      fireEvent.click(screen.getByRole("button", { name: "收起锁屏卡片" }));
      expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument();
      fireEvent.click(screen.getByTestId("remote-lock-dismiss"));
      expect(screen.queryByTestId("remote-lock-pill")).not.toBeInTheDocument();

      fireEvent.click(screen.getByTestId("toolbar-unlock-btn"));
      expect(screen.getByTestId("remote-lock-overlay")).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "收起锁屏卡片" }));
      const pill = screen.getByTestId("remote-lock-pill");
      fireEvent.pointerEnter(pill);
      act(() => {
        vi.advanceTimersByTime(4000);
      });
      expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument();

      fireEvent.pointerLeave(pill);
      act(() => {
        vi.advanceTimersByTime(3500);
      });
      expect(screen.queryByTestId("remote-lock-pill")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
    cleanup();

    const mobileAdapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    const mobile = await renderConnected({ adapter: mobileAdapter });
    act(() => {
      mobile.peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    expect(await screen.findByTestId("remote-lock-overlay")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "收起锁屏卡片" }));
    expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument();

    fireEvent.pointerDown(screen.getByTestId("viewer-stage"));
    expect(screen.queryByTestId("remote-lock-pill")).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId("island-unlock-btn"));
    expect(screen.getByTestId("remote-lock-overlay")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "收起锁屏卡片" }));
    fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
    fireEvent.click(await screen.findByTestId("cc-unlock-screen"));
    expect(screen.getByTestId("remote-lock-overlay")).toBeInTheDocument();
  });

  it("clears secureDesktop banner on incoming frame, secure_desktop_cleared, unlock, manual × dismiss, and 8s timeout", async () => {
    const { peer } = await renderConnected();

    act(() => {
      peer.emit("notice", { level: "warn", code: "secure_desktop", text: "Secure desktop active" });
    });
    expect(await screen.findByTestId("viewer-secure-desktop-banner")).toBeInTheDocument();

    act(() => {
      peer.emit("frame", { codec: "jpeg", seq: 1, width: 1280, height: 720, timestampMs: 1, bytes: new Uint8Array([0xff]) });
    });
    expect(screen.queryByTestId("viewer-secure-desktop-banner")).not.toBeInTheDocument();

    act(() => {
      peer.emit("notice", { level: "warn", code: "secure_desktop", text: "Secure desktop active" });
    });
    expect(screen.getByTestId("viewer-secure-desktop-banner")).toBeInTheDocument();
    act(() => {
      peer.emit("notice", { level: "info", code: "secure_desktop_cleared", text: "" });
    });
    expect(screen.queryByTestId("viewer-secure-desktop-banner")).not.toBeInTheDocument();

    act(() => {
      peer.emit("notice", { level: "warn", code: "secure_desktop", text: "UAC active" });
    });
    expect(screen.getByTestId("viewer-secure-desktop-banner")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("viewer-secure-desktop-dismiss"));
    expect(screen.queryByTestId("viewer-secure-desktop-banner")).not.toBeInTheDocument();
  });

  it("enforces non-dismissable lock gate in mode='terminal' and mode='file' until unlocked, then opens standalone drawer", async () => {
    // 1. Standalone terminal mode while locked
    const termRes = await renderConnected({ params: makeParams({ mode: "terminal" }) });
    termRes.peer.unlockOsHandler = async (pw) =>
      pw === "term-pw"
        ? { ok: true, locked: false, remainingAttempts: 5 }
        : { ok: false, locked: true, remainingAttempts: 4, error: "bad_password" };

    act(() => {
      termRes.peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    const termOverlay = await screen.findByTestId("remote-lock-overlay");
    expect(termOverlay).toHaveClass("iwr-overlay--lock-strict");
    expect(screen.queryByTestId("viewer-terminal-drawer")).not.toBeInTheDocument();
    expect(termRes.peer.terminalOpens).toEqual([]);
    expect(screen.queryByRole("button", { name: "收起锁屏卡片" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("remote-lock-wake-direct")).not.toBeInTheDocument();
    expect(screen.queryByTestId("remote-lock-wake-display")).not.toBeInTheDocument();
    const standaloneDisconnect = screen.getByTestId("remote-lock-disconnect");
    expect(standaloneDisconnect).toHaveTextContent("断开");

    // Pressing Escape does NOT dismiss lock overlay in terminal mode
    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    expect(screen.getByTestId("remote-lock-overlay")).toBeInTheDocument();
    expect(screen.queryByTestId("remote-lock-pill")).not.toBeInTheDocument();

    // Submit OS password -> unlocks and automatically mounts TerminalDrawer + opens PTY
    fireEvent.change(screen.getByLabelText("系统解锁密码"), { target: { value: "term-pw" } });
    fireEvent.click(screen.getByRole("button", { name: "解锁屏幕" }));

    await waitFor(() => expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument());
    expect(await screen.findByTestId("viewer-terminal-drawer")).toBeInTheDocument();
    await waitFor(() => expect(termRes.peer.terminalOpens).toHaveLength(1));
    cleanup();

    // 2. Standalone file mode while locked (also verify standalone disconnect button works)
    const fileRes = await renderConnected({ params: makeParams({ mode: "file" }) });
    fileRes.peer.fs.set("~", {
      path: "C:\\Users\\alice",
      parent: null,
      sep: "\\",
      entries: [{ name: "notes.txt", dir: false, size: 128, mtime: 1000 }],
    });
    fileRes.peer.unlockOsHandler = async () => ({ ok: true, locked: false, remainingAttempts: 5 });

    act(() => {
      fileRes.peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    const fileOverlay = await screen.findByTestId("remote-lock-overlay");
    expect(fileOverlay).toHaveClass("iwr-overlay--lock-strict");
    expect(screen.queryByTestId("viewer-file-drawer")).not.toBeInTheDocument();
    expect(fileRes.peer.listFilesCalls).toEqual([]);
    expect(screen.queryByRole("button", { name: "收起锁屏卡片" })).not.toBeInTheDocument();
    expect(screen.getByTestId("remote-lock-disconnect")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "Escape", code: "Escape" });
    expect(screen.getByTestId("remote-lock-overlay")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("系统解锁密码"), { target: { value: "file-pw" } });
    fireEvent.click(screen.getByRole("button", { name: "解锁屏幕" }));

    await waitFor(() => expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument());
    const fileDrawer = await screen.findByTestId("viewer-file-drawer");
    expect(fileDrawer).toHaveClass("iwr-drawer--standalone");
    await waitFor(() => expect(fileRes.peer.listFilesCalls).toEqual([null]));
    expect(await screen.findByText("notes.txt")).toBeInTheDocument();

    // Standalone disconnect from lock overlay closes peer cleanly
    act(() => {
      fileRes.peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    fireEvent.click(await screen.findByTestId("remote-lock-disconnect"));
    expect(fileRes.peer.closedWith).toBe("user_hangup");
    expect(fileRes.adapter.mock.closeViewerCalls).toBe(1);
  });

  it("blocks in-session TerminalDrawer and FileDrawer while locked and routes toolbar actions to lock card", async () => {
    const { peer } = await renderConnected();
    peer.fs.set("~", { path: "C:\\Users\\alice", parent: null, sep: "\\", entries: [] });

    // Open terminal in unlocked state, then lock remote OS -> drawer unmounts immediately
    fireEvent.click(screen.getByRole("button", { name: "远程终端" }));
    expect(await screen.findByTestId("viewer-terminal-drawer")).toBeInTheDocument();

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });
    expect(await screen.findByTestId("remote-lock-overlay")).toBeInTheDocument();
    expect(screen.queryByTestId("viewer-terminal-drawer")).not.toBeInTheDocument();

    // Minimize lock card to pill, then try opening Terminal or File Transfer from toolbar -> opens lock card instead of drawer
    fireEvent.click(screen.getByRole("button", { name: "收起锁屏卡片" }));
    expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "远程终端" }));
    expect(screen.getByTestId("remote-lock-overlay")).toBeInTheDocument();
    expect(screen.queryByTestId("viewer-terminal-drawer")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "收起锁屏卡片" }));
    fireEvent.click(screen.getByRole("button", { name: "文件传输" }));
    expect(screen.getByTestId("remote-lock-overlay")).toBeInTheDocument();
    expect(screen.queryByTestId("viewer-file-drawer")).not.toBeInTheDocument();
  });

  it("supports Wake & Direct Input in control mode, Wake in view mode & pill, and throttled stage wake", async () => {
    const { peer } = await renderConnected();
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    const wakeDirectBtn = await screen.findByTestId("remote-lock-wake-direct");
    expect(wakeDirectBtn).toHaveTextContent("唤醒屏幕并直接在系统锁屏输入");

    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
      fireEvent.click(wakeDirectBtn);
      expect(peer.wakeDisplayCalls).toBe(1);
      expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument();
      expect(screen.queryByTestId("remote-lock-overlay")).not.toBeInTheDocument();
      expect(document.activeElement).toHaveClass("iwr-keysink");

      // Compact Wake button on pill calls wakeDisplay immediately
      fireEvent.click(screen.getByTestId("remote-lock-pill-wake"));
      expect(peer.wakeDisplayCalls).toBe(2);

      // Stage pointerdown and keydown throttle wakeDisplay to max once per 1500ms
      const stage = screen.getByTestId("viewer-stage");
      fireEvent.pointerDown(stage);
      expect(peer.wakeDisplayCalls).toBe(2);

      vi.advanceTimersByTime(1600);
      fireEvent.pointerDown(stage);
      expect(peer.wakeDisplayCalls).toBe(3);

      fireEvent.keyDown(window, { key: " ", code: "Space" });
      expect(peer.wakeDisplayCalls).toBe(3);

      vi.advanceTimersByTime(1600);
      fireEvent.keyDown(window, { key: "Enter", code: "Enter" });
      expect(peer.wakeDisplayCalls).toBe(4);
    } finally {
      vi.useRealTimers();
    }
    cleanup();

    // View mode shows Wake remote display button
    const viewOnly = await renderConnected({ params: makeParams({ mode: "view" }) });
    act(() => {
      viewOnly.peer.emit("screen-lock-changed", { locked: true, canUnlock: true });
    });
    const wakeViewBtn = await screen.findByTestId("remote-lock-wake-display");
    expect(wakeViewBtn).toHaveTextContent("唤醒远端屏幕");
    fireEvent.click(wakeViewBtn);
    expect(viewOnly.peer.wakeDisplayCalls).toBe(1);
    expect(screen.getByTestId("remote-lock-pill")).toBeInTheDocument();
  });

  it("resets autoUnlocking to false even if runUnlock hits an early return when remainingAttempts drops to 0 mid-auth", async () => {
    const adapter = createMockAdapter();
    await adapter.setSavedUnlockCredential!(TARGET_FP, { password: "saved-os-pw", autoUnlock: true });

    let resolveAuth!: (res: { ok: boolean; password?: string; autoUnlock?: boolean }) => void;
    adapter.readSavedUnlockCredentialAuthenticated = vi.fn(
      () =>
        new Promise((resolve) => {
          resolveAuth = resolve as typeof resolveAuth;
        }),
    ) as typeof adapter.readSavedUnlockCredentialAuthenticated;

    const { peer } = await renderConnected({ adapter });
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    await waitFor(() => expect(screen.getByText("正在验证本机身份…")).toBeInTheDocument());

    // Remaining attempts hits 0 while awaiting biometric auth -> runUnlock will hit early return
    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 0 });
    });
    await act(async () => {
      resolveAuth({ ok: true, password: "saved-os-pw", autoUnlock: true });
      await Promise.resolve();
    });

    // autoUnlocking MUST reset back to false instead of getting stuck on the spinner!
    await waitFor(() => {
      expect(screen.queryByText("正在验证本机身份…")).not.toBeInTheDocument();
      expect(screen.queryByText("正在自动解锁远端屏幕…")).not.toBeInTheDocument();
    });
    expect(screen.getByText(/尝试次数已用尽/)).toBeInTheDocument();
    expect(peer.unlockOsCalls).toEqual([]);
  });

  it("syncs calm BlinkyMark between privacy, shy on password focus, error on failure, and peek in view mode", async () => {
    const { peer } = await renderConnected();
    peer.unlockOsHandler = async () => ({
      ok: false,
      locked: true,
      remainingAttempts: 4,
      error: "系统密码错误",
    });

    act(() => {
      peer.emit("screen-lock-changed", { locked: true, canUnlock: true, remainingAttempts: 5 });
    });

    const overlay = await screen.findByTestId("remote-lock-overlay");
    const mark = overlay.querySelector('[data-testid="blinky-mark"]') as SVGSVGElement;
    expect(mark).toHaveClass("iwr-blinky-mark--calm");

    const input = screen.getByLabelText("系统解锁密码");
    fireEvent.blur(input);
    expect(mark).toHaveAttribute("data-blinky-mood", "privacy");

    fireEvent.focus(input);
    expect(mark).toHaveAttribute("data-blinky-mood", "shy");

    fireEvent.change(input, { target: { value: "wrong-pw" } });
    fireEvent.click(screen.getByRole("button", { name: "解锁屏幕" }));
    await screen.findByRole("alert");
    expect(mark).toHaveAttribute("data-blinky-mood", "error");

    fireEvent.change(input, { target: { value: "retry-pw" } });
    expect(mark).toHaveAttribute("data-blinky-mood", "shy");

    fireEvent.click(screen.getByRole("button", { name: "收起锁屏卡片" }));
    const pill = screen.getByTestId("remote-lock-pill");
    const pillMark = pill.querySelector('[data-testid="blinky-mark"]') as SVGSVGElement;
    expect(pillMark).toHaveClass("iwr-blinky-mark--calm");
    expect(pillMark).toHaveAttribute("data-blinky-mood", "privacy");
    cleanup();

    const viewOnly = await renderConnected({ params: makeParams({ mode: "view" }) });
    act(() => {
      viewOnly.peer.emit("screen-lock-changed", { locked: true, canUnlock: true });
    });
    const viewOverlay = await screen.findByTestId("remote-lock-overlay");
    expect(viewOverlay).toBeInTheDocument();
    const viewMark = viewOverlay.querySelector('[data-testid="blinky-mark"]') as SVGSVGElement;
    expect(viewMark).toHaveAttribute("data-blinky-mood", "peek");
  });

  it("renders requiresService administrator banner and surfaces distinct service-missing vs PIN/password errors", async () => {
    const { peer } = await renderConnected();

    // 1. requiresService && !canUnlock shows prominent service activation banner
    act(() => {
      peer.emit("screen-lock-changed", {
        locked: true,
        canUnlock: false,
        requiresService: true,
      });
    });
    const serviceBanner = await screen.findByTestId("remote-lock-service-banner");
    expect(serviceBanner).toHaveTextContent(/iwRemoteService/);
    expect(serviceBanner).toHaveTextContent(/管理员/);
    expect(serviceBanner).toHaveTextContent(/自动解锁与手动操作/);

    // 2. Service-missing unlock failure keeps remainingAttempts intact and does not say 密码错误
    peer.unlockOsHandler = async () => ({
      ok: false,
      locked: true,
      remainingAttempts: 3,
      error: "iwRemoteService is not running on the Windows host; run iwRemote as Administrator to enable lock-screen control.",
    });
    act(() => {
      peer.emit("screen-lock-changed", {
        locked: true,
        canUnlock: true,
        requiresService: false,
        remainingAttempts: 3,
      });
    });

    const input = await screen.findByLabelText("系统解锁密码");
    fireEvent.change(input, { target: { value: "my-secret" } });
    fireEvent.click(screen.getByRole("button", { name: "解锁屏幕" }));

    const alert1 = await screen.findByRole("alert");
    expect(alert1).toHaveTextContent(/iwRemoteService/);
    expect(alert1).not.toHaveTextContent("密码错误");
    expect(screen.getByText("剩余 3 次尝试")).toBeInTheDocument();

    // 3. Credential/locked failure surfaces PIN vs account password guidance
    peer.unlockOsHandler = async () => ({
      ok: false,
      locked: true,
      remainingAttempts: 2,
      error: "解锁未成功：请确认输入的是当前界面的登录凭据（Windows PIN 码或账户密码），或点击手动解锁查看屏幕提示。",
    });
    fireEvent.click(screen.getByRole("button", { name: "解锁屏幕" }));
    const alert2 = await screen.findByRole("alert");
    expect(alert2).toHaveTextContent(/Windows PIN 码或账户密码/);
    expect(screen.getByText("剩余 2 次尝试")).toBeInTheDocument();
  });
});
