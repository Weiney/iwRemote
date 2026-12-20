import { useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { Bookmark, BookmarkCheck, FolderOpen, MonitorSmartphone, Pencil, Plus, Power, RefreshCw, Search, Terminal, Trash2, X } from "lucide-react";
import {
  DEFAULT_DIRECT_PORT,
  normalizeHostAddr,
  normalizeMacAddr,
  parseConnectLink,
  randomId,
  type AddressBookEntry,
  type LanPeer,
  type LocalAuthResult,
  type OsUnlockCredentialMeta,
  type Platform,
  type SessionMode,
} from "@iwr/protocol";
import { BlinkyScene, emitBlinkyReaction } from "../../shared/BrandMascot";
import { useAdapter } from "../../shared/context";
import { findMatchingBookEntry, resolvePeerDisplayName } from "../../shared/deviceIdentity";
import { useT } from "../../shared/i18n";
import { ModalPresence, SegmentedControl, type SegmentOption, usePresence } from "../../shared/primitives";
import { Dialog, Field, IconButton, PlatformIcon } from "../components";
import { isValidFingerprint, shortFingerprint } from "../format";
import { SettingsContext, useAddressBook, useLanPeers, useLoopGuard, useRecents } from "../hooks";
import { loopGuardErrorKey, type LoopGuardBlockReason } from "../loopGuard";
import { resolveSavedConnectionPassword } from "../savedPasswordAuth";
import { MobileDeviceLiveBadge, MobileDeviceResumeButton } from "../MobileDeviceLiveBadge";
import { useMobileSessions } from "../mobileSessionTypes";
import { runMobileGatedConnect, useConnect } from "../useConnect";
import { isBookEntryOnlineOnLan, useAutoLearnLanMacs, useWakeOnLan } from "../wol";
import { primeRemoteAudioContext } from "../../viewer/useRemoteAudio";

type DeviceFilter = "all" | "lan" | "book" | "recents";

type AddressDialogState =
  | { mode: "add"; initial?: Partial<Omit<AddressBookEntry, "id">> }
  | { mode: "edit"; entry: AddressBookEntry };

function isRichConnectSnippet(raw: string): boolean {
  const trimmed = raw.trim();
  return (
    /^(?:iwr|https?):\/\//i.test(trimmed) ||
    /^#\/?connect\?/i.test(trimmed) ||
    /[\r\n]/.test(trimmed) ||
    /(?:密码|口令|直连链接|直连地址|设备指纹|password|pwd=|fp=)/i.test(trimmed)
  );
}

function extractLinkName(raw: string): string | undefined {
  const uriMatch = /(?:iwr:\/\/[^\s"'<>]+|https?:\/\/[^\s"'<>]+|#\/?connect\?[^\s"'<>]+)/i.exec(raw);
  const candidate = uriMatch ? uriMatch[0] : raw.trim();
  const qIdx = candidate.indexOf("?");
  if (qIdx === -1) return undefined;
  const query = candidate.slice(qIdx + 1).split("#")[0] ?? "";
  const name = new URLSearchParams(query).get("name")?.trim();
  return name || undefined;
}

function matchesDeviceQuery(query: string, fields: Array<string | undefined>): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const compactQ = q.replace(/\s+/g, "");
  return fields.some((f) => {
    if (!f) return false;
    const lower = f.toLowerCase();
    return lower.includes(q) || lower.replace(/\s+/g, "").includes(compactQ);
  });
}

