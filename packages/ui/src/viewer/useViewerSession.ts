/**
 * Session lifecycle for one viewer: takes ViewerParams once, creates/starts DirectControllerPeer
 * with manualVideoAck=true, mirrors its events into React state, and supports direct reconnect.
 */
import { useCallback, useEffect, useReducer, useRef } from "react";
import {
  CloseReasons,
  DEFAULT_DIRECT_PORT,
  deviceAddresses,
  isDesktopScreenMode,
  normalizeHostAddr,
  randomId,
  type ActiveHostSession,
  type AddressBookEntry,
  type AuthFailReason,
  type AuthRequiredInfo,
  type ClipboardImagePayload,
  type ConnectionStats,
  type DisplayInfo,
  type HostInfo,
  type IControllerPeer,
  type PeerState,
  type PlatformAdapter,
  type RemoteCursorShape,
  type ScreenLockStatePayload,
  type Settings,
  type TextInputFocusState,
  type TransferInfo,
  type ViewerParams,
} from "@iwr/protocol";
import { useAdapter, usePeerFactory } from "../shared/context";
import { findMatchingBookEntry } from "../shared/deviceIdentity";
import { getInboundDesktopControllerFingerprints } from "../app/loopGuard";
import {
  createReconnectController,
  isReconnectableCloseReason,
  type ReconnectController,
} from "./reconnectPolicy";
import {
  buildControllerPeerOptions,
  subscribeSessionLifecycle,
  type ResumeTokenRecord,
} from "./sessionLifecycle";
import { measureStageViewport } from "./virtualDisplay";

export interface NoticeAction {
  label: string;
  onClick(): void;
}

export interface Notice {
  id: number;
  level: "info" | "warn" | "error";
  code?: string;
  text: string;
  action?: NoticeAction;
}

export interface SessionState {
  loading: boolean;
  attempt: number;
  params: ViewerParams | null;
  settings: Settings | null;
  addressBook: readonly AddressBookEntry[];
  peer: IControllerPeer | null;
  peerState: PeerState;
  auth: AuthRequiredInfo | null;
  authFail: AuthFailReason | null;
  closedReason: string | null;
  reconnectError: string | null;
  secureDesktopNotice: string | null;
  screenLockState: ScreenLockStatePayload | null;
  macPermissionNotice: { code: string; text: string } | null;
  hostInfo: HostInfo | null;
  displays: DisplayInfo[];
  activeDisplayId: string | null;
  privacyCurtain: boolean;
  cursorShape: RemoteCursorShape;
  stats: ConnectionStats | null;
  transfers: TransferInfo[];
  notices: Notice[];
}

type Action =
  | { type: "loaded"; params: ViewerParams | null; settings: Settings | null; addressBook: readonly AddressBookEntry[] }
  | { type: "settings"; settings: Settings }
  | { type: "address-book"; addressBook: readonly AddressBookEntry[] }
  | { type: "retry"; params: ViewerParams }
  | { type: "peer"; peer: IControllerPeer }
  | { type: "reconnected"; peer: IControllerPeer }
  | { type: "state"; state: PeerState }
  | { type: "auth-required"; info: AuthRequiredInfo }
  | { type: "auth-answered" }
  | { type: "auth-failed"; reason: AuthFailReason }
  | { type: "closed"; reason: string }
  | { type: "reconnect-error"; error: string }
  | { type: "secure-desktop"; text: string | null }
  | { type: "screen-lock"; state: ScreenLockStatePayload | null }
  | { type: "mac-perm"; notice: { code: string; text: string } | null }
  | { type: "host-info"; info: HostInfo }
  | { type: "displays"; displays: DisplayInfo[]; active: string }
  | { type: "privacy-state"; enabled: boolean }
  | { type: "cursor"; shape: RemoteCursorShape }
  | { type: "stats"; stats: ConnectionStats }
  | { type: "transfer"; t: TransferInfo }
  | { type: "notice"; notice: Omit<Notice, "id"> }
  | { type: "dismiss"; id: number };

const MAX_ACTIVE_NOTICES = 2;
const NOTICE_DEDUPE_COOLDOWN_MS = 2_000;
let noticeSeq = 0;

function isAttemptInHandshakeOrAuth(peer: IControllerPeer | null | undefined): boolean {
  if (!peer || peer.state === "closed") return false;
  if (peer.state === "connected") return true;
  if (typeof peer.isHandshakeInFlight === "boolean") {
    return peer.isHandshakeInFlight;
  }
  return peer.state === "authenticating" || peer.state === "awaiting-approval";
}

const initial: SessionState = {
  loading: true,
  attempt: 0,
  params: null,
  settings: null,
  addressBook: [],
  peer: null,
  peerState: "new",
  auth: null,
  authFail: null,
  closedReason: null,
  reconnectError: null,
  secureDesktopNotice: null,
  screenLockState: null,
  macPermissionNotice: null,
  hostInfo: null,
  displays: [],
  activeDisplayId: null,
  privacyCurtain: false,
  cursorShape: "default",
  stats: null,
  transfers: [],
  notices: [],
};

