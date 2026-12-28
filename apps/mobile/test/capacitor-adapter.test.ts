import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => {
  const prefs = new Map<string, string>();
  const keychain = new Map<string, string>();
  const connKeychain = new Map<string, string>();
  const appUrlListeners = new Set<(event: { url?: string }) => void>();
  const appStateListeners = new Set<(event: { isActive?: boolean }) => void>();
  let authOutcome: { ok: boolean; error?: string; message?: string } = { ok: true };
  return {
    prefs,
    keychain,
    connKeychain,
    appUrlListeners,
    appStateListeners,
    setAuthOutcome(next: { ok: boolean; error?: string; message?: string }) {
      authOutcome = next;
    },
    platform: "ios" as "ios" | "android",
    isNativePlatform: vi.fn(() => true),
    setOrientation: vi.fn(async (_opts: { mode: string }) => ({ mode: _opts.mode })),
    setFullscreen: vi.fn(async (_opts: { fullscreen: boolean }) => ({ fullscreen: _opts.fullscreen })),
    setKeepAwake: vi.fn(async (_opts: { enabled: boolean }) => ({ enabled: _opts.enabled })),
    getPeripheralState: vi.fn(
      async (): Promise<{
        hasExternalKeyboard?: boolean;
        hasExternalPointer?: boolean;
        hasExternalPeripheral?: boolean;
      }> => ({
        hasExternalKeyboard: false,
        hasExternalPointer: false,
        hasExternalPeripheral: false,
      }),
    ),
    hapticsTrigger: vi.fn(async (_opts: { kind: string }) => {}),
    audioEnqueue: vi.fn(async (_opts: { pcm16: string; frames: number; sampleRate: number }) => {}),
    audioStop: vi.fn(async () => {}),
    clipboardPluginReadContent: vi.fn(
      async (): Promise<{ kind?: string; mime?: string; base64?: string; text?: string }> => ({
        kind: "empty",
      }),
    ),
    clipboardPluginPeekMeta: vi.fn(
      async (): Promise<{
        changeCount?: unknown;
        hasImages?: unknown;
        hasStrings?: unknown;
        hasUrls?: unknown;
      }> => ({
        changeCount: 0,
        hasImages: false,
        hasStrings: false,
        hasUrls: false,
      }),
    ),
    clipboardPluginWriteImage: vi.fn(
      async (_opts: { base64: string; mime?: string }): Promise<{ ok?: unknown; changeCount?: unknown }> => ({
        ok: true,
        changeCount: 1,
      }),
    ),
    clipboardRead: vi.fn(async () => ({ type: "text/plain", value: "copied-text" })),
    clipboardWrite: vi.fn(async (_opts: { string?: string; image?: string }) => {}),
    lanProbe: vi.fn(
      async (
        _opts?: { candidates?: string[] },
      ): Promise<{
        peers: Array<{
          fingerprint: string;
          name: string;
          platform: string;
          port: number;
          addrs: string[];
          hostAddrs?: string[];
          senders?: string[];
          mac?: string;
        }>;
      }> => ({
        peers: [
          {
            fingerprint: "1122334455667788",
            name: "Mac-Studio",
            platform: "macos",
            port: 21120,
            addrs: ["192.168.1.40:21120", "100.64.0.40:21120"],
          },
        ],
      }),
    ),
    lanSendWakeOnLan: vi.fn(
      async (_opts: {
        mac: string;
        broadcastAddr?: string;
        port?: number;
      }): Promise<{ ok?: boolean; packetsSent?: number; error?: string }> => ({
        ok: true,
        packetsSent: 2,
      }),
    ),
    qrScan: vi.fn(async () => ({ text: "iwr://connect?addr=192.168.1.40:21120" }) as {
      text?: string;
      cancelled?: boolean;
      error?: string;
    }),
    writeFile: vi.fn(async (opts: { path: string; data: string; directory: string; recursive: boolean }) => ({
      uri: `file:///cache/${opts.path}`,
    })),
    share: vi.fn(async (_opts: { title?: string; files?: string[] }) => {}),
    setAccessoryBarVisible: vi.fn(async (_opts: { isVisible: boolean }) => {}),
    secureGet: vi.fn(async ({ fingerprint }: { fingerprint: string }) => ({
      value: keychain.get(fingerprint) ?? null,
    })),
    secureSet: vi.fn(async ({ fingerprint, value }: { fingerprint: string; value: string }) => {
      keychain.set(fingerprint, value);
    }),
    secureDelete: vi.fn(async ({ fingerprint }: { fingerprint: string }) => {
      keychain.delete(fingerprint);
    }),
    secureGetMeta: vi.fn(async ({ fingerprint }: { fingerprint: string }) => {
      const raw = keychain.get(fingerprint);
      if (!raw) return { hasSaved: false, autoUnlock: false };
      const parsed = JSON.parse(raw) as { autoUnlock?: boolean };
      return { hasSaved: true, autoUnlock: Boolean(parsed.autoUnlock) };
    }),
    secureReadAuth: vi.fn(
      async ({
        fingerprint,
      }: {
        fingerprint: string;
        reason: string;
        sessionScopeId?: string;
        targetKey?: string;
      }) => {
        const raw = keychain.get(fingerprint);
        if (!raw) return { ok: false, error: "not_found" };
        if (!authOutcome.ok) return { ...authOutcome };
        const parsed = JSON.parse(raw) as { password: string; autoUnlock?: boolean };
        return { ok: true, password: parsed.password, autoUnlock: Boolean(parsed.autoUnlock) };
      },
    ),
    secureUpdateAuto: vi.fn(
      async ({
        fingerprint,
        autoUnlock,
      }: {
        fingerprint: string;
        autoUnlock: boolean;
        reason: string;
        sessionScopeId?: string;
        targetKey?: string;
      }) => {
        const raw = keychain.get(fingerprint);
        if (!raw) return { ok: false, error: "failed", message: "not_found" };
        if (autoUnlock && !authOutcome.ok) return { ...authOutcome };
        const parsed = JSON.parse(raw) as { password: string };
        keychain.set(fingerprint, JSON.stringify({ password: parsed.password, autoUnlock }));
        return { ok: true };
      },
    ),
    secureRemoveAuth: vi.fn(
      async ({
        fingerprint,
      }: {
        fingerprint: string;
        reason: string;
        sessionScopeId?: string;
        targetKey?: string;
      }) => {
        if (!keychain.has(fingerprint)) return { ok: true };
        if (
          authOutcome.ok ||
          authOutcome.error === "not_configured" ||
          authOutcome.error === "unavailable"
        ) {
          keychain.delete(fingerprint);
          return { ok: true };
        }
        return { ...authOutcome };
      },
    ),
    secureAuthenticate: vi.fn(async (_opts: { reason: string; sessionScopeId?: string; targetKey?: string }) => ({
      ...authOutcome,
    })),
    secureClearAuthSession: vi.fn(async (_opts?: { sessionScopeId?: string }) => ({ ok: true })),
    secureGetConnPassword: vi.fn(async ({ key }: { key: string }) => ({
      value: connKeychain.get(key) ?? null,
    })),
    secureHasConnPassword: vi.fn(async ({ key }: { key: string }) => ({
      hasSaved: connKeychain.has(key),
    })),
    secureSetConnPassword: vi.fn(async ({ key, value }: { key: string; value: string }) => {
      connKeychain.set(key, value);
    }),
    secureDeleteConnPassword: vi.fn(async ({ key }: { key: string }) => {
      connKeychain.delete(key);
    }),
  };
});

vi.mock("@capacitor/core", () => ({
  Capacitor: {
    getPlatform: () => mocks.platform,
    isNativePlatform: mocks.isNativePlatform,
    Plugins: {
      App: {
        addListener: vi.fn(
          async (event: string, cb: (data: { url?: string; isActive?: boolean }) => void) => {
            const set = event === "appStateChange" ? mocks.appStateListeners : mocks.appUrlListeners;
            set.add(cb);
            return {
              remove: async () => {
                set.delete(cb);
              },
            };
          },
        ),
      },
      IwrOrientation: {
        setOrientation: mocks.setOrientation,
        setFullscreen: mocks.setFullscreen,
        setKeepAwake: mocks.setKeepAwake,
        getPeripheralState: mocks.getPeripheralState,
      },
      IwrHaptics: {
        trigger: mocks.hapticsTrigger,
      },
      IwrAudio: {
        enqueue: mocks.audioEnqueue,
        stop: mocks.audioStop,
      },
      IwrClipboard: {
        readContent: mocks.clipboardPluginReadContent,
        peekMeta: mocks.clipboardPluginPeekMeta,
        writeImage: mocks.clipboardPluginWriteImage,
      },
      IwrLan: {
        probe: mocks.lanProbe,
        sendWakeOnLan: mocks.lanSendWakeOnLan,
      },
      IwrQr: {
        scan: mocks.qrScan,
      },
      IwrSecureStore: {
        get: mocks.secureGet,
        set: mocks.secureSet,
        delete: mocks.secureDelete,
        getMeta: mocks.secureGetMeta,
        readAuthenticated: mocks.secureReadAuth,
        updateAutoUnlock: mocks.secureUpdateAuto,
        removeAuthenticated: mocks.secureRemoveAuth,
        authenticate: mocks.secureAuthenticate,
        clearAuthSession: mocks.secureClearAuthSession,
        getConnPassword: mocks.secureGetConnPassword,
        hasConnPassword: mocks.secureHasConnPassword,
        setConnPassword: mocks.secureSetConnPassword,
        deleteConnPassword: mocks.secureDeleteConnPassword,
      },
    },
  },
}));

vi.mock("@capacitor/preferences", () => ({
  Preferences: {
    get: vi.fn(async ({ key }: { key: string }) => ({ value: mocks.prefs.get(key) ?? null })),
    set: vi.fn(async ({ key, value }: { key: string; value: string }) => {
      mocks.prefs.set(key, value);
    }),
    remove: vi.fn(async ({ key }: { key: string }) => {
      mocks.prefs.delete(key);
    }),
  },
}));

vi.mock("@capacitor/filesystem", () => ({
  Directory: { Cache: "CACHE" },
  Filesystem: { writeFile: mocks.writeFile },
}));

