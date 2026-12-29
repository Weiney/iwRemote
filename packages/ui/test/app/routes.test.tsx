import { afterEach, describe, expect, it, vi } from "vitest";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { IControllerPeer } from "@iwr/protocol";
import { usePeerFactory } from "../../src/shared/context";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { cleanupApp, renderApp } from "./helpers";

vi.mock("../../src/viewer/ViewerPage", () => ({
  ViewerPage: ({ sessionId }: { sessionId: string }) => {
    const pf = usePeerFactory();
    return (
      <div data-testid="viewer" data-factory-name={pf.name}>
        {sessionId}
      </div>
    );
  },
}));

afterEach(cleanupApp);

describe("routes", () => {
  it("routes #/view/:id renders ViewerPage", async () => {
    const a = createMockAdapter();
    await renderApp(a, "#/view/abc123");

    expect(await screen.findByTestId("viewer")).toHaveTextContent("abc123");
    expect(screen.queryByRole("navigation")).not.toBeInTheDocument();
  });

  it("parseHash ignores query parameters on #/view/:sessionId and forwards peerFactory", async () => {
    const a = createMockAdapter();
    function customPeerFactory(): IControllerPeer {
      throw new Error("unused");
    }
    await renderApp(a, "#/view/abc123?foo=1", { peerFactory: customPeerFactory });

    const viewer = await screen.findByTestId("viewer");
    expect(viewer.textContent).toBe("abc123");
    expect(viewer).toHaveAttribute("data-factory-name", "customPeerFactory");
  });

  it("hash change switches pages to direct settings", async () => {
    const a = createMockAdapter();
    await renderApp(a, "#/");
    expect(await screen.findByText("远程控制设备")).toBeInTheDocument();

    await act(async () => {
      window.location.hash = "#/settings";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(await screen.findByLabelText("允许远程控制本机")).toBeInTheDocument();
    expect(screen.getByTestId("settings-advanced-toggle")).toBeInTheDocument();
  });

  it("mobile kind uses bottom tabs and has no host card", async () => {
    const a = createMockAdapter({ kind: "mobile" });
    await renderApp(a);

    expect(await screen.findByText("远程控制设备")).toBeInTheDocument();
    expect(screen.queryByText("本机设备")).not.toBeInTheDocument();
    expect(screen.getByRole("navigation")).toHaveAttribute("data-layout", "tabs");
  });

  it("mobile Shell resets .iwr-content.scrollTop to 0 when switching tabs", async () => {
    const a = createMockAdapter({ kind: "mobile", canHost: false });
    await renderApp(a, "#/");

    const content = document.querySelector(".iwr-content") as HTMLElement;
    expect(content).not.toBeNull();
    content.scrollTop = 240;

    await act(async () => {
      window.location.hash = "#/devices";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(await screen.findByRole("heading", { level: 1, name: "设备列表" })).toBeInTheDocument();
    expect(content.scrollTop).toBe(0);

    content.scrollTop = 180;
    await act(async () => {
      window.location.hash = "#/settings";
      window.dispatchEvent(new HashChangeEvent("hashchange"));
    });
    expect(await screen.findByRole("heading", { level: 1, name: "设置" })).toBeInTheDocument();
    expect(content.scrollTop).toBe(0);
  });
});

describe("devices (全部 | 局域网在线 | 地址簿 | 最近连接)", () => {
  it("renders filter tabs including 局域网在线, adds address book entry with addr + fingerprint, and 1-click connects", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/devices");

    // Verify all 4 filter tabs
    expect(await screen.findByRole("button", { name: "全部" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "局域网在线" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "地址簿" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "最近连接" })).toBeInTheDocument();

    // Filter to 局域网在线 and check discovered peer
    await user.click(screen.getByRole("button", { name: "局域网在线" }));
    const lanRegion = screen.getByRole("region", { name: "局域网在线" });
    expect(within(lanRegion).getByText("Office-PC")).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "地址簿" })).not.toBeInTheDocument();

    // Switch back to 全部 and add an AddressBook entry
    await user.click(screen.getByRole("button", { name: "全部" }));
    await user.click(screen.getByRole("button", { name: "添加设备" }));
    const dialog = screen.getByRole("dialog");
    await user.type(within(dialog).getByLabelText("备注名"), "办公室工作站");
    await user.type(within(dialog).getByLabelText("目标地址"), "192.168.1.120:21120");
    await user.type(within(dialog).getByLabelText("设备指纹"), "b2c3d4e5f6071829");
    await user.type(within(dialog).getByLabelText("说明"), "工位电脑");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));

    const book = await screen.findByRole("region", { name: "地址簿" });
    expect(await within(book).findByText("办公室工作站")).toBeInTheDocument();
    const savedBook = await a.listAddressBook();
    expect(savedBook).toHaveLength(1);
    expect(savedBook[0]).toMatchObject({
      addr: "192.168.1.120:21120",
      fingerprint: "b2c3d4e5f6071829",
      alias: "办公室工作站",
      note: "工位电脑",
    });

    await user.click(within(book).getByRole("button", { name: "连接" }));
    await waitFor(() => expect(a.mock.viewerOpened).toHaveLength(1));
    expect(a.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.120:21120",
      expectedFingerprint: "b2c3d4e5f6071829",
    });
  });

  it("address book delete removes entry", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await a.upsertAddressBook({ id: "ab-1", addr: "192.168.1.88:21120", alias: "办公室" });
    await renderApp(a, "#/devices");

    await user.click(await screen.findByRole("button", { name: "地址簿" }));
    const book = await screen.findByRole("region", { name: "地址簿" });
    await user.click(await within(book).findByRole("button", { name: "删除" }));
    await waitFor(() => expect(within(book).queryByText("办公室")).not.toBeInTheDocument());
    expect(await a.listAddressBook()).toEqual([]);
  });

  it("address book edit updates addr and fingerprint in place", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await a.upsertAddressBook({
      id: "ab-edit",
      addr: "192.168.1.88:21120",
      alias: "旧名字",
      note: "旧说明",
    });
    await renderApp(a, "#/devices");

    await user.click(await screen.findByRole("button", { name: "地址簿" }));
    const book = await screen.findByRole("region", { name: "地址簿" });
    await user.click(await within(book).findByRole("button", { name: "编辑" }));

    const dialog = screen.getByRole("dialog");
    const aliasInput = within(dialog).getByLabelText("备注名");
    const addrInput = within(dialog).getByLabelText("目标地址");
    await user.clear(aliasInput);
    await user.type(aliasInput, "新名字");
    await user.clear(addrInput);
    await user.type(addrInput, "10.0.0.55:21125");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));

    expect(await within(book).findByText("新名字")).toBeInTheDocument();
    expect(await a.listAddressBook()).toEqual([
      {
        id: "ab-edit",
        addr: "10.0.0.55:21125",
        alias: "新名字",
        note: "旧说明",
      },
    ]);
  });

  it("1-click 收藏至地址簿 prefills AddressDialog, pasting iwr:// auto-fills fields & password, clickable fingerprint copies with toast, and live onRecents/onAddressBook sync updates views", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    let pushBook: ((entries: Awaited<ReturnType<typeof a.listAddressBook>>) => void) | null = null;
    let pushRecents: ((entries: Awaited<ReturnType<typeof a.listRecents>>) => void) | null = null;
    a.onAddressBook = (cb) => {
      pushBook = cb;
      return () => {
        pushBook = null;
      };
    };
    a.onRecents = (cb) => {
      pushRecents = cb;
      return () => {
        pushRecents = null;
      };
    };

    await renderApp(a, "#/devices");

    // Clickable truncated fingerprint copies full 16-hex fingerprint and shows toast
    const lanRegion = await screen.findByRole("region", { name: "局域网在线" });
    const fpBtn = within(lanRegion).getByRole("button", { name: "点击复制完整设备指纹: f1e2…9788" });
    expect(fpBtn).toHaveAttribute("title", "点击复制完整设备指纹");
    expect(fpBtn).toHaveTextContent("f1e2…9788");
    await user.click(fpBtn);
    expect(a.mock.clipboard).toBe("f1e2d3c4b5a69788");
    expect(await screen.findByRole("status")).toHaveTextContent("已复制设备指纹");

    // 1-click 收藏至地址簿 opens prefilled AddressDialog
    await user.click(within(lanRegion).getByRole("button", { name: "收藏至地址簿" }));
    const dialog = await screen.findByRole("dialog", { name: "添加设备" });
    expect(within(dialog).getByLabelText("备注名")).toHaveValue("Office-PC");
    expect(within(dialog).getByLabelText("目标地址")).toHaveValue("192.168.1.88:21120");
    expect(within(dialog).getByLabelText("设备指纹")).toHaveValue("f1e2d3c4b5a69788");
    await user.click(within(dialog).getByRole("button", { name: "保存" }));

    const bookRegion = await screen.findByRole("region", { name: "地址簿" });
    expect(within(bookRegion).queryByText("Office-PC")).not.toBeInTheDocument();
    // Saved peer's bookmark button switches to 编辑地址簿 and opens edit modal
    await user.click(within(lanRegion).getByRole("button", { name: "编辑地址簿" }));
    const editDialog = await screen.findByRole("dialog", { name: "编辑设备" });
    await user.click(within(editDialog).getByRole("button", { name: "取消" }));

    // Pasting iwr://connect?... into AddressDialog auto-fills addr, altAddrs, fingerprint, alias & saves password
    await user.click(screen.getByRole("button", { name: "添加设备" }));
    const addDialog = await screen.findByRole("dialog", { name: "添加设备" });
    const addrInput = within(addDialog).getByLabelText("目标地址");
    await user.click(addrInput);
    await user.paste(
      "iwr://connect?addr=10.0.0.42%3A21120&alt=100.64.0.42%3A21120&fp=1122334455667788&pwd=linkpw99&name=Lab-Mac",
    );
    expect(addrInput).toHaveValue("10.0.0.42:21120");
    expect(within(addDialog).getByLabelText("设备指纹")).toHaveValue("1122334455667788");
    expect(within(addDialog).getByLabelText("备注名")).toHaveValue("Lab-Mac");
    expect(await screen.findByRole("status")).toHaveTextContent("已自动识别直连链接信息");

    await user.click(within(addDialog).getByRole("button", { name: "保存" }));
    await waitFor(async () => {
      expect(await a.getSavedPassword("10.0.0.42:21120")).toBe("linkpw99");
      expect(await a.getSavedPassword("1122334455667788")).toBe("linkpw99");
    });
    const savedList = await a.listAddressBook();
    expect(savedList.find((e) => e.alias === "Lab-Mac")).toMatchObject({
      addr: "10.0.0.42:21120",
      altAddrs: ["100.64.0.42:21120"],
      fingerprint: "1122334455667788",
    });

    // Live multi-window sync pushes update DevicesPage immediately without focus/reload
    await act(async () => {
      pushBook?.([
        ...savedList,
        { id: "synced-1", alias: "远端同步主机", addr: "10.1.2.3:21120" },
      ]);
      pushRecents?.([
        { addr: "10.9.8.7:21120", name: "实时最近设备", platform: "macos", lastConnected: Date.now() },
      ]);
    });
    expect(await within(bookRegion).findByText("远端同步主机")).toBeInTheDocument();
    const recentsRegion = screen.getByRole("region", { name: "最近连接" });
    expect(await within(recentsRegion).findByText("实时最近设备")).toBeInTheDocument();
  });

  it("defaults DevicesPage connect to virtualDisplay: 'auto' on mobile while leaving desktop physical by default", async () => {
    const user = userEvent.setup();
    const mobile = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    await renderApp(mobile, "#/devices");

    const lanRegion = await screen.findByRole("region", { name: "局域网在线" });
    await user.click(within(lanRegion).getByRole("button", { name: "连接" }));
    await waitFor(() => expect(mobile.mock.viewerOpened).toHaveLength(1));
    expect(mobile.mock.viewerOpened[0]).toMatchObject({
      addr: "192.168.1.88:21120",
      virtualDisplay: "auto",
    });
  });

  it("groups trailing row action buttons inside .iwr-list__actions across LAN, Address Book, and Recents", async () => {
    const a = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
    await a.upsertAddressBook({ id: "ab-group", alias: "Studio-Mac", addr: "192.168.1.20:21120" });
    await a.addRecent({
      addr: "192.168.1.30:21120",
      name: "Workstation-4090",
      platform: "windows",
      lastConnected: Date.now(),
    });
    await renderApp(a, "#/devices");

    for (const regionName of ["局域网在线", "地址簿", "最近连接"]) {
      const region = await screen.findByRole("region", { name: regionName });
      const row = region.querySelector(".iwr-list__item");
      expect(row).not.toBeNull();
      const actions = row!.querySelector(".iwr-list__actions");
      expect(actions).not.toBeNull();
      const buttons = actions!.querySelectorAll("button");
      expect(buttons.length).toBeGreaterThanOrEqual(4);
      expect(buttons[buttons.length - 1]).toHaveTextContent("连接");
    }

    // LAN peer Connect button does not use primary fill (Add Device is the sole primary CTA)
    const lanRegion = screen.getByRole("region", { name: "局域网在线" });
    expect(within(lanRegion).getByRole("button", { name: "连接" })).not.toHaveClass("iwr-btn--primary");
  });

  it("mobile DevicesPage renders inline search + Add Device row and unified single empty state when all lists are empty under 全部", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false, lanPeers: [] });
    await renderApp(a, "#/devices");

    const searchRow = document.querySelector(".iwr-devices__search-row");
    expect(searchRow).not.toBeNull();
    expect(within(searchRow as HTMLElement).getByLabelText("搜索设备")).toBeInTheDocument();
    expect(within(searchRow as HTMLElement).getByRole("button", { name: "添加设备" })).toBeInTheDocument();

    expect(await screen.findByRole("heading", { name: "暂无设备" })).toBeInTheDocument();
    expect(document.querySelectorAll(".iwr-devices__unified-empty")).toHaveLength(1);
    expect(screen.queryByRole("region", { name: "局域网在线" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "地址簿" })).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "最近连接" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "刷新局域网" }));
    expect(a.mock.probeLanCalls).toBe(1);
  });

  it("renders <main> before bottom tab <nav> for logical reading order and tracks navigator.onLine offline pill in client shells", async () => {
    const origOnLine = Object.getOwnPropertyDescriptor(Navigator.prototype, "onLine");
    let onlineValue = false;
    Object.defineProperty(Navigator.prototype, "onLine", {
      configurable: true,
      get: () => onlineValue,
    });
    try {
      const mobile = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      await renderApp(mobile, "#/");

      // HomePage renders an sr-only h1 landmark for navigation
      expect(screen.getByRole("heading", { level: 1, name: "远程控制" })).toBeInTheDocument();

      // DOM order: <main> precedes <nav data-layout="tabs">
      const body = document.querySelector(".iwr-shell__body")!;
      const children = Array.from(body.children);
      expect(children[0]!.tagName.toLowerCase()).toBe("main");
      expect(children[1]!.tagName.toLowerCase()).toBe("nav");

      // Address input has mobile URL keyboard hints
      const addrInput = await screen.findByLabelText("目标地址");
      expect(addrInput).toHaveAttribute("inputmode", "url");
      expect(addrInput).toHaveAttribute("autocapitalize", "none");
      expect(addrInput).toHaveAttribute("autocorrect", "off");

      // Offline pill reflects navigator.onLine === false and updates to 在线 when back online
      expect(screen.getByText("离线")).toBeInTheDocument();
      await act(async () => {
        onlineValue = true;
        window.dispatchEvent(new Event("online"));
      });
      expect(screen.getByText("在线")).toBeInTheDocument();
    } finally {
      if (origOnLine) Object.defineProperty(Navigator.prototype, "onLine", origOnLine);
      else delete (Navigator.prototype as { onLine?: boolean }).onLine;
    }
  });

  it("guards dirty AddressDialog against accidental Escape/Cancel dismissal until confirmed", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/devices");

    // Clean Cancel closes immediately without confirmation
    await user.click(await screen.findByRole("button", { name: "添加设备" }));
    const cleanDialog = await screen.findByRole("dialog", { name: "添加设备" });
    await user.click(within(cleanDialog).getByRole("button", { name: "取消" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    await user.click(screen.getByRole("button", { name: "添加设备" }));
    const dialog = await screen.findByRole("dialog", { name: "添加设备" });
    const aliasInput = within(dialog).getByLabelText("备注名");
    await user.type(aliasInput, "未保存的主机");

    // Pressing Escape when dirty shows inline discard confirmation instead of closing
    await user.keyboard("{Escape}");
    expect(await within(dialog).findByText("有未保存的修改，确定放弃吗？")).toBeInTheDocument();

    // Keeping edits dismisses prompt and retains input value
    await user.click(within(dialog).getByRole("button", { name: "继续编辑" }));
    expect(within(dialog).queryByText("有未保存的修改，确定放弃吗？")).not.toBeInTheDocument();
    expect(aliasInput).toHaveValue("未保存的主机");

    // Confirming discard closes the dialog cleanly
    await user.keyboard("{Escape}");
    await user.click(within(dialog).getByRole("button", { name: "放弃修改" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    // Clicking Cancel when dirty also prompts confirmation and closes after clicking 放弃修改
    await user.click(screen.getByRole("button", { name: "添加设备" }));
    const dialog2 = await screen.findByRole("dialog", { name: "添加设备" });
    await user.type(within(dialog2).getByLabelText("备注名"), "取消确认");
    await user.click(within(dialog2).getByRole("button", { name: "取消" }));
    expect(await within(dialog2).findByText("有未保存的修改，确定放弃吗？")).toBeInTheDocument();
    await user.click(within(dialog2).getByRole("button", { name: "放弃修改" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("manages saved OS unlock credential inside AddressDialog via metadata + auth-gated policy/clear without loading plaintext", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    const fp = "a1b2c3d4e5f60718";
    await a.upsertAddressBook({
      id: "ab-unlock",
      addr: "192.168.1.99:21120",
      fingerprint: fp,
      alias: "Workstation",
    });
    await a.setSavedUnlockCredential!(fp, { password: "win-login-pw", autoUnlock: false });
    const metaSpy = vi.spyOn(a, "getSavedUnlockMeta");
    const rawSpy = vi.spyOn(a, "getSavedUnlockCredential");
    const updateAutoSpy = vi.spyOn(a, "updateSavedUnlockAuto");
    const removeSpy = vi.spyOn(a, "removeSavedUnlockCredential");

    let nextAuth: { ok: boolean; error?: "canceled" } = { ok: false, error: "canceled" };
    a.mock.setLocalAuthHandler(() => nextAuth);

    await renderApp(a, "#/devices");
    const book = await screen.findByRole("region", { name: "地址簿" });
    await user.click(await within(book).findByRole("button", { name: "编辑" }));

    const dialog = await screen.findByRole("dialog", { name: "编辑设备" });
    expect(await within(dialog).findByTestId("device-unlock-cred-row")).toBeInTheDocument();
    expect(within(dialog).getByText("已保存系统解锁密码")).toBeInTheDocument();
    expect(metaSpy).toHaveBeenCalledWith(fp);
    expect(rawSpy).not.toHaveBeenCalled();

    // Canceled auth preserves switch state and saved credential
    const autoSwitch = within(dialog).getByRole("switch", { name: "连入自动解锁" });
    expect(autoSwitch).not.toBeChecked();
    await user.click(autoSwitch);
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("已取消本机验证");
    expect(autoSwitch).not.toBeChecked();

    // Allowed auth flips autoUnlock=true
    nextAuth = { ok: true };
    await user.click(autoSwitch);
    await waitFor(async () =>
      expect(await a.getSavedUnlockCredential!(fp)).toEqual({
        password: "win-login-pw",
        autoUnlock: true,
      }),
    );
    expect(updateAutoSpy).toHaveBeenCalledWith(fp, true, expect.objectContaining({ targetKey: fp }));

    await user.click(within(dialog).getByRole("button", { name: "清除解锁密码" }));
    await waitFor(() => expect(within(dialog).queryByTestId("device-unlock-cred-row")).not.toBeInTheDocument());
    expect(removeSpy).toHaveBeenCalledWith(fp, expect.objectContaining({ targetKey: fp }));
    expect(await a.getSavedUnlockCredential!(fp)).toBeNull();
  });
});