/** "设备列表": Paper & Pebble hairline-divided LAN peers, saved address book & recents with live search & filter tabs. */
export function DevicesPage() {
  const t = useT();
  const adapter = useAdapter();
  const mobilePool = useMobileSessions();
  const settings = useContext(SettingsContext)?.settings;
  const { connect, busy, errorKey } = useConnect();
  const { peers: lanPeers, probing, probe } = useLanPeers();
  const [recents, reloadRecents] = useRecents();
  const [book, reloadBook] = useAddressBook();
  const { getPeerGuardStatus } = useLoopGuard();

  const renderPeerGuardBadge = (guard: LoopGuardBlockReason | null) => {
    if (!guard) return null;
    return (
      <span
        className={guard === "reciprocal_control" ? "iwr-tag iwr-tag--warn" : "iwr-tag"}
        data-testid="peer-guard-badge"
      >
        {t(guard === "reciprocal_control" ? "app.devices.controllingThisDevice" : "app.devices.thisDevice")}
      </span>
    );
  };
  const [editing, setEditing] = useState<AddressDialogState | null>(null);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<DeviceFilter>("all");
  const [toastOpen, setToastOpen] = useState(false);
  const [toastText, setToastText] = useState("");
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastDialogRef = useRef<AddressDialogState | null>(null);
  if (editing) lastDialogRef.current = editing;
  const dialogPresence = usePresence(Boolean(editing), 165);
  const activeDialog = editing ?? lastDialogRef.current;
  const toastPresence = usePresence(toastOpen, 165);

  const showToast = useCallback((message: string) => {
    setToastText(message);
    setToastOpen(true);
    if (toastTimerRef.current !== null) clearTimeout(toastTimerRef.current);
    toastTimerRef.current = setTimeout(() => {
      toastTimerRef.current = null;
      setToastOpen(false);
    }, 2200);
  }, []);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) clearTimeout(toastTimerRef.current);
    };
  }, []);

  useAutoLearnLanMacs(lanPeers, book, reloadBook);
  const { canWake, wakingId, wakeDevice } = useWakeOnLan(showToast);

  const copyFingerprint = useCallback(
    (fp: string) => {
      void adapter.writeClipboard(fp).then(
        () => {
          if (adapter.kind === "mobile") emitBlinkyReaction("happy", 850);
          showToast(t("app.devices.fingerprintCopied"));
        },
        () => {},
      );
    },
    [adapter, showToast, t],
  );

  const resolvingAuthRef = useRef(false);

  const connectTarget = async (
    target: {
      addr: string;
      altAddrs?: string[];
      fingerprint?: string;
      mac?: string;
      name?: string;
      platform?: Platform;
    },
    useVirtualDisplay = adapter.kind === "mobile",
    mode: SessionMode = "control",
  ) => {
    if (resolvingAuthRef.current) return;
    if (adapter.kind === "mobile" && mobilePool.enabled) {
      const existing = mobilePool.findMatchingSession({
        addr: target.addr,
        altAddrs: target.altAddrs,
        expectedFingerprint: target.fingerprint,
        mode,
      });
      if (existing) {
        mobilePool.activateSession(existing.sessionId);
        return;
      }
    }
    resolvingAuthRef.current = true;
    try {
      primeRemoteAudioContext();
      await runMobileGatedConnect(mobilePool, adapter.kind === "mobile", async (skipCapacityCheck) => {
        const res = await resolveSavedConnectionPassword(
          adapter,
          settings,
          [target.addr, target.fingerprint],
          t("app.connect.authReasonSavedPassword"),
        );
        if (res.status === "canceled") return false;
        if (res.status === "error") {
          showToast(res.message || t("app.connect.authFailed"));
          return false;
        }
        const saved = res.status === "ok" ? res.password : null;
        const authSessionId = res.status === "ok" ? res.sessionId : undefined;
        const allowVirtual = useVirtualDisplay && mode !== "file" && mode !== "terminal";
        const ok = await connect({
          sessionId: authSessionId,
          addr: target.addr,
          altAddrs: target.altAddrs,
          expectedFingerprint: target.fingerprint,
          ...(target.mac ? { mac: target.mac } : {}),
          targetName: target.name,
          targetPlatform: target.platform,
          mode,
          password: saved ?? undefined,
          ...(allowVirtual ? { virtualDisplay: "auto" } : {}),
          ...(skipCapacityCheck ? { skipCapacityCheck: true } : {}),
        });
        await reloadRecents();
        return ok;
      });
    } finally {
      resolvingAuthRef.current = false;
    }
  };

  const connectLan = (
    peer: LanPeer,
    useVirtualDisplay = adapter.kind === "mobile",
    mode: SessionMode = "control",
  ) => {
    const { displayName } = resolvePeerDisplayName(book, {
      addr: peer.addrs[0] ?? `127.0.0.1:${peer.port}`,
      altAddrs: peer.addrs.slice(1),
      fingerprint: peer.fingerprint,
      fallbackName: peer.name,
    });
    return connectTarget(
      {
        addr: peer.addrs[0] ?? `127.0.0.1:${peer.port}`,
        altAddrs: peer.addrs.slice(1),
        fingerprint: peer.fingerprint,
        ...(peer.mac ? { mac: peer.mac } : {}),
        name: displayName,
        platform: peer.platform,
      },
      useVirtualDisplay,
      mode,
    );
  };

  const save = async (entry: AddressBookEntry, savedPassword?: string) => {
    await adapter.upsertAddressBook(entry);
    if (savedPassword) {
      await adapter.setSavedPassword(entry.addr, savedPassword);
      if (entry.fingerprint) {
        await adapter.setSavedPassword(entry.fingerprint.toLowerCase(), savedPassword);
      }
    }
    setEditing(null);
    await reloadBook();
  };

  const filterOptions = useMemo<SegmentOption<DeviceFilter>[]>(
    () => [
      { value: "all", label: t("common.all") },
      { value: "lan", label: t("app.devices.lan") },
      { value: "book", label: t("app.devices.book") },
      { value: "recents", label: t("app.recents.title") },
    ],
    [t],
  );

  const filteredLan = useMemo(
    () =>
      lanPeers.filter((p) => {
        const matchedBook = findMatchingBookEntry(book, {
          addrs: p.addrs,
          fingerprint: p.fingerprint,
        });
        return matchesDeviceQuery(query, [
          matchedBook?.alias,
          matchedBook?.note,
          matchedBook?.mac,
          p.name,
          ...p.addrs,
          p.fingerprint,
          p.mac,
          shortFingerprint(p.fingerprint),
        ]);
      }),
    [book, lanPeers, query],
  );

  const filteredBook = useMemo(
    () =>
      book.filter((e) =>
        matchesDeviceQuery(query, [
          e.alias,
          e.addr,
          ...(e.altAddrs ?? []),
          e.fingerprint,
          e.mac,
          shortFingerprint(e.fingerprint),
          e.note,
        ]),
      ),
    [book, query],
  );

  const filteredRecents = useMemo(
    () =>
      recents.filter((r) => {
        const matchedBook = findMatchingBookEntry(book, {
          addr: r.addr,
          altAddrs: r.altAddrs,
          fingerprint: r.fingerprint,
        });
        return matchesDeviceQuery(query, [
          matchedBook?.alias,
          matchedBook?.note,
          matchedBook?.mac,
          r.name,
          r.addr,
          ...(r.altAddrs ?? []),
          r.fingerprint,
          r.mac,
          shortFingerprint(r.fingerprint),
        ]);
      }),
    [book, recents, query],
  );

  const isMobile = adapter.kind === "mobile";
  const showLan = filter === "all" || filter === "lan";
  const showBook = filter === "all" || filter === "book";
  const showRecents = filter === "all" || filter === "recents";
  const hasLanCard = showLan && Boolean(adapter.listLanPeers);
  const allEmpty = lanPeers.length === 0 && book.length === 0 && recents.length === 0;
  const useMobileUnifiedEmpty = isMobile && filter === "all" && allEmpty;
  const suppressEmptyBookOnAll = isMobile && filter === "all" && !allEmpty && book.length === 0;
  const suppressEmptyRecentsOnAll = isMobile && filter === "all" && !allEmpty && recents.length === 0;
  const visibleCardCount = Number(hasLanCard) + Number(showBook && !suppressEmptyBookOnAll) + Number(showRecents && !suppressEmptyRecentsOnAll);

  const lanSection = hasLanCard ? (
    isMobile && filter === "all" && !allEmpty && lanPeers.length === 0 ? (
      <section className="iwr-card iwr-devices__card iwr-devices__card--compact-empty" aria-label={t("app.devices.lan")}>
        <div className="iwr-m-compact-empty-row">
          <div className="iwr-m-compact-empty-row__text">
            <h2 className="iwr-sr-only">{t("app.devices.lan")}</h2>
            <span className="iwr-m-section-label">{t("app.devices.lan")}</span>
            <span className="iwr-m-compact-empty-row__desc">{t("app.devices.lanEmpty")}</span>
          </div>
          <button
            type="button"
            className="iwr-btn iwr-btn--small iwr-btn--compact"
            disabled={probing}
            onClick={() => {
              emitBlinkyReaction("peek", 650);
              void probe();
            }}
          >
            <RefreshCw size={13} className={probing ? "iwr-spin" : undefined} aria-hidden />
            {t("common.refresh")}
          </button>
        </div>
      </section>
    ) : (
      <section
        className={visibleCardCount === 1 ? "iwr-card iwr-devices__card iwr-devices__card--tall" : "iwr-card iwr-devices__card"}
        aria-label={t("app.devices.lan")}
      >
        <div className="iwr-card__header iwr-devices__card-header">
          <div className="iwr-lan__title-group">
            {isMobile ? (
              <>
                <h2 className="iwr-sr-only">{t("app.devices.lan")}</h2>
                <span className="iwr-m-section-label">{t("app.devices.lan")}</span>
              </>
            ) : (
              <h2 className="iwr-card__title">{t("app.devices.lan")}</h2>
            )}
            <span className="iwr-tag iwr-tabular">{filteredLan.length}</span>
          </div>
          <button
            type="button"
            className="iwr-btn iwr-btn--small iwr-btn--compact"
            disabled={probing}
            onClick={() => {
              emitBlinkyReaction("peek", 650);
              void probe();
            }}
          >
            <RefreshCw size={isMobile ? 13 : 11} className={probing ? "iwr-spin" : undefined} aria-hidden />
            {t("common.refresh")}
          </button>
        </div>
        <div className="iwr-devices__card-body">
          {lanPeers.length === 0 ? (
            <div className="iwr-empty-mascot">
              <BlinkyScene kind={probing ? "probing" : "lan-empty"} size="sm" />
              <p className="iwr-empty-inline">{t("app.devices.lanEmpty")}</p>
            </div>
          ) : filteredLan.length === 0 ? (
            <div className="iwr-empty-mascot">
              <BlinkyScene kind="no-match" size="sm" />
              <p className="iwr-empty-inline">{t("app.devices.noMatch")}</p>
            </div>
          ) : (
            <ul className="iwr-list">
              {filteredLan.map((p) => {
                const primary = p.addrs[0] ?? `127.0.0.1:${p.port}`;
                const altAddrs = p.addrs.length > 1 ? p.addrs.slice(1) : undefined;
                const { displayName, matchedBook: savedEntry } = resolvePeerDisplayName(book, {
                  addr: primary,
                  altAddrs,
                  fingerprint: p.fingerprint,
                  fallbackName: p.name,
                });
                const liveList =
                  isMobile && mobilePool.enabled
                    ? mobilePool.findDeviceSessions({
                        addr: primary,
                        altAddrs,
                        fingerprint: p.fingerprint,
                      })
                    : [];
                const primaryLive = liveList[0];
                const peerMac = normalizeMacAddr(p.mac);
                const peerGuard = getPeerGuardStatus(p.fingerprint);
                const peerGuardTitle = peerGuard ? t(loopGuardErrorKey(peerGuard)) : undefined;
                return (
                  <li key={p.fingerprint} className="iwr-list__item">
                    <div className="iwr-list__main iwr-list__main--static">
                      <span className="iwr-device-avatar">
                        <PlatformIcon platform={p.platform} size={isMobile ? 18 : 13} />
                      </span>
                      <div className="iwr-list__meta">
                        <div className="iwr-list__name-row">
                          <span className="iwr-list__name">{displayName}</span>
                          {renderPeerGuardBadge(peerGuard)}
                          <MobileDeviceLiveBadge sessions={liveList} />
                        </div>
                        <div className="iwr-list__sub-row">
                          <span className="iwr-list__sub iwr-tabular">{primary}</span>
                          <button
                            type="button"
                            className="iwr-list__fp--btn iwr-tabular"
                            aria-label={`${t("app.devices.copyFingerprint")}: ${shortFingerprint(p.fingerprint)}`}
                            title={t("app.devices.copyFingerprint")}
                            onClick={() => copyFingerprint(p.fingerprint)}
                          >
                            <span className="iwr-list__fp-pill">{shortFingerprint(p.fingerprint)}</span>
                          </button>
                          {savedEntry?.note ? <span className="iwr-list__note">{savedEntry.note}</span> : null}
                        </div>
                      </div>
                    </div>
                    <div className="iwr-list__actions">
                      <IconButton
                        label={savedEntry ? t("app.devices.editBookmark") : t("app.devices.bookmark")}
                        className={
                          savedEntry
                            ? "iwr-icon-btn--compact iwr-icon-btn--saved"
                            : "iwr-icon-btn--compact"
                        }
                        onClick={() =>
                          setEditing(
                            savedEntry
                              ? {
                                  mode: "edit",
                                  entry: savedEntry.mac || !peerMac ? savedEntry : { ...savedEntry, mac: peerMac },
                                }
                              : {
                                  mode: "add",
                                  initial: {
                                    alias: p.name,
                                    addr: primary,
                                    ...(altAddrs ? { altAddrs } : {}),
                                    fingerprint: p.fingerprint,
                                    ...(peerMac ? { mac: peerMac } : {}),
                                    platform: p.platform,
                                  },
                                },
                          )
                        }
                      >
                        {savedEntry ? <BookmarkCheck size={isMobile ? 17 : 13} /> : <Bookmark size={isMobile ? 17 : 13} />}
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectFile")}
                        className="iwr-icon-btn--compact"
                        disabled={busy}
                        onClick={() => void connectLan(p, false, "file")}
                      >
                        <FolderOpen size={isMobile ? 17 : 13} />
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectTerminal")}
                        className="iwr-icon-btn--compact"
                        disabled={busy}
                        onClick={() => void connectLan(p, false, "terminal")}
                      >
                        <Terminal size={isMobile ? 17 : 13} />
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectVirtual")}
                        title={peerGuardTitle}
                        className={isMobile ? "iwr-icon-btn--compact" : "iwr-icon-btn--compact iwr-icon-btn--snug"}
                        disabled={busy || Boolean(peerGuard)}
                        onClick={() => void connectLan(p, true)}
                      >
                        <MonitorSmartphone size={isMobile ? 17 : 13} />
                      </IconButton>
                      {isMobile && primaryLive ? (
                        <MobileDeviceResumeButton
                          session={primaryLive}
                          className="iwr-m-connect-pill"
                          disabled={busy}
                          onResume={mobilePool.activateSession}
                        />
                      ) : (
                        <button
                          type="button"
                          className={isMobile ? "iwr-btn iwr-btn--small iwr-btn--compact iwr-m-connect-pill" : "iwr-btn iwr-btn--small iwr-btn--compact"}
                          disabled={busy || Boolean(peerGuard)}
                          title={peerGuardTitle}
                          onClick={() => void connectLan(p)}
                        >
                          {t("common.connect")}
                        </button>
                      )}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </section>
    )
  ) : null;

  const bookSection =
    showBook && !suppressEmptyBookOnAll ? (
      <section
        className="iwr-card iwr-devices__card iwr-devices__card--tall"
        aria-label={t("app.devices.book")}
      >
        <div className="iwr-card__header iwr-devices__card-header">
          <div className="iwr-lan__title-group">
            {isMobile ? (
              <>
                <h2 className="iwr-sr-only">{t("app.devices.book")}</h2>
                <span className="iwr-m-section-label">{t("app.devices.book")}</span>
              </>
            ) : (
              <h2 className="iwr-card__title">{t("app.devices.book")}</h2>
            )}
            <span className="iwr-tag iwr-tabular">{filteredBook.length}</span>
          </div>
        </div>
        <div className="iwr-devices__card-body">
          {book.length === 0 ? (
            <div className="iwr-empty-mascot">
              <BlinkyScene kind="book-empty" size="sm" />
              <p className="iwr-empty-inline">{t("app.devices.empty")}</p>
            </div>
          ) : filteredBook.length === 0 ? (
            <div className="iwr-empty-mascot">
              <BlinkyScene kind="no-match" size="sm" />
              <p className="iwr-empty-inline">{t("app.devices.noMatch")}</p>
            </div>
          ) : (
            <ul className="iwr-list">
              {filteredBook.map((e) => {
                const liveList =
                  isMobile && mobilePool.enabled
                    ? mobilePool.findDeviceSessions({
                        addr: e.addr,
                        altAddrs: e.altAddrs,
                        fingerprint: e.fingerprint,
                      })
                    : [];
                const primaryLive = liveList[0];
                const validMac = normalizeMacAddr(e.mac);
                const peerGuard = getPeerGuardStatus(e.fingerprint);
                const peerGuardTitle = peerGuard ? t(loopGuardErrorKey(peerGuard)) : undefined;
                const isOnlineOnLan = isBookEntryOnlineOnLan(e, lanPeers);
                const showWakeBtn = canWake && Boolean(validMac) && !isOnlineOnLan && !primaryLive;
                const wakeBtn = showWakeBtn ? (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--small iwr-btn--compact"
                    disabled={wakingId === e.id}
                    onClick={() => void wakeDevice(e)}
                  >
                    <Power size={isMobile ? 13 : 11} aria-hidden />
                    {t("app.devices.wake")}
                  </button>
                ) : null;
                const connectBtn = (
                  <button
                    type="button"
                    className={isMobile ? "iwr-btn iwr-btn--small iwr-btn--compact iwr-m-connect-pill" : "iwr-btn iwr-btn--small iwr-btn--compact"}
                    disabled={busy || Boolean(peerGuard)}
                    title={peerGuardTitle}
                    onClick={() =>
                      void connectTarget({
                        addr: e.addr,
                        altAddrs: e.altAddrs,
                        fingerprint: e.fingerprint,
                        mac: validMac,
                        name: e.alias,
                        platform: e.platform,
                      })
                    }
                  >
                    {t("common.connect")}
                  </button>
                );
                return (
                  <li key={e.id} className="iwr-list__item">
                    <div className="iwr-list__main iwr-list__main--static">
                      <span className="iwr-device-avatar">
                        <PlatformIcon platform={e.platform ?? "windows"} size={isMobile ? 18 : 13} />
                      </span>
                      <div className="iwr-list__meta">
                        <div className="iwr-list__name-row">
                          <span className="iwr-list__name">{e.alias}</span>
                          {renderPeerGuardBadge(peerGuard)}
                          <MobileDeviceLiveBadge sessions={liveList} />
                        </div>
                        <div className="iwr-list__sub-row">
                          <span className="iwr-list__sub iwr-tabular">{e.addr}</span>
                          {e.fingerprint ? (
                            <button
                              type="button"
                              className="iwr-list__fp--btn iwr-tabular"
                              aria-label={`${t("app.devices.copyFingerprint")}: ${shortFingerprint(e.fingerprint)}`}
                              title={t("app.devices.copyFingerprint")}
                              onClick={() => copyFingerprint(e.fingerprint!)}
                            >
                              <span className="iwr-list__fp-pill">{shortFingerprint(e.fingerprint)}</span>
                            </button>
                          ) : null}
                          {validMac ? <span className="iwr-list__fp-pill iwr-tabular">{validMac}</span> : null}
                          {e.note ? <span className="iwr-list__note">{e.note}</span> : null}
                        </div>
                      </div>
                    </div>
                    <div className="iwr-list__actions">
                      <IconButton
                        label={t("app.devices.connectFile")}
                        className="iwr-icon-btn--compact"
                        disabled={busy}
                        onClick={() =>
                          void connectTarget(
                            {
                              addr: e.addr,
                              altAddrs: e.altAddrs,
                              fingerprint: e.fingerprint,
                              name: e.alias,
                              platform: e.platform,
                            },
                            false,
                            "file",
                          )
                        }
                      >
                        <FolderOpen size={isMobile ? 17 : 13} />
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectTerminal")}
                        className="iwr-icon-btn--compact"
                        disabled={busy}
                        onClick={() =>
                          void connectTarget(
                            {
                              addr: e.addr,
                              altAddrs: e.altAddrs,
                              fingerprint: e.fingerprint,
                              name: e.alias,
                              platform: e.platform,
                            },
                            false,
                            "terminal",
                          )
                        }
                      >
                        <Terminal size={isMobile ? 17 : 13} />
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectVirtual")}
                        title={peerGuardTitle}
                        className={isMobile ? "iwr-icon-btn--compact" : "iwr-icon-btn--compact iwr-icon-btn--snug"}
                        disabled={busy || Boolean(peerGuard)}
                        onClick={() =>
                          void connectTarget(
                            {
                              addr: e.addr,
                              altAddrs: e.altAddrs,
                              fingerprint: e.fingerprint,
                              name: e.alias,
                              platform: e.platform,
                            },
                            true,
                          )
                        }
                      >
                        <MonitorSmartphone size={isMobile ? 17 : 13} />
                      </IconButton>
                      {wakeBtn}
                      {!isMobile ? connectBtn : null}
                      <IconButton
                        className="iwr-icon-btn--compact"
                        label={t("common.edit")}
                        onClick={() => setEditing({ mode: "edit", entry: e })}
                      >
                        <Pencil size={isMobile ? 17 : 13} />
                      </IconButton>
                      <IconButton
                        label={t("common.delete")}
                        className="iwr-icon-btn--compact iwr-icon-btn--danger"
                        onClick={() => void adapter.removeAddressBook(e.id).then(reloadBook)}
                      >
                        <Trash2 size={isMobile ? 17 : 13} />
                      </IconButton>
                      {isMobile
                        ? primaryLive
                          ? (
                            <MobileDeviceResumeButton
                              session={primaryLive}
                              className="iwr-m-connect-pill"
                              disabled={busy}
                              onResume={mobilePool.activateSession}
                            />
                          )
                          : connectBtn
                        : null}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </section>
    ) : null;

  const recentsSection =
    showRecents && !suppressEmptyRecentsOnAll ? (
      <section
        className={
          visibleCardCount === 1 || !hasLanCard
            ? "iwr-card iwr-devices__card iwr-devices__card--tall"
            : "iwr-card iwr-devices__card"
        }
        aria-label={t("app.recents.title")}
      >
        <div className="iwr-card__header iwr-devices__card-header">
          <div className="iwr-lan__title-group">
            {isMobile ? (
              <>
                <h2 className="iwr-sr-only">{t("app.recents.title")}</h2>
                <span className="iwr-m-section-label">{t("app.recents.title")}</span>
              </>
            ) : (
              <h2 className="iwr-card__title">{t("app.recents.title")}</h2>
            )}
            <span className="iwr-tag iwr-tabular">{filteredRecents.length}</span>
          </div>
        </div>
        <div className="iwr-devices__card-body">
          {recents.length === 0 ? (
            <div className="iwr-empty-mascot">
              <BlinkyScene kind="recents-empty" size="sm" />
              <p className="iwr-empty-inline">{t("app.recents.empty")}</p>
            </div>
          ) : filteredRecents.length === 0 ? (
            <div className="iwr-empty-mascot">
              <BlinkyScene kind="no-match" size="sm" />
              <p className="iwr-empty-inline">{t("app.devices.noMatch")}</p>
            </div>
          ) : (
            <ul className="iwr-list">
              {filteredRecents.map((r) => {
                const { displayName, matchedBook: savedEntry } = resolvePeerDisplayName(book, {
                  addr: r.addr,
                  altAddrs: r.altAddrs,
                  fingerprint: r.fingerprint,
                  fallbackName: r.name,
                });
                const liveList =
                  isMobile && mobilePool.enabled
                    ? mobilePool.findDeviceSessions({
                        addr: r.addr,
                        altAddrs: r.altAddrs,
                        fingerprint: r.fingerprint,
                      })
                    : [];
                const primaryLive = liveList[0];
                const recentMac = normalizeMacAddr(r.mac) ?? normalizeMacAddr(savedEntry?.mac);
                const peerGuard = getPeerGuardStatus(r.fingerprint);
                const peerGuardTitle = peerGuard ? t(loopGuardErrorKey(peerGuard)) : undefined;
                const connectBtn = (
                  <button
                    type="button"
                    className={isMobile ? "iwr-btn iwr-btn--small iwr-btn--compact iwr-m-connect-pill" : "iwr-btn iwr-btn--small iwr-btn--compact"}
                    disabled={busy || Boolean(peerGuard)}
                    title={peerGuardTitle}
                    onClick={() =>
                      void connectTarget({
                        addr: r.addr,
                        altAddrs: r.altAddrs,
                        fingerprint: r.fingerprint,
                        mac: recentMac,
                        name: displayName,
                        platform: r.platform,
                      })
                    }
                  >
                    {t("common.connect")}
                  </button>
                );
                return (
                  <li key={r.addr} className="iwr-list__item">
                    <div className="iwr-list__main iwr-list__main--static">
                      <span className="iwr-device-avatar">
                        <PlatformIcon platform={r.platform} size={isMobile ? 18 : 13} />
                      </span>
                      <div className="iwr-list__meta">
                        <div className="iwr-list__name-row">
                          <span className="iwr-list__name">{displayName}</span>
                          {renderPeerGuardBadge(peerGuard)}
                          <MobileDeviceLiveBadge sessions={liveList} />
                        </div>
                        <div className="iwr-list__sub-row">
                          <span className="iwr-list__sub iwr-tabular">{r.addr}</span>
                          {r.fingerprint ? (
                            <button
                              type="button"
                              className="iwr-list__fp--btn iwr-tabular"
                              aria-label={`${t("app.devices.copyFingerprint")}: ${shortFingerprint(r.fingerprint)}`}
                              title={t("app.devices.copyFingerprint")}
                              onClick={() => copyFingerprint(r.fingerprint!)}
                            >
                              <span className="iwr-list__fp-pill">{shortFingerprint(r.fingerprint)}</span>
                            </button>
                          ) : null}
                          {savedEntry?.note ? <span className="iwr-list__note">{savedEntry.note}</span> : null}
                        </div>
                      </div>
                    </div>
                    <div className="iwr-list__actions">
                      <IconButton
                        label={savedEntry ? t("app.devices.editBookmark") : t("app.devices.bookmark")}
                        className={
                          savedEntry
                            ? "iwr-icon-btn--compact iwr-icon-btn--saved"
                            : "iwr-icon-btn--compact"
                        }
                        onClick={() =>
                          setEditing(
                            savedEntry
                              ? {
                                  mode: "edit",
                                  entry: savedEntry.mac || !recentMac ? savedEntry : { ...savedEntry, mac: recentMac },
                                }
                              : {
                                  mode: "add",
                                  initial: {
                                    alias: r.name,
                                    addr: r.addr,
                                    ...(r.altAddrs ? { altAddrs: r.altAddrs } : {}),
                                    ...(r.fingerprint ? { fingerprint: r.fingerprint } : {}),
                                    ...(recentMac ? { mac: recentMac } : {}),
                                    platform: r.platform,
                                  },
                                },
                          )
                        }
                      >
                        {savedEntry ? <BookmarkCheck size={isMobile ? 17 : 13} /> : <Bookmark size={isMobile ? 17 : 13} />}
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectFile")}
                        className="iwr-icon-btn--compact"
                        disabled={busy}
                        onClick={() =>
                          void connectTarget(
                            {
                              addr: r.addr,
                              altAddrs: r.altAddrs,
                              fingerprint: r.fingerprint,
                              name: displayName,
                              platform: r.platform,
                            },
                            false,
                            "file",
                          )
                        }
                      >
                        <FolderOpen size={isMobile ? 17 : 13} />
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectTerminal")}
                        className="iwr-icon-btn--compact"
                        disabled={busy}
                        onClick={() =>
                          void connectTarget(
                            {
                              addr: r.addr,
                              altAddrs: r.altAddrs,
                              fingerprint: r.fingerprint,
                              name: displayName,
                              platform: r.platform,
                            },
                            false,
                            "terminal",
                          )
                        }
                      >
                        <Terminal size={isMobile ? 17 : 13} />
                      </IconButton>
                      <IconButton
                        label={t("app.devices.connectVirtual")}
                        title={peerGuardTitle}
                        className={isMobile ? "iwr-icon-btn--compact" : "iwr-icon-btn--compact iwr-icon-btn--snug"}
                        disabled={busy || Boolean(peerGuard)}
                        onClick={() =>
                          void connectTarget(
                            {
                              addr: r.addr,
                              altAddrs: r.altAddrs,
                              fingerprint: r.fingerprint,
                              name: displayName,
                              platform: r.platform,
                            },
                            true,
                          )
                        }
                      >
                        <MonitorSmartphone size={isMobile ? 17 : 13} />
                      </IconButton>
                      {!isMobile ? connectBtn : null}
                      <IconButton
                        className="iwr-icon-btn--compact"
                        label={t("app.recents.remove")}
                        onClick={() => void adapter.removeRecent(r.addr).then(reloadRecents)}
                      >
                        <X size={isMobile ? 17 : 13} />
                      </IconButton>
                      {isMobile
                        ? primaryLive
                          ? (
                            <MobileDeviceResumeButton
                              session={primaryLive}
                              className="iwr-m-connect-pill"
                              disabled={busy}
                              onResume={mobilePool.activateSession}
                            />
                          )
                          : connectBtn
                        : null}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </section>
    ) : null;

  return (
    <div className="iwr-page iwr-devices">
      <h1 className="iwr-sr-only">{t("app.devices.title")}</h1>

      {isMobile ? (
        <div className="iwr-devices__toolbar iwr-m-devices-toolbar">
          <div className="iwr-devices__search-row">
            <div className="iwr-search">
              <Search size={16} aria-hidden className="iwr-search__icon" />
              <input
                type="search"
                className="iwr-input iwr-search__input"
                aria-label={t("app.devices.search")}
                placeholder={t("app.devices.mobileSearchPlaceholder")}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
              {query ? (
                <button
                  type="button"
                  className="iwr-icon-btn iwr-icon-btn--compact iwr-search__clear"
                  aria-label={t("common.clear")}
                  title={t("common.clear")}
                  onClick={() => setQuery("")}
                >
                  <X size={15} aria-hidden />
                </button>
              ) : null}
            </div>
            <button
              type="button"
              className="iwr-btn iwr-btn--primary iwr-btn--small iwr-devices__add-btn"
              onClick={() => setEditing({ mode: "add" })}
            >
              <Plus size={16} aria-hidden />
              {t("app.devices.add")}
            </button>
          </div>

          <SegmentedControl
            size="sm"
            groupLabel={t("app.devices.filter")}
            value={filter}
            options={filterOptions}
            onChange={setFilter}
            className="iwr-devices__filter"
          />
        </div>
      ) : (
        <div className="iwr-devices__toolbar">
          <div className="iwr-search">
            <Search size={13} aria-hidden className="iwr-search__icon" />
            <input
              type="search"
              className="iwr-input iwr-search__input"
              aria-label={t("app.devices.search")}
              placeholder={t("app.devices.searchPlaceholder")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            {query ? (
              <button
                type="button"
                className="iwr-icon-btn iwr-icon-btn--compact iwr-search__clear"
                aria-label={t("common.clear")}
                title={t("common.clear")}
                onClick={() => setQuery("")}
              >
                <X size={13} aria-hidden />
              </button>
            ) : null}
          </div>

          <div className="iwr-devices__actions">
            <SegmentedControl
              size="sm"
              groupLabel={t("app.devices.filter")}
              value={filter}
              options={filterOptions}
              onChange={setFilter}
              className="iwr-devices__filter"
            />
            <button
              type="button"
              className="iwr-btn iwr-btn--primary iwr-btn--small iwr-devices__add-btn"
              onClick={() => setEditing({ mode: "add" })}
            >
              <Plus size={14} aria-hidden />
              {t("app.devices.add")}
            </button>
          </div>
        </div>
      )}

      {errorKey ? (
        <div className="iwr-banner iwr-banner--error" role="alert">
          {t(errorKey)}
        </div>
      ) : null}

      {useMobileUnifiedEmpty ? (
        <div key="all-empty" className="iwr-devices__bento iwr-devices__bento--single iwr-devices__stage">
          <section className="iwr-card iwr-devices__unified-empty" aria-label={t("app.devices.title")}>
            <BlinkyScene kind={probing ? "probing" : "lan-empty"} size="sm" />
            <h2 className="iwr-m-empty-title">{t("app.devices.emptyAllTitle")}</h2>
            <p className="iwr-empty-inline iwr-m-empty-desc">{t("app.devices.emptyAllDesc")}</p>
            {adapter.listLanPeers ? (
              <button
                type="button"
                className="iwr-btn iwr-btn--small iwr-m-empty-refresh"
                disabled={probing}
                onClick={() => void probe()}
              >
                <RefreshCw size={14} className={probing ? "iwr-spin" : undefined} aria-hidden />
                {t("app.devices.refreshLan")}
              </button>
            ) : null}
          </section>
        </div>
      ) : visibleCardCount >= 2 ? (
        <div key={filter} className="iwr-devices__bento iwr-devices__stage">
          <div className="iwr-devices__col">
            {lanSection}
            {recentsSection}
          </div>
          {bookSection}
        </div>
      ) : (
        <div key={filter} className="iwr-devices__bento iwr-devices__bento--single iwr-devices__stage">
          {lanSection}
          {bookSection}
          {recentsSection}
        </div>
      )}

      {dialogPresence.present && activeDialog ? (
        <ModalPresence open={Boolean(editing)}>
          <AddressDialog
            key={activeDialog.mode === "edit" ? `edit:${activeDialog.entry.id}` : `add:${activeDialog.initial?.addr ?? "blank"}`}
            dialog={activeDialog}
            onClose={() => setEditing(null)}
            onToast={showToast}
            onSave={(entry, savedPassword) => save(entry, savedPassword)}
          />
        </ModalPresence>
      ) : null}

      {toastPresence.present ? (
        <div
          className={toastPresence.closing ? "iwr-toast iwr-toast--closing" : "iwr-toast"}
          role="status"
          aria-live="polite"
          aria-hidden={toastPresence.closing || undefined}
        >
          {toastText}
        </div>
      ) : null}
    </div>
  );
}

function AddressDialog(props: {
  dialog: AddressDialogState;
  onClose: () => void;
  onToast: (message: string) => void;
  onSave: (e: AddressBookEntry, savedPassword?: string) => Promise<void> | void;
}) {
  const t = useT();
  const adapter = useAdapter();
  const initial = props.dialog.mode === "edit" ? props.dialog.entry : props.dialog.initial;
  const [alias, setAlias] = useState(initial?.alias ?? "");
  const [addr, setAddr] = useState(initial?.addr ?? "");
  const [altAddrs, setAltAddrs] = useState<string[] | undefined>(initial?.altAddrs);
  const [fingerprint, setFingerprint] = useState(initial?.fingerprint ?? "");
  const [mac, setMac] = useState(initial?.mac ?? "");
  const [note, setNote] = useState(initial?.note ?? "");
  const [savedPassword, setSavedPassword] = useState<string | undefined>(undefined);
  const [unlockMeta, setUnlockMeta] = useState<OsUnlockCredentialMeta>({ hasSaved: false, autoUnlock: false });
  const [unlockBusy, setUnlockBusy] = useState(false);
  const [unlockError, setUnlockError] = useState<string | null>(null);
  const [errors, setErrors] = useState<{ alias?: string; addr?: string; fp?: string; mac?: string }>({});
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const linkSourceAddrRef = useRef<string | null>(
    props.dialog.mode === "add" && initial?.addr
      ? (normalizeHostAddr(initial.addr, DEFAULT_DIRECT_PORT) ?? initial.addr)
      : null,
  );

  const cleanFpForUnlock = isValidFingerprint(fingerprint) ? fingerprint.trim().toLowerCase() : null;

  useEffect(() => {
    let alive = true;
    setUnlockError(null);
    if (!cleanFpForUnlock) {
      setUnlockMeta({ hasSaved: false, autoUnlock: false });
      return;
    }
    const loadMeta = async (): Promise<OsUnlockCredentialMeta> => {
      if (adapter.getSavedUnlockMeta) {
        return await adapter.getSavedUnlockMeta(cleanFpForUnlock);
      }
      if (adapter.getSavedUnlockCredential) {
        const cred = await adapter.getSavedUnlockCredential(cleanFpForUnlock);
        return { hasSaved: Boolean(cred), autoUnlock: Boolean(cred?.autoUnlock) };
      }
      return { hasSaved: false, autoUnlock: false };
    };
    void loadMeta()
      .then((meta) => {
        if (alive) setUnlockMeta({ hasSaved: Boolean(meta.hasSaved), autoUnlock: Boolean(meta.autoUnlock) });
      })
      .catch(() => {
        if (alive) setUnlockMeta({ hasSaved: false, autoUnlock: false });
      });
    return () => {
      alive = false;
    };
  }, [adapter, cleanFpForUnlock]);

  const handleClearUnlock = async () => {
    if (!cleanFpForUnlock || unlockBusy) return;
    setUnlockBusy(true);
    setUnlockError(null);
    try {
      let res: LocalAuthResult;
      if (adapter.removeSavedUnlockCredential) {
        res = await adapter.removeSavedUnlockCredential(cleanFpForUnlock, {
          reason: t("app.devices.unlockAuthReasonClear"),
          targetKey: cleanFpForUnlock,
        });
      } else if (adapter.setSavedUnlockCredential) {
        await adapter.setSavedUnlockCredential(cleanFpForUnlock, null);
        res = { ok: true };
      } else {
        res = { ok: false, error: "unavailable" };
      }
      if (res.ok) {
        setUnlockMeta({ hasSaved: false, autoUnlock: false });
      } else if (res.error === "canceled") {
        setUnlockError(t("app.devices.unlockAuthCanceled"));
      } else {
        setUnlockError(res.message || t("app.devices.unlockAuthFailed"));
      }
    } catch (err) {
      setUnlockError(err instanceof Error && err.message ? err.message : t("app.devices.unlockAuthFailed"));
    } finally {
      setUnlockBusy(false);
    }
  };

  const handleToggleUnlockAuto = async () => {
    if (!cleanFpForUnlock || !unlockMeta.hasSaved || unlockBusy) return;
    const nextAuto = !unlockMeta.autoUnlock;
    setUnlockBusy(true);
    setUnlockError(null);
    try {
      let res: LocalAuthResult;
      if (adapter.updateSavedUnlockAuto) {
        res = await adapter.updateSavedUnlockAuto(cleanFpForUnlock, nextAuto, {
          reason: t("app.devices.unlockAuthReasonPolicy"),
          targetKey: cleanFpForUnlock,
        });
      } else if (adapter.getSavedUnlockCredential && adapter.setSavedUnlockCredential) {
        const existing = await adapter.getSavedUnlockCredential(cleanFpForUnlock);
        if (!existing) {
          res = { ok: false, error: "failed" };
        } else {
          await adapter.setSavedUnlockCredential(cleanFpForUnlock, { ...existing, autoUnlock: nextAuto });
          res = { ok: true };
        }
      } else {
        res = { ok: false, error: "unavailable" };
      }
      if (res.ok) {
        setUnlockMeta((prev) => ({ ...prev, autoUnlock: nextAuto }));
      } else if (res.error === "canceled") {
        setUnlockError(t("app.devices.unlockAuthCanceled"));
      } else {
        setUnlockError(res.message || t("app.devices.unlockAuthFailed"));
      }
    } catch (err) {
      setUnlockError(err instanceof Error && err.message ? err.message : t("app.devices.unlockAuthFailed"));
    } finally {
      setUnlockBusy(false);
    }
  };

  const isDirty =
    alias !== (initial?.alias ?? "") ||
    addr !== (initial?.addr ?? "") ||
    fingerprint !== (initial?.fingerprint ?? "") ||
    mac !== (initial?.mac ?? "") ||
    note !== (initial?.note ?? "") ||
    savedPassword !== undefined;

  const handleDismiss = () => {
    if (isDirty) {
      setConfirmDiscard(true);
      return;
    }
    props.onClose();
  };

  const applyRichInput = (raw: string): boolean => {
    if (!isRichConnectSnippet(raw)) return false;
    const parsed = parseConnectLink(raw);
    if (!parsed) return false;
    const normParsed = normalizeHostAddr(parsed.addr, DEFAULT_DIRECT_PORT) ?? parsed.addr;
    linkSourceAddrRef.current = normParsed;
    setAddr(parsed.addr);
    setAltAddrs(parsed.altAddrs);
    if (parsed.fingerprint) setFingerprint(parsed.fingerprint);
    const linkName = extractLinkName(raw);
    if (!alias.trim() && linkName) setAlias(linkName);
    setSavedPassword(parsed.password);
    setConfirmDiscard(false);
    setErrors((prev) => ({
      ...prev,
      addr: undefined,
      ...(parsed.fingerprint ? { fp: undefined } : {}),
    }));
    props.onToast(t("app.devices.linkParsed"));
    return true;
  };

  const onAddrChange = (raw: string) => {
    setConfirmDiscard(false);
    if (applyRichInput(raw)) return;
    const nextNorm = normalizeHostAddr(raw, DEFAULT_DIRECT_PORT);
    const linkNorm = linkSourceAddrRef.current;
    if (linkNorm !== null && nextNorm !== linkNorm) {
      setAltAddrs(undefined);
      setSavedPassword(undefined);
    }
    setAddr(raw);
  };

  const onAddrPaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    const pasted = e.clipboardData?.getData("text") ?? "";
    if (applyRichInput(pasted)) {
      e.preventDefault();
    }
  };

  const submit = async () => {
    if (savingRef.current) return;
    const parsedLink = isRichConnectSnippet(addr) ? parseConnectLink(addr) : null;
    const rawAddr = parsedLink?.addr ?? addr;
    const normAddr = normalizeHostAddr(rawAddr, DEFAULT_DIRECT_PORT);
    const cleanFp = (fingerprint.trim() || parsedLink?.fingerprint || "").toLowerCase();
    const trimmedMac = mac.trim();
    const normalizedMac = trimmedMac ? normalizeMacAddr(trimmedMac) : undefined;
    const effectiveAlts = parsedLink?.altAddrs ?? altAddrs;
    const effectivePw = savedPassword ?? parsedLink?.password;
    const next = {
      alias: alias.trim() ? undefined : t("app.devices.err.alias"),
      addr: normAddr ? undefined : t("app.err.invalidAddr"),
      fp: !cleanFp || isValidFingerprint(cleanFp) ? undefined : t("app.err.invalidFingerprint"),
      mac: !trimmedMac || normalizedMac ? undefined : t("app.err.invalidMac"),
    };
    setErrors(next);
    if (next.alias || next.addr || next.fp || next.mac || !normAddr) return;
    savingRef.current = true;
    setSaving(true);
    try {
      await props.onSave(
        {
          id: props.dialog.mode === "edit" ? props.dialog.entry.id : randomId(8),
          addr: normAddr,
          ...(effectiveAlts && effectiveAlts.length > 0 ? { altAddrs: effectiveAlts } : {}),
          ...(cleanFp ? { fingerprint: cleanFp } : {}),
          ...(normalizedMac ? { mac: normalizedMac } : {}),
          alias: alias.trim(),
          ...(initial?.platform ? { platform: initial.platform } : {}),
          ...(note.trim() ? { note: note.trim() } : {}),
        },
        effectivePw,
      );
    } catch (err) {
      props.onToast(err instanceof Error && err.message ? err.message : t("app.err.unknown"));
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };

  return (
    <Dialog
      title={props.dialog.mode === "edit" ? t("app.devices.editTitle") : t("app.devices.addTitle")}
      onClose={handleDismiss}
    >
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <Field label={t("app.devices.alias")} error={errors.alias}>
          {(id) => (
            <input
              id={id}
              className="iwr-input"
              autoFocus
              value={alias}
              onChange={(e) => {
                setConfirmDiscard(false);
                setAlias(e.target.value);
              }}
            />
          )}
        </Field>
        <Field label={t("app.devices.addr")} error={errors.addr}>
          {(id) => (
            <input
              id={id}
              className="iwr-input iwr-input--code iwr-tabular"
              inputMode="url"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              placeholder={t("app.devices.addrPlaceholder")}
              value={addr}
              onPaste={onAddrPaste}
              onChange={(e) => onAddrChange(e.target.value)}
            />
          )}
        </Field>
        <Field label={t("app.devices.fingerprint")} error={errors.fp}>
          {(id) => (
            <input
              id={id}
              className="iwr-input iwr-mono"
              spellCheck={false}
              placeholder={t("app.devices.fingerprintPlaceholder")}
              value={fingerprint}
              onChange={(e) => {
                setConfirmDiscard(false);
                setFingerprint(e.target.value);
              }}
            />
          )}
        </Field>
        <Field label={t("app.devices.mac")} error={errors.mac}>
          {(id) => (
            <input
              id={id}
              className="iwr-input iwr-mono iwr-tabular"
              autoCapitalize="characters"
              autoCorrect="off"
              spellCheck={false}
              placeholder={t("app.devices.macPlaceholder")}
              value={mac}
              onChange={(e) => {
                setConfirmDiscard(false);
                setMac(e.target.value);
              }}
            />
          )}
        </Field>
        <Field label={t("app.devices.note")}>
          {(id) => (
            <input
              id={id}
              className="iwr-input"
              value={note}
              onChange={(e) => {
                setConfirmDiscard(false);
                setNote(e.target.value);
              }}
            />
          )}
        </Field>
        {savedPassword ? <p className="iwr-dialog__hint">{t("app.devices.linkPasswordSaved")}</p> : null}
        {unlockMeta.hasSaved && cleanFpForUnlock ? (
          <div className="iwr-dialog__unlock" data-testid="device-unlock-cred-row">
            <div className="iwr-dialog__unlock-head">
              <span className="iwr-tag iwr-tag--ok">{t("app.devices.unlockSaved")}</span>
              <button
                type="button"
                className="iwr-btn iwr-btn--link iwr-btn--danger iwr-dialog__unlock-clear"
                disabled={unlockBusy}
                onClick={() => void handleClearUnlock()}
              >
                {t("app.devices.unlockClear")}
              </button>
            </div>
            <div className="iwr-dialog__unlock-auto">
              <span className="iwr-setting__label">{t("app.devices.unlockAuto")}</span>
              <button
                type="button"
                role="switch"
                aria-checked={unlockMeta.autoUnlock}
                aria-label={t("app.devices.unlockAuto")}
                disabled={unlockBusy}
                className="iwr-dialog__unlock-switch"
                onClick={() => void handleToggleUnlockAuto()}
              >
                <span className="iwr-dialog__unlock-switch-track" aria-hidden="true">
                  <span className="iwr-dialog__unlock-switch-thumb" />
                </span>
              </button>
            </div>
            {unlockError ? (
              <div className="iwr-field__error" role="alert">
                {unlockError}
              </div>
            ) : null}
          </div>
        ) : null}
        {confirmDiscard && isDirty ? (
          <div className="iwr-dialog__confirm" role="alert">
            <span>{t("app.devices.discardPrompt")}</span>
            <div className="iwr-dialog__confirm-actions">
              <button type="button" className="iwr-btn iwr-btn--small" onClick={() => setConfirmDiscard(false)}>
                {t("app.devices.keepEditing")}
              </button>
              <button type="button" className="iwr-btn iwr-btn--small iwr-btn--danger" onClick={props.onClose}>
                {t("app.devices.discardChanges")}
              </button>
            </div>
          </div>
        ) : null}
        <div className="iwr-dialog__actions">
          <button type="button" className="iwr-btn" onClick={handleDismiss}>
            {t("common.cancel")}
          </button>
          <button type="submit" className="iwr-btn iwr-btn--primary" disabled={saving}>
            {t("common.save")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
