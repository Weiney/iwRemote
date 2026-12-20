import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  createNativeDesktopAdapter,
  defaultSettings,
  fromBase64,
  type NativeBridge,
  type NativeBridgeEvent,
  type NativeDesktopAdapter,
} from "../src/native-adapter";
import { resolveAdapter } from "../src/main";

function createMockNativeBridge(
  handler?: (method: string, params: unknown, emit: (event: string, payload: unknown) => void) => unknown | Promise<unknown>,
) {
  const calls: { method: string; params: unknown }[] = [];
  const listeners = new Set<(evt: NativeBridgeEvent) => void>();

  const emit = (event: string, payload: unknown) => {
    for (const cb of [...listeners]) {
      cb({ event, payload });
    }
  };

  const bridge: NativeBridge = {
    async invoke<T>(method: string, params?: unknown): Promise<T> {
      calls.push({ method, params });
      if (handler) {
        return (await handler(method, params, emit)) as T;
      }
      return undefined as T;
    },
    onEvent(cb) {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
  };

  return { bridge, calls, emit, listeners };
}

const activeAdapters: NativeDesktopAdapter[] = [];

afterEach(() => {
  for (const a of activeAdapters.splice(0)) {
    a.dispose();
  }
  delete window.__IWR_NATIVE__;
  delete window.__IWR_NATIVE_BOOT__;
});

describe("createNativeDesktopAdapter (window.__IWR_NATIVE__)", () => {
  it("exposes desktop capabilities, synchronous client identity, and window controls", async () => {
    window.__IWR_NATIVE_BOOT__ = {
      platform: "windows",
      appVersion: "3.0.0",
      clientId: "0123456789abcdef",
      deviceName: "Workstation-Win",
    };

    const settings = defaultSettings("Workstation-Win");
    const { bridge, calls } = createMockNativeBridge((method) => {
      if (method === "app.bootstrap") {
        return {
          platform: "windows",
          appVersion: "3.0.0",
          clientId: "0123456789abcdef",
          settings,
        };
      }
      return null;
    });

    const adapter = createNativeDesktopAdapter(bridge);
    activeAdapters.push(adapter);

    expect(adapter.kind).toBe("desktop");
    expect(adapter.canHost).toBe(true);
    expect(adapter.platform).toBe("windows");
    expect(adapter.appVersion).toBe("3.0.0");
    expect(adapter.getClientIdentity()).toEqual({
      id: "0123456789abcdef",
      name: "Workstation-Win",
      platform: "windows",
    });

    await adapter.ready;

    adapter.windowControls?.minimize();
    adapter.windowControls?.toggleMaximize();
    adapter.windowControls?.startDrag?.();
    adapter.windowControls?.hideToTray?.();
    adapter.windowControls?.openMainWindow?.();
    adapter.windowControls?.quitApp?.();
    adapter.windowControls?.setBarExpanded?.(false);
    adapter.windowControls?.close();

    expect(calls.map((c) => c.method)).toEqual([
      "app.bootstrap",
      "window.minimize",
      "window.toggleMaximize",
      "window.drag",
      "window.hideToTray",
      "window.openMain",
      "app.quit",
      "window.setBarExpanded",
      "window.close",
    ]);
  });

  it("includes normalized hostFingerprint in getClientIdentity and bridges viewer.reportTarget", async () => {
    window.__IWR_NATIVE_BOOT__ = {
      platform: "macos",
      appVersion: "3.1.4",
      clientId: "0123456789abcdef",
      hostFingerprint: " AABBCCDD11223344 ",
      deviceName: "Workstation-Mac",
    };

    const settings = defaultSettings("Workstation-Mac");
    const { bridge, calls } = createMockNativeBridge((method) => {
      if (method === "app.bootstrap") {
        return {
          platform: "macos",
          appVersion: "3.1.4",
          clientId: "0123456789abcdef",
          settings,
          listenStatus: {
            listening: true,
            port: 21120,
            fingerprint: "aabbccdd11223344",
            addrs: ["192.0.2.10:21120"],
          },
        };
      }
      return { ok: true };
    });

    const adapter = createNativeDesktopAdapter(bridge);
    activeAdapters.push(adapter);

    expect(adapter.getClientIdentity()).toEqual({
      id: "0123456789abcdef",
      name: "Workstation-Mac",
      platform: "macos",
      hostFingerprint: "aabbccdd11223344",
    });

    await adapter.ready;
    await adapter.reportViewerTarget?.("sess-1", {
      fingerprint: "5566778899AABBCC",
      mode: "control",
    });
    await adapter.reportViewerTarget?.("sess-1", null);

    expect(calls.filter((c) => c.method === "viewer.reportTarget")).toEqual([
      {
        method: "viewer.reportTarget",
        params: { sessionId: "sess-1", fingerprint: "5566778899aabbcc", mode: "control" },
      },
      {
        method: "viewer.reportTarget",
        params: { sessionId: "sess-1", fingerprint: null },
      },
    ]);
  });

  it("bridges settings, LAN discovery, host controls, and live push events without duplicate emissions", async () => {
    let currentSettings = defaultSettings("Studio-Host");
    const { bridge, calls, emit } = createMockNativeBridge((method, params, push) => {
      switch (method) {
        case "app.bootstrap":
          return {
            platform: "windows",
            appVersion: "3.0.0",
            clientId: "fedcba9876543210",
            settings: currentSettings,
          };
        case "settings.get":
          return currentSettings;
        case "settings.update":
          currentSettings = { ...currentSettings, ...(params as object) };
          push("settings:changed", currentSettings);
          return currentSettings;
        case "host.listenStatus":
          return {
            listening: true,
            port: 21120,
            addrs: ["192.168.1.50:21120"],
            fingerprint: "a1b2c3d4e5f60718",
          };
        case "lan.list":
          return [
            {
              fingerprint: "1122334455667788",
              name: "Peer-Mac",
              platform: "macos",
              port: 21120,
              addrs: ["192.168.1.60:21120"],
              lastSeenMs: 1700000000000,
            },
          ];
        case "lan.probe":
          return { ok: true };
        case "host.passwords":
          return { temp: "abc234", hasPermanent: false };
        case "host.refresh":
          return "xyz789";
        case "host.setPermanent":
          return { ok: true };
        case "host.sessions":
          return [];
        case "host.vdStatus":
          return {
            supported: true,
            driver: "simulated",
            maxDisplays: 4,
            displays: [],
            privacyCurtain: false,
            privacyCurtainPolicy: "auto",
          };
        case "host.vdCreate":
          return {
            id: "vdd-1",
            name: "Virtual Display 1",
            width: 1920,
            height: 1080,
            scaleFactor: 1,
            primary: false,
            virtual: true,
          };
        case "host.privacySet":
          return Boolean((params as { enabled: boolean }).enabled);
        case "host.privacyPolicySet":
          return (params as { policy: string }).policy;
        default:
          return null;
      }
    });

    const adapter = createNativeDesktopAdapter(bridge);
    activeAdapters.push(adapter);
    await adapter.ready;

    const seenSettings: number[] = [];
    adapter.onSettings((s) => seenSettings.push(s.listenPort));

    const updated = await adapter.updateSettings({ listenPort: 21125, deviceName: "Renamed-PC" });
    expect(updated.listenPort).toBe(21125);
    expect(seenSettings).toEqual([21125]);
    expect(adapter.getClientIdentity().name).toBe("Renamed-PC");

    const listenStatus = await adapter.getHostListenStatus!();
    expect(listenStatus.port).toBe(21120);

    const listenEvents: number[] = [];
    adapter.onHostListenStatus!((st) => listenEvents.push(st.port));
    emit("host:listen-status", {
      listening: true,
      port: 21125,
      addrs: ["192.168.1.50:21125"],
      fingerprint: "a1b2c3d4e5f60718",
    });
    expect(listenEvents).toEqual([21125]);

    const peers = await adapter.listLanPeers!();
    expect(peers).toEqual([
      {
        fingerprint: "1122334455667788",
        name: "Peer-Mac",
        platform: "macos",
        port: 21120,
        addrs: ["192.168.1.60:21120"],
        lastSeen: 1700000000000,
      },
    ]);
    await adapter.probeLanPeers!();

    expect(await adapter.host!.getPasswords()).toEqual({ temp: "abc234", hasPermanent: false });
    expect(await adapter.host!.refreshTempPassword()).toBe("xyz789");
    await adapter.host!.setPermanentPassword("strongpass");
    expect(await adapter.host!.createVirtualDisplay!({ preset: "desktop" })).toMatchObject({ id: "vdd-1" });
    expect(await adapter.host!.setPrivacyCurtain!(true)).toBe(true);
    expect(await adapter.host!.setPrivacyCurtainPolicy!("auto")).toBe("auto");
    expect(await adapter.host!.setPrivacyCurtainPolicy!("always")).toBe("always");
    expect(calls.filter((c) => c.method === "host.privacyPolicySet").map((c) => c.params)).toEqual([
      { policy: "auto" },
      { policy: "always" },
    ]);
    await adapter.host!.resetOsPermissions!("screen");
    await adapter.host!.launchSnugCompanion!();

    const incomingSeen: string[] = [];
    adapter.host!.onIncoming((req) => incomingSeen.push(req.sessionId));
    emit("host:incoming", {
      sessionId: "sess-99",
      from: { id: "0011223344556677", name: "iPhone", platform: "ios" },
      remoteAddr: "192.168.1.99:54000",
      mode: "control",
      expiresAt: Date.now() + 30_000,
    });
    expect(incomingSeen).toEqual(["sess-99"]);

    const osPermsSeen: { screen: string; accessibility: string }[] = [];
    const offOsPerms = adapter.host!.onOsPermissions!((perms) => osPermsSeen.push(perms));
    emit("host:os-permissions", { screen: "denied", accessibility: "granted" });
    emit("host:os-permissions", { screen: "invalid-state", accessibility: "granted" });
    emit("host:os-permissions", { screen: "granted" });
    emit("host:os-permissions", { screen: "granted", accessibility: "granted" });
    expect(osPermsSeen).toEqual([
      { screen: "denied", accessibility: "granted" },
      { screen: "granted", accessibility: "granted" },
    ]);
    offOsPerms();
    emit("host:os-permissions", { screen: "denied", accessibility: "denied" });
    expect(osPermsSeen).toHaveLength(2);

    expect(calls.some((c) => c.method === "lan.probe")).toBe(true);
    expect(calls.some((c) => c.method === "host.setPermanent")).toBe(true);
    expect(calls.find((c) => c.method === "host.resetOsPermissions")?.params).toEqual({ kind: "screen" });
    expect(calls.some((c) => c.method === "host.launchSnug")).toBe(true);
  });

  it("resolveAdapter detects iPadOS desktop-class Safari/WKWebView as mobile ios", () => {
    const origUa = navigator.userAgent;
    const origTouch = navigator.maxTouchPoints;
    Object.defineProperty(navigator, "userAgent", {
      configurable: true,
      value: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15",
    });
    Object.defineProperty(navigator, "maxTouchPoints", {
      configurable: true,
      value: 5,
    });
    try {
      const ipadAdapter = resolveAdapter();
      expect(ipadAdapter.kind).toBe("mobile");
      expect(ipadAdapter.platform).toBe("ios");
      if ("dispose" in ipadAdapter && typeof ipadAdapter.dispose === "function") {
        ipadAdapter.dispose();
      }
    } finally {
      Object.defineProperty(navigator, "userAgent", { configurable: true, value: origUa });
      Object.defineProperty(navigator, "maxTouchPoints", { configurable: true, value: origTouch });
    }
  });

  it("streams chunked downloads, reveals files, routes viewer params, and consumes deep links", async () => {
    const receivedChunks: Uint8Array[] = [];
    let initialDeepLink: unknown = {
      addr: "192.168.1.77:21120",
      altAddrs: [],
      fingerprint: "abcdef0123456789",
      virtualDisplay: "auto",
    };

    const { bridge, calls, emit } = createMockNativeBridge((method, params) => {
      switch (method) {
        case "app.bootstrap":
          return {
            platform: "windows",
            appVersion: "3.0.0",
            clientId: "1234567890abcdef",
            settings: defaultSettings("PC"),
          };
        case "files.saveDownloadChunk": {
          const p = params as { downloadId: string; name: string; chunkBase64: string };
          receivedChunks.push(fromBase64(p.chunkBase64));
          return { written: receivedChunks[receivedChunks.length - 1]!.length };
        }
        case "files.finishDownload":
          return { path: "C:\\Users\\test\\Downloads\\iwRemote\\report.pdf" };
        case "files.abortDownload":
          return { ok: true };
        case "app.consumeInitialDeepLink": {
          const next = initialDeepLink;
          initialDeepLink = null;
          return next;
        }
        case "viewer.takeParams":
          return {
            sessionId: "v-1",
            addr: "192.168.1.77:21120",
            mode: "control",
          };
        default:
          return { ok: true };
      }
    });

    const adapter = createNativeDesktopAdapter(bridge);
    activeAdapters.push(adapter);
    await adapter.ready;

    const sink = await adapter.createDownloadSink("report.pdf", 8);
    await sink.write(new Uint8Array([1, 2, 3, 4]));
    await sink.write(new Uint8Array([5, 6, 7, 8]));
    const savedPath = await sink.close();
    expect(savedPath).toBe("C:\\Users\\test\\Downloads\\iwRemote\\report.pdf");
    expect(receivedChunks).toEqual([new Uint8Array([1, 2, 3, 4]), new Uint8Array([5, 6, 7, 8])]);

    adapter.revealDownload?.(savedPath);
    expect(calls.find((c) => c.method === "files.revealDownload")?.params).toEqual({
      path: savedPath,
    });

    const abortedSink = await adapter.createDownloadSink("temp.bin", 4);
    await abortedSink.abort();
    expect(calls.some((c) => c.method === "files.abortDownload")).toBe(true);

    await adapter.openViewer({
      sessionId: "v-1",
      addr: "192.168.1.77:21120",
      mode: "control",
    });
    expect(await adapter.takeViewerParams("v-1")).toMatchObject({ sessionId: "v-1" });
    await adapter.setFullscreen(true);
    adapter.closeViewer();

    expect(await adapter.consumeInitialDeepLink!()).toMatchObject({
      addr: "192.168.1.77:21120",
      fingerprint: "abcdef0123456789",
    });
    expect(await adapter.consumeInitialDeepLink!()).toBeNull();

    const liveLinks = vi.fn();
    adapter.onDeepLink!(liveLinks);
    emit("app:deep-link", "iwr://connect?addr=10.0.0.5:21120&fp=0123456789abcdef");
    expect(liveLinks).toHaveBeenCalledWith(
      expect.objectContaining({
        addr: "10.0.0.5:21120",
        fingerprint: "0123456789abcdef",
      }),
    );
  });

  it("integrates real crates/iwr-desktop/src/bridge.js and auto-detects window.__IWR_NATIVE__ in main.tsx", async () => {
    // Without window.__IWR_NATIVE__, resolveAdapter() returns web BrowserAdapter
    const webAdapter = resolveAdapter();
    expect(webAdapter.kind).toBe("web");
    expect(webAdapter.canHost).toBe(false);
    if ("dispose" in webAdapter && typeof webAdapter.dispose === "function") {
      webAdapter.dispose();
    }

    // Inject wry's window.ipc.postMessage and run real bridge.js
    const posted: { id: number; method: string; params: unknown }[] = [];
    const win = window as unknown as Record<string, unknown>;
    win.ipc = {
      postMessage(raw: string) {
        const parsed = JSON.parse(raw) as { id: number; method: string; params: unknown };
        posted.push(parsed);
        const dispatch = win.__IWR_NATIVE_DISPATCH__ as (msg: unknown) => void;
        if (parsed.method === "app.bootstrap") {
          dispatch({
            type: "response",
            id: parsed.id,
            ok: true,
            result: {
              platform: "windows",
              appVersion: "3.0.0",
              clientId: "abcdef0123456789",
              settings: defaultSettings("Native-Box"),
            },
          });
        } else if (parsed.method === "settings.get") {
          dispatch({
            type: "response",
            id: parsed.id,
            ok: true,
            result: defaultSettings("Native-Box"),
          });
        }
      },
    };

    const bridgeJs = readFileSync(
      resolve(__dirname, "../../../crates/iwr-desktop/src/bridge.js"),
      "utf-8",
    );
    new Function(bridgeJs)();

    const desktopAdapter = resolveAdapter() as NativeDesktopAdapter;
    activeAdapters.push(desktopAdapter);
    expect(desktopAdapter.kind).toBe("desktop");
    expect(desktopAdapter.canHost).toBe(true);

    await desktopAdapter.ready;
    expect((await desktopAdapter.getSettings()).deviceName).toBe("Native-Box");

    const seenPeers: unknown[] = [];
    desktopAdapter.onLanPeers!((p) => seenPeers.push(p));
    (win.__IWR_NATIVE_DISPATCH__ as (msg: unknown) => void)({
      type: "event",
      event: "lan:peers",
      payload: [
        {
          fingerprint: "0011223344556677",
          name: "LAN-Host",
          platform: "windows",
          port: 21120,
          addrs: ["192.168.1.10:21120"],
          lastSeen: 1700000200000,
        },
      ],
    });
    expect(seenPeers).toHaveLength(1);
    expect(posted.some((p) => p.method === "settings.get")).toBe(true);

    delete win.ipc;
    delete win.__IWR_NATIVE_DISPATCH__;
  });

  it("mirrors writeClipboard to navigator.clipboard on non-Windows desktop platforms", async () => {
    const writeSpy = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: writeSpy,
        readText: vi.fn().mockResolvedValue("from-webview"),
      },
    });

    const { bridge, calls } = createMockNativeBridge((method) => {
      if (method === "clipboard.read") return "";
      return { ok: true };
    });

    const macAdapter = createNativeDesktopAdapter(bridge, { platform: "macos" });
    activeAdapters.push(macAdapter);
    await macAdapter.ready;

    await macAdapter.writeClipboard("hello-mac");
    expect(calls.some((c) => c.method === "clipboard.write")).toBe(true);
    expect(writeSpy).toHaveBeenCalledWith("hello-mac");
    expect(await macAdapter.readClipboard()).toBe("from-webview");
  });

  it("subscribes to library:recents-changed and library:book-changed and deduplicates deep links", async () => {
    const initialLink = { addr: "192.168.1.90:21120", fingerprint: "0123456789abcdef" };
    let pendingInitial: unknown = initialLink;
    const { bridge, emit } = createMockNativeBridge((method) => {
      if (method === "app.consumeInitialDeepLink") {
        const next = pendingInitial;
        pendingInitial = null;
        return next;
      }
      return null;
    });

    const adapter = createNativeDesktopAdapter(bridge);
    activeAdapters.push(adapter);
    await adapter.ready;

    const seenRecents: unknown[] = [];
    const seenBooks: unknown[] = [];
    const offRecents = adapter.onRecents!((list) => seenRecents.push(list));
    const offBook = adapter.onAddressBook!((list) => seenBooks.push(list));

    emit("library:recents-changed", [
      { addr: "192.168.1.50:21120", name: "Host-A", platform: "windows", lastConnected: 12345 },
    ]);
    emit("library:book-changed", [
      { id: "ab-9", addr: "10.0.0.2:21120", alias: "Lab" },
    ]);

    expect(seenRecents).toEqual([
      [{ addr: "192.168.1.50:21120", name: "Host-A", platform: "windows", lastConnected: 12345 }],
    ]);
    expect(seenBooks).toEqual([[{ id: "ab-9", addr: "10.0.0.2:21120", alias: "Lab" }]]);
    offRecents();
    offBook();

    // Deep link delivered via event is not returned a second time by consumeInitialDeepLink
    const delivered: unknown[] = [];
    adapter.onDeepLink!((link) => delivered.push(link));
    emit("app:deep-link", initialLink);
    expect(delivered).toEqual([initialLink]);
    expect(await adapter.consumeInitialDeepLink!()).toBeNull();

    // Duplicate immediate event for the same link is suppressed
    emit("app:deep-link", initialLink);
    expect(delivered).toHaveLength(1);
  });

  it("normalizes closeBehavior on settings reads/pushes and dispatches window:close-requested events", async () => {
    const rawSettings: Record<string, unknown> = {
      ...defaultSettings("Desktop-Close"),
      closeBehavior: "invalid-mode",
    };
    const { bridge, emit } = createMockNativeBridge((method) => {
      if (method === "settings.get") return rawSettings;
      return null;
    });

    const adapter = createNativeDesktopAdapter(bridge);
    activeAdapters.push(adapter);
    await adapter.ready;

    const loaded = await adapter.getSettings();
    expect(loaded.closeBehavior).toBe("ask");

    const pushedBehaviors: string[] = [];
    adapter.onSettings((s) => pushedBehaviors.push(s.closeBehavior));
    emit("settings:changed", { ...defaultSettings("Desktop-Close"), closeBehavior: "minimize" });
    emit("settings:changed", { ...defaultSettings("Desktop-Close"), closeBehavior: "quit" });
    emit("settings:changed", { ...defaultSettings("Desktop-Close"), closeBehavior: undefined });
    expect(pushedBehaviors).toEqual(["minimize", "quit", "ask"]);

    let closeReqCount = 0;
    const onCloseReq = adapter.windowControls?.onCloseRequested;
    expect(onCloseReq).toBeTypeOf("function");
    const offClose = onCloseReq ? onCloseReq(() => {
      closeReqCount += 1;
    }) : () => {};
    emit("window:close-requested", null);
    emit("window:close-requested", {});
    expect(closeReqCount).toBe(2);

    offClose();
    emit("window:close-requested", null);
    expect(closeReqCount).toBe(2);
  });

  it("bridges getSavedUnlockCredential/setSavedUnlockCredential with fingerprint validation and Winlogon host service IPC", async () => {
    const stored = new Map<string, { password: string; autoUnlock: boolean }>();
    let winlogonRunning = false;
    const { bridge, calls } = createMockNativeBridge((method, params) => {
      switch (method) {
        case "library.getSavedUnlockCredential": {
          const { fingerprint } = params as { fingerprint: string };
          return stored.get(fingerprint) ?? null;
        }
        case "library.setSavedUnlockCredential": {
          const { fingerprint, cred } = params as {
            fingerprint: string;
            cred: { password: string; autoUnlock: boolean } | null;
          };
          if (cred === null) stored.delete(fingerprint);
          else stored.set(fingerprint, cred);
          return { ok: true };
        }
        case "host.winlogonServiceStatus":
          return { supported: true, installed: winlogonRunning, running: winlogonRunning };
        case "host.installWinlogonService":
          winlogonRunning = true;
          return { supported: true, installed: true, running: true };
        default:
          return null;
      }
    });

    const adapter = createNativeDesktopAdapter(bridge, { platform: "windows" });
    activeAdapters.push(adapter);
    await adapter.ready;

    // Invalid fingerprint must not hit native IPC
    expect(await adapter.getSavedUnlockCredential!("192.168.1.10:21120")).toBeNull();
    await expect(
      adapter.setSavedUnlockCredential!("192.168.1.10:21120", { password: "pw", autoUnlock: true }),
    ).rejects.toThrow(/fingerprint/i);
    expect(calls.some((c) => c.method.startsWith("library."))).toBe(false);

    await adapter.setSavedUnlockCredential!("A1B2C3D4E5F60718", { password: "os-pw", autoUnlock: true });
    expect(calls.find((c) => c.method === "library.setSavedUnlockCredential")?.params).toEqual({
      fingerprint: "a1b2c3d4e5f60718",
      cred: { password: "os-pw", autoUnlock: true },
    });
    expect(await adapter.getSavedUnlockCredential!("a1b2c3d4e5f60718")).toEqual({
      password: "os-pw",
      autoUnlock: true,
    });
    await adapter.setSavedUnlockCredential!("a1b2c3d4e5f60718", null);
    expect(await adapter.getSavedUnlockCredential!("a1b2c3d4e5f60718")).toBeNull();

    expect(await adapter.host!.getWinlogonServiceStatus!()).toEqual({
      supported: true,
      installed: false,
      running: false,
    });
    expect(await adapter.host!.installWinlogonService!()).toEqual({
      supported: true,
      installed: true,
      running: true,
    });
    expect(calls.find((c) => c.method === "host.winlogonServiceStatus")?.params).toEqual({});
    expect(calls.find((c) => c.method === "host.installWinlogonService")?.params).toEqual({});
  });

  it("bridges Wave 2B desktop IPC methods for saved password presence, unlock metadata, and authenticated local owner operations", async () => {
    const { bridge, calls } = createMockNativeBridge((method, params) => {
      switch (method) {
        case "library.hasSavedPassword":
          return (params as { key: string }).key === "192.168.1.50:21120";
        case "library.getSavedUnlockMeta":
          return { hasSaved: true, autoUnlock: true };
        case "security.authenticateLocalOwner":
          return { ok: true };
        case "security.clearLocalAuthSession":
          return { ok: true };
        case "library.readSavedUnlockCredentialAuthenticated":
          return { ok: true, password: "desktop-os-password", autoUnlock: true };
        case "library.updateSavedUnlockAuto":
          return (params as { autoUnlock: boolean }).autoUnlock
            ? { ok: false, error: "canceled", message: "User dismissed prompt" }
            : { ok: true };
        case "library.removeSavedUnlockCredential":
          return { ok: true };
        default:
          return null;
      }
    });

    const adapter = createNativeDesktopAdapter(bridge, { platform: "windows" });
    activeAdapters.push(adapter);
    await adapter.ready;

    expect(await adapter.hasSavedPassword!("192.168.1.50:21120")).toBe(true);
    expect(await adapter.hasSavedPassword!("192.168.1.99:21120")).toBe(false);

    // Invalid fingerprint must not call native IPC
    expect(await adapter.getSavedUnlockMeta!("bad-fp")).toEqual({ hasSaved: false, autoUnlock: false });
    expect(await adapter.readSavedUnlockCredentialAuthenticated!("bad-fp", { reason: "Unlock" })).toEqual({
      ok: false,
      error: "not_found",
    });
    expect(calls.some((c) => c.method === "library.getSavedUnlockMeta")).toBe(false);
    expect(calls.some((c) => c.method === "library.readSavedUnlockCredentialAuthenticated")).toBe(false);

    const upperFp = "A1B2C3D4E5F60718";
    const normFp = "a1b2c3d4e5f60718";
    expect(await adapter.getSavedUnlockMeta!(upperFp)).toEqual({ hasSaved: true, autoUnlock: true });
    expect(calls.find((c) => c.method === "library.getSavedUnlockMeta")?.params).toEqual({ fingerprint: normFp });

    expect(
      await adapter.authenticateLocalOwner!({ reason: "Verify", sessionScopeId: "s1", targetKey: "k1" }),
    ).toEqual({ ok: true });
    expect(calls.find((c) => c.method === "security.authenticateLocalOwner")?.params).toEqual({
      reason: "Verify",
      sessionScopeId: "s1",
      targetKey: "k1",
    });

    await adapter.clearLocalAuthSession!("s1");
    expect(calls.find((c) => c.method === "security.clearLocalAuthSession")?.params).toEqual({
      sessionScopeId: "s1",
    });

    expect(
      await adapter.readSavedUnlockCredentialAuthenticated!(upperFp, {
        reason: "Unlock host",
        sessionScopeId: "s1",
      }),
    ).toEqual({ ok: true, password: "desktop-os-password", autoUnlock: true });
    expect(calls.find((c) => c.method === "library.readSavedUnlockCredentialAuthenticated")?.params).toEqual({
      fingerprint: normFp,
      reason: "Unlock host",
      sessionScopeId: "s1",
      targetKey: normFp,
    });

    expect(
      await adapter.updateSavedUnlockAuto!(upperFp, true, { reason: "Enable auto", sessionScopeId: "s1" }),
    ).toEqual({ ok: false, error: "canceled", message: "User dismissed prompt" });
    expect(
      await adapter.updateSavedUnlockAuto!(upperFp, false, { reason: "Disable auto", sessionScopeId: "s1" }),
    ).toEqual({ ok: true });

    expect(
      await adapter.removeSavedUnlockCredential!(upperFp, { reason: "Remove", sessionScopeId: "s1" }),
    ).toEqual({ ok: true });
    expect(calls.find((c) => c.method === "library.removeSavedUnlockCredential")?.params).toEqual({
      fingerprint: normFp,
      reason: "Remove",
      sessionScopeId: "s1",
      targetKey: normFp,
    });
  });

  it("readClipboardContent bridges clipboard.readContent for images/text/empty and falls back to readClipboard when unsupported or failing", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    const pngB64 = Buffer.from(pngBytes).toString("base64");
    const jpgBytes = new Uint8Array([0xff, 0xd8, 0xff, 0xe0]);
    const jpgB64 = Buffer.from(jpgBytes).toString("base64");

    let mode: "png" | "jpeg" | "text" | "empty" | "invalid_b64" | "unsupported" | "throw" = "png";
    const { bridge } = createMockNativeBridge((method) => {
      if (method === "clipboard.readContent") {
        switch (mode) {
          case "png":
            return { kind: "image", mime: "image/png", base64: pngB64 };
          case "jpeg":
            return { kind: "image", mime: "image/jpeg", base64: jpgB64 };
          case "text":
            return { kind: "text", text: "native-text" };
          case "empty":
            return { kind: "empty" };
          case "invalid_b64":
            return { kind: "image", mime: "image/png", base64: "not*valid*b64!" };
          case "unsupported":
            return null;
          case "throw":
            throw new Error("method not supported");
        }
      }
      if (method === "clipboard.read") {
        return "legacy-clipboard-text";
      }
      return null;
    });

    const adapter = createNativeDesktopAdapter(bridge, { platform: "windows" });
    activeAdapters.push(adapter);
    await adapter.ready;

    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "image",
      mime: "image/png",
      bytes: pngBytes,
    });

    mode = "jpeg";
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "image",
      mime: "image/jpeg",
      bytes: jpgBytes,
    });

    mode = "text";
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "text",
      text: "native-text",
    });

    mode = "empty";
    expect(await adapter.readClipboardContent?.()).toBeNull();

    mode = "invalid_b64";
    expect(await adapter.readClipboardContent?.()).toBeNull();

    mode = "unsupported";
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "text",
      text: "legacy-clipboard-text",
    });

    mode = "throw";
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "text",
      text: "legacy-clipboard-text",
    });
  });

  it("bridges host.vdProbe (normalizing fields and syncing onVirtualDisplayState) and host.vdInstallDriver", async () => {
    const companionDisplay = {
      id: "vdd-1",
      name: "Virtual Display 1",
      width: 1920,
      height: 1080,
      scaleFactor: 1,
      primary: false,
      virtual: true,
    };
    const vdStatus = {
      supported: true,
      driver: "vdd" as const,
      maxDisplays: 4,
      displays: [companionDisplay],
      privacyCurtain: false,
      privacyCurtainPolicy: "auto" as const,
    };
    let probeResponse: unknown = {
      platform: "windows",
      status: vdStatus,
      ready: true,
      parsecVddReady: true,
      mttVddReady: false,
      mttVddInstalled: false,
      wingetAvailable: true,
      companionDisplays: [companionDisplay],
    };
    let installResponse: unknown = { ok: true, launched: true };

    const { bridge, calls } = createMockNativeBridge((method) => {
      switch (method) {
        case "host.vdProbe":
          return probeResponse;
        case "host.vdInstallDriver":
          return installResponse;
        default:
          return null;
      }
    });

    const adapter = createNativeDesktopAdapter(bridge, { platform: "windows" });
    activeAdapters.push(adapter);
    await adapter.ready;

    const seenVdStates: unknown[] = [];
    const offVd = adapter.host!.onVirtualDisplayState!((s) => seenVdStates.push(s));

    const setupInfo = await adapter.host!.probeVirtualDisplaySetup!();
    expect(calls.find((c) => c.method === "host.vdProbe")?.params).toEqual({});
    expect(setupInfo).toEqual({
      platform: "windows",
      status: vdStatus,
      ready: true,
      parsecVddReady: true,
      mttVddReady: false,
      mttVddInstalled: false,
      wingetAvailable: true,
      companionDisplays: [companionDisplay],
    });
    expect(seenVdStates).toEqual([vdStatus]);

    // Defensive normalization when status is missing does not emit undefined status
    probeResponse = { ready: 0, companionDisplays: "not-an-array" };
    const fallbackInfo = await adapter.host!.probeVirtualDisplaySetup!();
    expect(fallbackInfo).toEqual({
      platform: "windows",
      status: {
        supported: false,
        driver: "none",
        maxDisplays: 0,
        displays: [],
        privacyCurtain: false,
      },
      ready: false,
      companionDisplays: [],
    });
    expect(seenVdStates).toHaveLength(1);
    offVd();

    const installOk = await adapter.host!.installVirtualDisplayDriver!("parsec-vdd");
    expect(installOk).toEqual({ ok: true, launched: true });
    expect(calls.find((c) => c.method === "host.vdInstallDriver")?.params).toEqual({
      target: "parsec-vdd",
    });

    installResponse = { ok: false, launched: false, error: "winget_unavailable" };
    const installErr = await adapter.host!.installVirtualDisplayDriver!("mtt-vdd");
    expect(installErr).toEqual({
      ok: false,
      launched: false,
      error: "winget_unavailable",
    });
  });

  it("bridges wake_on_lan IPC and normalizes LanPeer.mac in listLanPeers and lan:peers events", async () => {
    let wolResponse: unknown = { ok: true, packetsSent: 2 };
    const { bridge, calls, emit } = createMockNativeBridge((method) => {
      switch (method) {
        case "lan.list":
          return [
            {
              fingerprint: "a1b2c3d4e5f60718",
              name: "Office-Rig",
              platform: "windows",
              port: 21120,
              addrs: ["192.168.1.50:21120"],
              mac: "aa-bb-cc-11-22-33",
              lastSeen: 1234,
            },
          ];
        case "wake_on_lan":
          return wolResponse;
        default:
          return null;
      }
    });

    const adapter = createNativeDesktopAdapter(bridge, { platform: "macos" });
    activeAdapters.push(adapter);
    await adapter.ready;

    const listed = await adapter.listLanPeers!();
    expect(listed[0]?.mac).toBe("AA:BB:CC:11:22:33");

    const pushed: unknown[] = [];
    adapter.onLanPeers!((peers) => pushed.push(peers));
    emit("lan:peers", [
      {
        fingerprint: "a1b2c3d4e5f60718",
        name: "Office-Rig",
        platform: "windows",
        port: 21120,
        addrs: ["192.168.1.50:21120"],
        mac: "aabbcc112233",
        lastSeen: 2345,
      },
    ]);
    expect((pushed[0] as Array<{ mac?: string }>)[0]?.mac).toBe("AA:BB:CC:11:22:33");

    expect(await adapter.wakeOnLan!({ mac: "00:00:00:00:00:00" })).toEqual({
      ok: false,
      error: "invalid_mac",
    });
    expect(calls.some((c) => c.method === "wake_on_lan")).toBe(false);

    expect(
      await adapter.wakeOnLan!({
        mac: "aa-bb-cc-11-22-33",
        broadcastAddr: "192.168.1.255",
      }),
    ).toEqual({ ok: true });
    expect(calls.find((c) => c.method === "wake_on_lan")?.params).toEqual({
      mac: "AA:BB:CC:11:22:33",
      broadcastAddr: "192.168.1.255",
    });

    wolResponse = { ok: false, error: "network_unreachable" };
    expect(await adapter.wakeOnLan!({ mac: "AA:BB:CC:11:22:33" })).toEqual({
      ok: false,
      error: "network_unreachable",
    });
  });

  it("writeClipboardImage bridges clipboard.writeImage with base64 PNG", async () => {
    let shouldAccept = true;
    const { bridge, calls } = createMockNativeBridge((method) => {
      if (method === "clipboard.writeImage") {
        return { ok: shouldAccept };
      }
      return null;
    });
    const adapter = createNativeDesktopAdapter(bridge, { platform: "macos" });
    activeAdapters.push(adapter);
    await adapter.ready;

    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 9, 8, 7]);
    expect(await adapter.writeClipboardImage?.(new Uint8Array(0))).toBe(false);
    expect(await adapter.writeClipboardImage?.(png)).toBe(true);
    expect(calls.find((c) => c.method === "clipboard.writeImage")?.params).toEqual({
      base64: Buffer.from(png).toString("base64"),
    });

    shouldAccept = false;
    expect(await adapter.writeClipboardImage?.(png)).toBe(false);
  });

  it("bridges check_for_updates and install_update with normalized results and error handling", async () => {
    let checkPayload: unknown = {
      currentVersion: "3.0.39",
      latestVersion: "3.1.0",
      updateAvailable: true,
      releaseTag: "v3.1.0",
      releaseUrl: "https://github.com/Weiney/iwRemote/releases/tag/v3.1.0",
      releaseNotes: "Signed in-app self-updater",
      assetName: "iwRemote-macos-arm64.app.zip",
      assetSize: 18_500_000,
      verifiedSignature: true,
    };
    let installMode: "ok" | "fail-payload" | "throw" = "ok";

    const { bridge, calls } = createMockNativeBridge((method) => {
      if (method === "check_for_updates") {
        return checkPayload;
      }
      if (method === "install_update") {
        if (installMode === "throw") {
          throw new Error("SHA-256 checksum mismatch");
        }
        if (installMode === "fail-payload") {
          return { ok: false, relaunching: false, error: "Ed25519 signature verification failed" };
        }
        return { ok: true, installedVersion: "3.1.0", relaunching: true };
      }
      return null;
    });

    const adapter = createNativeDesktopAdapter(bridge, { platform: "macos", appVersion: "3.0.39" });
    activeAdapters.push(adapter);
    await adapter.ready;

    if (!adapter.checkForUpdates || !adapter.installUpdate) {
      throw new Error("expected updater methods on NativeDesktopAdapter");
    }

    const checkRes = await adapter.checkForUpdates();
    expect(checkRes).toEqual({
      currentVersion: "3.0.39",
      latestVersion: "3.1.0",
      updateAvailable: true,
      releaseTag: "v3.1.0",
      releaseUrl: "https://github.com/Weiney/iwRemote/releases/tag/v3.1.0",
      releaseNotes: "Signed in-app self-updater",
      assetName: "iwRemote-macos-arm64.app.zip",
      assetSize: 18_500_000,
      verifiedSignature: true,
    });
    expect(calls.find((c) => c.method === "check_for_updates")?.params).toEqual({});

    const installOk = await adapter.installUpdate({ relaunch: true });
    expect(installOk).toEqual({
      ok: true,
      installedVersion: "3.1.0",
      relaunching: true,
    });
    expect(calls.find((c) => c.method === "install_update")?.params).toEqual({ relaunch: true });

    installMode = "fail-payload";
    expect(await adapter.installUpdate({ relaunch: false })).toEqual({
      ok: false,
      relaunching: false,
      error: "Ed25519 signature verification failed",
    });

    installMode = "throw";
    expect(await adapter.installUpdate()).toEqual({
      ok: false,
      error: "SHA-256 checksum mismatch",
    });

    checkPayload = { invalid: true };
    await expect(adapter.checkForUpdates()).rejects.toThrow("Invalid update check response");
  });

  it("bridges viewer.setShortcutGrabState and viewer:shortcut-grab-state events", async () => {
    const { bridge, calls, emit } = createMockNativeBridge((method) => {
      if (method === "app.bootstrap") {
        return {
          platform: "macos",
          appVersion: "3.0.39",
          clientId: "aabbccddeeff0011",
          settings: defaultSettings("Local-Mac"),
        };
      }
      if (method === "viewer.setShortcutGrabState") {
        return { ok: true };
      }
      return null;
    });

    const adapter = createNativeDesktopAdapter(bridge, { platform: "macos", appVersion: "3.0.39" });
    activeAdapters.push(adapter);
    await adapter.ready;

    const states: unknown[] = [];
    const unsub = adapter.onShortcutGrabState!((state) => states.push(state));

    await adapter.setShortcutGrabState!({ enabled: true, captureEligible: true });
    expect(calls.find((c) => c.method === "viewer.setShortcutGrabState")?.params).toEqual({
      enabled: true,
      captureEligible: true,
    });

    emit("viewer:shortcut-grab-state", {
      active: true,
      enabled: true,
      pausedByEscape: false,
      permissionMissing: false,
      platformSupported: true,
    });
    expect(states).toEqual([
      {
        active: true,
        enabled: true,
        pausedByEscape: false,
        permissionMissing: false,
        platformSupported: true,
      },
    ]);

    unsub();
    emit("viewer:shortcut-grab-state", {
      active: false,
      enabled: true,
      pausedByEscape: true,
      permissionMissing: false,
      platformSupported: true,
    });
    expect(states).toHaveLength(1);
  });
});
