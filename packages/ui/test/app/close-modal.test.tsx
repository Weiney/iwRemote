import { afterEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

afterEach(cleanupApp);

describe("desktop close confirmation modal (window:close-requested)", () => {
  it("opens modal with 最小化到托盘 pre-selected and calls hideToTray without changing closeBehavior when 记住我的选择 is unchecked", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const updateSpy = vi.spyOn(a, "updateSettings");
    await renderApp(a, "#/");

    expect(screen.queryByRole("dialog", { name: "关闭主窗口" })).not.toBeInTheDocument();

    await act(async () => {
      a.mock.triggerCloseRequested();
    });

    const dialog = await screen.findByRole("dialog", { name: "关闭主窗口" });
    expect(within(dialog).getByText("请选择关闭主窗口时的操作")).toBeInTheDocument();

    const minimizeRadio = within(dialog).getByRole("radio", { name: /最小化到托盘/ });
    const quitRadio = within(dialog).getByRole("radio", { name: /直接退出程序/ });
    const rememberCheck = within(dialog).getByRole("checkbox", { name: "记住我的选择（可在设置中修改）" });
    const confirmBtn = within(dialog).getByRole("button", { name: "最小化到托盘" });

    expect(minimizeRadio).toBeChecked();
    expect(quitRadio).not.toBeChecked();
    expect(rememberCheck).not.toBeChecked();
    expect(confirmBtn).toHaveClass("iwr-btn--primary");

    await user.click(confirmBtn);

    await waitFor(() => expect(screen.queryByRole("dialog", { name: "关闭主窗口" })).not.toBeInTheDocument());
    expect(a.mock.windowControlsCalls.hideToTray).toBe(1);
    expect(a.mock.windowControlsCalls.quitApp).toBe(0);
    expect(updateSpy).not.toHaveBeenCalled();
    expect((await a.getSettings()).closeBehavior).toBe("ask");
  });

  it("persists closeBehavior: 'quit' to completion BEFORE invoking quitApp() when 直接退出程序 and 记住我的选择 are checked", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const order: string[] = [];
    const origUpdate = a.updateSettings.bind(a);
    const wc = a.windowControls;
    const origQuit = wc?.quitApp?.bind(wc);
    expect(origQuit).toBeTypeOf("function");

    let resolvePersist: (() => void) | null = null;
    a.updateSettings = async (patch) => {
      order.push("updateSettings:start");
      await new Promise<void>((resolve) => {
        resolvePersist = resolve;
      });
      const res = await origUpdate(patch);
      order.push("updateSettings:done");
      return res;
    };
    if (wc && origQuit) {
      wc.quitApp = () => {
        order.push("quitApp");
        origQuit();
      };
    }

    await renderApp(a, "#/");

    await act(async () => {
      a.mock.triggerCloseRequested();
    });

    const dialog = await screen.findByRole("dialog", { name: "关闭主窗口" });
    await user.click(within(dialog).getByRole("radio", { name: /直接退出程序/ }));
    const confirmBtn = within(dialog).getByRole("button", { name: "直接退出" });
    expect(confirmBtn).toHaveClass("iwr-btn--danger");

    await user.click(within(dialog).getByRole("checkbox", { name: "记住我的选择（可在设置中修改）" }));
    await user.click(confirmBtn);

    // Modal closes immediately, updateSettings has started, and quitApp MUST NOT fire before persistence resolves
    expect(screen.queryByRole("dialog", { name: "关闭主窗口" })).not.toBeInTheDocument();
    await waitFor(() => expect(order).toEqual(["updateSettings:start"]));
    expect(a.mock.windowControlsCalls.quitApp).toBe(0);

    await act(async () => {
      resolvePersist?.();
    });

    await waitFor(() => expect(order).toEqual(["updateSettings:start", "updateSettings:done", "quitApp"]));
    expect(a.mock.windowControlsCalls.quitApp).toBe(1);
    expect(a.mock.windowControlsCalls.hideToTray).toBe(0);
    expect((await a.getSettings()).closeBehavior).toBe("quit");

    // Subsequent close request bypasses the modal and invokes quitApp immediately
    await act(async () => {
      a.mock.triggerCloseRequested();
    });
    expect(screen.queryByRole("dialog", { name: "关闭主窗口" })).not.toBeInTheDocument();
    expect(a.mock.windowControlsCalls.quitApp).toBe(2);
  });

  it("warns only for active connected sessions and resets choice & remember state after cancelling", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    a.mock.setSessions([
      {
        sessionId: "s-pending",
        controller: { id: "c-pending", name: "Guest-Phone", platform: "ios" },
        mode: "control",
        startedAt: Date.now(),
        state: "awaiting-approval",
      },
    ]);
    await renderApp(a, "#/");

    await act(async () => {
      a.mock.triggerCloseRequested();
    });

    const dialog = await screen.findByRole("dialog", { name: "关闭主窗口" });
    expect(within(dialog).queryByRole("status")).not.toBeInTheDocument();

    // Live transition to 2 connected sessions + 1 pending session displays count = 2
    await act(async () => {
      a.mock.setSessions([
        {
          sessionId: "s-pending",
          controller: { id: "c-pending", name: "Guest-Phone", platform: "ios" },
          mode: "control",
          startedAt: Date.now(),
          state: "awaiting-approval",
        },
        {
          sessionId: "s-1",
          controller: { id: "c-1", name: "Studio-Mac", platform: "macos" },
          mode: "control",
          startedAt: Date.now(),
          state: "connected",
        },
        {
          sessionId: "s-2",
          controller: { id: "c-2", name: "iPad-Pro", platform: "ios" },
          mode: "view",
          startedAt: Date.now(),
          state: "connected",
        },
      ]);
    });

    expect(await within(dialog).findByRole("status")).toHaveTextContent(
      "当前有 2 个远程连接正在进行，直接退出将立即断开连接。",
    );

    // Mutate choice + remember, then cancel -> re-opening resets to minimize + unchecked
    const minimizeRadio = within(dialog).getByRole("radio", { name: /最小化到托盘/ });
    minimizeRadio.focus();
    await user.keyboard("{ArrowDown}");
    expect(within(dialog).getByRole("radio", { name: /直接退出程序/ })).toBeChecked();
    await user.click(within(dialog).getByRole("checkbox", { name: "记住我的选择（可在设置中修改）" }));
    await user.click(within(dialog).getByRole("button", { name: "取消" }));

    expect(screen.queryByRole("dialog", { name: "关闭主窗口" })).not.toBeInTheDocument();
    expect(a.mock.windowControlsCalls.hideToTray).toBe(0);
    expect(a.mock.windowControlsCalls.quitApp).toBe(0);

    await act(async () => {
      a.mock.triggerCloseRequested();
    });
    const reopened = await screen.findByRole("dialog", { name: "关闭主窗口" });
    expect(within(reopened).getByRole("radio", { name: /最小化到托盘/ })).toBeChecked();
    expect(within(reopened).getByRole("checkbox", { name: "记住我的选择（可在设置中修改）" })).not.toBeChecked();
  });

  it("hides immediately to tray without opening modal when settings.closeBehavior is minimize", async () => {
    const a = createMockAdapter();
    await a.updateSettings({ closeBehavior: "minimize" });
    await renderApp(a, "#/");

    await act(async () => {
      a.mock.triggerCloseRequested();
    });

    expect(screen.queryByRole("dialog", { name: "关闭主窗口" })).not.toBeInTheDocument();
    expect(a.mock.windowControlsCalls.hideToTray).toBe(1);
    expect(a.mock.windowControlsCalls.quitApp).toBe(0);
  });
});