vi.mock("@capacitor/share", () => ({
  Share: { share: mocks.share },
}));

vi.mock("@capacitor/clipboard", () => ({
  Clipboard: {
    read: mocks.clipboardRead,
    write: mocks.clipboardWrite,
  },
}));

vi.mock("@capacitor/keyboard", () => ({
  Keyboard: { setAccessoryBarVisible: mocks.setAccessoryBarVisible },
}));

import { createCapacitorAdapter, isIPadDevice, preferencesKV, shareDownload } from "../src/capacitor-adapter";
import { createCapacitorDownloadSink } from "../src/capacitor-download-sink";
import type { Directory } from "@capacitor/filesystem";

describe("capacitor-adapter (Serverless Direct P2P)", () => {
  beforeEach(() => {
    mocks.prefs.clear();
    mocks.keychain.clear();
    mocks.connKeychain.clear();
    mocks.setAuthOutcome({ ok: true });
    mocks.appUrlListeners.clear();
    mocks.appStateListeners.clear();
    mocks.platform = "ios";
    vi.clearAllMocks();
    mocks.isNativePlatform.mockReturnValue(true);
    mocks.clipboardPluginReadContent.mockResolvedValue({ kind: "empty" });
    mocks.clipboardPluginPeekMeta.mockResolvedValue({
      changeCount: 0,
      hasImages: false,
      hasStrings: false,
      hasUrls: false,
    });
    mocks.clipboardRead.mockResolvedValue({ type: "text/plain", value: "copied-text" });
    mocks.getPeripheralState.mockResolvedValue({
      hasExternalKeyboard: false,
      hasExternalPointer: false,
      hasExternalPeripheral: false,
    });
    const fakeWindow = new EventTarget() as EventTarget & {
      __IWR_INITIAL_URL__?: string;
      __IWR_PERIPHERAL_STATE__?: unknown;
      open?: (url: string, target?: string) => void;
    };
    fakeWindow.open = vi.fn();
    (globalThis as Record<string, unknown>).window = fakeWindow;
  });

  it("preferencesKV reads, writes and removes keys via @capacitor/preferences", async () => {
    const kv = preferencesKV();
    expect(await kv.get("k1")).toBeNull();
    await kv.set("k1", "val1");
    expect(await kv.get("k1")).toBe("val1");
    await kv.remove("k1");
    expect(await kv.get("k1")).toBeNull();
  });

  it("shareDownload sanitizes path traversal filenames, writes to cache and opens share sheet", async () => {
    const uri = await shareDownload("../../etc/passwd", new Uint8Array([65, 66, 67]));
    expect(mocks.writeFile).toHaveBeenCalledTimes(1);
    const call = mocks.writeFile.mock.calls[0]![0];
    expect(call.path).toMatch(/^downloads\/\d+-passwd$/);
    expect(call.data).toBe("QUJD");
    expect(call.directory).toBe("CACHE");
    expect(call.recursive).toBe(true);
    expect(mocks.share).toHaveBeenCalledWith({ title: "passwd", files: [uri] });

    mocks.share.mockRejectedValueOnce(new Error("User cancelled"));
    const uri2 = await shareDownload("notes.txt", new Uint8Array([1]));
    expect(uri2).toMatch(/^file:\/\/\/cache\/downloads\/\d+-notes\.txt$/);
  });

  it("createCapacitorAdapter configures serverless iOS controller shell, client identity, keyboard bar & clipboard", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    expect(adapter.kind).toBe("mobile");
    expect(adapter.platform).toBe("ios");
    expect(adapter.canHost).toBe(false);
    expect(adapter.getClientIdentity()).toMatchObject({
      name: "iwRemote iOS",
      platform: "ios",
    });
    expect(mocks.setAccessoryBarVisible).toHaveBeenCalledWith({ isVisible: false });

    expect(await adapter.readClipboard()).toBe("copied-text");
    mocks.clipboardRead.mockResolvedValueOnce({ type: "image/png", value: "ignored" });
    expect(await adapter.readClipboard()).toBe("");

    await adapter.writeClipboard("hello ios");
    expect(mocks.clipboardWrite).toHaveBeenCalledWith({ string: "hello ios" });

    const s = await adapter.getSettings();
    expect(s.viewer.touchMode).toBe("inertial");
    expect(s.listenPort).toBe(21120);
    expect(s.lanDiscovery).toBe(true);
    expect(s.shareAudio).toBe(true);
    expect(s.defaultPermissions.audio).toBe(true);

    adapter.dispose();
  });

  it("routes setScreenOrientation to IwrOrientation on iPhone & Android, skips iPad, and falls back to screen.orientation when plugin absent", async () => {
    const origNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    const origScreen = Object.getOwnPropertyDescriptor(globalThis, "screen");
    try {
      const lockSpy = vi.fn(async (_o: string) => {});
      const unlockSpy = vi.fn(() => {});
      Object.defineProperty(globalThis, "screen", {
        configurable: true,
        writable: true,
        value: { orientation: { lock: lockSpy, unlock: unlockSpy } },
      });
      Object.defineProperty(globalThis, "navigator", {
        configurable: true,
        writable: true,
        value: {
          userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
          maxTouchPoints: 5,
        },
      });

      expect(isIPadDevice()).toBe(false);
      const iphoneAdapter = createCapacitorAdapter({ appVersion: "3.0.0" });
      await iphoneAdapter.ready;
      expect(mocks.setOrientation).toHaveBeenCalledWith({ mode: "portrait" });

      await iphoneAdapter.setScreenOrientation?.("auto");
      expect(mocks.setOrientation).toHaveBeenLastCalledWith({ mode: "auto" });
      await iphoneAdapter.setScreenOrientation?.("landscape");
      expect(mocks.setOrientation).toHaveBeenLastCalledWith({ mode: "landscape" });
      await iphoneAdapter.setScreenOrientation?.("portrait");
      expect(mocks.setOrientation).toHaveBeenLastCalledWith({ mode: "portrait" });
      iphoneAdapter.dispose();

      // iPadOS keeps all 4 orientations unlocked and never calls IwrOrientation or screen.orientation.lock
      mocks.setOrientation.mockClear();
      lockSpy.mockClear();
      Object.defineProperty(globalThis, "navigator", {
        configurable: true,
        writable: true,
        value: {
          userAgent: "Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X)",
          maxTouchPoints: 5,
        },
      });
      expect(isIPadDevice()).toBe(true);
      const ipadAdapter = createCapacitorAdapter({ appVersion: "3.0.0" });
      await ipadAdapter.ready;
      await ipadAdapter.setScreenOrientation?.("portrait");
      await ipadAdapter.setScreenOrientation?.("landscape");
      expect(mocks.setOrientation).not.toHaveBeenCalled();
      expect(lockSpy).not.toHaveBeenCalled();
      ipadAdapter.dispose();

      // Desktop-class iPadOS UA
      Object.defineProperty(globalThis, "navigator", {
        configurable: true,
        writable: true,
        value: {
          userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
          maxTouchPoints: 5,
        },
      });
      expect(isIPadDevice()).toBe(true);

      // Android routes through IwrOrientation.setOrientation when registered, and falls back to screen.orientation when absent
      mocks.setOrientation.mockClear();
      mocks.platform = "android";
      Object.defineProperty(globalThis, "navigator", {
        configurable: true,
        writable: true,
        value: {
          userAgent: "Mozilla/5.0 (Linux; Android 15; Pixel 9)",
          maxTouchPoints: 5,
        },
      });
      const androidAdapter = createCapacitorAdapter({ appVersion: "3.0.0" });
      await androidAdapter.ready;
      await androidAdapter.setScreenOrientation?.("portrait");
      expect(mocks.setOrientation).toHaveBeenLastCalledWith({ mode: "portrait" });
      await androidAdapter.setScreenOrientation?.("landscape");
      expect(mocks.setOrientation).toHaveBeenLastCalledWith({ mode: "landscape" });
      await androidAdapter.setScreenOrientation?.("auto");
      expect(mocks.setOrientation).toHaveBeenLastCalledWith({ mode: "auto" });
      expect(lockSpy).not.toHaveBeenCalled();
      androidAdapter.dispose();

      const { Capacitor } = await import("@capacitor/core");
      const plugins = (Capacitor as unknown as { Plugins: { IwrOrientation?: unknown } }).Plugins;
      const savedOrientation = plugins.IwrOrientation;
      try {
        delete plugins.IwrOrientation;
        const androidFallback = createCapacitorAdapter({ appVersion: "3.0.0" });
        await androidFallback.ready;
        await androidFallback.setScreenOrientation?.("portrait");
        expect(lockSpy).toHaveBeenLastCalledWith("portrait");
        await androidFallback.setScreenOrientation?.("landscape");
        expect(lockSpy).toHaveBeenLastCalledWith("landscape");
        await androidFallback.setScreenOrientation?.("auto");
        expect(unlockSpy).toHaveBeenCalledTimes(1);
        androidFallback.dispose();
      } finally {
        plugins.IwrOrientation = savedOrientation;
      }
    } finally {
      if (origNav) Object.defineProperty(globalThis, "navigator", origNav);
      if (origScreen) Object.defineProperty(globalThis, "screen", origScreen);
    }
  });

  it("consumes window.__IWR_INITIAL_URL__ once and emits live direct iwr:// deep links while rejecting snug://", async () => {
    (window as unknown as { __IWR_INITIAL_URL__?: string }).__IWR_INITIAL_URL__ =
      "iwr://connect?addr=192.168.1.88%3A21120&fp=f1e2d3c4b5a69788&pwd=iospw&vd=phone";

    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    const initial = await adapter.consumeInitialDeepLink?.();
    expect(initial).toEqual({
      addr: "192.168.1.88:21120",
      fingerprint: "f1e2d3c4b5a69788",
      password: "iospw",
      virtualDisplay: "phone",
    });
    expect(await adapter.consumeInitialDeepLink?.()).toBeNull();

    const liveLinks: unknown[] = [];
    const off = adapter.onDeepLink?.((link) => liveLinks.push(link));

    window.dispatchEvent(
      new CustomEvent("iwr:deep-link", {
        detail: "iwr://connect?addr=10.0.0.15%3A21120&mode=view&privacy=1",
      }),
    );
    window.dispatchEvent(
      new CustomEvent("iwr:deep-link", {
        detail: "javascript:alert(1)",
      }),
    );

    for (const cb of mocks.appUrlListeners) {
      cb({ url: "snug://connect?addr=192.168.1.99%3A21120&pwd=ignored" });
      cb({ url: "iwr://connect?addr=192.168.1.99%3A21120&pwd=cap99" });
    }

    expect(liveLinks).toEqual([
      {
        addr: "10.0.0.15:21120",
        mode: "view",
        privacy: true,
      },
      {
        addr: "192.168.1.99:21120",
        password: "cap99",
      },
    ]);

    off?.();
    adapter.dispose();
  });

  it("openExternal allows only http and https URLs and rejects unsafe schemes", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    const openSpy = (window as unknown as { open: ReturnType<typeof vi.fn> }).open;
    adapter.openExternal("https://iwremote.example/guide");
    adapter.openExternal("http://192.168.1.20/help");
    adapter.openExternal("javascript:alert(1)");
    adapter.openExternal("file:///var/mobile/secret");
    adapter.openExternal("data:text/html,hi");
    adapter.openExternal("tel:+1234567890");

    expect(openSpy).toHaveBeenCalledTimes(2);
    expect(openSpy).toHaveBeenNthCalledWith(1, "https://iwremote.example/guide", "_blank", "noopener,noreferrer");
    expect(openSpy).toHaveBeenNthCalledWith(2, "http://192.168.1.20/help", "_blank", "noopener,noreferrer");

    adapter.dispose();
  });

  it("combines native sender observations across probes without reviving a reflected route", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "test" });
    const a = "192.168.1.20:21120";
    const b = "10.0.0.20:21120";
    const gateway = "192.168.1.1:21120";
    for (const sender of [b, a, b]) {
      mocks.lanProbe.mockResolvedValueOnce({ peers: [{
        fingerprint: "a".repeat(16), platform: "linux", name: "Host", port: 21120,
        addrs: sender === a ? [a, b] : [b, a], hostAddrs: [a, b], senders: [sender, gateway],
      }] });
      await adapter.probeLanPeers!();
    }
    expect((await adapter.listLanPeers!()).map((p) => p.addrs)).toEqual([[a, b]]);
    adapter.dispose();
  });
  it("bridges Capacitor.Plugins.IwrLan.probe into listLanPeers/probeLanPeers", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;
    await adapter.addRecent({
      addr: "100.64.0.40:21120",
      name: "Mac-Studio",
      platform: "macos",
      lastConnected: 1000,
    });

    await adapter.probeLanPeers?.();
    expect(mocks.lanProbe).toHaveBeenCalledWith({ candidates: ["100.64.0.40:21120"] });

    const peers = await adapter.listLanPeers?.();
    expect(peers).toHaveLength(1);
    expect(peers?.[0]).toMatchObject({
      fingerprint: "1122334455667788",
      name: "Mac-Studio",
      platform: "macos",
      port: 21120,
      addrs: ["192.168.1.40:21120", "100.64.0.40:21120"],
    });

    adapter.dispose();
  });

  it("routes setFullscreen to IwrOrientation.setFullscreen + iwr:native-fullscreen on iOS & Android and falls back to DOM fullscreen on Android when plugin absent", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    const events: boolean[] = [];
    const onNativeFs = (ev: Event) => {
      events.push(Boolean((ev as CustomEvent<{ fullscreen?: boolean }>).detail?.fullscreen));
    };
    window.addEventListener("iwr:native-fullscreen", onNativeFs);
    try {
      await adapter.setFullscreen(true);
      await adapter.setFullscreen(false);
      expect(mocks.setFullscreen).toHaveBeenNthCalledWith(1, { fullscreen: true });
      expect(mocks.setFullscreen).toHaveBeenNthCalledWith(2, { fullscreen: false });
      expect(events).toEqual([true, false]);
    } finally {
      window.removeEventListener("iwr:native-fullscreen", onNativeFs);
      adapter.dispose();
    }

    mocks.setFullscreen.mockClear();
    mocks.platform = "android";
    const androidEvents: boolean[] = [];
    const onAndroidNativeFs = (ev: Event) => {
      androidEvents.push(Boolean((ev as CustomEvent<{ fullscreen?: boolean }>).detail?.fullscreen));
    };
    const requestFs = vi.fn(async () => {});
    const exitFs = vi.fn(async () => {});
    const origDoc = (globalThis as { document?: unknown }).document;
    let fsEl: unknown = null;
    (globalThis as { document?: unknown }).document = {
      get fullscreenElement() {
        return fsEl;
      },
      documentElement: {
        requestFullscreen: async () => {
          fsEl = {};
          await requestFs();
        },
      },
      exitFullscreen: async () => {
        fsEl = null;
        await exitFs();
      },
    };
    const { Capacitor } = await import("@capacitor/core");
    const plugins = (Capacitor as unknown as { Plugins: { IwrOrientation?: unknown } }).Plugins;
    const savedOrientation = plugins.IwrOrientation;
    window.addEventListener("iwr:native-fullscreen", onAndroidNativeFs);
    try {
      const androidAdapter = createCapacitorAdapter({ appVersion: "3.0.0" });
      await androidAdapter.ready;
      await androidAdapter.setFullscreen(true);
      await androidAdapter.setFullscreen(false);
      expect(mocks.setFullscreen).toHaveBeenNthCalledWith(1, { fullscreen: true });
      expect(mocks.setFullscreen).toHaveBeenNthCalledWith(2, { fullscreen: false });
      expect(androidEvents).toEqual([true, false]);
      expect(requestFs).not.toHaveBeenCalled();
      androidAdapter.dispose();

      // Fallback when IwrOrientation.setFullscreen is absent on Android
      delete plugins.IwrOrientation;
      const androidFallback = createCapacitorAdapter({ appVersion: "3.0.0" });
      await androidFallback.ready;
      await androidFallback.setFullscreen(true);
      await androidFallback.setFullscreen(false);
      expect(requestFs).toHaveBeenCalledTimes(1);
      expect(exitFs).toHaveBeenCalledTimes(1);
      androidFallback.dispose();
    } finally {
      window.removeEventListener("iwr:native-fullscreen", onAndroidNativeFs);
      plugins.IwrOrientation = savedOrientation;
      (globalThis as { document?: unknown }).document = origDoc;
    }
  });

  it("bridges Capacitor.Plugins.IwrQr.scan into scanQrCode and omits scanQrCode when plugin is absent", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    mocks.qrScan.mockResolvedValueOnce({ text: "  iwr://connect?addr=192.168.1.50:21120  " });
    expect(await adapter.scanQrCode?.()).toEqual({ text: "iwr://connect?addr=192.168.1.50:21120" });

    mocks.qrScan.mockResolvedValueOnce({ cancelled: true });
    expect(await adapter.scanQrCode?.()).toEqual({ cancelled: true });

    mocks.qrScan.mockResolvedValueOnce({ error: "camera_permission_denied" });
    expect(await adapter.scanQrCode?.()).toEqual({ error: "camera_permission_denied" });

    mocks.qrScan.mockResolvedValueOnce({ text: "   " });
    expect(await adapter.scanQrCode?.()).toEqual({ cancelled: true });

    mocks.qrScan.mockRejectedValueOnce(new Error("native_crash"));
    expect(await adapter.scanQrCode?.()).toEqual({ error: "native_crash" });

    adapter.dispose();

    const { Capacitor } = await import("@capacitor/core");
    const plugins = (Capacitor as unknown as { Plugins: { IwrQr?: { scan?: () => Promise<unknown> } } }).Plugins;
    const saved = plugins.IwrQr;
    try {
      delete plugins.IwrQr;
      const fallbackAdapter = createCapacitorAdapter({ appVersion: "3.0.0" });
      await fallbackAdapter.ready;
      expect(fallbackAdapter.scanQrCode).toBeUndefined();
      fallbackAdapter.dispose();
    } finally {
      plugins.IwrQr = saved;
    }
  });

  it("bridges Capacitor App appStateChange (isActive: true) into onAppResume and tolerates missing App plugin", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    let resumes = 0;
    const off = adapter.onAppResume?.(() => {
      resumes += 1;
    });

    for (const cb of mocks.appStateListeners) {
      cb({ isActive: false });
      cb({ isActive: true });
    }
    expect(resumes).toBe(1);

    off?.();
    for (const cb of mocks.appStateListeners) {
      cb({ isActive: true });
    }
    expect(resumes).toBe(1);
    adapter.dispose();

    const { Capacitor } = await import("@capacitor/core");
    const plugins = (Capacitor as unknown as { Plugins: { App?: unknown } }).Plugins;
    const savedApp = plugins.App;
    try {
      delete plugins.App;
      const noAppAdapter = createCapacitorAdapter({ appVersion: "3.0.0" });
      await noAppAdapter.ready;
      expect(typeof noAppAdapter.onAppResume).toBe("function");
      noAppAdapter.dispose();
    } finally {
      plugins.App = savedApp;
    }
  });

  it("stores OsUnlockCredential in iOS IwrSecureStore Keychain with strict fingerprint validation and falls back when plugin absent", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    // Rejects invalid / IP-keyed fingerprints
    expect(await adapter.getSavedUnlockCredential!("192.168.1.50:21120")).toBeNull();
    await expect(
      adapter.setSavedUnlockCredential!("192.168.1.50:21120", { password: "pw", autoUnlock: true }),
    ).rejects.toThrow(/fingerprint/i);
    expect(mocks.secureGet).not.toHaveBeenCalled();
    expect(mocks.secureSet).not.toHaveBeenCalled();

    // Valid uppercase fingerprint normalizes to lowercase and hits IwrSecureStore Keychain
    await adapter.setSavedUnlockCredential!("A1B2C3D4E5F60718", { password: "os-secret", autoUnlock: true });
    expect(mocks.secureSet).toHaveBeenCalledWith({
      fingerprint: "a1b2c3d4e5f60718",
      value: JSON.stringify({ password: "os-secret", autoUnlock: true }),
    });
    expect(mocks.prefs.has("iwr.unlockCreds.v1")).toBe(false);
    expect(await adapter.getSavedUnlockCredential!("a1b2c3d4e5f60718")).toEqual({
      password: "os-secret",
      autoUnlock: true,
    });

    await adapter.setSavedUnlockCredential!("a1b2c3d4e5f60718", null);
    expect(mocks.secureDelete).toHaveBeenCalledWith({ fingerprint: "a1b2c3d4e5f60718" });
    expect(await adapter.getSavedUnlockCredential!("a1b2c3d4e5f60718")).toBeNull();
    adapter.dispose();

    // Fallback to base encrypted storage when IwrSecureStore is absent
    const { Capacitor } = await import("@capacitor/core");
    const plugins = (Capacitor as unknown as { Plugins: { IwrSecureStore?: unknown } }).Plugins;
    const savedPlugin = plugins.IwrSecureStore;
    try {
      delete plugins.IwrSecureStore;
      const fallback = createCapacitorAdapter({ appVersion: "3.0.0" });
      await fallback.ready;
      await fallback.setSavedUnlockCredential!("0011223344556677", { password: "fb-pw", autoUnlock: false });
      expect(await fallback.getSavedUnlockCredential!("0011223344556677")).toEqual({
        password: "fb-pw",
        autoUnlock: false,
      });
      await fallback.setSavedUnlockCredential!("0011223344556677", null);
      expect(await fallback.getSavedUnlockCredential!("0011223344556677")).toBeNull();
      fallback.dispose();
    } finally {
      plugins.IwrSecureStore = savedPlugin;
    }
  });

  it("routes triggerHaptic to IwrHaptics.trigger on iOS & Android and falls back to navigator.vibrate when plugin absent", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    adapter.triggerHaptic?.("selection");
    adapter.triggerHaptic?.("light");
    adapter.triggerHaptic?.("rigid");
    adapter.triggerHaptic?.("medium");
    expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(1, { kind: "selection" });
    expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(2, { kind: "light" });
    expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(3, { kind: "rigid" });
    expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(4, { kind: "medium" });
    adapter.dispose();

    const origNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    const vibrateSpy = vi.fn(() => true);
    const { Capacitor } = await import("@capacitor/core");
    const plugins = (Capacitor as unknown as { Plugins: { IwrHaptics?: unknown } }).Plugins;
    const savedHaptics = plugins.IwrHaptics;
    try {
      Object.defineProperty(globalThis, "navigator", {
        configurable: true,
        writable: true,
        value: { vibrate: vibrateSpy, userAgent: "Mozilla/5.0 (Linux; Android 15)" },
      });
      mocks.hapticsTrigger.mockClear();
      mocks.platform = "android";
      const androidAdapter = createCapacitorAdapter({ appVersion: "3.0.0" });
      await androidAdapter.ready;
      androidAdapter.triggerHaptic?.("selection");
      androidAdapter.triggerHaptic?.("light");
      androidAdapter.triggerHaptic?.("rigid");
      androidAdapter.triggerHaptic?.("medium");
      expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(1, { kind: "selection" });
      expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(2, { kind: "light" });
      expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(3, { kind: "rigid" });
      expect(mocks.hapticsTrigger).toHaveBeenNthCalledWith(4, { kind: "medium" });
      expect(vibrateSpy).not.toHaveBeenCalled();
      androidAdapter.dispose();

      delete plugins.IwrHaptics;
      const androidFallback = createCapacitorAdapter({ appVersion: "3.0.0" });
      await androidFallback.ready;
      androidFallback.triggerHaptic?.("selection");
      androidFallback.triggerHaptic?.("light");
      androidFallback.triggerHaptic?.("rigid");
      androidFallback.triggerHaptic?.("medium");
      expect(vibrateSpy).toHaveBeenNthCalledWith(1, 5);
      expect(vibrateSpy).toHaveBeenNthCalledWith(2, 10);
      expect(vibrateSpy).toHaveBeenNthCalledWith(3, 14);
      expect(vibrateSpy).toHaveBeenNthCalledWith(4, 20);
      androidFallback.dispose();
    } finally {
      plugins.IwrHaptics = savedHaptics;
      if (origNav) Object.defineProperty(globalThis, "navigator", origNav);
    }
  });

  it("bridges Face ID / passcode authenticated unlock methods and migrates iOS connection passwords to Keychain", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    const fp = "a1b2c3d4e5f60718";
    expect(await adapter.getSavedUnlockMeta!("invalid-fp")).toEqual({ hasSaved: false, autoUnlock: false });
    expect(mocks.secureGetMeta).not.toHaveBeenCalled();

    expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: false, autoUnlock: false });
    expect(await adapter.readSavedUnlockCredentialAuthenticated!(fp, { reason: "Unlock" })).toEqual({
      ok: false,
      error: "not_found",
    });

    await adapter.setSavedUnlockCredential!(fp, { password: "os-secret", autoUnlock: false });
    expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: true, autoUnlock: false });
    expect(mocks.secureGet).not.toHaveBeenCalled();

    mocks.setAuthOutcome({ ok: false, error: "canceled" });
    expect(
      await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
        reason: "Read unlock password",
        sessionScopeId: "scope-1",
      }),
    ).toEqual({ ok: false, error: "canceled" });
    expect(mocks.secureReadAuth).toHaveBeenCalledWith({
      fingerprint: fp,
      reason: "Read unlock password",
      sessionScopeId: "scope-1",
      targetKey: fp,
    });

    // Enabling autoUnlock fails when auth is canceled, while disabling succeeds without auth
    expect(await adapter.updateSavedUnlockAuto!(fp, true, { reason: "Enable auto" })).toEqual({
      ok: false,
      error: "canceled",
    });
    mocks.setAuthOutcome({ ok: true });
    expect(await adapter.updateSavedUnlockAuto!(fp, true, { reason: "Enable auto" })).toEqual({ ok: true });
    expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: true, autoUnlock: true });

    expect(
      await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
        reason: "Read unlock password",
        sessionScopeId: "scope-1",
      }),
    ).toEqual({ ok: true, password: "os-secret", autoUnlock: true });

    expect(await adapter.updateSavedUnlockAuto!(fp, false, { reason: "Disable auto" })).toEqual({ ok: true });
    expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: true, autoUnlock: false });

    expect(
      await adapter.authenticateLocalOwner!({ reason: "Auth owner", sessionScopeId: "scope-1", targetKey: "k1" }),
    ).toEqual({ ok: true });
    await adapter.clearLocalAuthSession!("scope-1");
    expect(mocks.secureClearAuthSession).toHaveBeenCalledWith({ sessionScopeId: "scope-1" });

    mocks.setAuthOutcome({ ok: false, error: "canceled" });
    expect(await adapter.removeSavedUnlockCredential!(fp, { reason: "Remove" })).toEqual({
      ok: false,
      error: "canceled",
    });
    expect(mocks.keychain.has(fp)).toBe(true);

    mocks.setAuthOutcome({ ok: false, error: "not_configured" });
    expect(await adapter.removeSavedUnlockCredential!(fp, { reason: "Remove" })).toEqual({ ok: true });
    expect(mocks.keychain.has(fp)).toBe(false);

    // Connection passwords: lazy migration from legacy NSUserDefaults (iwr.savedPasswords) into Keychain
    const legacyKey = "192.168.1.40:21120";
    mocks.prefs.set(
      "iwr.savedPasswords",
      JSON.stringify({ [legacyKey]: Buffer.from("legacy-conn-pw", "utf8").toString("base64") }),
    );
    expect(await adapter.hasSavedPassword!(legacyKey)).toBe(true);
    expect(await adapter.getSavedPassword(legacyKey)).toBe("legacy-conn-pw");
    expect(mocks.connKeychain.get(legacyKey)).toBe("legacy-conn-pw");
    expect(JSON.parse(mocks.prefs.get("iwr.savedPasswords") ?? "{}")).not.toHaveProperty(legacyKey);

    // Direct Keychain writes & deletes
    await adapter.setSavedPassword("10.0.0.2:21120", "new-conn-pw");
    expect(mocks.connKeychain.get("10.0.0.2:21120")).toBe("new-conn-pw");
    expect(await adapter.hasSavedPassword!("10.0.0.2:21120")).toBe(true);
    expect(await adapter.getSavedPassword("10.0.0.2:21120")).toBe("new-conn-pw");

    await adapter.setSavedPassword("10.0.0.2:21120", null);
    expect(mocks.connKeychain.has("10.0.0.2:21120")).toBe(false);
    expect(await adapter.hasSavedPassword!("10.0.0.2:21120")).toBe(false);

    adapter.dispose();
  });

  it("readClipboardContent reads image/text/empty from IwrClipboard, falls back to @capacitor/clipboard data URLs, and honors localhost test hook in web E2E", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    const pngB64 = Buffer.from(pngBytes).toString("base64");
    const jpgBytes = new Uint8Array([0xff, 0xd8, 0xff, 0xe0]);
    const jpgB64 = Buffer.from(jpgBytes).toString("base64");

    const adapter = createCapacitorAdapter({ appVersion: "3.0.0" });
    await adapter.ready;

    // 1. Native IwrClipboard plugin: PNG image, JPEG image, text, empty, and oversized/invalid rejection
    mocks.clipboardPluginReadContent.mockResolvedValueOnce({
      kind: "image",
      mime: "image/png",
      base64: pngB64,
    });
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "image",
      mime: "image/png",
      bytes: pngBytes,
    });
    expect(mocks.clipboardRead).not.toHaveBeenCalled();

    mocks.clipboardPluginReadContent.mockResolvedValueOnce({
      kind: "image",
      mime: "image/jpeg",
      base64: jpgB64,
    });
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "image",
      mime: "image/jpeg",
      bytes: jpgBytes,
    });

    mocks.clipboardPluginReadContent.mockResolvedValueOnce({
      kind: "text",
      text: "hello from iOS pasteboard",
    });
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "text",
      text: "hello from iOS pasteboard",
    });

    mocks.clipboardPluginReadContent.mockResolvedValueOnce({ kind: "empty" });
    expect(await adapter.readClipboardContent?.()).toBeNull();

    mocks.clipboardPluginReadContent.mockResolvedValueOnce({
      kind: "image",
      mime: "image/png",
      base64: "invalid*base64",
    });
    expect(await adapter.readClipboardContent?.()).toBeNull();
    adapter.dispose();

    // 2. Fallback when IwrClipboard is absent: @capacitor/clipboard data URL, raw base64, text, and non-native localhost test hook
    const { Capacitor } = await import("@capacitor/core");
    const plugins = (Capacitor as unknown as { Plugins: { IwrClipboard?: unknown } }).Plugins;
    const savedPlugin = plugins.IwrClipboard;
    try {
      delete plugins.IwrClipboard;
      const fallback = createCapacitorAdapter({ appVersion: "3.0.0" });
      await fallback.ready;

      mocks.clipboardRead.mockResolvedValueOnce({
        type: "image/png",
        value: `data:image/png;base64,${pngB64}`,
      });
      expect(await fallback.readClipboardContent?.()).toEqual({
        kind: "image",
        mime: "image/png",
        bytes: pngBytes,
      });

      mocks.clipboardRead.mockResolvedValueOnce({
        type: "image/jpeg",
        value: jpgB64,
      });
      expect(await fallback.readClipboardContent?.()).toEqual({
        kind: "image",
        mime: "image/jpeg",
        bytes: jpgBytes,
      });

      mocks.clipboardRead.mockResolvedValueOnce({
        type: "text/plain",
        value: "android-text",
      });
      expect(await fallback.readClipboardContent?.()).toEqual({
        kind: "text",
        text: "android-text",
      });

      // Non-native mobile web E2E on localhost honors __IWR_TEST_CLIPBOARD_CONTENT__
      mocks.isNativePlatform.mockReturnValue(false);
      (globalThis.window as unknown as { location?: { hostname: string; protocol: string } }).location = {
        hostname: "localhost",
        protocol: "http:",
      };
      (globalThis.window as { __IWR_TEST_CLIPBOARD_CONTENT__?: unknown }).__IWR_TEST_CLIPBOARD_CONTENT__ = {
        kind: "image",
        mime: "image/png",
        bytes: pngBytes,
      };
      expect(await fallback.readClipboardContent?.()).toEqual({
        kind: "image",
        mime: "image/png",
        bytes: pngBytes,
      });

      delete (globalThis.window as { __IWR_TEST_CLIPBOARD_CONTENT__?: unknown }).__IWR_TEST_CLIPBOARD_CONTENT__;
      fallback.dispose();
    } finally {
      plugins.IwrClipboard = savedPlugin;
    }
  });

  it("peekClipboardMeta normalizes IwrClipboard.peekMeta metadata and falls back to null on error or missing plugin", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    mocks.clipboardPluginPeekMeta.mockResolvedValueOnce({
      changeCount: 42,
      hasImages: true,
      hasStrings: false,
      hasUrls: 1,
    });
    expect(await adapter.peekClipboardMeta?.()).toEqual({
      changeCount: 42,
      hasImages: true,
      hasStrings: false,
      hasUrls: true,
    });

    // Non-finite / non-integer changeCount is omitted while booleans normalize
    mocks.clipboardPluginPeekMeta.mockResolvedValueOnce({
      changeCount: Number.NaN,
      hasImages: 0,
      hasStrings: "yes",
      hasUrls: undefined,
    });
    expect(await adapter.peekClipboardMeta?.()).toEqual({
      hasImages: false,
      hasStrings: true,
      hasUrls: false,
    });

    // Native error falls back gracefully to null
    mocks.clipboardPluginPeekMeta.mockRejectedValueOnce(new Error("pasteboard_unavailable"));
    expect(await adapter.peekClipboardMeta?.()).toBeNull();
    adapter.dispose();

    // Missing IwrClipboard plugin falls back to null
    const { Capacitor } = await import("@capacitor/core");
    const plugins = (Capacitor as unknown as { Plugins: { IwrClipboard?: unknown } }).Plugins;
    const savedPlugin = plugins.IwrClipboard;
    try {
      delete plugins.IwrClipboard;
      const noPluginAdapter = createCapacitorAdapter({ appVersion: "3.1.1" });
      await noPluginAdapter.ready;
      expect(await noPluginAdapter.peekClipboardMeta?.()).toBeNull();
      noPluginAdapter.dispose();
    } finally {
      plugins.IwrClipboard = savedPlugin;
    }
  });

  it("defaults requireAuthForSavedPassword to true and performs one-time V2 upgrade migration in Preferences", async () => {
    // 1. Fresh adapter defaults requireAuthForSavedPassword to true and marks V2 migration complete
    const fresh = createCapacitorAdapter({ appVersion: "3.1.1" });
    await fresh.ready;
    expect((await fresh.getSettings()).requireAuthForSavedPassword).toBe(true);
    expect(mocks.prefs.get("iwr.migrated.savedPwAuthV2")).toBe("1");
    fresh.dispose();

    // 2. Legacy pre-upgrade Preferences with requireAuthForSavedPassword: false and no migration flag upgrades once to true
    mocks.prefs.clear();
    mocks.prefs.set(
      "iwr.settings",
      JSON.stringify({
        deviceName: "Legacy iPhone",
        requireAuthForSavedPassword: false,
      }),
    );

    const upgraded = createCapacitorAdapter({ appVersion: "3.1.1" });
    await upgraded.ready;
    expect((await upgraded.getSettings()).requireAuthForSavedPassword).toBe(true);
    expect(mocks.prefs.get("iwr.migrated.savedPwAuthV2")).toBe("1");
    expect(JSON.parse(mocks.prefs.get("iwr.settings")!).requireAuthForSavedPassword).toBe(true);

    // 3. Subsequent manual opt-out (false) persists across restarts once migrated flag is set
    const disabled = await upgraded.updateSettings({ requireAuthForSavedPassword: false });
    expect(disabled.requireAuthForSavedPassword).toBe(false);
    upgraded.dispose();

    const restarted = createCapacitorAdapter({ appVersion: "3.1.1" });
    await restarted.ready;
    expect((await restarted.getSettings()).requireAuthForSavedPassword).toBe(false);
    restarted.dispose();
  });

  it("defaults shareAudio and defaultPermissions.audio to true and performs one-time V3 upgrade migration in Preferences", async () => {
    const fresh = createCapacitorAdapter({ appVersion: "3.1.1" });
    await fresh.ready;
    const freshSettings = await fresh.getSettings();
    expect(freshSettings.shareAudio).toBe(true);
    expect(freshSettings.defaultPermissions.audio).toBe(true);
    expect(mocks.prefs.get("iwr.migrated.audioDefaultV3")).toBe("1");
    fresh.dispose();

    // Legacy pre-V3 Preferences with shareAudio: false and defaultPermissions.audio: false upgrades once
    mocks.prefs.clear();
    mocks.prefs.set(
      "iwr.settings",
      JSON.stringify({
        deviceName: "Legacy iPhone",
        shareAudio: false,
        defaultPermissions: {
          control: true,
          clipboard: true,
          files: true,
          audio: false,
          terminal: true,
        },
      }),
    );

    const upgraded = createCapacitorAdapter({ appVersion: "3.1.1" });
    await upgraded.ready;
    const upgradedSettings = await upgraded.getSettings();
    expect(upgradedSettings.shareAudio).toBe(true);
    expect(upgradedSettings.defaultPermissions.audio).toBe(true);
    expect(mocks.prefs.get("iwr.migrated.audioDefaultV3")).toBe("1");
    const persisted = JSON.parse(mocks.prefs.get("iwr.settings")!);
    expect(persisted.shareAudio).toBe(true);
    expect(persisted.defaultPermissions.audio).toBe(true);

    // Subsequent manual opt-out persists across restarts once V3 migration flag is set
    const optedOut = await upgraded.updateSettings({
      shareAudio: false,
      defaultPermissions: { ...upgradedSettings.defaultPermissions, audio: false },
    });
    expect(optedOut.shareAudio).toBe(false);
    expect(optedOut.defaultPermissions.audio).toBe(false);
    upgraded.dispose();

    const restarted = createCapacitorAdapter({ appVersion: "3.1.1" });
    await restarted.ready;
    const restartedSettings = await restarted.getSettings();
    expect(restartedSettings.shareAudio).toBe(false);
    expect(restartedSettings.defaultPermissions.audio).toBe(false);
    restarted.dispose();
  });

  it("playAudioFrame encodes stereo Float32Array into little-endian Int16 base64 for IwrAudio.enqueue on iOS, falls back on Android/missing plugin, and stops on stopAudioPlayback() / dispose()", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    const frame = {
      sampleRate: 48_000,
      channels: 2 as const,
      frameCount: 3,
      seq: 7,
      left: new Float32Array([0, 0.5, -1.0]),
      right: new Float32Array([-0.5, 1.0, 0.25]),
    };

    expect(adapter.playAudioFrame?.(frame)).toBe(true);
    expect(mocks.audioEnqueue).toHaveBeenCalledTimes(1);
    const arg = mocks.audioEnqueue.mock.calls[0]![0] as { pcm16: string; frames: number; sampleRate: number };
    expect(arg.frames).toBe(3);
    expect(arg.sampleRate).toBe(48_000);
    const decoded = Buffer.from(arg.pcm16, "base64");
    expect(decoded.byteLength).toBe(12);
    expect(decoded.readInt16LE(0)).toBe(0);
    expect(decoded.readInt16LE(2)).toBe(-16384);
    expect(decoded.readInt16LE(4)).toBe(16384);
    expect(decoded.readInt16LE(6)).toBe(32767);
    expect(decoded.readInt16LE(8)).toBe(-32768);
    expect(decoded.readInt16LE(10)).toBe(8192);

    // Invalid frameCount returns false without calling native plugin
    expect(
      adapter.playAudioFrame?.({
        ...frame,
        frameCount: 0,
      }),
    ).toBe(false);
    expect(mocks.audioEnqueue).toHaveBeenCalledTimes(1);

    adapter.stopAudioPlayback?.();
    expect(mocks.audioStop).toHaveBeenCalledTimes(1);

    adapter.dispose();
    expect(mocks.audioStop).toHaveBeenCalledTimes(2);

    // Android also routes through IwrAudio.enqueue / stop when registered
    mocks.audioEnqueue.mockClear();
    mocks.audioStop.mockClear();
    mocks.platform = "android";
    const androidAdapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await androidAdapter.ready;
    expect(androidAdapter.playAudioFrame?.(frame)).toBe(true);
    expect(mocks.audioEnqueue).toHaveBeenCalledTimes(1);
    androidAdapter.stopAudioPlayback?.();
    expect(mocks.audioStop).toHaveBeenCalledTimes(1);
    androidAdapter.dispose();
    expect(mocks.audioStop).toHaveBeenCalledTimes(2);

    // Missing IwrAudio plugin on iOS or Android falls back to WebAudio (returns false)
    for (const plat of ["ios", "android"] as const) {
      mocks.audioEnqueue.mockClear();
      mocks.platform = plat;
      const { Capacitor } = await import("@capacitor/core");
      const plugins = (Capacitor as unknown as { Plugins: { IwrAudio?: unknown } }).Plugins;
      const saved = plugins.IwrAudio;
      try {
        delete plugins.IwrAudio;
        const fallback = createCapacitorAdapter({ appVersion: "3.1.1" });
        await fallback.ready;
        expect(fallback.playAudioFrame?.(frame)).toBe(false);
        fallback.stopAudioPlayback?.();
        fallback.dispose();
        expect(mocks.audioEnqueue).not.toHaveBeenCalled();
      } finally {
        plugins.IwrAudio = saved;
      }
    }
  });

  it("supports fire-and-forget IwrAudio.enqueue, applies burst/in-flight overload drop, and encodes base64 accurately", async () => {
    const { encodeUint8ToBase64 } = await import("../src/native-bridge-utils");
    for (const len of [0, 1, 2, 3, 4, 5, 3840, 70_000]) {
      const buf = new Uint8Array(len);
      for (let i = 0; i < len; i++) {
        buf[i] = (i * 37 + 13) & 0xff;
      }
      expect(encodeUint8ToBase64(buf)).toBe(Buffer.from(buf).toString("base64"));
    }

    mocks.platform = "ios";
    // Simulate CAPPluginReturnNone fire-and-forget returning undefined
    mocks.audioEnqueue.mockImplementation(() => undefined as unknown as Promise<void>);
    const adapter = createCapacitorAdapter({ appVersion: "3.1.5" });
    await adapter.ready;

    const audioFrame = {
      sampleRate: 48_000,
      channels: 2 as const,
      frameCount: 960, // 20ms packet
      seq: 1,
      left: new Float32Array(960),
      right: new Float32Array(960),
    };

    // Burst 12 packets at identical timestamp -> burst token bucket caps dispatches at 6 and drops excess safely
    const nowSpy = vi.spyOn(performance, "now").mockReturnValue(1_000);
    for (let i = 0; i < 12; i++) {
      expect(adapter.playAudioFrame?.({ ...audioFrame, seq: i + 1 })).toBe(true);
    }
    expect(mocks.audioEnqueue).toHaveBeenCalledTimes(6);

    // After 40ms elapses (2 frame durations), 2 more packets are accepted
    nowSpy.mockReturnValue(1_040);
    expect(adapter.playAudioFrame?.({ ...audioFrame, seq: 13 })).toBe(true);
    expect(adapter.playAudioFrame?.({ ...audioFrame, seq: 14 })).toBe(true);
    expect(adapter.playAudioFrame?.({ ...audioFrame, seq: 15 })).toBe(true);
    expect(mocks.audioEnqueue).toHaveBeenCalledTimes(8);

    // Promise-based overload cap (e.g., Android stalled bridge) drops once 6 promises are in flight
    adapter.stopAudioPlayback?.();
    mocks.audioEnqueue.mockClear();
    const pendingResolvers: Array<() => void> = [];
    mocks.audioEnqueue.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          pendingResolvers.push(resolve);
        }),
    );
    let t = 2_000;
    for (let i = 0; i < 10; i++) {
      nowSpy.mockReturnValue(t);
      t += 20;
      expect(adapter.playAudioFrame?.({ ...audioFrame, seq: 100 + i })).toBe(true);
    }
    expect(mocks.audioEnqueue).toHaveBeenCalledTimes(6);
    pendingResolvers.shift()!();
    await Promise.resolve();
    nowSpy.mockReturnValue(t);
    expect(adapter.playAudioFrame?.({ ...audioFrame, seq: 111 })).toBe(true);
    expect(mocks.audioEnqueue).toHaveBeenCalledTimes(7);

    adapter.dispose();
    nowSpy.mockRestore();
  });

  it("preferencesKV shields against Preferences rejections and timeouts using in-memory fallback Map", async () => {
    const { Preferences } = await import("@capacitor/preferences");
    const kv = preferencesKV(500);

    vi.mocked(Preferences.set).mockRejectedValueOnce({ code: "PREFS_WRITE_ERR", message: "disk full" });
    await kv.set("k.fail", "in-mem-value");
    expect(await kv.get("k.fail")).toBe("in-mem-value");

    vi.mocked(Preferences.remove).mockRejectedValueOnce(new Error("remove_failed"));
    await kv.remove("k.fail");
    expect(await kv.get("k.fail")).toBeNull();

    // Hung Preferences.get resolves to null on timeout instead of hanging forever
    vi.useFakeTimers();
    try {
      vi.mocked(Preferences.get).mockImplementationOnce(() => new Promise(() => {}));
      const pending = kv.get("k.hung");
      await vi.advanceTimersByTimeAsync(600);
      expect(await pending).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("handles native plugin timeouts and non-Error plain-object/DOMException rejections cleanly", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    // 1. Non-Error plain object & DOMException rejections in readClipboardContent return null instead of throwing
    mocks.clipboardPluginReadContent.mockRejectedValueOnce({ code: "PASTEBOARD_BUSY", message: "busy" });
    expect(await adapter.readClipboardContent?.()).toBeNull();

    mocks.clipboardPluginReadContent.mockRejectedValueOnce(new DOMException("NotAllowedError", "NotAllowedError"));
    expect(await adapter.readClipboardContent?.()).toBeNull();

    // 2. Keychain locked plain-object rejection in setSavedPassword falls back to shielded Preferences
    mocks.secureSetConnPassword.mockRejectedValueOnce({
      code: "KEYCHAIN_LOCKED",
      message: "User interaction is not allowed",
    });
    await adapter.setSavedPassword("192.168.1.90:21120", "fallback-pw");
    expect(await adapter.getSavedPassword("192.168.1.90:21120")).toBe("fallback-pw");

    // 3. Plain-object rejection preserves error message in authenticated unlock & QR scan
    mocks.secureReadAuth.mockRejectedValueOnce({ message: "biometry_locked_out" });
    expect(
      await adapter.readSavedUnlockCredentialAuthenticated!("a1b2c3d4e5f60718", { reason: "Unlock" }),
    ).toEqual({ ok: false, error: "failed", message: "biometry_locked_out" });

    mocks.qrScan.mockRejectedValueOnce({ errorMessage: "presenter_busy" });
    expect(await adapter.scanQrCode?.()).toEqual({ error: "presenter_busy" });

    // 4. Audio enqueue failure latches fallback to false (allowing WebAudio) until stopAudioPlayback resets
    const frame = {
      sampleRate: 48_000,
      channels: 2 as const,
      frameCount: 2,
      seq: 1,
      left: new Float32Array([0.1, -0.1]),
      right: new Float32Array([0.1, -0.1]),
    };
    mocks.audioEnqueue.mockRejectedValueOnce({ code: "audio_engine_start_failed", message: "call active" });
    expect(adapter.playAudioFrame?.(frame)).toBe(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(adapter.playAudioFrame?.(frame)).toBe(false);
    adapter.stopAudioPlayback?.();
    expect(adapter.playAudioFrame?.(frame)).toBe(true);

    // 5. Native plugin timeouts under fake timers resolve gracefully instead of hanging
    vi.useFakeTimers();
    try {
      mocks.lanProbe.mockImplementationOnce(() => new Promise(() => {}));
      const probePromise = adapter.probeLanPeers?.();
      await vi.advanceTimersByTimeAsync(5_100);
      await probePromise;
      expect(await adapter.listLanPeers?.()).toEqual([]);

      mocks.clipboardPluginPeekMeta.mockImplementationOnce(() => new Promise(() => {}));
      const peekPromise = adapter.peekClipboardMeta?.();
      await vi.advanceTimersByTimeAsync(3_100);
      expect(await peekPromise).toBeNull();
    } finally {
      vi.useRealTimers();
    }

    adapter.dispose();
  });

  it("createCapacitorDownloadSink streams chunks via writeFile + appendFile, shares URI, and deletes temp file on abort()", async () => {
    const writes: Array<{ op: "write" | "append" | "delete"; path: string; data?: string }> = [];
    const shareCalls: Array<{ title?: string; files?: string[] }> = [];
    const fsMock = {
      writeFile: vi.fn(async (opts: { path: string; data: string }) => {
        writes.push({ op: "write", path: opts.path, data: opts.data });
        return { uri: `file:///cache/${opts.path}` };
      }),
      appendFile: vi.fn(async (opts: { path: string; data: string }) => {
        writes.push({ op: "append", path: opts.path, data: opts.data });
      }),
      deleteFile: vi.fn(async (opts: { path: string }) => {
        writes.push({ op: "delete", path: opts.path });
      }),
    };

    const sink = createCapacitorDownloadSink({
      name: "../report.bin",
      isNativePlatform: true,
      filesystem: fsMock,
      cacheDirectory: "CACHE" as Directory,
      share: {
        share: async (opts) => {
          shareCalls.push(opts);
        },
      },
      onFallbackShare: async () => "fallback",
    });

    await sink.write(new Uint8Array([65, 66])); // "AB" -> "QUI="
    await sink.write(new Uint8Array([67, 68])); // "CD" -> "Q0Q="
    const uri = await sink.close();

    expect(writes).toHaveLength(2);
    expect(writes[0]?.op).toBe("write");
    expect(writes[0]?.data).toBe("QUI=");
    expect(writes[1]?.op).toBe("append");
    expect(writes[1]?.data).toBe("Q0Q=");
    expect(uri).toMatch(/^file:\/\/\/cache\/downloads\/\d+-[a-z0-9]+-report\.bin$/);
    expect(shareCalls).toEqual([{ title: "report.bin", files: [uri] }]);

    const abortedSink = createCapacitorDownloadSink({
      name: "partial.bin",
      isNativePlatform: true,
      filesystem: fsMock,
      cacheDirectory: "CACHE" as Directory,
      share: { share: async () => {} },
      onFallbackShare: async () => "fallback",
    });
    await abortedSink.write(new Uint8Array([1, 2, 3]));
    await abortedSink.abort();
    expect(fsMock.deleteFile).toHaveBeenCalledTimes(1);
    await expect(abortedSink.write(new Uint8Array([4]))).rejects.toThrow("sink finished");
  });

  it("createCapacitorDownloadSink cleans up temp file if abort() runs while writeFile is pending", async () => {
    let resolveWrite!: (value: { uri: string }) => void;
    const writePromise = new Promise<{ uri: string }>((resolve) => {
      resolveWrite = resolve;
    });
    const fsMock = {
      writeFile: vi.fn(() => writePromise),
      appendFile: vi.fn(async () => {}),
      deleteFile: vi.fn(async () => {}),
    };

    const sink = createCapacitorDownloadSink({
      name: "race.bin",
      isNativePlatform: true,
      filesystem: fsMock,
      cacheDirectory: "CACHE" as Directory,
      share: { share: async () => {} },
      onFallbackShare: async () => "fallback",
    });

    const pendingWrite = sink.write(new Uint8Array([1, 2, 3, 4]));
    expect(fsMock.writeFile).toHaveBeenCalledTimes(1);

    await sink.abort();
    expect(fsMock.deleteFile).toHaveBeenCalledTimes(1);

    resolveWrite({ uri: "file:///cache/downloads/race.bin" });
    await expect(pendingWrite).rejects.toThrow("sink finished");
    expect(fsMock.deleteFile).toHaveBeenCalledTimes(2);
    expect(fsMock.appendFile).not.toHaveBeenCalled();
  });

  it("routes setKeepAwake to IwrOrientation.setKeepAwake on iPhone, both iPad UA variants, and Android", async () => {
    const origNav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
    try {
      const devices = [
        {
          label: "iPhone",
          platform: "ios" as const,
          userAgent: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)",
          expectedCalls: 2,
        },
        {
          label: "classic iPad",
          platform: "ios" as const,
          userAgent: "Mozilla/5.0 (iPad; CPU OS 17_4 like Mac OS X)",
          expectedCalls: 2,
        },
        {
          label: "desktop-class iPad",
          platform: "ios" as const,
          userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)",
          expectedCalls: 2,
        },
        {
          label: "Android",
          platform: "android" as const,
          userAgent: "Mozilla/5.0 (Linux; Android 15; Pixel 9)",
          expectedCalls: 2,
        },
      ];

      for (const dev of devices) {
        mocks.setKeepAwake.mockClear();
        mocks.setOrientation.mockClear();
        mocks.platform = dev.platform;
        Object.defineProperty(globalThis, "navigator", {
          configurable: true,
          writable: true,
          value: { userAgent: dev.userAgent, maxTouchPoints: 5 },
        });
        const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
        await adapter.ready;

        await adapter.setKeepAwake?.(true);
        await adapter.setKeepAwake?.(false);

        if (dev.expectedCalls > 0) {
          expect(mocks.setKeepAwake, dev.label).toHaveBeenNthCalledWith(1, { enabled: true });
          expect(mocks.setKeepAwake, dev.label).toHaveBeenNthCalledWith(2, { enabled: false });
        } else {
          expect(mocks.setKeepAwake, dev.label).not.toHaveBeenCalled();
        }
        adapter.dispose();
      }
    } finally {
      if (origNav) Object.defineProperty(globalThis, "navigator", origNav);
    }
  });

  it("serializes setKeepAwake transitions, re-asserts on appStateChange resume while active, and resets on dispose", async () => {
    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    let resolveFirst!: (val: { enabled: boolean }) => void;
    mocks.setKeepAwake.mockImplementationOnce(
      () =>
        new Promise<{ enabled: boolean }>((resolve) => {
          resolveFirst = resolve;
        }),
    );

    const p1 = adapter.setKeepAwake?.(true);
    const p2 = adapter.setKeepAwake?.(false);
    expect(mocks.setKeepAwake).toHaveBeenCalledTimes(1);
    expect(mocks.setKeepAwake).toHaveBeenNthCalledWith(1, { enabled: true });

    resolveFirst({ enabled: true });
    await Promise.all([p1, p2]);
    expect(mocks.setKeepAwake).toHaveBeenCalledTimes(2);
    expect(mocks.setKeepAwake).toHaveBeenNthCalledWith(2, { enabled: false });

    // While disabled, app resume does not re-enable keep-awake
    mocks.setKeepAwake.mockClear();
    for (const cb of mocks.appStateListeners) {
      cb({ isActive: true });
    }
    expect(mocks.setKeepAwake).not.toHaveBeenCalled();

    // While enabled, appStateChange (isActive: true) re-asserts keep-awake
    await adapter.setKeepAwake?.(true);
    expect(mocks.setKeepAwake).toHaveBeenCalledTimes(1);
    for (const cb of mocks.appStateListeners) {
      cb({ isActive: false });
      cb({ isActive: true });
    }
    await Promise.resolve();
    expect(mocks.setKeepAwake).toHaveBeenCalledTimes(2);
    expect(mocks.setKeepAwake).toHaveBeenNthCalledWith(2, { enabled: true });

    // dispose() resets keep-awake to false and tolerates native rejections
    mocks.setKeepAwake.mockRejectedValueOnce(new Error("bridge_torn_down"));
    adapter.dispose();
    expect(mocks.setKeepAwake).toHaveBeenCalledTimes(3);
    expect(mocks.setKeepAwake).toHaveBeenNthCalledWith(3, { enabled: false });
  });

  it("bridges wakeOnLan to IwrLan.sendWakeOnLan and auto-merges discovered LanPeer.mac into Preferences", async () => {
    mocks.lanSendWakeOnLan.mockClear();
    mocks.lanProbe.mockResolvedValueOnce({
      peers: [
        {
          fingerprint: "1122334455667788",
          name: "Mac-Studio",
          platform: "macos",
          port: 21120,
          addrs: ["192.168.1.40:21120"],
          mac: "a0-b1-c2-d3-e4-f5",
        },
      ],
    });

    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    await adapter.upsertAddressBook({
      id: "ab-studio",
      addr: "192.168.1.40:21120",
      fingerprint: "1122334455667788",
      alias: "Studio Mac",
      platform: "macos",
    });
    await adapter.addRecent({
      addr: "192.168.1.40:21120",
      fingerprint: "1122334455667788",
      name: "Mac-Studio",
      platform: "macos",
      lastConnected: 1_700_000_000_000,
    });

    const bookUpdates: unknown[] = [];
    const offBook = adapter.onAddressBook!((entries) => bookUpdates.push(entries));

    await adapter.probeLanPeers?.();
    const peers = await adapter.listLanPeers?.();
    expect(peers?.[0]?.mac).toBe("A0:B1:C2:D3:E4:F5");

    // Wait for queued Preferences merge write to complete
    await vi.waitFor(async () => {
      const book = await adapter.listAddressBook();
      const recents = await adapter.listRecents();
      expect(book[0]?.mac).toBe("A0:B1:C2:D3:E4:F5");
      expect(recents[0]?.mac).toBe("A0:B1:C2:D3:E4:F5");
    });
    expect(bookUpdates.length).toBeGreaterThanOrEqual(1);
    offBook();

    // Invalid/zero MAC is rejected before touching the native plugin
    const invalidRes = await adapter.wakeOnLan!({ mac: "00:00:00:00:00:00" });
    expect(invalidRes).toEqual({ ok: false, error: "invalid_mac" });
    expect(mocks.lanSendWakeOnLan).not.toHaveBeenCalled();

    // Valid MAC canonicalizes and dispatches through IwrLan.sendWakeOnLan
    const okRes = await adapter.wakeOnLan!({
      mac: "a0-b1-c2-d3-e4-f5",
      broadcastAddr: "192.168.1.255",
      port: 9,
    });
    expect(okRes).toEqual({ ok: true });
    expect(mocks.lanSendWakeOnLan).toHaveBeenCalledWith({
      mac: "A0:B1:C2:D3:E4:F5",
      broadcastAddr: "192.168.1.255",
      port: 9,
    });

    // Native failure surfaces error cleanly
    mocks.lanSendWakeOnLan.mockResolvedValueOnce({ ok: false, error: "send_failed" });
    const failRes = await adapter.wakeOnLan!({ mac: "A0:B1:C2:D3:E4:F5" });
    expect(failRes).toEqual({ ok: false, error: "send_failed" });

    adapter.dispose();
  });

  it("writeClipboardImage invokes IwrClipboard.writeImage with base64 PNG and rejects empty payloads", async () => {
    mocks.clipboardPluginWriteImage.mockClear();
    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    expect(await adapter.writeClipboardImage?.(new Uint8Array(0))).toBe(false);
    expect(mocks.clipboardPluginWriteImage).not.toHaveBeenCalled();

    expect(await adapter.writeClipboardImage?.(png)).toBe(true);
    expect(mocks.clipboardPluginWriteImage).toHaveBeenCalledWith({
      base64: Buffer.from(png).toString("base64"),
      mime: "image/png",
    });

    mocks.clipboardPluginWriteImage.mockResolvedValueOnce({ ok: false });
    expect(await adapter.writeClipboardImage?.(png)).toBe(false);
    adapter.dispose();
  });

  it("routes Android platform capabilities (IwrSecureStore, IwrClipboard, IwrLan, keep-awake) through native plugins with Web/Capacitor fallbacks", async () => {
    mocks.platform = "android";
    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    expect(adapter.platform).toBe("android");
    expect(adapter.getClientIdentity()).toMatchObject({
      name: "iwRemote Android",
      platform: "android",
    });

    // 1. Keep-awake re-asserts on Android appStateChange resume and clears on dispose
    await adapter.setKeepAwake?.(true);
    expect(mocks.setKeepAwake).toHaveBeenCalledWith({ enabled: true });
    for (const cb of mocks.appStateListeners) {
      cb({ isActive: false });
      cb({ isActive: true });
    }
    await Promise.resolve();
    expect(mocks.setKeepAwake).toHaveBeenCalledTimes(2);

    // 2. Android IwrSecureStore: Keystore unlock credentials, BiometricPrompt auth, and connection passwords
    const fp = "a1b2c3d4e5f60718";
    await adapter.setSavedUnlockCredential!(fp, { password: "android-unlock-pw", autoUnlock: false });
    expect(mocks.secureSet).toHaveBeenCalledWith({
      fingerprint: fp,
      value: JSON.stringify({ password: "android-unlock-pw", autoUnlock: false }),
    });
    expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: true, autoUnlock: false });
    expect(await adapter.getSavedUnlockCredential!(fp)).toEqual({
      password: "android-unlock-pw",
      autoUnlock: false,
    });
    expect(
      await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
        reason: "Unlock Android host",
        sessionScopeId: "and-scope",
      }),
    ).toEqual({ ok: true, password: "android-unlock-pw", autoUnlock: false });
    expect(await adapter.updateSavedUnlockAuto!(fp, true, { reason: "Enable auto" })).toEqual({ ok: true });
    expect(await adapter.authenticateLocalOwner!({ reason: "Verify owner", sessionScopeId: "and-scope" })).toEqual({
      ok: true,
    });
    await adapter.clearLocalAuthSession!("and-scope");
    expect(mocks.secureClearAuthSession).toHaveBeenCalledWith({ sessionScopeId: "and-scope" });
    expect(await adapter.removeSavedUnlockCredential!(fp, { reason: "Remove" })).toEqual({ ok: true });
    expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: false, autoUnlock: false });

    await adapter.setSavedPassword("192.168.1.77:21120", "android-conn-pw");
    expect(mocks.connKeychain.get("192.168.1.77:21120")).toBe("android-conn-pw");
    expect(await adapter.hasSavedPassword!("192.168.1.77:21120")).toBe(true);
    expect(await adapter.getSavedPassword("192.168.1.77:21120")).toBe("android-conn-pw");
    await adapter.setSavedPassword("192.168.1.77:21120", null);
    expect(await adapter.hasSavedPassword!("192.168.1.77:21120")).toBe(false);

    // 3. Android IwrClipboard: readContent, peekMeta, writeImage
    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    mocks.clipboardPluginPeekMeta.mockResolvedValueOnce({
      changeCount: 9,
      hasImages: true,
      hasStrings: false,
      hasUrls: false,
    });
    expect(await adapter.peekClipboardMeta?.()).toEqual({
      changeCount: 9,
      hasImages: true,
      hasStrings: false,
      hasUrls: false,
    });
    mocks.clipboardPluginReadContent.mockResolvedValueOnce({
      kind: "image",
      mime: "image/png",
      base64: Buffer.from(png).toString("base64"),
    });
    expect(await adapter.readClipboardContent?.()).toEqual({
      kind: "image",
      mime: "image/png",
      bytes: png,
    });
    expect(await adapter.writeClipboardImage?.(png)).toBe(true);

    // 4. Android IwrLan: probe & sendWakeOnLan
    mocks.lanProbe.mockResolvedValueOnce({
      peers: [
        {
          fingerprint: "fedcba9876543210",
          name: "Linux-Workstation",
          platform: "linux",
          port: 21120,
          addrs: ["192.168.1.60:21120"],
          mac: "12:34:56:78:9a:bc",
        },
      ],
    });
    await adapter.probeLanPeers?.();
    const peers = await adapter.listLanPeers?.();
    expect(peers?.[0]).toMatchObject({
      fingerprint: "fedcba9876543210",
      name: "Linux-Workstation",
      platform: "linux",
      mac: "12:34:56:78:9A:BC",
    });
    expect(
      await adapter.wakeOnLan!({ mac: "12:34:56:78:9a:bc", broadcastAddr: "192.168.1.255", port: 9 }),
    ).toEqual({ ok: true });
    expect(mocks.lanSendWakeOnLan).toHaveBeenCalledWith({
      mac: "12:34:56:78:9A:BC",
      broadcastAddr: "192.168.1.255",
      port: 9,
    });

    adapter.dispose();
    expect(mocks.setKeepAwake).toHaveBeenLastCalledWith({ enabled: false });

    // 5. Fallback on Android when IwrSecureStore & IwrClipboard are absent
    const { Capacitor } = await import("@capacitor/core");
    const plugins = (
      Capacitor as unknown as {
        Plugins: { IwrSecureStore?: unknown; IwrClipboard?: unknown; IwrLan?: unknown };
      }
    ).Plugins;
    const savedSecure = plugins.IwrSecureStore;
    const savedClip = plugins.IwrClipboard;
    const savedLan = plugins.IwrLan;
    try {
      delete plugins.IwrSecureStore;
      delete plugins.IwrClipboard;
      delete plugins.IwrLan;
      const fallback = createCapacitorAdapter({ appVersion: "3.1.1" });
      await fallback.ready;

      await fallback.setSavedPassword("10.0.0.8:21120", "prefs-pw");
      expect(await fallback.getSavedPassword("10.0.0.8:21120")).toBe("prefs-pw");
      expect(await fallback.writeClipboardImage?.(png)).toBe(true);
      expect(mocks.clipboardWrite).toHaveBeenCalledWith({
        image: `data:image/png;base64,${Buffer.from(png).toString("base64")}`,
      });
      expect(await fallback.wakeOnLan!({ mac: "12:34:56:78:9A:BC" })).toEqual({
        ok: false,
        error: "unavailable",
      });

      fallback.dispose();
    } finally {
      plugins.IwrSecureStore = savedSecure;
      plugins.IwrClipboard = savedClip;
      plugins.IwrLan = savedLan;
    }
  });

  it("bridges getPeripheralState to IwrOrientation.getPeripheralState, falls back on bridge rejection, and deduplicates onPeripheralStateChange across resume & DOM events", async () => {
    mocks.getPeripheralState.mockResolvedValueOnce({
      hasExternalKeyboard: true,
      hasExternalPointer: false,
      hasExternalPeripheral: true,
    });

    const adapter = createCapacitorAdapter({ appVersion: "3.1.1" });
    await adapter.ready;

    expect(await adapter.getPeripheralState?.()).toEqual({
      hasExternalKeyboard: true,
      hasExternalPointer: false,
      hasExternalPeripheral: true,
    });
    expect(mocks.getPeripheralState).toHaveBeenCalledTimes(1);

    // Bridge rejection falls back to DOM __IWR_PERIPHERAL_STATE__
    (window as unknown as { __IWR_PERIPHERAL_STATE__?: unknown }).__IWR_PERIPHERAL_STATE__ = {
      hasExternalKeyboard: false,
      hasExternalPointer: true,
      hasExternalPeripheral: true,
    };
    mocks.getPeripheralState.mockRejectedValueOnce(new Error("IwrOrientation plugin is not implemented"));
    expect(await adapter.getPeripheralState?.()).toEqual({
      hasExternalKeyboard: false,
      hasExternalPointer: true,
      hasExternalPeripheral: true,
    });

    // onPeripheralStateChange probes immediately, re-probes on appStateChange resume, and deduplicates identical states
    delete (window as unknown as { __IWR_PERIPHERAL_STATE__?: unknown }).__IWR_PERIPHERAL_STATE__;
    mocks.getPeripheralState.mockResolvedValue({
      hasExternalKeyboard: true,
      hasExternalPointer: false,
      hasExternalPeripheral: true,
    });

    const updates: Array<{
      hasExternalKeyboard: boolean;
      hasExternalPointer: boolean;
      hasExternalPeripheral: boolean;
    }> = [];
    const off = adapter.onPeripheralStateChange?.((s) => updates.push(s));

    await vi.waitFor(() => expect(updates).toHaveLength(1));
    expect(updates[0]).toEqual({
      hasExternalKeyboard: true,
      hasExternalPointer: false,
      hasExternalPeripheral: true,
    });

    // App resume with identical state -> deduplicated
    for (const cb of mocks.appStateListeners) {
      cb({ isActive: true });
    }
    await Promise.resolve();
    await Promise.resolve();
    expect(updates).toHaveLength(1);

    // App resume with changed state -> emitted
    mocks.getPeripheralState.mockResolvedValueOnce({
      hasExternalKeyboard: false,
      hasExternalPointer: true,
      hasExternalPeripheral: true,
    });
    for (const cb of mocks.appStateListeners) {
      cb({ isActive: true });
    }
    await vi.waitFor(() => expect(updates).toHaveLength(2));
    expect(updates[1]).toEqual({
      hasExternalKeyboard: false,
      hasExternalPointer: true,
      hasExternalPeripheral: true,
    });

    // DOM iwr:peripheral-change event with identical state -> deduplicated; changed state -> emitted
    window.dispatchEvent(
      new CustomEvent("iwr:peripheral-change", {
        detail: { hasExternalKeyboard: false, hasExternalPointer: true, hasExternalPeripheral: true },
      }),
    );
    expect(updates).toHaveLength(2);

    window.dispatchEvent(
      new CustomEvent("iwr:peripheral-change", {
        detail: { hasExternalKeyboard: false, hasExternalPointer: false, hasExternalPeripheral: false },
      }),
    );
    expect(updates).toHaveLength(3);
    expect(updates[2]).toEqual({
      hasExternalKeyboard: false,
      hasExternalPointer: false,
      hasExternalPeripheral: false,
    });

    off?.();
    adapter.dispose();
  });
});
