import { afterEach, describe, expect, it, vi } from "vitest";
import { blobDownload, createBrowserAdapter, STORAGE_KEYS, type BrowserAdapter } from "../src/browser-adapter";
import { WEBAUTHN_CRED_KEY } from "../src/browser-local-auth";
import type { KeyValueStorage } from "../src/storage";

function memoryKV(): KeyValueStorage & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    async get(key) {
      return data.get(key) ?? null;
    },
    async set(key, value) {
      data.set(key, value);
    },
    async remove(key) {
      data.delete(key);
    },
  };
}

const adapters: BrowserAdapter[] = [];

function setup(
  opts: {
    storage?: ReturnType<typeof memoryKV>;
    kind?: "web" | "mobile";
    download?: (n: string, b: Uint8Array) => Promise<string>;
  } = {},
) {
  const storage = opts.storage ?? memoryKV();
  const adapter = createBrowserAdapter({
    storage,
    kind: opts.kind ?? "web",
    platform: opts.kind === "mobile" ? "ios" : "web",
    appVersion: "3.0.0",
    download: opts.download,
  });
  adapters.push(adapter);
  return { storage, adapter };
}

afterEach(() => {
  for (const a of adapters.splice(0)) a.dispose();
  delete (window as { __IWR_TEST_LOCAL_AUTH__?: unknown }).__IWR_TEST_LOCAL_AUTH__;
  delete window.__IWR_TEST_CLIPBOARD_CONTENT__;
  vi.useRealTimers();
  window.history.replaceState(null, "", "/");
  window.location.hash = "";
});

