import type { BrowserContext } from "@playwright/test";

export interface DesktopBridgeSeed {
  port: number;
  fingerprint: string;
  /** Distinct local host Ed25519 fingerprint for the simulated desktop controller (defaults to a synthetic 16-hex value != `fingerprint`). */
  localHostFingerprint?: string;
  tempPassword: string;
  theme?: "dark" | "light";
  seedDevices?: boolean;
  emptyLanAndBook?: boolean;
  platform?: "windows" | "macos" | "linux";
  startMinimized?: boolean;
  vdSupported?: boolean;
  vdDriver?: "vdd" | "companion" | "simulated" | "none";
  snugInstalled?: boolean;
  snugRunning?: boolean;
  wingetAvailable?: boolean;
  vddGuideSeen?: boolean;
  vddBannerDismissed?: boolean;
  hostSessions?: Array<{
    sessionId: string;
    controller: { id: string; name: string; platform: string; hostFingerprint?: string };
    remoteAddr?: string;
    mode: "control" | "view" | "file" | "terminal";
    startedAt: number;
    state?: string;
  }>;
}

export async function installDesktopBridge(
  context: BrowserContext,
  seed: DesktopBridgeSeed,
): Promise<void> {
  await context.addInitScript((cfg: DesktopBridgeSeed) => {
    const STORAGE_PREFIX = "__iwr_e2e_desktop__";
    const readStore = <T>(key: string, fallback: T): T => {
      try {
        const raw = window.sessionStorage.getItem(`${STORAGE_PREFIX}:${key}`);
        return raw ? (JSON.parse(raw) as T) : fallback;
      } catch {
        return fallback;
      }
    };
    const writeStore = (key: string, val: unknown) => {
      try {
        window.sessionStorage.setItem(`${STORAGE_PREFIX}:${key}`, JSON.stringify(val));
      } catch {
        // Ignore storage quota errors
      }
    };

    const listeners = new Set<(evt: { event: string; payload: unknown }) => void>();
    const emit = (event: string, payload: unknown) => {
      for (const cb of [...listeners]) {
        cb({ event, payload });
      }
    };

    const platform = cfg.platform ?? "windows";

    const defaultSettingsObj = {
      listenPort: cfg.port,
      lanDiscovery: true,
      deviceName: "Studio-Workstation",
      language: "zh-CN",
      theme: cfg.theme ?? "light",
      allowIncoming: true,
      acceptMethods: { password: true, approve: true },
      tempPasswordPolicy: "after-session",
      permanentPasswordSet: false,
      defaultPermissions: { control: true, clipboard: true, files: true, audio: true },
      quality: { preset: "balanced", codec: "auto" },
      autoStart: false,
      shareAudio: true,
      clipboardSync: true,
      autoLockOnDisconnect: "auto",
      privacyCurtainPolicy: "auto",
      requireAuthForSavedPassword: true,
      vddGuideSeen: cfg.vddGuideSeen ?? false,
      vddBannerDismissed: cfg.vddBannerDismissed ?? false,
      viewer: { scaleMode: "fit", showStats: false, touchMode: "touchpad", keyboardPopupMode: "auto" },
    };

    const normalizeKeyboardPopupMode = (v: unknown, fallback: "auto" | "pill" | "manual" = "auto") =>
      v === "auto" || v === "pill" || v === "manual" ? v : fallback;
    const normalizeViewer = (
      raw: unknown,
      base: typeof defaultSettingsObj.viewer,
    ): typeof defaultSettingsObj.viewer => {
      if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
        return { ...base, keyboardPopupMode: normalizeKeyboardPopupMode(base.keyboardPopupMode, "auto") };
      }
      const v = raw as Record<string, unknown>;
      return {
        scaleMode:
          v.scaleMode === "fit" || v.scaleMode === "original" || v.scaleMode === "stretch"
            ? v.scaleMode
            : base.scaleMode,
        showStats: typeof v.showStats === "boolean" ? v.showStats : base.showStats,
        touchMode:
          v.touchMode === "touchpad" || v.touchMode === "touch" || v.touchMode === "inertial"
            ? v.touchMode
            : base.touchMode,
        keyboardPopupMode: normalizeKeyboardPopupMode(
          v.keyboardPopupMode,
          normalizeKeyboardPopupMode(base.keyboardPopupMode, "auto"),
        ),
      };
    };

    const storedSettings = readStore("settings", defaultSettingsObj);
    let settings = {
      ...defaultSettingsObj,
      ...storedSettings,
      viewer: normalizeViewer(storedSettings.viewer, defaultSettingsObj.viewer),
    };
    let tempPassword = readStore("tempPassword", cfg.tempPassword);
    let hasPermanent = readStore("hasPermanent", false);
    let clipboardText = "";

    const hostAddrs = [
      `127.0.0.1:${cfg.port}`,
      `192.168.1.50:${cfg.port}`,
      `100.64.0.8:${cfg.port}`,
      `[fd7a:115c:a1e0::8]:${cfg.port}`,
    ];

    const lanPeers = cfg.emptyLanAndBook
      ? []
      : [
          {
            fingerprint: cfg.fingerprint,
            name: "LivingRoom-PC",
            platform: "windows",
            port: cfg.port,
            addrs: [`127.0.0.1:${cfg.port}`, `192.168.1.50:${cfg.port}`],
            lastSeen: Date.now(),
          },
          {
            fingerprint: "b2c3d4e5f6071829",
            name: "MacBook-Pro-M4",
            platform: "macos",
            port: 21120,
            addrs: ["100.64.0.19:21120", "[fd7a:115c:a1e0::19]:21120"],
            lastSeen: Date.now() - 3_000,
          },
        ];

    const initialBook =
      cfg.seedDevices === false || cfg.emptyLanAndBook
        ? []
        : [
            {
              id: "book-render-node",
              alias: "Studio Render Node",
              addr: "100.64.0.42:21120",
              altAddrs: ["[fd7a:115c:a1e0::42]:21120"],
              fingerprint: "c3d4e5f60718293a",
              platform: "linux",
              note: "Tailscale GPU",
            },
            {
              id: "book-livingroom",
              alias: "LivingRoom Workstation",
              addr: `192.168.1.50:${cfg.port}`,
              fingerprint: cfg.fingerprint,
              platform: "windows",
              note: "LAN Direct",
            },
          ];

    const initialRecents =
      cfg.seedDevices === false
        ? []
        : [
            {
              addr: `127.0.0.1:${cfg.port}`,
              altAddrs: [`192.168.1.50:${cfg.port}`],
              fingerprint: cfg.fingerprint,
              name: "LivingRoom-PC",
              platform: "windows",
              lastConnected: Date.now() - 90_000,
            },
          ];

    let addressBook = readStore("addressBook", initialBook);
    let recents = readStore("recents", initialRecents);
    const savedPasswords = readStore<Record<string, string>>("savedPasswords", {});
    const unlockCreds = readStore<Record<string, { password: string; autoUnlock: boolean }>>("unlockCreds", {});
    const checkLocalAuth = () => {
      const hook = (window as unknown as { __IWR_TEST_LOCAL_AUTH__?: unknown }).__IWR_TEST_LOCAL_AUTH__;
      if (hook === "canceled" || hook === "failed" || hook === "not_configured") {
        return { ok: false, error: hook };
      }
      return { ok: true };
    };
    let vdDisplays = readStore<
      Array<{
        id: string;
        name: string;
        width: number;
        height: number;
        scaleFactor: number;
        primary: boolean;
        virtual?: boolean;
        preset?: string;
      }>
    >("vdDisplays", []);
    let privacyCurtain = readStore("privacyCurtain", false);
    const normalizePrivacyPolicy = (v: unknown): "off" | "auto" | "always" =>
      v === "off" || v === "auto" || v === "always" ? v : "auto";
    let privacyCurtainPolicy = normalizePrivacyPolicy(
      readStore<unknown>("privacyCurtainPolicy", (settings as { privacyCurtainPolicy?: unknown }).privacyCurtainPolicy),
    );
    interface E2eVdState {
      supported: boolean;
      driver: "vdd" | "companion" | "simulated" | "none";
      snugInstalled: boolean;
      snugRunning: boolean;
      wingetAvailable: boolean;
      parsecVddReady?: boolean;
      mttVddReady?: boolean;
      mttVddInstalled?: boolean;
      snugConfiguredScreens?: number;
      linuxDisplayEnv?: "x11" | "xwayland" | "wayland" | "headless";
      ready?: boolean;
    }
    let vdState = readStore<E2eVdState>("vdState", {
      supported: cfg.vdSupported ?? true,
      driver: cfg.vdDriver ?? "simulated",
      snugInstalled: cfg.snugInstalled ?? false,
      snugRunning: cfg.snugRunning ?? false,
      wingetAvailable: cfg.wingetAvailable ?? true,
    });

    const incomingMap: Record<string, unknown> = {
      "req-e2e-1": {
        sessionId: "req-e2e-1",
        from: {
          id: "a1b2c3d4e5f60718",
          name: "iPhone 16 Pro",
          platform: "ios",
        },
        remoteAddr: "192.168.1.88:54321",
        mode: "control",
        expiresAt: Date.now() + 28_000,
      },
    };

    const localHostFingerprint =
      cfg.localHostFingerprint?.trim().toLowerCase() ||
      (cfg.fingerprint.trim().toLowerCase() === "0f1e2d3c4b5a6978"
        ? "1e2d3c4b5a69780f"
        : "0f1e2d3c4b5a6978");
    let mockHostSessions = readStore("hostSessions", cfg.hostSessions ?? []);

    const getListenStatus = () => ({
      listening: true,
      port: settings.listenPort ?? cfg.port,
      fingerprint: localHostFingerprint,
      addrs: hostAddrs,
    });

    const getVdStatus = () => {
      const isControlBar = window.location.hash.startsWith("#/control-bar");
      return {
        supported: vdState.supported,
        driver: vdState.driver,
        maxDisplays: 4,
        displays:
          isControlBar && vdDisplays.length === 0
            ? [
                {
                  id: "vdd-bar-1",
                  name: "Virtual Display 1",
                  width: 1179,
                  height: 2556,
                  scaleFactor: 2,
                  primary: false,
                  virtual: true,
                  preset: "phone",
                },
              ]
            : vdDisplays,
        privacyCurtain: isControlBar ? true : privacyCurtain,
        privacyCurtainEnabled: privacyCurtainPolicy !== "off",
        privacyCurtainPolicy,
        privacyCurtainSupported: true,
        ...(platform === "macos" || vdState.snugInstalled || vdState.snugRunning
          ? { snugInstalled: vdState.snugInstalled, snugRunning: vdState.snugRunning }
          : {}),
      };
    };

    const getVdProbe = () => {
      const status = getVdStatus();
      const defaultReady =
        platform === "macos"
          ? status.displays.length > 0 ||
            Boolean(vdState.snugInstalled && vdState.snugRunning) ||
            (status.supported && !vdState.snugInstalled)
          : status.supported;
      const ready = typeof vdState.ready === "boolean" ? vdState.ready : defaultReady;
      return {
        platform,
        status,
        ready,
        ...(platform === "windows"
          ? {
              wingetAvailable: vdState.wingetAvailable,
              parsecVddReady:
                typeof vdState.parsecVddReady === "boolean"
                  ? vdState.parsecVddReady
                  : status.supported && status.driver === "vdd",
              mttVddReady:
                typeof vdState.mttVddReady === "boolean" ? vdState.mttVddReady : false,
              mttVddInstalled:
                typeof vdState.mttVddInstalled === "boolean" ? vdState.mttVddInstalled : false,
            }
          : {}),
        ...(platform === "macos"
          ? {
              snugInstalled: vdState.snugInstalled,
              snugRunning: vdState.snugRunning,
              ...(typeof vdState.snugConfiguredScreens === "number"
                ? { snugConfiguredScreens: vdState.snugConfiguredScreens }
                : {}),
            }
          : {}),
        ...(platform === "linux"
          ? {
              linuxDisplayEnv: vdState.linuxDisplayEnv ?? "x11",
            }
          : {}),
        companionDisplays: status.displays.filter((d) => !d.primary),
      };
    };

    (window as unknown as Record<string, unknown>).__IWR_E2E_SET_VD_STATE__ = (
      patch: Partial<E2eVdState>,
    ) => {
      vdState = { ...vdState, ...patch };
      writeStore("vdState", vdState);
      emit("host:vd-status", getVdStatus());
      return vdState;
    };

    (window as unknown as Record<string, unknown>).__IWR_E2E_SET_HOST_SESSIONS__ = (
      sessions: NonNullable<DesktopBridgeSeed["hostSessions"]>,
    ) => {
      mockHostSessions = sessions;
      writeStore("hostSessions", mockHostSessions);
      emit("host:sessions", mockHostSessions);
      return mockHostSessions;
    };

    (window as unknown as Record<string, unknown>).__IWR_NATIVE_BOOT__ = {
      platform,
      appVersion: "3.0.0",
      clientId: "e2e0123456789abc",
      hostFingerprint: localHostFingerprint,
      deviceName: settings.deviceName,
      startMinimized: cfg.startMinimized ?? false,
    };

    (window as unknown as Record<string, unknown>).__IWR_NATIVE__ = {
      onEvent(cb: (evt: { event: string; payload: unknown }) => void) {
        listeners.add(cb);
        return () => {
          listeners.delete(cb);
        };
      },
      async invoke(method: string, rawParams?: unknown) {
        const p = (rawParams ?? {}) as Record<string, unknown>;
        switch (method) {
          case "app.bootstrap":
            return {
              platform,
              appVersion: "3.0.0",
              clientId: "e2e0123456789abc",
              settings,
              listenStatus: getListenStatus(),
            };
          case "app.consumeInitialDeepLink":
            return null;
          case "app.openExternal":
          case "app.quit":
          case "window.minimize":
          case "window.toggleMaximize":
          case "window.close":
          case "window.hideToTray":
          case "window.openMain":
          case "window.setBarExpanded":
          case "window.drag":
          case "viewer.reportTarget":
          case "viewer.setFullscreen":
          case "host.openOsPermissionSettings":
            return { ok: true };

          case "host.listenStatus":
            return getListenStatus();
          case "host.passwords":
            return { temp: tempPassword, hasPermanent };
          case "host.refresh": {
            tempPassword = "r3f9k2";
            writeStore("tempPassword", tempPassword);
            emit("host:passwords", { temp: tempPassword, hasPermanent });
            return tempPassword;
          }
          case "host.setPermanent": {
            hasPermanent = typeof p.password === "string" && p.password.length >= 6;
            writeStore("hasPermanent", hasPermanent);
            settings = { ...settings, permanentPasswordSet: hasPermanent };
            writeStore("settings", settings);
            emit("host:passwords", { temp: tempPassword, hasPermanent });
            emit("settings:changed", settings);
            return { ok: true };
          }
          case "host.sessions": {
            if (mockHostSessions.length > 0) {
              return mockHostSessions;
            }
            if (window.location.hash.startsWith("#/control-bar")) {
              return [
                {
                  sessionId: "sess-bar-1",
                  controller: {
                    id: "a1b2c3d4e5f60718",
                    name: "iPhone 16 Pro",
                    platform: "ios",
                  },
                  remoteAddr: "192.168.1.88:54321",
                  mode: "control",
                  startedAt: Date.now() - 65_000,
                },
              ];
            }
            return [];
          }
          case "host.disconnect":
          case "host.disconnectAll":
            mockHostSessions = [];
            writeStore("hostSessions", mockHostSessions);
            emit("host:sessions", []);
            return { ok: true };
          case "host.getIncoming":
            return incomingMap[String(p.sessionId ?? "")] ?? null;
          case "host.respondIncoming": {
            delete incomingMap[String(p.sessionId ?? "")];
            return { ok: true };
          }
          case "host.osPermissions":
            return { screen: "granted", accessibility: "granted" };
          case "host.vdStatus":
            return getVdStatus();
          case "host.vdProbe": {
            const probe = getVdProbe();
            emit("host:vd-status", probe.status);
            return probe;
          }
          case "host.vdInstallDriver": {
            const w = window as unknown as {
              __IWR_E2E_VD_INSTALL_CALLS__?: unknown[];
              __IWR_E2E_VD_INSTALL_RESULT__?: { ok: boolean; launched: boolean; error?: string };
            };
            w.__IWR_E2E_VD_INSTALL_CALLS__ = [...(w.__IWR_E2E_VD_INSTALL_CALLS__ ?? []), p.target];
            if (w.__IWR_E2E_VD_INSTALL_RESULT__) {
              return w.__IWR_E2E_VD_INSTALL_RESULT__;
            }
            if (platform !== "windows") {
              return { ok: false, launched: false, error: "unsupported_platform" };
            }
            if (!vdState.wingetAvailable) {
              return { ok: false, launched: false, error: "winget_unavailable" };
            }
            return { ok: true, launched: true };
          }
          case "host.launchSnug": {
            if (platform !== "macos" || !vdState.snugInstalled) {
              return false;
            }
            vdState = { ...vdState, snugRunning: true };
            writeStore("vdState", vdState);
            emit("host:vd-status", getVdStatus());
            return true;
          }
          case "host.vdCreate": {
            const nextId = `vdd-${vdDisplays.length + 1}`;
            const created = {
              id: nextId,
              name: `Virtual Display ${vdDisplays.length + 1}`,
              width: Number(p.width ?? 1179),
              height: Number(p.height ?? 2556),
              scaleFactor: Number(p.scaleFactor ?? 2),
              primary: false,
              virtual: true,
              preset: String(p.preset ?? "phone"),
            };
            vdDisplays = [...vdDisplays, created];
            writeStore("vdDisplays", vdDisplays);
            emit("host:vd-status", getVdStatus());
            return created;
          }
          case "host.vdRemove": {
            const targetId = String(p.displayId ?? "");
            vdDisplays = vdDisplays.filter((d) => d.id !== targetId);
            writeStore("vdDisplays", vdDisplays);
            emit("host:vd-status", getVdStatus());
            return { removed: true };
          }
          case "host.privacySet": {
            const enabled = Boolean(p.enabled);
            privacyCurtain = enabled;
            privacyCurtainPolicy = enabled ? "always" : "off";
            writeStore("privacyCurtain", privacyCurtain);
            writeStore("privacyCurtainPolicy", privacyCurtainPolicy);
            settings = { ...settings, privacyCurtainPolicy };
            writeStore("settings", settings);
            emit("host:vd-status", getVdStatus());
            emit("settings:changed", settings);
            return privacyCurtain;
          }
          case "host.privacyPolicySet": {
            privacyCurtainPolicy = normalizePrivacyPolicy(p.policy);
            writeStore("privacyCurtainPolicy", privacyCurtainPolicy);
            if (privacyCurtainPolicy === "off") {
              privacyCurtain = false;
              writeStore("privacyCurtain", false);
            }
            settings = { ...settings, privacyCurtainPolicy };
            writeStore("settings", settings);
            emit("host:vd-status", getVdStatus());
            emit("settings:changed", settings);
            return privacyCurtainPolicy;
          }

          case "lan.list":
            return lanPeers;
          case "lan.probe":
            emit("lan:peers", lanPeers);
            return { ok: true };

          case "viewer.open": {
            const sid = String(p.sessionId ?? "");
            writeStore(`viewer:${sid}`, p);
            window.location.hash = `#/view/${sid}`;
            return { ok: true };
          }
          case "viewer.takeParams": {
            const sid = String(p.sessionId ?? "");
            const val = readStore<unknown>(`viewer:${sid}`, null);
            try {
              window.sessionStorage.removeItem(`${STORAGE_PREFIX}:viewer:${sid}`);
            } catch {
              // ignore
            }
            return val;
          }
          case "viewer.close":
            window.location.hash = "#/";
            return { ok: true };

          case "settings.get":
            return settings;
          case "settings.update": {
            settings = {
              ...settings,
              ...p,
              vddGuideSeen:
                typeof p.vddGuideSeen === "boolean"
                  ? p.vddGuideSeen
                  : Boolean((settings as { vddGuideSeen?: unknown }).vddGuideSeen),
              vddBannerDismissed:
                typeof p.vddBannerDismissed === "boolean"
                  ? p.vddBannerDismissed
                  : Boolean((settings as { vddBannerDismissed?: unknown }).vddBannerDismissed),
              acceptMethods: {
                ...settings.acceptMethods,
                ...((p.acceptMethods as Record<string, boolean> | undefined) ?? {}),
              },
              defaultPermissions: {
                ...settings.defaultPermissions,
                ...((p.defaultPermissions as Record<string, boolean> | undefined) ?? {}),
              },
              quality: {
                ...settings.quality,
                ...((p.quality as Record<string, unknown> | undefined) ?? {}),
              },
              viewer: normalizeViewer(p.viewer, settings.viewer),
            };
            if (p.privacyCurtainPolicy !== undefined) {
              privacyCurtainPolicy = normalizePrivacyPolicy(p.privacyCurtainPolicy);
              writeStore("privacyCurtainPolicy", privacyCurtainPolicy);
              settings = { ...settings, privacyCurtainPolicy };
              emit("host:vd-status", getVdStatus());
            }
            writeStore("settings", settings);
            emit("settings:changed", settings);
            return settings;
          }

          case "library.getSavedPassword":
            return savedPasswords[String(p.key ?? "")] ?? null;
          case "library.hasSavedPassword":
            return typeof savedPasswords[String(p.key ?? "")] === "string";
          case "library.setSavedPassword": {
            const k = String(p.key ?? "");
            if (p.password === null || p.password === undefined) {
              delete savedPasswords[k];
            } else {
              savedPasswords[k] = String(p.password);
            }
            writeStore("savedPasswords", savedPasswords);
            return { ok: true };
          }
          case "security.authenticateLocalOwner":
            return checkLocalAuth();
          case "security.clearLocalAuthSession":
            return { ok: true };
          case "library.getSavedUnlockMeta": {
            const fp = String(p.fingerprint ?? "").trim().toLowerCase();
            const found = unlockCreds[fp];
            return { hasSaved: Boolean(found), autoUnlock: Boolean(found?.autoUnlock) };
          }
          case "library.getSavedUnlockCredential": {
            const fp = String(p.fingerprint ?? "").trim().toLowerCase();
            return unlockCreds[fp] ?? null;
          }
          case "library.setSavedUnlockCredential": {
            const fp = String(p.fingerprint ?? "").trim().toLowerCase();
            if (!p.cred) delete unlockCreds[fp];
            else {
              const c = p.cred as { password?: unknown; autoUnlock?: unknown };
              unlockCreds[fp] = { password: String(c.password ?? ""), autoUnlock: Boolean(c.autoUnlock) };
            }
            writeStore("unlockCreds", unlockCreds);
            return { ok: true };
          }
          case "library.readSavedUnlockCredentialAuthenticated": {
            const fp = String(p.fingerprint ?? "").trim().toLowerCase();
            const found = unlockCreds[fp];
            if (!found) return { ok: false, error: "not_found" };
            const auth = checkLocalAuth();
            if (!auth.ok) return auth;
            return { ok: true, password: found.password, autoUnlock: found.autoUnlock };
          }
          case "library.updateSavedUnlockAuto": {
            const fp = String(p.fingerprint ?? "").trim().toLowerCase();
            const found = unlockCreds[fp];
            if (!found) return { ok: false, error: "failed" };
            if (p.autoUnlock) {
              const auth = checkLocalAuth();
              if (!auth.ok) return auth;
            }
            unlockCreds[fp] = { ...found, autoUnlock: Boolean(p.autoUnlock) };
            writeStore("unlockCreds", unlockCreds);
            return { ok: true };
          }
          case "library.removeSavedUnlockCredential": {
            const fp = String(p.fingerprint ?? "").trim().toLowerCase();
            if (unlockCreds[fp]) {
              const auth = checkLocalAuth();
              if (!auth.ok) return auth;
              delete unlockCreds[fp];
              writeStore("unlockCreds", unlockCreds);
            }
            return { ok: true };
          }
          case "library.listRecents":
            return recents;
          case "library.addRecent": {
            const addr = String(p.addr ?? "");
            recents = [
              p as (typeof recents)[number],
              ...recents.filter((r) => r.addr !== addr),
            ].slice(0, 20);
            writeStore("recents", recents);
            emit("library:recents-changed", recents);
            return { ok: true };
          }
          case "library.removeRecent": {
            const key = String(p.key ?? "");
            recents = recents.filter((r) => r.addr !== key && r.fingerprint !== key);
            writeStore("recents", recents);
            emit("library:recents-changed", recents);
            return { ok: true };
          }
          case "library.listAddressBook":
            return addressBook;
          case "library.upsertAddressBook": {
            const entry = p as (typeof addressBook)[number];
            const idx = addressBook.findIndex((e) => e.id === entry.id);
            if (idx >= 0) {
              addressBook = addressBook.map((e, i) => (i === idx ? entry : e));
            } else {
              addressBook = [...addressBook, entry];
            }
            writeStore("addressBook", addressBook);
            emit("library:book-changed", addressBook);
            return { ok: true };
          }
          case "library.removeAddressBook": {
            const id = String(p.id ?? "");
            addressBook = addressBook.filter((e) => e.id !== id);
            writeStore("addressBook", addressBook);
            emit("library:book-changed", addressBook);
            return { ok: true };
          }

          case "clipboard.read":
            return clipboardText;
          case "clipboard.write":
            clipboardText = String(p.text ?? "");
            return { ok: true };

          case "files.revealDownload": {
            const w = window as unknown as { __IWR_E2E_REVEALED__?: string[] };
            w.__IWR_E2E_REVEALED__ = [...(w.__IWR_E2E_REVEALED__ ?? []), String(p.path ?? "")];
            const resp = await fetch("/__e2e/native-download", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ op: method, params: p }),
            });
            return await resp.json();
          }
          case "files.saveDownloadChunk":
          case "files.finishDownload":
          case "files.abortDownload": {
            const resp = await fetch("/__e2e/native-download", {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ op: method, params: p }),
            });
            return await resp.json();
          }

          default:
            return null;
        }
      },
    };
  }, seed);
}