async function clearSavedPasswordsForTarget(
  adapter: PlatformAdapter,
  params: ViewerParams,
  connectedAddr: string | null,
  hostFp?: string | null,
): Promise<void> {
  const keys = new Set<string>();
  const addrSet = new Set<string>();
  const fpSet = new Set<string>();

  const addAddr = (a?: string | null) => {
    if (!a) return;
    const trimmed = a.trim();
    if (!trimmed) return;
    keys.add(trimmed);
    addrSet.add(trimmed);
    const norm = normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT);
    if (norm) {
      keys.add(norm);
      addrSet.add(norm);
    }
  };

  const addFp = (fp?: string | null) => {
    if (!fp) return;
    const clean = fp.trim().toLowerCase();
    if (!clean) return;
    keys.add(clean);
    fpSet.add(clean);
  };

  addAddr(params.addr);
  addAddr(connectedAddr);
  for (const alt of params.altAddrs ?? []) addAddr(alt);
  addFp(params.expectedFingerprint);
  addFp(hostFp);

  try {
    const book = await adapter.listAddressBook();
    for (const entry of book) {
      const entryFp = entry.fingerprint?.trim().toLowerCase();
      const entryAddrs = [entry.addr, ...(entry.altAddrs ?? [])]
        .map((a) => normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a.trim())
        .filter(Boolean);
      const matchesAddr = entryAddrs.some((a) => addrSet.has(a));
      const matchesFp = Boolean(entryFp && fpSet.has(entryFp));
      if (matchesAddr || matchesFp) {
        addAddr(entry.addr);
        for (const alt of entry.altAddrs ?? []) addAddr(alt);
        addFp(entry.fingerprint);
      }
    }
  } catch {
    // Ignore address book read errors
  }

  for (const key of keys) {
    await adapter.setSavedPassword(key, null).catch(() => {});
  }
}

function reducer(s: SessionState, a: Action): SessionState {
  switch (a.type) {
    case "loaded":
      return { ...initial, loading: false, params: a.params, settings: a.settings, addressBook: a.addressBook };
    case "settings":
      return { ...s, settings: a.settings };
    case "address-book":
      return { ...s, addressBook: a.addressBook };
    case "retry":
      return {
        ...s,
        attempt: s.attempt + 1,
        params: a.params,
        auth: null,
        authFail: null,
        closedReason: null,
        reconnectError: null,
        secureDesktopNotice: null,
        screenLockState: null,
        macPermissionNotice: null,
      };
    case "peer":
      return {
        ...initial,
        loading: false,
        attempt: s.attempt,
        params: s.params,
        settings: s.settings,
        addressBook: s.addressBook,
        notices: s.notices,
        peer: a.peer,
        peerState: a.peer.state,
      };
    case "reconnected":
      return {
        ...s,
        peer: a.peer,
        peerState: "connected",
        auth: null,
        authFail: null,
        closedReason: null,
        reconnectError: null,
        secureDesktopNotice: null,
      };
    case "state":
      return { ...s, peerState: a.state, auth: a.state === "connected" || a.state === "closed" ? null : s.auth };
    case "auth-required":
      return { ...s, auth: a.info };
    case "auth-answered":
      return { ...s, auth: null };
    case "auth-failed":
      return { ...s, authFail: a.reason, auth: null };
    case "closed":
      return {
        ...s,
        closedReason: a.reason,
        peerState: "closed",
        auth: null,
        secureDesktopNotice: null,
        screenLockState: null,
        macPermissionNotice: null,
      };
    case "reconnect-error":
      return { ...s, reconnectError: a.error };
    case "secure-desktop":
      return s.secureDesktopNotice === a.text ? s : { ...s, secureDesktopNotice: a.text };
    case "screen-lock":
      return { ...s, screenLockState: a.state };
    case "mac-perm":
      return { ...s, macPermissionNotice: a.notice };
    case "host-info":
      return {
        ...s,
        hostInfo: a.info,
        displays: a.info.displays,
        activeDisplayId: a.info.activeDisplayId,
        privacyCurtain: Boolean(a.info.privacyCurtain),
      };
    case "displays":
      return { ...s, displays: a.displays, activeDisplayId: a.active };
    case "privacy-state":
      return { ...s, privacyCurtain: a.enabled };
    case "cursor":
      return s.cursorShape === a.shape ? s : { ...s, cursorShape: a.shape };
    case "stats":
      return { ...s, stats: a.stats };
    case "transfer": {
      const i = s.transfers.findIndex((t) => t.id === a.t.id);
      const transfers = i < 0 ? [...s.transfers, a.t] : s.transfers.map((t, j) => (j === i ? a.t : t));
      return { ...s, transfers };
    }
    case "notice": {
      if (a.notice.code) {
        const codeIdx = s.notices.findIndex((n) => n.code === a.notice.code);
        if (codeIdx >= 0) {
          const updated: Notice = { ...a.notice, id: ++noticeSeq };
          return {
            ...s,
            notices: s.notices.map((n, idx) => (idx === codeIdx ? updated : n)),
          };
        }
      }
      const existingIdx = s.notices.findIndex((n) => n.text === a.notice.text);
      if (existingIdx >= 0) {
        const existing = s.notices[existingIdx]!;
        const updated: Notice = { ...a.notice, id: existing.id };
        const merged = [...s.notices.slice(0, existingIdx), ...s.notices.slice(existingIdx + 1), updated];
        return { ...s, notices: merged.slice(-MAX_ACTIVE_NOTICES) };
      }
      return {
        ...s,
        notices: [...s.notices, { ...a.notice, id: ++noticeSeq }].slice(-MAX_ACTIVE_NOTICES),
      };
    }
    case "dismiss":
      return { ...s, notices: s.notices.filter((n) => n.id !== a.id) };
  }
}