describe("createBrowserAdapter (Serverless Direct P2P)", () => {
  it("heals legacy overlaps, merges alternate NICs and keeps conflicting identities separate", async () => {
    const { adapter, storage } = setup();
    const a = "192.0.2.20:21120";
    const b = "198.51.100.20:21120";
    const c = "10.0.0.20:21120";
    const fingerprint = "a".repeat(16);
    const recent = { addr: a, name: "Host", platform: "linux" as const, lastConnected: 2, altAddrs: [b] };
    const saved = { id: "first", alias: "Saved", addr: a, note: "Keep", fingerprint };
    storage.data.set(STORAGE_KEYS.recents, JSON.stringify([
      { ...recent, addr: b, fingerprint: fingerprint.toUpperCase(), lastConnected: 1 }, recent,
    ]));
    storage.data.set(STORAGE_KEYS.addressBook, JSON.stringify([saved, { ...saved, id: "second", addr: b }]));
    expect(await adapter.listRecents()).toEqual([{ ...recent, fingerprint }]);
    expect(await adapter.listAddressBook()).toEqual([{ ...saved, altAddrs: [b] }]);
    await adapter.addRecent({ ...recent, addr: c, altAddrs: [b, c, b] });
    await adapter.upsertAddressBook({ id: "new", addr: c, altAddrs: [b], alias: "Broadcast" });
    expect(await adapter.listRecents()).toEqual([{ ...recent, addr: c, fingerprint, altAddrs: [b, a] }]);
    expect(await adapter.listAddressBook()).toEqual([{ ...saved, addr: c, altAddrs: [b, a] }]);
    await adapter.upsertAddressBook({ ...saved, addr: c, alias: "Edited", note: "Updated", mac: "aa:bb:cc:dd:ee:ff" });
    expect((await adapter.listAddressBook())[0]).toMatchObject({ alias: "Edited", note: "Updated", mac: "AA:BB:CC:DD:EE:FF" });
    // Explicitly clearing mac and note on edit-by-id must not resurrect old values
    await adapter.upsertAddressBook({ id: saved.id, addr: c, alias: "Cleared", fingerprint });
    const cleared = (await adapter.listAddressBook())[0]!;
    expect(cleared.alias).toBe("Cleared");
    expect(cleared.mac).toBeUndefined();
    expect(cleared.note).toBeUndefined();
    expect(cleared.altAddrs).toEqual([b, a]);
    await adapter.addRecent({ ...recent, addr: c, fingerprint: "b".repeat(16) });
    expect(await adapter.listRecents()).toHaveLength(2);
  });

  it("reorders only observed host NICs and repairs gateway history even without a MAC", async () => {
    const { adapter } = setup({ kind: "mobile" });
    const a = "192.168.1.20:21120";
    const b = "10.0.0.20:21120";
    const gateway = "192.168.1.1:21120";
    const nat = "198.51.100.8:21120";
    const fingerprint = "a".repeat(16);
    await adapter.addRecent({ addr: gateway, fingerprint, name: "Host", platform: "linux", lastConnected: 1 });
    await adapter.upsertAddressBook({ id: "saved", alias: "Saved", addr: a, altAddrs: [gateway, nat], fingerprint });
    let hosts: string[] = [];
    let sender = gateway;
    const fetch = vi.spyOn(globalThis, "fetch").mockImplementation(async (url) => ({
      ok: String(url) === "http://" + sender + "/iwr-beacon",
      json: async () => ({ t: "iwr-beacon", name: "Host", platform: "linux", port: 21120, fingerprint, addrs: hosts }),
    }) as Response);
    const probe = async (addr: string) => {
      sender = addr;
      await adapter.probeLanPeers!();
      return (await adapter.listLanPeers!())[0]?.addrs;
    };
    try {
      expect(await probe(gateway)).toEqual([gateway]);
      hosts = [a, b, "192.168.1.20"];
      expect(await probe(gateway)).toEqual([a, b]);
      expect((await adapter.listRecents())[0]).toMatchObject({ addr: a, altAddrs: [b] });
      expect((await adapter.listAddressBook())[0]?.altAddrs).toEqual([nat, b]);
      expect(await probe(b)).toEqual([b, a]);
      expect(await probe(a)).toEqual([a, b]);
      expect(await probe(b)).toEqual([a, b]);
      expect(await probe(nat)).toEqual([a, b, nat]);
    } finally {
      fetch.mockRestore();
    }
  });
  it("generates and persists stable client identity across reloads", async () => {
    const { storage, adapter } = setup();
    await adapter.ready;
    expect(adapter.canHost).toBe(false);

    const id1 = adapter.getClientIdentity();
    expect(id1).toEqual({
      id: expect.stringMatching(/^[0-9a-f]{16}$/),
      name: "iwRemote Web",
      platform: "web",
    });
    expect(storage.data.get(STORAGE_KEYS.identity)).toBeDefined();

    await adapter.updateSettings({ deviceName: "Studio Browser" });
    expect(adapter.getClientIdentity().name).toBe("Studio Browser");

    const second = setup({ storage });
    await second.adapter.ready;
    expect(second.adapter.getClientIdentity()).toEqual({
      id: id1.id,
      name: "Studio Browser",
      platform: "web",
    });
  });

  it("openViewer navigates to #/view/:sessionId and takeViewerParams returns once", async () => {
    const { adapter } = setup();
    await adapter.ready;
    const params = {
      sessionId: "sess-direct-01",
      addr: "192.168.1.88:21120",
      expectedFingerprint: "f1e2d3c4b5a69788",
      targetName: "Office-PC",
      targetPlatform: "windows" as const,
      mode: "control" as const,
      password: "secret",
    };
    await adapter.openViewer(params);
    expect(window.location.hash).toBe(`#/view/${params.sessionId}`);
    expect(await adapter.takeViewerParams(params.sessionId)).toEqual(params);
    expect(await adapter.takeViewerParams(params.sessionId)).toBeNull();

    adapter.closeViewer();
    expect(window.location.hash).toBe("#/");
  });

  it("settings round-trip through storage with direct listenPort & lanDiscovery defaults", async () => {
    const { storage, adapter } = setup();
    const initial = await adapter.getSettings();
    expect(initial.listenPort).toBe(21120);
    expect(initial.lanDiscovery).toBe(true);
    expect(initial.closeBehavior).toBe("ask");
    expect(initial.autoLockOnDisconnect).toBe("auto");
    expect(initial.privacyCurtainPolicy).toBe("auto");
    expect(Object.keys(initial)).toContain("listenPort");
    expect(Object.keys(initial)).toContain("lanDiscovery");
    expect(initial.language).toBe("zh-CN");
    expect(initial.viewer).toEqual({
      scaleMode: "fit",
      showStats: false,
      touchMode: "touchpad",
      keyboardPopupMode: "auto",
      outputScalePermille: 1000,
      shortcutGrabEnabled: true,
    });

    const seen: string[] = [];
    adapter.onSettings((s) => seen.push(s.language));
    const updated = await adapter.updateSettings({
      language: "en",
      listenPort: 21125,
      lanDiscovery: false,
      closeBehavior: "minimize",
      privacyCurtainPolicy: "always",
      viewer: { ...initial.viewer, showStats: true },
    });
    expect(updated.language).toBe("en");
    expect(updated.listenPort).toBe(21125);
    expect(updated.lanDiscovery).toBe(false);
    expect(updated.closeBehavior).toBe("minimize");
    expect(updated.privacyCurtainPolicy).toBe("always");
    expect(seen).toEqual(["en"]);

    const stored = JSON.parse(storage.data.get(STORAGE_KEYS.settings)!);
    delete stored.theme;
    delete stored.viewer.touchMode;
    storage.data.set(STORAGE_KEYS.settings, JSON.stringify(stored));

    const reloaded = await setup({ storage }).adapter.getSettings();
    expect(reloaded.language).toBe("en");
    expect(reloaded.theme).toBe("light");
    expect(reloaded.listenPort).toBe(21125);
    expect(reloaded.closeBehavior).toBe("minimize");
    expect(reloaded.viewer).toEqual({
      scaleMode: "fit",
      showStats: true,
      touchMode: "touchpad",
      keyboardPopupMode: "auto",
      outputScalePermille: 1000,
      shortcutGrabEnabled: true,
    });

    // Invalid persisted closeBehavior falls back to default "ask"
    storage.data.set(
      STORAGE_KEYS.settings,
      JSON.stringify({ ...stored, closeBehavior: "unexpected" }),
    );
    expect((await setup({ storage }).adapter.getSettings()).closeBehavior).toBe("ask");

    // Legacy persisted viewer.touchMode === "snug" migrates seamlessly to "inertial"
    storage.data.set(
      STORAGE_KEYS.settings,
      JSON.stringify({ ...stored, viewer: { scaleMode: "fit", showStats: false, touchMode: "snug" } }),
    );
    const migrated = await setup({ storage }).adapter.getSettings();
    expect(migrated.viewer.touchMode).toBe("inertial");
  });

  it("defaults requireAuthForSavedPassword to true, runs one-time V2 migration, and persists user opt-out across reload", async () => {
    // 1. Fresh adapter defaults to true and sets V2 migration marker
    const { storage, adapter } = setup();
    const initial = await adapter.getSettings();
    expect(initial.requireAuthForSavedPassword).toBe(true);
    expect(storage.data.get("iwr.migrated.savedPwAuthV2")).toBe("1");

    const emitted: Array<boolean | undefined> = [];
    adapter.onSettings((s) => emitted.push(s.requireAuthForSavedPassword));

    const disabled = await adapter.updateSettings({ requireAuthForSavedPassword: false });
    expect(disabled.requireAuthForSavedPassword).toBe(false);
    expect(emitted).toEqual([false]);

    // Reloading preserves user opt-out (false)
    const reloadedAdapter = setup({ storage }).adapter;
    expect((await reloadedAdapter.getSettings()).requireAuthForSavedPassword).toBe(false);

    const reenabled = await reloadedAdapter.updateSettings({ requireAuthForSavedPassword: true });
    expect(reenabled.requireAuthForSavedPassword).toBe(true);
    expect((await setup({ storage }).adapter.getSettings()).requireAuthForSavedPassword).toBe(true);

    // 2. Legacy persisted settings with requireAuthForSavedPassword: false and no migration flag upgrades once to true
    const legacyStorage = memoryKV();
    legacyStorage.data.set(
      STORAGE_KEYS.settings,
      JSON.stringify({ deviceName: "Legacy Browser", requireAuthForSavedPassword: false }),
    );
    const legacyAdapter = setup({ storage: legacyStorage }).adapter;
    expect((await legacyAdapter.getSettings()).requireAuthForSavedPassword).toBe(true);
    expect(legacyStorage.data.get("iwr.migrated.savedPwAuthV2")).toBe("1");
    expect(JSON.parse(legacyStorage.data.get(STORAGE_KEYS.settings)!).requireAuthForSavedPassword).toBe(true);

    // Subsequent opt-out persists across reloads
    await legacyAdapter.updateSettings({ requireAuthForSavedPassword: false });
    expect((await setup({ storage: legacyStorage }).adapter.getSettings()).requireAuthForSavedPassword).toBe(false);
  });

  it("defaults shareAudio and defaultPermissions.audio to true, runs one-time V3 migration, and persists user opt-out across reload", async () => {
    // 1. Fresh adapter defaults to true and sets V3 migration marker
    const { storage, adapter } = setup();
    const initial = await adapter.getSettings();
    expect(initial.shareAudio).toBe(true);
    expect(initial.defaultPermissions.audio).toBe(true);
    expect(storage.data.get("iwr.migrated.audioDefaultV3")).toBe("1");

    const disabled = await adapter.updateSettings({
      shareAudio: false,
      defaultPermissions: { ...initial.defaultPermissions, audio: false },
    });
    expect(disabled.shareAudio).toBe(false);
    expect(disabled.defaultPermissions.audio).toBe(false);

    // Reloading preserves user opt-out (false)
    const reloaded = await setup({ storage }).adapter.getSettings();
    expect(reloaded.shareAudio).toBe(false);
    expect(reloaded.defaultPermissions.audio).toBe(false);

    // 2. Legacy persisted settings with shareAudio: false and defaultPermissions.audio: false and no V3 flag upgrades once to true
    const legacyStorage = memoryKV();
    legacyStorage.data.set(
      STORAGE_KEYS.settings,
      JSON.stringify({
        deviceName: "Legacy Browser",
        shareAudio: false,
        defaultPermissions: {
          control: true,
          clipboard: false,
          files: true,
          audio: false,
          terminal: true,
        },
      }),
    );
    const legacyAdapter = setup({ storage: legacyStorage }).adapter;
    const legacyUpgraded = await legacyAdapter.getSettings();
    expect(legacyUpgraded.shareAudio).toBe(true);
    expect(legacyUpgraded.defaultPermissions.audio).toBe(true);
    expect(legacyUpgraded.defaultPermissions.clipboard).toBe(false);
    expect(legacyStorage.data.get("iwr.migrated.audioDefaultV3")).toBe("1");
    const persisted = JSON.parse(legacyStorage.data.get(STORAGE_KEYS.settings)!);
    expect(persisted.shareAudio).toBe(true);
    expect(persisted.defaultPermissions.audio).toBe(true);
    expect(persisted.defaultPermissions.clipboard).toBe(false);

    // Subsequent opt-out persists across reloads
    await legacyAdapter.updateSettings({
      shareAudio: false,
      defaultPermissions: { ...legacyUpgraded.defaultPermissions, audio: false },
    });
    const afterOptOut = await setup({ storage: legacyStorage }).adapter.getSettings();
    expect(afterOptOut.shareAudio).toBe(false);
    expect(afterOptOut.defaultPermissions.audio).toBe(false);
  });

  it("recents ordering by addr/fingerprint and address book CRUD", async () => {
    const { adapter } = setup();
    await adapter.addRecent({ addr: "192.168.1.10:21120", name: "A", platform: "windows", lastConnected: 100 });
    await adapter.addRecent({ addr: "192.168.1.20:21120", name: "B", platform: "macos", lastConnected: 300 });
    await adapter.addRecent({ addr: "192.168.1.30:21120", name: "C", platform: "linux", lastConnected: 200 });
    // Re-adding same addr replaces old entry
    await adapter.addRecent({ addr: "192.168.1.10:21120", name: "A2", platform: "windows", lastConnected: 400 });
    expect((await adapter.listRecents()).map((r) => [r.addr, r.name])).toEqual([
      ["192.168.1.10:21120", "A2"],
      ["192.168.1.20:21120", "B"],
      ["192.168.1.30:21120", "C"],
    ]);
    await adapter.removeRecent("192.168.1.20:21120");
    expect((await adapter.listRecents()).map((r) => r.addr)).toEqual([
      "192.168.1.10:21120",
      "192.168.1.30:21120",
    ]);

    // Unnormalized bare IP and uppercase fingerprint normalize & deduplicate matching store.rs
    await adapter.addRecent({
      addr: "192.168.1.40",
      fingerprint: "A1B2C3D4E5F60718",
      name: "D1",
      platform: "windows",
      lastConnected: 500,
    });
    expect((await adapter.listRecents())[0]).toMatchObject({
      addr: "192.168.1.40:21120",
      fingerprint: "a1b2c3d4e5f60718",
      name: "D1",
    });
    // Same fingerprint with uppercase/lowercase on a new IP replaces the previous entry
    await adapter.addRecent({
      addr: "192.168.1.41",
      fingerprint: "a1b2c3d4e5f60718",
      name: "D2",
      platform: "windows",
      lastConnected: 600,
    });
    expect((await adapter.listRecents()).filter((r) => r.fingerprint === "a1b2c3d4e5f60718")).toHaveLength(1);
    // removeRecent accepts bare IP (without :21120) and uppercase fingerprint
    await adapter.removeRecent("192.168.1.30");
    expect((await adapter.listRecents()).map((r) => r.addr)).toEqual([
      "192.168.1.41:21120",
      "192.168.1.10:21120",
    ]);
    await adapter.removeRecent("A1B2C3D4E5F60718");
    expect((await adapter.listRecents()).map((r) => r.addr)).toEqual(["192.168.1.10:21120"]);

    await adapter.upsertAddressBook({ id: "ab-1", addr: "192.168.1.10:21120", alias: "Home" });
    await adapter.upsertAddressBook({
      id: "ab-2",
      addr: "192.168.1.20:21120",
      fingerprint: "a1b2c3d4e5f60718",
      alias: "Office",
      note: "3F",
    });
    await adapter.upsertAddressBook({
      id: "ab-1",
      addr: "192.168.1.11:21120",
      alias: "Home PC",
      platform: "windows",
    });
    expect(await adapter.listAddressBook()).toEqual([
      { id: "ab-1", addr: "192.168.1.11:21120", alias: "Home PC", platform: "windows" },
      {
        id: "ab-2",
        addr: "192.168.1.20:21120",
        fingerprint: "a1b2c3d4e5f60718",
        alias: "Office",
        note: "3F",
      },
    ]);
    await adapter.removeAddressBook("ab-1");
    expect((await adapter.listAddressBook()).map((e) => e.id)).toEqual(["ab-2"]);
  });

  it("emits live onRecents and onAddressBook snapshots on mutations and unsubscribes cleanly", async () => {
    const { adapter } = setup();
    const recentsLog: string[][] = [];
    const bookLog: string[][] = [];
    const offRecents = adapter.onRecents!((entries) =>
      recentsLog.push(entries.map((e) => `${e.addr}:${e.name}`)),
    );
    const offBook = adapter.onAddressBook!((entries) =>
      bookLog.push(entries.map((e) => `${e.id}:${e.alias}`)),
    );

    await adapter.addRecent({ addr: "192.168.1.10", name: "Host-A", platform: "windows", lastConnected: 100 });
    await adapter.addRecent({ addr: "192.168.1.20", name: "Host-B", platform: "macos", lastConnected: 200 });
    await adapter.removeRecent("192.168.1.10");

    await adapter.upsertAddressBook({ id: "b1", addr: "192.168.1.10", alias: "Studio" });
    await adapter.upsertAddressBook({ id: "b1", addr: "192.168.1.10", alias: "Studio-2" });
    await adapter.removeAddressBook("b1");

    offRecents();
    offBook();

    await adapter.addRecent({ addr: "192.168.1.30", name: "Host-C", platform: "linux", lastConnected: 300 });
    await adapter.upsertAddressBook({ id: "b2", addr: "192.168.1.30", alias: "After-Unsub" });

    expect(recentsLog).toEqual([
      ["192.168.1.10:21120:Host-A"],
      ["192.168.1.20:21120:Host-B", "192.168.1.10:21120:Host-A"],
      ["192.168.1.20:21120:Host-B"],
    ]);
    expect(bookLog).toEqual([["b1:Studio"], ["b1:Studio-2"], []]);
  });

  it("saved passwords round-trip and are not stored as plain text", async () => {
    const { storage, adapter } = setup();
    expect(await adapter.getSavedPassword("192.168.1.10:21120")).toBeNull();
    await adapter.setSavedPassword("192.168.1.10:21120", "hunter22");
    expect(await adapter.hasSavedPassword!("192.168.1.10:21120")).toBe(true);
    expect(await adapter.getSavedPassword("192.168.1.10:21120")).toBe("hunter22");
    expect(storage.data.get(STORAGE_KEYS.savedPasswords)).not.toContain("hunter22");
    await adapter.setSavedPassword("192.168.1.10:21120", null);
    expect(await adapter.hasSavedPassword!("192.168.1.10:21120")).toBe(false);
    expect(await adapter.getSavedPassword("192.168.1.10:21120")).toBeNull();
  });

  it("consumes #/connect?addr=... and ?connect=... deep links once, plus live iwr:deep-link events", async () => {
    window.location.hash = "#/connect?addr=192.168.1.88%3A21120&pwd=web77&vd=auto";
    const { adapter } = setup({ kind: "mobile" });
    const s = await adapter.getSettings();
    expect(s.viewer.touchMode).toBe("inertial");

    expect(await adapter.consumeInitialDeepLink?.()).toEqual({
      addr: "192.168.1.88:21120",
      password: "web77",
      virtualDisplay: "auto",
    });
    expect(await adapter.consumeInitialDeepLink?.()).toBeNull();

    // Query parameter ?connect=... deep link (and scrubs sensitive query string via replaceState)
    window.location.hash = "";
    window.history.replaceState(
      null,
      "",
      "/?connect=" + encodeURIComponent("iwr://connect?addr=10.0.0.9%3A21120&fp=a1b2c3d4e5f60718&pwd=tmp123"),
    );
    const second = setup();
    expect(window.location.search).toBe("");
    expect(await second.adapter.consumeInitialDeepLink?.()).toEqual({
      addr: "10.0.0.9:21120",
      fingerprint: "a1b2c3d4e5f60718",
      password: "tmp123",
    });
  });

  it("download sink produces bytes via download callback and blobDownload sanitizes filenames", async () => {
    const download = vi.fn(async (name: string, _bytes: Uint8Array) => `saved/${name}`);
    const { adapter } = setup({ download });
    const sink = await adapter.createDownloadSink("report.pdf", 5);
    await sink.write(new Uint8Array([1, 2, 3]));
    await sink.write(new Uint8Array([4, 5]));
    expect(await sink.close()).toBe("saved/report.pdf");
    expect(Array.from(download.mock.calls[0]![1])).toEqual([1, 2, 3, 4, 5]);

    const createUrl = vi.fn(() => "blob:test-123");
    const revokeUrl = vi.fn();
    Object.assign(URL, { createObjectURL: createUrl, revokeObjectURL: revokeUrl });
    let clickedDownload = "";
    const clickSpy = vi
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(function (this: HTMLAnchorElement) {
        clickedDownload = this.download;
      });

    const saved = await blobDownload("../../secret/invoice.pdf", new Uint8Array([1, 2, 3]));
    expect(saved).toBe("invoice.pdf");
    expect(clickedDownload).toBe("invoice.pdf");
    clickSpy.mockRestore();
  });

  it("openExternal allows only http and https URLs and blocks unsafe schemes", async () => {
    const { adapter } = setup();
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);

    adapter.openExternal("https://example.com/docs");
    adapter.openExternal("http://192.168.1.10:8080/status");
    adapter.openExternal("javascript:alert(1)");
    adapter.openExternal("file:///etc/passwd");
    adapter.openExternal("data:text/html,<script>alert(1)</script>");
    adapter.openExternal("vbscript:msgbox(1)");
    adapter.openExternal("not-a-valid-url");

    expect(openSpy).toHaveBeenCalledTimes(2);
    expect(openSpy).toHaveBeenNthCalledWith(1, "https://example.com/docs", "_blank", "noopener,noreferrer");
    expect(openSpy).toHaveBeenNthCalledWith(2, "http://192.168.1.10:8080/status", "_blank", "noopener,noreferrer");
    openSpy.mockRestore();
  });

  it("probeLanPeers discovers hosts via HTTP /iwr-beacon across LAN and Tailscale altAddrs, merges verified addr first, and cleans up timers", async () => {
    const { adapter } = setup({ kind: "mobile" });
    await adapter.addRecent({
      addr: "192.168.1.50:21120",
      altAddrs: ["100.64.0.50:21120"],
      name: "Studio-Mac",
      platform: "macos",
      lastConnected: 1000,
    });

    const fetchMock = vi.fn(async (url: string | URL | Request) => {
      const u = String(url);
      if (u === "http://100.64.0.50:21120/iwr-beacon") {
        return {
          ok: true,
          json: async () => ({
            t: "iwr-beacon",
            proto: 3,
            fingerprint: "AABBCCDDEEFF0011",
            name: "Studio-Mac",
            platform: "macos",
            port: 21120,
            addrs: ["192.168.1.50:21120", "100.64.0.50:21120"],
          }),
        } as Response;
      }
      throw new Error("LAN unreachable from cellular");
    });
    const origFetch = globalThis.fetch;
    globalThis.fetch = fetchMock as unknown as typeof fetch;

    try {
      const seen: unknown[] = [];
      const off = adapter.onLanPeers!((peers) => seen.push(peers));
      await adapter.probeLanPeers!();

      const peers = await adapter.listLanPeers!();
      expect(peers).toHaveLength(1);
      expect(peers[0]).toMatchObject({
        fingerprint: "aabbccddeeff0011",
        name: "Studio-Mac",
        platform: "macos",
        port: 21120,
        // Verified reachable Tailscale IP is prepended first!
        addrs: ["100.64.0.50:21120", "192.168.1.50:21120"],
      });
      expect(seen.length).toBeGreaterThan(0);

      off();
    } finally {
      globalThis.fetch = origFetch;
    }
  });

  it("encrypts OsUnlockCredential at rest with AES-GCM, persists across reloads, deletes on null, and rejects invalid fingerprints", async () => {
    const { storage, adapter } = setup();
    const fp = "a1b2c3d4e5f60718";

    // Invalid fingerprints (IP:port, short, non-hex) are strictly rejected
    expect(await adapter.getSavedUnlockCredential!("192.168.1.50:21120")).toBeNull();
    expect(await adapter.getSavedUnlockCredential!("short")).toBeNull();
    await expect(
      adapter.setSavedUnlockCredential!("192.168.1.50:21120", { password: "pw", autoUnlock: true }),
    ).rejects.toThrow(/fingerprint/i);
    await expect(
      adapter.setSavedUnlockCredential!("not-hex-fingerprint", { password: "pw", autoUnlock: false }),
    ).rejects.toThrow(/fingerprint/i);
    expect(storage.data.has(STORAGE_KEYS.unlockCreds)).toBe(false);

    // Roundtrip with uppercase input normalized to lowercase
    await adapter.setSavedUnlockCredential!("A1B2C3D4E5F60718", {
      password: "MyWindowsPassword!123",
      autoUnlock: true,
    });
    const rawStored = storage.data.get(STORAGE_KEYS.unlockCreds) ?? "";
    expect(rawStored).not.toContain("MyWindowsPassword!123");
    expect(rawStored).toContain(fp);
    if (globalThis.crypto?.subtle) {
      expect(rawStored).toContain("AES-GCM");
      expect(storage.data.has(STORAGE_KEYS.unlockKey)).toBe(true);
    }

    expect(await adapter.getSavedUnlockCredential!(fp)).toEqual({
      password: "MyWindowsPassword!123",
      autoUnlock: true,
    });

    // Cross-reload adapter reads the same key & ciphertext cleanly
    const reloaded = setup({ storage }).adapter;
    expect(await reloaded.getSavedUnlockCredential!(fp)).toEqual({
      password: "MyWindowsPassword!123",
      autoUnlock: true,
    });

    // Deletion removes the entry
    await reloaded.setSavedUnlockCredential!(fp, null);
    expect(await reloaded.getSavedUnlockCredential!(fp)).toBeNull();
    expect(await adapter.getSavedUnlockCredential!(fp)).toBeNull();

    // Graceful fallback when crypto.subtle is unavailable (e.g. non-secure test env)
    const origCrypto = globalThis.crypto;
    Object.defineProperty(globalThis, "crypto", {
      configurable: true,
      value: {
        getRandomValues: origCrypto.getRandomValues.bind(origCrypto),
      },
    });
    try {
      const noCrypto = setup({ storage: memoryKV() });
      await noCrypto.adapter.setSavedUnlockCredential!(fp, { password: "fallback-pw", autoUnlock: false });
      expect(noCrypto.storage.data.get(STORAGE_KEYS.unlockCreds)).not.toContain("fallback-pw");
      expect(await noCrypto.adapter.getSavedUnlockCredential!(fp)).toEqual({
        password: "fallback-pw",
        autoUnlock: false,
      });
      await noCrypto.adapter.setSavedUnlockCredential!(fp, null);
      expect(await noCrypto.adapter.getSavedUnlockCredential!(fp)).toBeNull();
    } finally {
      Object.defineProperty(globalThis, "crypto", {
        configurable: true,
        value: origCrypto,
      });
    }
  });

  it("supports metadata-only unlock reads, WebAuthn verification, 60s grace lease, and visibility invalidation", async () => {
    const origPkc = Object.getOwnPropertyDescriptor(globalThis, "PublicKeyCredential");
    const origCreds = Object.getOwnPropertyDescriptor(navigator, "credentials");
    const origVis = Object.getOwnPropertyDescriptor(document, "visibilityState");
    const decryptSpy = globalThis.crypto?.subtle ? vi.spyOn(globalThis.crypto.subtle, "decrypt") : null;

    const createSpy = vi.fn(async () => ({ rawId: new Uint8Array([9, 8, 7, 6]).buffer }));
    const getSpy = vi.fn(async () => ({ id: "cred-1" }));
    const availSpy = vi.fn(async () => true);

    Object.defineProperty(globalThis, "PublicKeyCredential", {
      configurable: true,
      writable: true,
      value: { isUserVerifyingPlatformAuthenticatorAvailable: availSpy },
    });
    Object.defineProperty(navigator, "credentials", {
      configurable: true,
      writable: true,
      value: { create: createSpy, get: getSpy },
    });

    try {
      const { storage, adapter } = setup();
      const fp = "a1b2c3d4e5f60718";

      expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: false, autoUnlock: false });
      expect(await adapter.readSavedUnlockCredentialAuthenticated!(fp, { reason: "Unlock" })).toEqual({
        ok: false,
        error: "not_found",
      });
      expect(createSpy).not.toHaveBeenCalled();

      await adapter.setSavedUnlockCredential!(fp, { password: "win-secret", autoUnlock: false });
      decryptSpy?.mockClear();
      expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: true, autoUnlock: false });
      expect(decryptSpy).not.toHaveBeenCalled();

      // First authenticated read enrolls WebAuthn platform credential and records 60s grace lease
      vi.useFakeTimers();
      vi.setSystemTime(new Date("2026-12-07T00:00:00Z"));
      const firstRead = await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
        reason: "Unlock host",
        sessionScopeId: "sess-1",
      });
      expect(firstRead).toEqual({ ok: true, password: "win-secret", autoUnlock: false });
      expect(createSpy).toHaveBeenCalledTimes(1);
      expect(getSpy).not.toHaveBeenCalled();
      expect(storage.data.get(WEBAUTHN_CRED_KEY)).toBe(Buffer.from([9, 8, 7, 6]).toString("base64"));

      // Second read within 60s hits grace lease without prompting
      vi.advanceTimersByTime(30_000);
      expect(
        await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
          reason: "Reconnect",
          sessionScopeId: "sess-1",
        }),
      ).toEqual({ ok: true, password: "win-secret", autoUnlock: false });
      expect(getSpy).not.toHaveBeenCalled();

      // Backgrounding (visibilityState === "hidden") invalidates grace lease immediately
      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      document.dispatchEvent(new Event("visibilitychange"));
      Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });

      expect(
        await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
          reason: "After background",
          sessionScopeId: "sess-1",
        }),
      ).toEqual({ ok: true, password: "win-secret", autoUnlock: false });
      expect(getSpy).toHaveBeenCalledTimes(1);

      // clearLocalAuthSession clears session leases; after 60s expiry also prompts again
      await adapter.clearLocalAuthSession!("sess-1");
      vi.advanceTimersByTime(61_000);

      // Disabling autoUnlock succeeds without WebAuthn prompt; enabling prompts and handles cancel
      await adapter.updateSavedUnlockAuto!(fp, false, { reason: "Disable" });
      expect(getSpy).toHaveBeenCalledTimes(1);

      const cancelErr = Object.assign(new Error("User canceled"), { name: "NotAllowedError" });
      getSpy.mockRejectedValueOnce(cancelErr);
      expect(
        await adapter.updateSavedUnlockAuto!(fp, true, { reason: "Enable", sessionScopeId: "sess-1" }),
      ).toEqual({ ok: false, error: "canceled", message: "User canceled" });
      expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: true, autoUnlock: false });

      expect(
        await adapter.updateSavedUnlockAuto!(fp, true, { reason: "Enable", sessionScopeId: "sess-1" }),
      ).toEqual({ ok: true });
      expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: true, autoUnlock: true });

      // Cancel on remove keeps credential; success removes it
      await adapter.clearLocalAuthSession!();
      getSpy.mockRejectedValueOnce(cancelErr);
      expect(await adapter.removeSavedUnlockCredential!(fp, { reason: "Remove" })).toEqual({
        ok: false,
        error: "canceled",
        message: "User canceled",
      });
      expect((await adapter.getSavedUnlockMeta!(fp)).hasSaved).toBe(true);

      availSpy.mockResolvedValueOnce(false);
      expect(await adapter.authenticateLocalOwner!({ reason: "Check" })).toEqual({
        ok: false,
        error: "not_configured",
        message: "当前环境未配置系统生物识别或设备锁屏密码",
      });

      // When platform authenticator is not configured, removal still clears stored entry
      availSpy.mockResolvedValueOnce(false);
      expect(await adapter.removeSavedUnlockCredential!(fp, { reason: "Remove" })).toEqual({ ok: true });
      expect(await adapter.getSavedUnlockMeta!(fp)).toEqual({ hasSaved: false, autoUnlock: false });
    } finally {
      decryptSpy?.mockRestore();
      if (origPkc) Object.defineProperty(globalThis, "PublicKeyCredential", origPkc);
      else delete (globalThis as { PublicKeyCredential?: unknown }).PublicKeyCredential;
      if (origCreds) Object.defineProperty(navigator, "credentials", origCreds);
      if (origVis) Object.defineProperty(document, "visibilityState", origVis);
    }
  });

  it("shares wildcard session lease across pre-connect (*) auth and fingerprint-scoped OS unlock, while isolating other sessions and clearing on clearLocalAuthSession", async () => {
    const origPkc = Object.getOwnPropertyDescriptor(globalThis, "PublicKeyCredential");
    const origCreds = Object.getOwnPropertyDescriptor(navigator, "credentials");
    const createSpy = vi.fn(async () => ({ rawId: new Uint8Array([1, 2, 3, 4]).buffer }));
    const getSpy = vi.fn(async () => ({ id: "cred-wildcard" }));
    const availSpy = vi.fn(async () => true);

    Object.defineProperty(globalThis, "PublicKeyCredential", {
      configurable: true,
      writable: true,
      value: { isUserVerifyingPlatformAuthenticatorAvailable: availSpy },
    });
    Object.defineProperty(navigator, "credentials", {
      configurable: true,
      writable: true,
      value: { create: createSpy, get: getSpy },
    });

    try {
      const { adapter } = setup();
      const fp = "a1b2c3d4e5f60718";
      await adapter.setSavedUnlockCredential!(fp, { password: "win-secret", autoUnlock: true });

      // 1. Pre-connect connection-password auth with wildcard targetKey "*" prompts once
      expect(
        await adapter.authenticateLocalOwner!({
          reason: "Saved password",
          sessionScopeId: "s1",
          targetKey: "*",
        }),
      ).toEqual({ ok: true });
      expect(createSpy).toHaveBeenCalledTimes(1);
      expect(getSpy).toHaveBeenCalledTimes(0);

      // 2. Subsequent OS unlock in same session "s1" with concrete fingerprint reuses wildcard lease (0 extra prompts)
      expect(
        await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
          reason: "Unlock host",
          sessionScopeId: "s1",
          targetKey: fp,
        }),
      ).toEqual({ ok: true, password: "win-secret", autoUnlock: true });
      expect(createSpy).toHaveBeenCalledTimes(1);
      expect(getSpy).toHaveBeenCalledTimes(0);

      // 3. Different sessionScopeId "s2" does NOT reuse "s1" wildcard lease -> prompts again
      expect(
        await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
          reason: "Unlock host",
          sessionScopeId: "s2",
          targetKey: fp,
        }),
      ).toEqual({ ok: true, password: "win-secret", autoUnlock: true });
      expect(getSpy).toHaveBeenCalledTimes(1);

      // 4. Clearing "s1" clears its wildcard lease -> "s1" prompts again
      await adapter.clearLocalAuthSession!("s1");
      expect(
        await adapter.readSavedUnlockCredentialAuthenticated!(fp, {
          reason: "Unlock host",
          sessionScopeId: "s1",
          targetKey: fp,
        }),
      ).toEqual({ ok: true, password: "win-secret", autoUnlock: true });
      expect(getSpy).toHaveBeenCalledTimes(2);
    } finally {
      if (origPkc) Object.defineProperty(globalThis, "PublicKeyCredential", origPkc);
      else delete (globalThis as { PublicKeyCredential?: unknown }).PublicKeyCredential;
      if (origCreds) Object.defineProperty(navigator, "credentials", origCreds);
    }
  });

  it("honors __IWR_TEST_LOCAL_AUTH__ only on localhost/127.0.0.1/about: origins", async () => {
    const { adapter } = setup();
    (window as { __IWR_TEST_LOCAL_AUTH__?: string }).__IWR_TEST_LOCAL_AUTH__ = "allow";

    // On https://remote.example.com/ (vite.config.ts jsdom default), test hook MUST be ignored
    expect(
      await adapter.authenticateLocalOwner!({
        reason: "Test",
        sessionScopeId: "test-scope",
        targetKey: "target-1",
      }),
    ).toEqual({
      ok: false,
      error: "not_configured",
      message: "当前环境未配置系统生物识别或设备锁屏密码",
    });

    // On localhost, __IWR_TEST_LOCAL_AUTH__ is honored and participates in 60s grace leases
    vi.stubGlobal("location", new URL("http://localhost:5173/"));
    try {
      expect(
        await adapter.authenticateLocalOwner!({
          reason: "Test",
          sessionScopeId: "test-scope",
          targetKey: "target-1",
        }),
      ).toEqual({ ok: true });

      // Lease hit even if hook flips to canceled within 60s
      (window as { __IWR_TEST_LOCAL_AUTH__?: string }).__IWR_TEST_LOCAL_AUTH__ = "canceled";
      expect(
        await adapter.authenticateLocalOwner!({
          reason: "Test",
          sessionScopeId: "test-scope",
          targetKey: "target-1",
        }),
      ).toEqual({ ok: true });

      await adapter.clearLocalAuthSession!("test-scope");
      expect(
        await adapter.authenticateLocalOwner!({
          reason: "Test",
          sessionScopeId: "test-scope",
          targetKey: "target-1",
        }),
      ).toEqual({ ok: false, error: "canceled" });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("readClipboardContent reads image/text from navigator.clipboard.read, falls back to readText, and honors __IWR_TEST_CLIPBOARD_CONTENT__ only on local test origins", async () => {
    const origClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    const jpgBytes = new Uint8Array([0xff, 0xd8, 0xff, 0xe0]);

    const readSpy = vi.fn(async () => [
      {
        types: ["text/plain", "image/png"],
        getType: async (mime: string) =>
          mime === "image/png"
            ? { size: pngBytes.byteLength, arrayBuffer: async () => pngBytes.slice().buffer, text: async () => "" }
            : { size: 4, arrayBuffer: async () => new ArrayBuffer(0), text: async () => "alt-text" },
      },
    ]);
    const readTextSpy = vi.fn(async () => "fallback-text");

    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        read: readSpy,
        readText: readTextSpy,
      },
    });

    try {
      const { adapter } = setup();

      // Test hook MUST be ignored on https://remote.example.com/
      window.__IWR_TEST_CLIPBOARD_CONTENT__ = { kind: "text", text: "ignored-hook" };
      expect(await adapter.readClipboardContent?.()).toEqual({
        kind: "image",
        mime: "image/png",
        bytes: pngBytes,
      });

      // JPEG item when PNG is not present
      readSpy.mockResolvedValueOnce([
        {
          types: ["image/jpeg"],
          getType: async () => ({
            size: jpgBytes.byteLength,
            arrayBuffer: async () => jpgBytes.slice().buffer,
            text: async () => "",
          }),
        },
      ]);
      expect(await adapter.readClipboardContent?.()).toEqual({
        kind: "image",
        mime: "image/jpeg",
        bytes: jpgBytes,
      });

      // text/plain item when no image is present
      readSpy.mockResolvedValueOnce([
        {
          types: ["text/plain"],
          getType: async () => ({
            size: 9,
            arrayBuffer: async () => new ArrayBuffer(0),
            text: async () => "item-text",
          }),
        },
      ]);
      expect(await adapter.readClipboardContent?.()).toEqual({
        kind: "text",
        text: "item-text",
      });

      // Falls back to readText when clipboard.read rejects
      readSpy.mockRejectedValueOnce(new Error("read() denied"));
      expect(await adapter.readClipboardContent?.()).toEqual({
        kind: "text",
        text: "fallback-text",
      });

      // Empty readText returns null
      readSpy.mockResolvedValueOnce([]);
      readTextSpy.mockResolvedValueOnce("");
      expect(await adapter.readClipboardContent?.()).toBeNull();

      // On localhost test origin, __IWR_TEST_CLIPBOARD_CONTENT__ is honored deterministically
      vi.stubGlobal("location", new URL("http://127.0.0.1:4173/"));
      try {
        window.__IWR_TEST_CLIPBOARD_CONTENT__ = { kind: "image", mime: "image/png", bytes: pngBytes };
        expect(await adapter.readClipboardContent?.()).toEqual({
          kind: "image",
          mime: "image/png",
          bytes: pngBytes,
        });

        window.__IWR_TEST_CLIPBOARD_CONTENT__ = null;
        expect(await adapter.readClipboardContent?.()).toBeNull();
      } finally {
        vi.unstubAllGlobals();
      }
    } finally {
      if (origClipboard) {
        Object.defineProperty(navigator, "clipboard", origClipboard);
      } else {
        delete (navigator as { clipboard?: unknown }).clipboard;
      }
    }
  });

  it("serializes concurrent removeRecent calls so neither deletion is lost", async () => {
    const base = memoryKV();
    const slowStorage: KeyValueStorage = {
      async get(key) {
        await new Promise((r) => setTimeout(r, 5));
        return base.get(key);
      },
      async set(key, value) {
        await new Promise((r) => setTimeout(r, 5));
        await base.set(key, value);
      },
      async remove(key) {
        await base.remove(key);
      },
    };
    const { adapter } = setup({ storage: slowStorage as ReturnType<typeof memoryKV> });
    await adapter.addRecent({ addr: "192.168.1.10:21120", name: "Host A", platform: "windows", lastConnected: 100 });
    await adapter.addRecent({ addr: "192.168.1.20:21120", name: "Host B", platform: "macos", lastConnected: 200 });
    await adapter.addRecent({ addr: "192.168.1.30:21120", name: "Host C", platform: "linux", lastConnected: 300 });

    await Promise.all([
      adapter.removeRecent("192.168.1.10:21120"),
      adapter.removeRecent("192.168.1.20:21120"),
    ]);

    expect((await adapter.listRecents()).map((r) => r.addr)).toEqual(["192.168.1.30:21120"]);
  });

  it("resolves pickFiles to [] on window focus fallback when cancel event is omitted", async () => {
    vi.useFakeTimers();
    const { adapter } = setup();
    const clickSpy = vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(() => {});
    try {
      const pending = adapter.pickFiles();
      expect(clickSpy).toHaveBeenCalledTimes(1);
      expect(document.querySelectorAll('input[type="file"]')).toHaveLength(1);

      window.dispatchEvent(new Event("focus"));
      await vi.advanceTimersByTimeAsync(500);

      await expect(pending).resolves.toEqual([]);
      expect(document.querySelectorAll('input[type="file"]')).toHaveLength(0);
    } finally {
      clickSpy.mockRestore();
    }
  });

  it("writeClipboardImage writes image/png ClipboardItem via navigator.clipboard.write", async () => {
    const origClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const origClipboardItem = (globalThis as { ClipboardItem?: unknown }).ClipboardItem;
    const writtenItems: Array<Record<string, Blob>> = [];

    class MockClipboardItem {
      readonly items: Record<string, Blob>;
      constructor(items: Record<string, Blob>) {
        this.items = items;
        writtenItems.push(items);
      }
    }
    const writeSpy = vi.fn(async () => {});
    Object.defineProperty(globalThis, "ClipboardItem", {
      configurable: true,
      value: MockClipboardItem,
    });
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { write: writeSpy },
    });

    try {
      const { adapter } = setup();
      const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);
      expect(await adapter.writeClipboardImage?.(new Uint8Array(0))).toBe(false);
      expect(await adapter.writeClipboardImage?.(png)).toBe(true);
      expect(writeSpy).toHaveBeenCalledTimes(1);
      const blob = writtenItems[0]?.["image/png"];
      expect(blob).toBeInstanceOf(Blob);
      expect(blob!.type).toBe("image/png");
      expect(blob!.size).toBe(png.byteLength);
      const readBack = await new Promise<Uint8Array>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(new Uint8Array(reader.result as ArrayBuffer));
        reader.onerror = () => reject(reader.error ?? new Error("FileReader failed"));
        reader.readAsArrayBuffer(blob!);
      });
      expect(readBack).toEqual(png);

      writeSpy.mockRejectedValueOnce(new Error("NotAllowedError"));
      expect(await adapter.writeClipboardImage?.(png)).toBe(false);
    } finally {
      if (origClipboard) Object.defineProperty(navigator, "clipboard", origClipboard);
      else delete (navigator as { clipboard?: unknown }).clipboard;
      if (origClipboardItem !== undefined) {
        Object.defineProperty(globalThis, "ClipboardItem", {
          configurable: true,
          value: origClipboardItem,
        });
      } else {
        delete (globalThis as { ClipboardItem?: unknown }).ClipboardItem;
      }
    }
  });
});