export interface ViewerSession extends SessionState {
  submitPassword(pw: string, remember?: boolean): void;
  requestApproval(): void;
  reconnect(): Promise<void>;
  retry(): Promise<void>;
  /** User leaves: release remote input, close the peer and the viewer. */
  hangup(): void;
  /** Close the peer cleanly without triggering adapter.closeViewer() navigation. */
  hangupSilently(): void;
  closeViewer(): void;
  notify(level: Notice["level"], text: string, action?: NoticeAction, code?: string): void;
  dismiss(id: number): void;
  dismissMacPermissionNotice(): void;
  /** Subscribe to the peer's clipboard event (latest callback wins). */
  onRemoteClipboard(cb: ((text: string) => void) | null): void;
  /** Subscribe to the peer's clipboardImage event (latest callback wins). */
  onRemoteClipboardImage(cb: ((image: ClipboardImagePayload) => void) | null): void;
  /** Subscribe to the peer's text-input-focus event (latest callback wins). */
  onTextInputFocus(cb: ((state: TextInputFocusState) => void) | null): void;
}

export function useViewerSession(sessionId: string): ViewerSession {
  const adapter = useAdapter();
  const factory = usePeerFactory();
  const [state, dispatch] = useReducer(reducer, initial);
  const takeRef = useRef<{
    sessionId: string;
    promise: Promise<[ViewerParams | null, Settings | null, AddressBookEntry[], ActiveHostSession[]]>;
  } | null>(null);
  // The live peer survives StrictMode's simulated unmount/remount; really closed one tick after unmount.
  const liveRef = useRef<{ params: ViewerParams; peer: IControllerPeer } | null>(null);
  const activePeerRef = useRef<IControllerPeer | null>(null);
  const activeAttemptCleanupRef = useRef<(() => void) | null>(null);
  const reconnectCtrlRef = useRef<ReconnectController | null>(null);
  const resumeTokenRef = useRef<ResumeTokenRecord | null>(null);
  const verifiedFpRef = useRef<string | null>(null);
  const inboundDesktopControllersRef = useRef<Set<string>>(new Set());
  const lastLifecycleResumeAtRef = useRef<number>(0);
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const passwordRef = useRef<string | undefined>(undefined);
  const rememberPasswordRef = useRef<boolean>(false);
  const pendingPassword = useRef<string | undefined>(undefined);
  const pendingRememberRef = useRef<{ pw: string; remember: boolean } | null>(null);
  const pendingRememberFpRef = useRef<string | null>(null);
  const pendingClearWithFpRef = useRef(false);
  const savedPwQueueRef = useRef<Promise<void>>(Promise.resolve());
  const secureDesktopActiveRef = useRef(false);
  const secureDesktopNoticeRef = useRef<string | null>(null);
  secureDesktopNoticeRef.current = state.secureDesktopNotice;
  const leavingRef = useRef(false);
  const recentNoticeMapRef = useRef<Map<string, number>>(new Map());
  const noticesRef = useRef<Notice[]>(state.notices);
  noticesRef.current = state.notices;
  const clipboardCb = useRef<((text: string) => void) | null>(null);
  const clipboardImageCb = useRef<((image: ClipboardImagePayload) => void) | null>(null);
  const textInputFocusCb = useRef<((state: TextInputFocusState) => void) | null>(null);
  const settingsRef = useRef<Settings | null>(null);
  settingsRef.current = state.settings;
  const addressBookRef = useRef<readonly AddressBookEntry[]>(state.addressBook);
  addressBookRef.current = state.addressBook;

  useEffect(() => {
    let alive = true;
    if (takeRef.current?.sessionId !== sessionId) {
      leavingRef.current = false;
      pendingPassword.current = undefined;
      pendingRememberRef.current = null;
      pendingRememberFpRef.current = null;
      pendingClearWithFpRef.current = false;
      secureDesktopActiveRef.current = false;
      resumeTokenRef.current = null;
      verifiedFpRef.current = null;
      recentNoticeMapRef.current.clear();
      takeRef.current = {
        sessionId,
        promise: Promise.all([
          adapter.takeViewerParams(sessionId).catch(() => null),
          adapter.getSettings().catch(() => null),
          adapter.listAddressBook().catch(() => [] as AddressBookEntry[]),
          adapter.host ? adapter.host.listSessions().catch(() => [] as ActiveHostSession[]) : Promise.resolve([] as ActiveHostSession[]),
        ]),
      };
    }
    let sessionsPushed = false;
    const offSessions = adapter.host?.onSessions((sessions) => {
      sessionsPushed = true;
      inboundDesktopControllersRef.current = getInboundDesktopControllerFingerprints(sessions);
    });
    void takeRef.current.promise.then(([params, settings, addressBook, hostSessions]) => {
      if (!alive) return;
      if (!sessionsPushed) {
        inboundDesktopControllersRef.current = getInboundDesktopControllerFingerprints(hostSessions);
      }
      passwordRef.current = params?.password;
      rememberPasswordRef.current = Boolean(params?.rememberPassword);
      if (!params && liveRef.current) {
        resumeTokenRef.current = null;
        verifiedFpRef.current = null;
        liveRef.current.peer.close("user_hangup");
        liveRef.current = null;
      }
      dispatch({ type: "loaded", params, settings, addressBook });
    });
    const offSettings = adapter.onSettings((settings) => dispatch({ type: "settings", settings }));
    const offBook = adapter.onAddressBook?.((addressBook) => dispatch({ type: "address-book", addressBook }));
    return () => {
      alive = false;
      offSettings();
      offBook?.();
      offSessions?.();
    };
  }, [adapter, sessionId]);

  const ready = !state.loading;
  const params = state.params;

  useEffect(() => {
    if (!ready || !params) return;
    if (closeTimer.current) {
      clearTimeout(closeTimer.current);
      closeTimer.current = null;
    }
    let peer = liveRef.current?.params === params ? liveRef.current.peer : null;
    const fresh = !peer;
    if (!peer) {
      if (activePeerRef.current && activePeerRef.current !== liveRef.current?.peer) {
        activePeerRef.current.close("user_hangup");
      }
      liveRef.current?.peer.close("user_hangup");
      const pinnedFp = verifiedFpRef.current ?? params.expectedFingerprint;
      const isNativeMobileApp =
        adapter.kind === "mobile" && adapter.platform !== "web" && !adapter.isBrowser;
      const initialViewport =
        params.mode === "control" || params.mode === "view"
          ? measureStageViewport(null, { isMobileApp: isNativeMobileApp })
          : undefined;
      peer = factory(
        buildControllerPeerOptions({
          sessionId: params.sessionId,
          params,
          adapter,
          settings: settingsRef.current,
          password: params.password,
          pinnedFingerprint: pinnedFp,
          resumeToken: resumeTokenRef.current,
          initialViewport,
          isInboundDesktopController: (fp) =>
            inboundDesktopControllersRef.current.has(fp.trim().toLowerCase()),
        }),
      );
      liveRef.current = { params, peer };
      pendingRememberRef.current =
        params.rememberPassword && params.password ? { remember: true, pw: params.password } : null;
      secureDesktopActiveRef.current = false;
      dispatch({ type: "peer", peer });
    }
    if (activePeerRef.current && activePeerRef.current !== liveRef.current?.peer && activePeerRef.current !== peer) {
      activePeerRef.current.close("user_hangup");
    }
    activePeerRef.current = peer;

    const recordRecent = (p: IControllerPeer, info?: HostInfo | null) => {
      const h = info ?? p.hostInfo;
      const fp = h?.fingerprint || params.expectedFingerprint;
      const addr = p.connectedAddr ?? params.addr;
      const altAddrs = deviceAddresses({ addr }, params).slice(1);
      const matchedBook = findMatchingBookEntry(addressBookRef.current, { fingerprint: fp, addr, altAddrs });
      void adapter
        .addRecent({
          addr,
          ...(altAddrs.length ? { altAddrs } : {}),
          ...(fp ? { fingerprint: fp } : {}),
          ...(matchedBook?.mac ? { mac: matchedBook.mac } : {}),
          name: h?.name || matchedBook?.alias.trim() || params.targetName || params.addr,
          platform: h?.platform || params.targetPlatform || "windows",
          lastConnected: Date.now(),
        })
        .catch(() => {});
    };

    let disposed = false;
    const attachPeer = (p: IControllerPeer, isReconnectAttempt: boolean): (() => void) => {
      let recentAdded = false;
      let recentRecordedWithHostInfo = false;
      const clientId = adapter.getClientIdentity().id;

      const offs = [
        p.on("host-verified", (verifiedHost) => {
          if (disposed || activePeerRef.current !== p) return;
          const normFp = verifiedHost.fingerprint.trim().toLowerCase();
          if (normFp) {
            verifiedFpRef.current = normFp;
            if (isDesktopScreenMode(params.mode)) {
              void adapter
                .reportViewerTarget?.(params.sessionId, {
                  fingerprint: normFp,
                  mode: params.mode,
                })
                .catch(() => {});
            }
          }
        }),
        p.on("state", (st) => {
          if (disposed || activePeerRef.current !== p) return;
          if (isReconnectAttempt) {
            if (st === "awaiting-approval") {
              ctrl.pauseDeadline();
              dispatch({ type: "state", state: "awaiting-approval" });
            }
          } else {
            dispatch({ type: "state", state: st });
          }
          if (st === "connected") {
            ctrl.markConnected();
            if (isReconnectAttempt) {
              liveRef.current = { params, peer: p };
              dispatch({ type: "reconnected", peer: p });
            }
            if (pendingPassword.current !== undefined) passwordRef.current = pendingPassword.current;
            rememberPasswordRef.current = false;
            const pendingRem = pendingRememberRef.current;
            pendingRememberRef.current = null;
            const enqueueSavedPw = (op: () => Promise<void>) => {
              savedPwQueueRef.current = savedPwQueueRef.current.then(op, op).catch(() => {});
            };
            if (pendingRem) {
              if (pendingRem.remember && pendingRem.pw) {
                const pwToSave = pendingRem.pw;
                pendingClearWithFpRef.current = false;
                const saveFp = p.hostInfo?.fingerprint || params.expectedFingerprint;
                if (!saveFp) {
                  pendingRememberFpRef.current = pwToSave;
                }
                enqueueSavedPw(async () => {
                  await adapter.setSavedPassword(params.addr, pwToSave);
                  if (p.connectedAddr && p.connectedAddr !== params.addr) {
                    await adapter.setSavedPassword(p.connectedAddr, pwToSave);
                  }
                  if (saveFp) {
                    await adapter.setSavedPassword(saveFp.toLowerCase(), pwToSave);
                  }
                });
              } else if (!pendingRem.remember) {
                pendingRememberFpRef.current = null;
                pendingClearWithFpRef.current = !p.hostInfo?.fingerprint;
                enqueueSavedPw(() =>
                  clearSavedPasswordsForTarget(adapter, params, p.connectedAddr, p.hostInfo?.fingerprint),
                );
              }
            }
            if (!recentAdded) {
              recentAdded = true;
              if (p.hostInfo) recentRecordedWithHostInfo = true;
              recordRecent(p);
            }
          }
        }),
        p.on("resume-token", (token, hostFingerprint) => {
          if (disposed || activePeerRef.current !== p) return;
          const normFp = hostFingerprint.trim().toLowerCase();
          if (normFp) verifiedFpRef.current = normFp;
          resumeTokenRef.current = {
            token,
            fingerprint: normFp,
            clientId,
            mode: params.mode,
          };
        }),
        p.on("resume-rejected", () => {
          if (disposed || activePeerRef.current !== p) return;
          resumeTokenRef.current = null;
        }),
        p.on("auth-required", (info) => {
          if (disposed || activePeerRef.current !== p) return;
          pendingRememberRef.current = null;
          pendingRememberFpRef.current = null;
          pendingClearWithFpRef.current = false;
          if (isReconnectAttempt) {
            ctrl.pauseDeadline();
          }
          dispatch({ type: "auth-required", info });
        }),
        p.on("auth-failed", (reason) => {
          if (disposed || activePeerRef.current !== p) return;
          pendingRememberRef.current = null;
          pendingRememberFpRef.current = null;
          pendingClearWithFpRef.current = false;
          resumeTokenRef.current = null;
          void adapter.reportViewerTarget?.(params.sessionId, null).catch(() => {});
          ctrl.cancel();
          dispatch({ type: "auth-failed", reason });
        }),
        p.on("closed", (reason) => {
          if (disposed || activePeerRef.current !== p) return;
          pendingRememberRef.current = null;
          pendingRememberFpRef.current = null;
          pendingClearWithFpRef.current = false;
          secureDesktopActiveRef.current = false;
          if (reason === CloseReasons.fingerprintMismatch) {
            resumeTokenRef.current = null;
            verifiedFpRef.current = null;
            void (async () => {
              await adapter.removeRecent(params.addr).catch(() => {});
              if (p.connectedAddr && p.connectedAddr !== params.addr) {
                await adapter.removeRecent(p.connectedAddr).catch(() => {});
              }
            })();
          } else if (
            reason === CloseReasons.userHangup ||
            reason === CloseReasons.rejected ||
            reason === CloseReasons.authFailed ||
            reason === CloseReasons.reciprocalControl ||
            reason === CloseReasons.selfConnection
          ) {
            resumeTokenRef.current = null;
          }
          if (leavingRef.current) {
            void adapter.reportViewerTarget?.(params.sessionId, null).catch(() => {});
            return;
          }
          const immediate =
            reason === "timeout" && Date.now() - lastLifecycleResumeAtRef.current < 2_000;
          const outcome = ctrl.handleDisconnect(reason, { immediate });
          if (outcome === "reconnecting") {
            secureDesktopNoticeRef.current = null;
            dispatch({ type: "secure-desktop", text: null });
            if (isReconnectAttempt) {
              dispatch({ type: "auth-answered" });
              dispatch({ type: "state", state: "reconnecting" });
            }
            return;
          }
          void adapter.reportViewerTarget?.(params.sessionId, null).catch(() => {});
          dispatch({ type: "closed", reason });
        }),
        p.on("host-info", (info) => {
          if (disposed || activePeerRef.current !== p) return;
          if (info.fingerprint) {
            verifiedFpRef.current = info.fingerprint.toLowerCase();
          }
          dispatch({ type: "host-info", info });
          if (pendingRememberFpRef.current && info.fingerprint) {
            const pwToSave = pendingRememberFpRef.current;
            const fpKey = info.fingerprint.toLowerCase();
            pendingRememberFpRef.current = null;
            savedPwQueueRef.current = savedPwQueueRef.current
              .then(() => adapter.setSavedPassword(fpKey, pwToSave))
              .catch(() => {});
          }
          if (pendingClearWithFpRef.current && info.fingerprint) {
            const fp = info.fingerprint;
            pendingClearWithFpRef.current = false;
            savedPwQueueRef.current = savedPwQueueRef.current
              .then(() => clearSavedPasswordsForTarget(adapter, params, p.connectedAddr, fp))
              .catch(() => {});
          }
          if (!recentRecordedWithHostInfo) {
            recentAdded = true;
            recentRecordedWithHostInfo = true;
            recordRecent(p, info);
          }
        }),
        p.on("frame", () => {
          if (disposed || activePeerRef.current !== p) return;
          if (secureDesktopActiveRef.current || secureDesktopNoticeRef.current !== null) {
            secureDesktopActiveRef.current = false;
            secureDesktopNoticeRef.current = null;
            dispatch({ type: "secure-desktop", text: null });
          }
        }),
        p.on("display-changed", (displays, active) => {
          if (disposed || activePeerRef.current !== p) return;
          dispatch({ type: "displays", displays, active });
        }),
        p.on("privacy-state", (enabled) => {
          if (disposed || activePeerRef.current !== p) return;
          dispatch({ type: "privacy-state", enabled });
        }),
        p.on("screen-lock-changed", (lockState) => {
          if (disposed || activePeerRef.current !== p) return;
          if (!lockState.locked && (secureDesktopActiveRef.current || secureDesktopNoticeRef.current !== null)) {
            secureDesktopActiveRef.current = false;
            secureDesktopNoticeRef.current = null;
            dispatch({ type: "secure-desktop", text: null });
          }
          dispatch({ type: "screen-lock", state: lockState });
        }),
        p.on("cursor", (shape) => {
          if (disposed || activePeerRef.current !== p) return;
          dispatch({ type: "cursor", shape });
        }),
        p.on("stats", (stats) => {
          if (disposed || activePeerRef.current !== p) return;
          dispatch({ type: "stats", stats });
        }),
        p.on("transfer", (t) => {
          if (disposed || activePeerRef.current !== p) return;
          dispatch({ type: "transfer", t });
        }),
        p.on("notice", (n) => {
          if (disposed || activePeerRef.current !== p) return;
          if (n.code === "secure_desktop_cleared") {
            secureDesktopActiveRef.current = false;
            secureDesktopNoticeRef.current = null;
            dispatch({ type: "secure-desktop", text: null });
            return;
          }
          if (n.code === "secure_desktop") {
            secureDesktopActiveRef.current = true;
            secureDesktopNoticeRef.current = n.text;
            dispatch({ type: "secure-desktop", text: n.text });
            return;
          }
          if (n.code === "macos_permission_screen" || n.code === "macos_permission_accessibility") {
            dispatch({ type: "mac-perm", notice: { code: n.code, text: n.text } });
            return;
          }
          const key = `${n.code ?? ""}::${n.text}`;
          const now = Date.now();
          const prevAt = recentNoticeMapRef.current.get(key);
          if (prevAt !== undefined && now - prevAt < NOTICE_DEDUPE_COOLDOWN_MS) {
            return;
          }
          recentNoticeMapRef.current.set(key, now);
          dispatch({ type: "notice", notice: { level: n.level, code: n.code, text: n.text } });
        }),
        p.on("clipboard", (text) => {
          if (disposed || activePeerRef.current !== p) return;
          clipboardCb.current?.(text);
        }),
        p.on("clipboardImage", (image) => {
          if (disposed || activePeerRef.current !== p) return;
          clipboardImageCb.current?.(image);
        }),
        p.on("text-input-focus", (focusState) => {
          if (disposed || activePeerRef.current !== p) return;
          textInputFocusCb.current?.(focusState);
        }),
      ];

      return () => {
        for (const off of offs) off();
      };
    };

    const ctrl = createReconnectController({
      onReconnecting: () => {
        if (disposed || leavingRef.current) return;
        dispatch({ type: "state", state: "reconnecting" });
      },
      onGiveUp: (reason) => {
        if (disposed || leavingRef.current) return;
        activeAttemptCleanupRef.current?.();
        activeAttemptCleanupRef.current = null;
        if (activePeerRef.current && activePeerRef.current !== liveRef.current?.peer) {
          activePeerRef.current.close("user_hangup");
        }
        activePeerRef.current = liveRef.current?.peer ?? null;
        dispatch({ type: "closed", reason });
      },
      onAttempt: () => {
        if (disposed || leavingRef.current) return;
        activeAttemptCleanupRef.current?.();
        activeAttemptCleanupRef.current = null;
        if (activePeerRef.current && activePeerRef.current !== liveRef.current?.peer) {
          activePeerRef.current.close("user_hangup");
        }
        const pinnedFp = verifiedFpRef.current ?? params.expectedFingerprint;
        const isNativeMobileApp =
          adapter.kind === "mobile" && adapter.platform !== "web" && !adapter.isBrowser;
        const initialViewport =
          params.mode === "control" || params.mode === "view"
            ? measureStageViewport(null, { isMobileApp: isNativeMobileApp })
            : undefined;
        const attemptPeer = factory(
          buildControllerPeerOptions({
            sessionId: randomId(16),
            params,
            adapter,
            settings: settingsRef.current,
            password: passwordRef.current,
            pinnedFingerprint: pinnedFp,
            resumeToken: resumeTokenRef.current,
            initialViewport,
            isInboundDesktopController: (fp) =>
              inboundDesktopControllersRef.current.has(fp.trim().toLowerCase()),
          }),
        );
        activePeerRef.current = attemptPeer;
        activeAttemptCleanupRef.current = attachPeer(attemptPeer, true);
        attemptPeer.start();
      },
    });
    reconnectCtrlRef.current = ctrl;

    const detachPrimary = attachPeer(peer, false);
    if (fresh) {
      peer.start();
    } else if (peer.state === "connected") {
      ctrl.markConnected();
    }

    return () => {
      disposed = true;
      ctrl.cancel();
      if (reconnectCtrlRef.current === ctrl) {
        reconnectCtrlRef.current = null;
      }
      detachPrimary();
      activeAttemptCleanupRef.current?.();
      activeAttemptCleanupRef.current = null;
      closeTimer.current = setTimeout(() => {
        closeTimer.current = null;
        void adapter.reportViewerTarget?.(params.sessionId, null).catch(() => {});
        if (activePeerRef.current && activePeerRef.current !== liveRef.current?.peer) {
          activePeerRef.current.close("user_hangup");
        }
        activePeerRef.current = null;
        liveRef.current?.peer.close("user_hangup");
        liveRef.current = null;
      }, 0);
    };
  }, [ready, params, adapter, factory]);

  const peer = state.peer;
  const closedReasonRef = useRef<string | null>(null);
  closedReasonRef.current = state.closedReason;
  const peerStateRef = useRef<PeerState>(state.peerState);
  peerStateRef.current = state.peerState;

  const submitPassword = useCallback(
    (pw: string, remember = false) => {
      passwordRef.current = pw;
      pendingPassword.current = pw;
      rememberPasswordRef.current = remember;
      pendingRememberRef.current = { pw, remember };
      pendingRememberFpRef.current = null;
      pendingClearWithFpRef.current = false;
      dispatch({ type: "auth-answered" });
      (activePeerRef.current ?? peer)?.submitPassword(pw);
    },
    [peer],
  );

  const requestApproval = useCallback(() => {
    rememberPasswordRef.current = false;
    pendingRememberRef.current = null;
    pendingRememberFpRef.current = null;
    pendingClearWithFpRef.current = false;
    dispatch({ type: "auth-answered" });
    (activePeerRef.current ?? peer)?.requestApproval();
  }, [peer]);

  const reconnect = useCallback(async () => {
    if (!params) return;
    try {
      leavingRef.current = false;
      reconnectCtrlRef.current?.cancel();
      pendingPassword.current = undefined;
      pendingRememberRef.current = null;
      pendingRememberFpRef.current = null;
      pendingClearWithFpRef.current = false;
      secureDesktopActiveRef.current = false;
      recentNoticeMapRef.current.clear();
      const pinnedFp = verifiedFpRef.current ?? params.expectedFingerprint;
      dispatch({
        type: "retry",
        params: {
          ...params,
          ...(pinnedFp ? { expectedFingerprint: pinnedFp } : {}),
          sessionId: randomId(16),
          password: passwordRef.current,
          rememberPassword: rememberPasswordRef.current || undefined,
        },
      });
    } catch (e) {
      dispatch({ type: "reconnect-error", error: e instanceof Error ? e.message : String(e) });
    }
  }, [params]);

  const retry = reconnect;

  useEffect(() => {
    if (!ready || !params) return;
    return subscribeSessionLifecycle(adapter, () => {
      if (leavingRef.current) return;
      lastLifecycleResumeAtRef.current = Date.now();
      const curPeer = activePeerRef.current ?? liveRef.current?.peer ?? null;
      if (
        peerStateRef.current === "connected" &&
        curPeer &&
        "probeAlive" in curPeer &&
        typeof curPeer.probeAlive === "function"
      ) {
        curPeer.probeAlive();
      }
      const ctrl = reconnectCtrlRef.current;
      if (ctrl) {
        const latestPeer = activePeerRef.current ?? liveRef.current?.peer ?? null;
        const canAbortInFlight = !isAttemptInHandshakeOrAuth(latestPeer);
        if (
          ctrl.triggerNow({
            forceAbortAttempt: canAbortInFlight,
            grantForegroundAttempt: true,
          })
        ) {
          return;
        }
        if (ctrl.phase === "attempting" || ctrl.phase === "waiting-backoff") {
          return;
        }
      }
      if (peerStateRef.current === "closed" && isReconnectableCloseReason(closedReasonRef.current)) {
        void reconnect();
      }
    });
  }, [ready, params, adapter, reconnect]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const handleTerminate = () => {
      leavingRef.current = true;
      reconnectCtrlRef.current?.cancel();
      resumeTokenRef.current = null;
      verifiedFpRef.current = null;
      passwordRef.current = undefined;
      const active = activePeerRef.current;
      const live = liveRef.current?.peer;
      activePeerRef.current = null;
      liveRef.current = null;
      if (active && active.state !== "closed") {
        active.close(CloseReasons.userHangup);
      }
      if (live && live !== active && live.state !== "closed") {
        live.close(CloseReasons.userHangup);
      }
    };
    const onPageHide = (e: Event) => {
      const persisted = (e as { readonly persisted?: boolean }).persisted === true;
      if (persisted || adapter.kind === "mobile") return;
      handleTerminate();
    };
    const onBeforeUnload = () => {
      if (adapter.kind === "mobile") return;
      handleTerminate();
    };
    window.addEventListener("iwr:app-will-terminate", handleTerminate);
    window.addEventListener("pagehide", onPageHide);
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => {
      window.removeEventListener("iwr:app-will-terminate", handleTerminate);
      window.removeEventListener("pagehide", onPageHide);
      window.removeEventListener("beforeunload", onBeforeUnload);
    };
  }, [adapter]);

  const closeViewer = useCallback(() => {
    leavingRef.current = true;
    reconnectCtrlRef.current?.cancel();
    resumeTokenRef.current = null;
    verifiedFpRef.current = null;
    void adapter.reportViewerTarget?.(sessionId, null).catch(() => {});
    adapter.closeViewer();
  }, [adapter, sessionId]);

  const hangupSilently = useCallback(() => {
    leavingRef.current = true;
    reconnectCtrlRef.current?.cancel();
    resumeTokenRef.current = null;
    verifiedFpRef.current = null;
    void adapter.reportViewerTarget?.(sessionId, null).catch(() => {});
    const targetPeer = activePeerRef.current ?? peer;
    if (targetPeer && targetPeer.state !== "closed") {
      targetPeer.sendInput({ t: "reset" });
      targetPeer.close("user_hangup");
    }
    if (peer && peer !== targetPeer && peer.state !== "closed") {
      peer.close("user_hangup");
    }
  }, [adapter, peer, sessionId]);

  const hangup = useCallback(() => {
    hangupSilently();
    adapter.closeViewer();
  }, [adapter, hangupSilently]);

  const notify = useCallback(
    (level: Notice["level"], text: string, action?: NoticeAction, code?: string) => {
      if (!action && !code) {
        const key = `::${text}`;
        const now = Date.now();
        const prevAt = recentNoticeMapRef.current.get(key);
        if (prevAt !== undefined && now - prevAt < NOTICE_DEDUPE_COOLDOWN_MS) {
          return;
        }
        recentNoticeMapRef.current.set(key, now);
      }
      dispatch({
        type: "notice",
        notice: {
          level,
          text,
          ...(action ? { action } : {}),
          ...(code ? { code } : {}),
        },
      });
    },
    [],
  );
  const dismiss = useCallback((id: number) => {
    const target = noticesRef.current.find((n) => n.id === id);
    if (target) {
      recentNoticeMapRef.current.delete(`${target.code ?? ""}::${target.text}`);
    }
    dispatch({ type: "dismiss", id });
  }, []);
  const dismissMacPermissionNotice = useCallback(
    () => dispatch({ type: "mac-perm", notice: null }),
    [],
  );
  const onRemoteClipboard = useCallback((cb: ((text: string) => void) | null) => {
    clipboardCb.current = cb;
  }, []);
  const onRemoteClipboardImage = useCallback((cb: ((image: ClipboardImagePayload) => void) | null) => {
    clipboardImageCb.current = cb;
  }, []);
  const onTextInputFocus = useCallback((cb: ((state: TextInputFocusState) => void) | null) => {
    textInputFocusCb.current = cb;
  }, []);

  return {
    ...state,
    submitPassword,
    requestApproval,
    reconnect,
    retry,
    hangup,
    hangupSilently,
    closeViewer,
    notify,
    dismiss,
    dismissMacPermissionNotice,
    onRemoteClipboard,
    onRemoteClipboardImage,
    onTextInputFocus,
  };
}
