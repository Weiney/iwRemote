import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  ArrowRight,
  Check,
  Copy,
  Eye,
  FolderOpen,
  Loader2,
  Lock,
  MonitorSmartphone,
  Moon,
  QrCode,
  RefreshCw,
  Search,
  Settings as SettingsIcon,
  Shield,
  Sun,
  X,
} from "lucide-react";
import {
  ULTRA_QUALITY,
  buildConnectLink,
  DEFAULT_DIRECT_PORT,
  isUltraQuality,
  normalizeHostAddr,
  parseConnectLink,
  type ActiveHostSession,
  type ConnectLinkData,
  type HostControl,
  type Platform,
  type PrivacyCurtainPolicy,
  type QualityPreset,
  type SessionMode,
  type VirtualDisplayPreset,
  type VirtualDisplayStatus,
} from "@iwr/protocol";
import { BlinkyMark, BlinkyScene, emitBlinkyReaction, useBlinkyReaction, type BlinkyMood } from "../../shared/BrandMascot";
import { useAdapter } from "../../shared/context";
import { findMatchingBookEntry } from "../../shared/deviceIdentity";
import { useT, type TFunction } from "../../shared/i18n";
import { OdometerCode, QrCodeSvg, SegmentedControl, type SegmentOption } from "../../shared/primitives";
import { PlatformIcon, Switch } from "../components";
import { formatDuration, formatPeerHost, isActiveConnectedSession, shortFingerprint } from "../format";
import {
  useAddressBook,
  useCopy,
  useHostListenStatus,
  useLanPeers,
  useLive,
  useNow,
  useRecents,
  useResolvedTheme,
  useSettings,
} from "../hooks";
import { sortHostAddrs } from "../pages/home/HostCard";
import { resolveSavedConnectionPassword } from "../savedPasswordAuth";
import { useConnect } from "../useConnect";
import { primeRemoteAudioContext } from "../../viewer/useRemoteAudio";

type TrayTab = "connect" | "devices" | "prefs";
type QuickQuality = Extract<QualityPreset, "smooth" | "balanced" | "hd"> | "ultra";

interface PeerRow {
  key: string;
  name: string;
  rawName?: string;
  addr: string;
  altAddrs?: string[];
  fingerprint?: string;
  platform: Platform;
  online: boolean;
  note?: string;
}

function isRichConnectSnippet(raw: string): boolean {
  const trimmed = raw.trim();
  return (
    /^(?:iwr|https?|wss?):\/\//i.test(trimmed) ||
    /^#\/?connect\?/i.test(trimmed) ||
    /[\r\n]/.test(trimmed) ||
    /(?:密码|口令|直连链接|中继|password|pwd=|fp=|relay=)/i.test(trimmed)
  );
}

function buildInviteText(
  t: TFunction,
  opts: { addr: string; altAddrs: string[]; fingerprint?: string; password?: string; link: string },
): string {
  const altLine = opts.altAddrs.length > 0 ? t("app.share.inviteAltLine", { alt: opts.altAddrs.join(",") }) : "";
  const fpLine = opts.fingerprint ? t("app.share.inviteFpLine", { fp: opts.fingerprint }) : "";
  const pwdLine = opts.password ? t("app.share.invitePwdLine", { pwd: opts.password }) : "";
  return t("app.share.inviteTemplate", {
    addr: opts.addr,
    altLine,
    fpLine,
    pwdLine,
    link: opts.link,
  });
}

function traySessionLabelKey(mode: SessionMode): string {
  switch (mode) {
    case "terminal":
      return "app.tray.terminal";
    case "file":
      return "app.tray.file";
    case "view":
      return "app.tray.viewing";
    case "control":
      return "app.tray.controlling";
    default: {
      const exhaustive: never = mode;
      return exhaustive;
    }
  }
}

function matchesQuery(query: string, fields: Array<string | undefined>): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const compact = q.replace(/\s+/g, "");
  return fields.some((f) => {
    if (!f) return false;
    const lower = f.toLowerCase();
    return lower.includes(q) || lower.replace(/\s+/g, "").includes(compact);
  });
}

/**
 * Magpie-style Tray Popover (#/tray, 396×508px):
 * Top brand/status/QR/prefs bar, spring 3-tab switcher, active session banner,
 * collapsible QR ticket drawer, 2-col hairline host split card, fused connect & nearby peers,
 * searchable device book, quick preferences, and pinned footer.
 */
export function TrayPopover() {
  const t = useT();
  const adapter = useAdapter();
  const host = adapter.host;
  const listenStatus = useHostListenStatus();
  const { settings, update } = useSettings();
  const { connect, busy, errorKey } = useConnect();
  const { peers: lanPeers, probing, probe } = useLanPeers();
  const [recents, reloadRecents] = useRecents();
  const [book, reloadBook] = useAddressBook();
  const [copied, copy] = useCopy();
  const copyWithReaction = useCallback(
    (key: string, text: string) => {
      copy(key, text);
      emitBlinkyReaction("happy");
    },
    [copy],
  );

  const [tab, setTab] = useState<TrayTab>("connect");
  const [qrOpen, setQrOpen] = useState(false);
  const [qrMounted, setQrMounted] = useState(false);
  const [refreshingPw, setRefreshingPw] = useState(false);
  const [query, setQuery] = useState("");
  const [showSeq, setShowSeq] = useState(0);
  const mountedRef = useRef(true);
  const refreshPwTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (refreshPwTimerRef.current !== null) clearTimeout(refreshPwTimerRef.current);
    };
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) {
        adapter.windowControls?.hideToTray?.();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [adapter]);

  useEffect(() => {
    if (qrOpen) {
      setQrMounted(true);
      return;
    }
    if (!qrMounted) return;
    const timer = setTimeout(() => setQrMounted(false), 240);
    return () => clearTimeout(timer);
  }, [qrOpen, qrMounted]);

  const [addrInput, setAddrInput] = useState("");
  const [altAddrsInput, setAltAddrsInput] = useState<string[] | undefined>(undefined);
  const [expectedFp, setExpectedFp] = useState<string | undefined>(undefined);
  const [pastedPassword, setPastedPassword] = useState<string | undefined>(undefined);
  const [useVirtualDisplay, setUseVirtualDisplay] = useState(false);
  const [virtualDisplay, setVirtualDisplay] = useState<VirtualDisplayPreset>("auto");
  const [viewOnly, setViewOnly] = useState(false);
  const [pastedMode, setPastedMode] = useState<SessionMode | undefined>(undefined);
  const [privacyOnConnect, setPrivacyOnConnect] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);
  const resolvingAuthRef = useRef(false);

  const autoStartId = useId();
  const allowIncomingId = useId();
  const privacyPrefId = useId();
  const themePrefId = useId();

  // Refresh address book & recents whenever the persistent hidden popover becomes visible, receives native tray:shown, or switches tabs
  useEffect(() => {
    const refresh = () => {
      if (document.visibilityState === "hidden") return;
      void reloadBook();
      void reloadRecents();
    };
    document.addEventListener("visibilitychange", refresh);

    const nativeBridge = (
      window as unknown as {
        __IWR_NATIVE__?: {
          onEvent?: (cb: (evt: { event: string; payload: unknown }) => void) => () => void;
        };
      }
    ).__IWR_NATIVE__;
    const offTrayShown = nativeBridge?.onEvent?.((evt) => {
      if (evt.event === "tray:shown") {
        void reloadBook();
        void reloadRecents();
      } else if (evt.event === "window:shown") {
        setShowSeq((s) => s + 1);
      }
    });

    return () => {
      document.removeEventListener("visibilitychange", refresh);
      offTrayShown?.();
    };
  }, [reloadBook, reloadRecents]);

  useEffect(() => {
    if (tab === "devices" || tab === "connect") {
      void reloadBook();
      void reloadRecents();
    }
  }, [tab, reloadBook, reloadRecents]);

  const loadPasswords = useCallback(() => host!.getPasswords(), [host]);
  const subPasswords = useCallback((cb: Parameters<HostControl["onPasswords"]>[0]) => host!.onPasswords(cb), [host]);
  const passwords = useLive(host ? loadPasswords : null, host ? subPasswords : null);

  const loadSessions = useCallback(async () => (host ? host.listSessions() : []), [host]);
  const subSessions = useCallback(
    (cb: (s: ActiveHostSession[]) => void) => (host ? host.onSessions(cb) : () => {}),
    [host],
  );
  const sessions = useLive(host ? loadSessions : null, host ? subSessions : null);

  const loadVdd = useCallback(() => host!.getVirtualDisplayState!(), [host]);
  const subVdd = useCallback((cb: (s: VirtualDisplayStatus) => void) => host!.onVirtualDisplayState!(cb), [host]);
  const hasVdd = Boolean(host?.getVirtualDisplayState && host?.onVirtualDisplayState);
  const vdState = useLive(hasVdd ? loadVdd : null, hasVdd ? subVdd : null);

  const activeSessions = useMemo(
    () => (sessions ?? []).filter(isActiveConnectedSession).sort((a, b) => a.startedAt - b.startedAt),
    [sessions],
  );
  const firstSession = activeSessions[0];
  const now = useNow(Boolean(firstSession));

  const port = listenStatus?.port ?? settings.listenPort;
  const fingerprint = listenStatus?.fingerprint ?? "";
  const sortedAddrs = useMemo(
    () => sortHostAddrs((listenStatus?.addrs ?? []).filter((a) => !/^wss?:\/\//i.test(a))),
    [listenStatus?.addrs],
  );
  const relayShareUrl = useMemo(
    () => listenStatus?.relayUrl ?? (listenStatus?.addrs ?? []).find((a) => /^wss?:\/\//i.test(a)),
    [listenStatus?.relayUrl, listenStatus?.addrs],
  );
  const effectiveAddrs = useMemo(
    () => (sortedAddrs.length > 0 ? sortedAddrs : [`127.0.0.1:${port}`]),
    [sortedAddrs, port],
  );
  const primaryAddr = effectiveAddrs[0] ?? `127.0.0.1:${port}`;
  const altAddrs = useMemo(() => effectiveAddrs.slice(1), [effectiveAddrs]);
  const hasPortError = Boolean(listenStatus?.error);
  const isReady = settings.allowIncoming && !hasPortError && (listenStatus?.listening ?? true);
  const tempPassword = passwords?.temp?.trim() ?? "";
  const canUseTempPassword = isReady && Boolean(tempPassword);

  const shareUrl = useMemo(() => {
    try {
      return buildConnectLink(
        {
          addr: primaryAddr,
          ...(altAddrs.length > 0 ? { altAddrs } : {}),
          ...(relayShareUrl ? { relay: relayShareUrl } : {}),
          ...(fingerprint ? { fingerprint } : {}),
          ...(canUseTempPassword ? { password: tempPassword } : {}),
          mode: "control",
          virtualDisplay: "auto",
        },
        "iwr",
      );
    } catch {
      return `iwr://connect?addr=${encodeURIComponent(primaryAddr)}`;
    }
  }, [primaryAddr, altAddrs, relayShareUrl, fingerprint, canUseTempPassword, tempPassword]);

  const inviteText = useMemo(
    () =>
      buildInviteText(t, {
        addr: primaryAddr,
        altAddrs,
        fingerprint: fingerprint || undefined,
        password: canUseTempPassword ? tempPassword : undefined,
        link: shareUrl,
      }),
    [t, primaryAddr, altAddrs, fingerprint, canUseTempPassword, tempPassword, shareUrl],
  );

  const tabOptions = useMemo<SegmentOption<TrayTab>[]>(
    () => [
      { value: "connect", label: t("app.tray.tab.connect") },
      { value: "devices", label: t("app.tray.tab.devices") },
      { value: "prefs", label: t("app.tray.tab.prefs") },
    ],
    [t],
  );

  const qualityOptions = useMemo<SegmentOption<QuickQuality>[]>(
    () => [
      { value: "smooth", label: t("app.quality.smooth") },
      { value: "balanced", label: t("app.quality.balanced") },
      { value: "hd", label: t("app.quality.hd") },
      { value: "ultra", label: t("app.quality.ultra") },
    ],
    [t],
  );

  const quickQualityValue: QuickQuality = isUltraQuality(settings.quality)
    ? "ultra"
    : settings.quality.preset === "smooth" ||
        settings.quality.preset === "balanced" ||
        settings.quality.preset === "hd"
      ? settings.quality.preset
      : "balanced";

  const isDark = useResolvedTheme(settings.theme) === "dark";

  const normalizedAddr = useMemo(() => normalizeHostAddr(addrInput, DEFAULT_DIRECT_PORT), [addrInput]);

  const applyConnectLink = useCallback((link: ConnectLinkData) => {
    setAddrInput(link.addr);
    const mergedAlts = [...(link.altAddrs ?? []), ...(link.relay ? [link.relay] : [])];
    setAltAddrsInput(mergedAlts.length > 0 ? mergedAlts : undefined);
    setExpectedFp(link.fingerprint);
    setPastedPassword(link.password);
    setPastedMode(link.mode);
    setViewOnly(link.mode === "view");
    setUseVirtualDisplay(link.virtualDisplay !== undefined);
    setVirtualDisplay(link.virtualDisplay ?? "auto");
    setPrivacyOnConnect(link.privacy ?? false);
  }, []);

  const onAddrChange = (raw: string) => {
    setAuthError(null);
    if (isRichConnectSnippet(raw)) {
      const parsed = parseConnectLink(raw);
      if (parsed) {
        applyConnectLink(parsed);
        return;
      }
    }
    setAltAddrsInput(undefined);
    setExpectedFp(undefined);
    setPastedPassword(undefined);
    setPastedMode(undefined);
    setPrivacyOnConnect(false);
    setAddrInput(raw);
  };

  const onAddrPaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    const pasted = e.clipboardData?.getData("text") ?? "";
    if (!isRichConnectSnippet(pasted)) return;
    const parsed = parseConnectLink(pasted);
    if (parsed) {
      e.preventDefault();
      applyConnectLink(parsed);
    }
  };

  const submitConnect = async () => {
    if (resolvingAuthRef.current) return;
    resolvingAuthRef.current = true;
    try {
      primeRemoteAudioContext();
      setAuthError(null);
      const parsedLink = isRichConnectSnippet(addrInput) ? parseConnectLink(addrInput) : null;
      const targetAddr = parsedLink?.addr ?? addrInput;
      const targetFp = parsedLink?.fingerprint ?? expectedFp;
      const norm = normalizeHostAddr(targetAddr, DEFAULT_DIRECT_PORT);
      let savedPw: string | undefined = pastedPassword ?? parsedLink?.password;
      let authSessionId: string | undefined;
      if (!savedPw) {
        const res = await resolveSavedConnectionPassword(
          adapter,
          settings,
          [norm, targetFp],
          t("app.connect.authReasonSavedPassword"),
        );
        if (res.status === "canceled") return;
        if (res.status === "error") {
          setAuthError(res.message || t("app.connect.authFailed"));
          return;
        }
        if (res.status === "ok") {
          savedPw = res.password;
          authSessionId = res.sessionId;
        }
      }

      const effectiveMode: SessionMode =
        parsedLink?.mode ?? pastedMode ?? (viewOnly ? "view" : "control");
      const allowVdd = effectiveMode !== "file" && effectiveMode !== "terminal";
      const targetAlts = parsedLink?.altAddrs ?? altAddrsInput;
      const matchedBook = findMatchingBookEntry(book, {
        fingerprint: targetFp,
        addr: norm ?? targetAddr,
        altAddrs: targetAlts,
      });
      const matchedAlias = matchedBook?.alias.trim();

      const ok = await connect({
        sessionId: authSessionId,
        addr: targetAddr,
        altAddrs: targetAlts,
        expectedFingerprint: targetFp,
        ...(matchedAlias ? { targetName: matchedAlias } : {}),
        ...(matchedBook?.platform ? { targetPlatform: matchedBook.platform } : {}),
        mode: effectiveMode,
        password: savedPw,
        ...(allowVdd && useVirtualDisplay ? { virtualDisplay } : {}),
        ...(privacyOnConnect ? { privacy: true } : {}),
      });
      await reloadRecents();
      if (ok) {
        adapter.windowControls?.hideToTray?.();
      }
    } finally {
      resolvingAuthRef.current = false;
    }
  };

  const connectPeer = async (peer: PeerRow, modeOverride?: SessionMode) => {
    if (resolvingAuthRef.current) return;
    resolvingAuthRef.current = true;
    try {
      primeRemoteAudioContext();
      setAuthError(null);
      const effectiveMode: SessionMode = modeOverride ?? (viewOnly ? "view" : "control");
      const allowVdd = effectiveMode !== "file" && effectiveMode !== "terminal";
      const res = await resolveSavedConnectionPassword(
        adapter,
        settings,
        [peer.addr, peer.fingerprint],
        t("app.connect.authReasonSavedPassword"),
      );
      if (res.status === "canceled") return;
      if (res.status === "error") {
        setAuthError(res.message || t("app.connect.authFailed"));
        return;
      }
      const saved = res.status === "ok" ? res.password : undefined;
      const authSessionId = res.status === "ok" ? res.sessionId : undefined;
      const ok = await connect({
        sessionId: authSessionId,
        addr: peer.addr,
        altAddrs: peer.altAddrs,
        expectedFingerprint: peer.fingerprint,
        targetName: peer.name,
        targetPlatform: peer.platform,
        mode: effectiveMode,
        password: saved,
        ...(allowVdd && useVirtualDisplay ? { virtualDisplay } : {}),
      });
      await reloadRecents();
      if (ok) {
        adapter.windowControls?.hideToTray?.();
      }
    } finally {
      resolvingAuthRef.current = false;
    }
  };

  const nearbyPeers = useMemo<PeerRow[]>(() => {
    const rows: PeerRow[] = [];
    const seenAddrs = new Set<string>();
    const seenFps = new Set<string>();

    for (const p of lanPeers) {
      const addr = p.addrs[0] ?? `127.0.0.1:${p.port}`;
      const peerAddrs = p.addrs.length > 0 ? p.addrs : [addr];
      const norm = normalizeHostAddr(addr, DEFAULT_DIRECT_PORT) ?? addr;
      const fp = p.fingerprint.toLowerCase();
      const matchedBook = findMatchingBookEntry(book, {
        addrs: peerAddrs,
        fingerprint: p.fingerprint,
      });
      for (const a of peerAddrs) {
        seenAddrs.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
      }
      if (fp) seenFps.add(fp);
      if (matchedBook) {
        seenAddrs.add(normalizeHostAddr(matchedBook.addr, DEFAULT_DIRECT_PORT) ?? matchedBook.addr);
        for (const a of matchedBook.altAddrs ?? []) {
          seenAddrs.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
        }
        if (matchedBook.fingerprint) seenFps.add(matchedBook.fingerprint.toLowerCase());
      }
      const mergedAlts: string[] = [];
      for (const a of [...peerAddrs.slice(1), ...(matchedBook?.altAddrs ?? [])]) {
        const n = normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a;
        if (n !== norm && !mergedAlts.includes(a)) mergedAlts.push(a);
      }
      rows.push({
        key: matchedBook ? `lan:${matchedBook.id}` : `lan:${fp || norm}`,
        name: matchedBook?.alias.trim() || p.name,
        rawName: p.name,
        addr,
        altAddrs: mergedAlts.length > 0 ? mergedAlts : undefined,
        fingerprint: p.fingerprint || matchedBook?.fingerprint,
        platform: p.platform,
        online: true,
        note: matchedBook?.note,
      });
    }

    for (const r of recents) {
      const norm = normalizeHostAddr(r.addr, DEFAULT_DIRECT_PORT) ?? r.addr;
      const fp = r.fingerprint?.toLowerCase();
      if (seenAddrs.has(norm) || (fp && seenFps.has(fp))) continue;
      const matchedBook = findMatchingBookEntry(book, {
        addr: r.addr,
        altAddrs: r.altAddrs,
        fingerprint: r.fingerprint,
      });
      seenAddrs.add(norm);
      if (fp) seenFps.add(fp);
      if (matchedBook) {
        seenAddrs.add(normalizeHostAddr(matchedBook.addr, DEFAULT_DIRECT_PORT) ?? matchedBook.addr);
        for (const a of matchedBook.altAddrs ?? []) {
          seenAddrs.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
        }
        if (matchedBook.fingerprint) seenFps.add(matchedBook.fingerprint.toLowerCase());
      }
      rows.push({
        key: `recent:${fp || norm}`,
        name: matchedBook?.alias.trim() || r.name,
        rawName: r.name,
        addr: r.addr,
        altAddrs: r.altAddrs,
        fingerprint: r.fingerprint || matchedBook?.fingerprint,
        platform: r.platform,
        online: false,
        note: matchedBook?.note,
      });
    }

    return rows.slice(0, 4);
  }, [lanPeers, book, recents]);

  const allDevices = useMemo<PeerRow[]>(() => {
    const rows: PeerRow[] = [];
    const seenAddrs = new Set<string>();
    const seenFps = new Set<string>();
    const seenBookIds = new Set<string>();

    for (const p of lanPeers) {
      const addr = p.addrs[0] ?? `127.0.0.1:${p.port}`;
      const peerAddrs = p.addrs.length > 0 ? p.addrs : [addr];
      const norm = normalizeHostAddr(addr, DEFAULT_DIRECT_PORT) ?? addr;
      const fp = p.fingerprint.toLowerCase();
      const matchedBook = findMatchingBookEntry(book, {
        addrs: peerAddrs,
        fingerprint: p.fingerprint,
      });

      for (const a of peerAddrs) {
        seenAddrs.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
      }
      if (fp) seenFps.add(fp);
      if (matchedBook) {
        seenBookIds.add(matchedBook.id);
        seenAddrs.add(normalizeHostAddr(matchedBook.addr, DEFAULT_DIRECT_PORT) ?? matchedBook.addr);
        for (const a of matchedBook.altAddrs ?? []) {
          seenAddrs.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
        }
        if (matchedBook.fingerprint) seenFps.add(matchedBook.fingerprint.toLowerCase());
      }

      const mergedAlts: string[] = [];
      for (const a of [...peerAddrs.slice(1), ...(matchedBook?.altAddrs ?? [])]) {
        const n = normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a;
        if (n !== norm && !mergedAlts.includes(a)) mergedAlts.push(a);
      }

      rows.push({
        key: matchedBook ? `lan:${matchedBook.id}` : `lan:${fp || norm}`,
        name: matchedBook?.alias.trim() || p.name,
        rawName: p.name,
        addr,
        altAddrs: mergedAlts.length > 0 ? mergedAlts : undefined,
        fingerprint: p.fingerprint || matchedBook?.fingerprint,
        platform: p.platform,
        online: true,
        note: matchedBook?.note,
      });
    }

    for (const b of book) {
      if (seenBookIds.has(b.id)) continue;
      const norm = normalizeHostAddr(b.addr, DEFAULT_DIRECT_PORT) ?? b.addr;
      const fp = b.fingerprint?.toLowerCase();
      if (seenAddrs.has(norm) || (fp && seenFps.has(fp))) continue;
      seenBookIds.add(b.id);
      seenAddrs.add(norm);
      for (const a of b.altAddrs ?? []) {
        seenAddrs.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
      }
      if (fp) seenFps.add(fp);
      rows.push({
        key: `book:${b.id}`,
        name: b.alias,
        addr: b.addr,
        altAddrs: b.altAddrs,
        fingerprint: b.fingerprint,
        platform: b.platform ?? "windows",
        online: false,
        note: b.note,
      });
    }

    for (const r of recents) {
      const norm = normalizeHostAddr(r.addr, DEFAULT_DIRECT_PORT) ?? r.addr;
      const fp = r.fingerprint?.toLowerCase();
      if (seenAddrs.has(norm) || (fp && seenFps.has(fp))) continue;
      const matchedBook = findMatchingBookEntry(book, {
        addr: r.addr,
        altAddrs: r.altAddrs,
        fingerprint: r.fingerprint,
      });
      seenAddrs.add(norm);
      if (fp) seenFps.add(fp);
      rows.push({
        key: `recent:${fp || norm}`,
        name: matchedBook?.alias.trim() || r.name,
        rawName: r.name,
        addr: r.addr,
        altAddrs: r.altAddrs,
        fingerprint: r.fingerprint || matchedBook?.fingerprint,
        platform: r.platform,
        online: false,
        note: matchedBook?.note,
      });
    }

    return rows;
  }, [lanPeers, book, recents]);

  const filteredDevices = useMemo(
    () =>
      allDevices.filter((d) =>
        matchesQuery(query, [
          d.name,
          d.rawName,
          d.addr,
          ...(d.altAddrs ?? []),
          d.fingerprint,
          d.fingerprint ? shortFingerprint(d.fingerprint) : undefined,
          d.note,
        ]),
      ),
    [allDevices, query],
  );

  const openMain = () => {
    if (adapter.windowControls?.openMainWindow) {
      adapter.windowControls.openMainWindow();
    } else {
      window.location.hash = "#/";
    }
  };

  const sessionHost = firstSession ? formatPeerHost(firstSession.remoteAddr, firstSession.controller.id) : "";
  const reactionMood = useBlinkyReaction();
  const baseMood: BlinkyMood = hasPortError
    ? "error"
    : !isReady
      ? "paused"
      : vdState?.privacyCurtain
        ? "privacy"
        : firstSession
          ? "active"
          : "ready";
  const effectiveMood: BlinkyMood = reactionMood ?? baseMood;
  const privacyPolicy: PrivacyCurtainPolicy =
    vdState?.privacyCurtainPolicy ??
    settings?.privacyCurtainPolicy ??
    (vdState?.privacyCurtainEnabled ? "always" : "off");
  const privacySupported = vdState?.privacyCurtainSupported !== false;
  const canSetPrivacy = Boolean(host?.setPrivacyCurtainPolicy || host?.setPrivacyCurtain);
  const privacyDisabled = !canSetPrivacy || !privacySupported;
  const applyPrivacyPolicy = (next: PrivacyCurtainPolicy) => {
    if (privacyDisabled) return;
    if (host?.setPrivacyCurtainPolicy) {
      void host.setPrivacyCurtainPolicy(next);
    } else {
      void host?.setPrivacyCurtain?.(next !== "off");
    }
  };
  const nextPrivacyPolicy: Record<PrivacyCurtainPolicy, PrivacyCurtainPolicy> = {
    off: "auto",
    auto: "always",
    always: "off",
  };
  const privacyTooltip = vdState?.privacyCurtain
    ? `${t("app.host.privacyOn")} · ${t(`app.privacy.hint.${privacyPolicy}`)}`
    : t(`app.privacy.hint.${privacyPolicy}`);

  return (
    <div className={showSeq % 2 === 1 ? "iwr-tray iwr-tray--enter-b" : "iwr-tray"} data-testid="tray-popover">
      <header className="iwr-tray__top">
        <div className="iwr-tray__brand">
          <BlinkyMark
            size={24}
            mood={effectiveMood}
            interactive
            trackPointer
            pokeLabel={t("app.brand.poke")}
          />
          <span className="iwr-tray__brand-name">{t("app.brand")}</span>
        </div>

        <div className="iwr-tray__top-actions">
          <button
            type="button"
            className={[
              "iwr-tray__status-btn",
              isReady ? "iwr-tray__status-btn--ready" : hasPortError ? "iwr-tray__status-btn--error" : "iwr-tray__status-btn--paused",
            ].join(" ")}
            aria-pressed={settings.allowIncoming}
            onClick={() => void update({ allowIncoming: !settings.allowIncoming })}
          >
            <span className="iwr-tray__status-dot" aria-hidden />
            <span className="iwr-tabular">
              {hasPortError
                ? t("app.host.portError")
                : settings.allowIncoming
                  ? t("app.tray.ready", { port })
                  : t("app.tray.paused")}
            </span>
          </button>

          <button
            type="button"
            className={qrOpen ? "iwr-tray__icon-btn iwr-tray__icon-btn--active" : "iwr-tray__icon-btn"}
            aria-label={t("app.tray.scanQr")}
            title={t("app.tray.scanQr")}
            aria-expanded={qrOpen}
            onClick={() => setQrOpen((v) => !v)}
          >
            <QrCode size={15} aria-hidden />
          </button>

          <button
            type="button"
            className={tab === "prefs" ? "iwr-tray__icon-btn iwr-tray__icon-btn--active" : "iwr-tray__icon-btn"}
            aria-label={t("app.tray.tab.prefs")}
            title={t("app.tray.tab.prefs")}
            aria-pressed={tab === "prefs"}
            onClick={() => setTab((cur) => (cur === "prefs" ? "connect" : "prefs"))}
          >
            <SettingsIcon size={15} aria-hidden />
          </button>
        </div>
      </header>

      <div className="iwr-tray__tabs">
        <SegmentedControl size="sm" value={tab} options={tabOptions} onChange={setTab} className="iwr-tray__segmented" />
      </div>

      <div className="iwr-tray__body">
        {firstSession ? (
          <div className="iwr-tray__session" role="status">
            <span className="iwr-tray__session-dot" aria-hidden />
            <div className="iwr-tray__session-meta">
              <div className="iwr-tray__session-title">
                <span>
                  {t(traySessionLabelKey(firstSession.mode), { name: firstSession.controller.name })}
                </span>
                {activeSessions.length > 1 ? (
                  <span className="iwr-tray__session-more iwr-tabular">+{activeSessions.length - 1}</span>
                ) : null}
              </div>
              <div className="iwr-tray__session-sub iwr-mono iwr-tabular">
                {sessionHost} · {formatDuration(now - firstSession.startedAt)}
              </div>
            </div>
            <button
              type="button"
              className="iwr-tray__session-disconnect"
              onClick={() => void host?.disconnectAll()}
            >
              {t("common.disconnect")}
            </button>
          </div>
        ) : null}

        <div
          className={qrOpen ? "iwr-tray__qr-drawer iwr-tray__qr-drawer--open" : "iwr-tray__qr-drawer"}
          aria-hidden={!qrOpen}
          onTransitionEnd={(e) => {
            if (e.target === e.currentTarget && e.propertyName === "grid-template-rows" && !qrOpen) {
              setQrMounted(false);
            }
          }}
        >
          <div className="iwr-tray__qr-drawer-inner">
            {qrMounted ? (
              <div className="iwr-tray__qr-card">
                <div className="iwr-tray__qr-box">
                  <QrCodeSvg value={shareUrl} size={92} data-testid="tray-qr-svg" ariaLabel={t("app.tray.qrTitle")} />
                </div>
                <div className="iwr-tray__qr-info">
                  <div className="iwr-tray__qr-title">{t("app.tray.qrTitle")}</div>
                  <div className="iwr-tray__qr-desc">{t("app.tray.qrDesc")}</div>
                  <div className="iwr-tray__qr-actions">
                    <button
                      type="button"
                      className={
                        copied === "invite"
                          ? "iwr-tray__mini-action iwr-tray__mini-action--copied"
                          : "iwr-tray__mini-action"
                      }
                      onClick={() => copyWithReaction("invite", inviteText)}
                    >
                      {copied === "invite" ? <Check size={12} aria-hidden /> : <Copy size={12} aria-hidden />}
                      <span>{copied === "invite" ? t("common.copied") : t("app.share.copyInvite")}</span>
                    </button>

                    {canSetPrivacy ? (
                      <button
                        type="button"
                        className={
                          privacyPolicy === "always" || vdState?.privacyCurtain
                            ? "iwr-tray__mini-action iwr-tray__mini-action--active"
                            : privacyPolicy === "auto"
                              ? "iwr-tray__mini-action iwr-tray__mini-action--auto"
                              : "iwr-tray__mini-action"
                        }
                        aria-pressed={privacyPolicy !== "off"}
                        title={privacyTooltip}
                        disabled={!privacySupported}
                        onClick={() => applyPrivacyPolicy(nextPrivacyPolicy[privacyPolicy])}
                      >
                        <Shield size={12} aria-hidden />
                        <span>{`${t("app.host.privacyCurtain")} · ${t(`app.privacy.tray.${privacyPolicy}`)}`}</span>
                      </button>
                    ) : null}
                  </div>
                </div>
              </div>
            ) : null}
          </div>
        </div>

        {tab === "connect" ? (
          <div key="connect" className="iwr-tray__pane">
            {host && !settings.allowIncoming ? (
              <div className="iwr-tray__paused-bar" role="note">
                <span className="iwr-tray__paused-text">{t("app.tray.pausedBanner")}</span>
                <button
                  type="button"
                  className="iwr-tray__resume-btn"
                  onClick={() => void update({ allowIncoming: true })}
                >
                  {t("app.tray.resume")}
                </button>
              </div>
            ) : (
              <p className="iwr-tray__caption">{t("app.tray.caption")}</p>
            )}

            {host ? (
              <section className="iwr-tray__split" aria-label={t("app.tray.hostAddr")}>
                <div className="iwr-tray__split-cell">
                  <div className="iwr-tray__cell-head">
                    <span className="iwr-tray__cell-label">{t("app.tray.hostAddr")}</span>
                    <button
                      type="button"
                      className={
                        copied === "addr"
                          ? "iwr-tray__mini-btn iwr-tray__mini-btn--copied"
                          : "iwr-tray__mini-btn"
                      }
                      onClick={() => copyWithReaction("addr", primaryAddr)}
                    >
                      {copied === "addr" ? <Check size={11} aria-hidden /> : <Copy size={11} aria-hidden />}
                      <span>{copied === "addr" ? t("common.copied") : t("common.copy")}</span>
                    </button>
                  </div>
                  <button
                    type="button"
                    className="iwr-tray__addr iwr-mono iwr-tabular"
                    title={primaryAddr}
                    onClick={() => copyWithReaction("addr", primaryAddr)}
                  >
                    {primaryAddr}
                  </button>
                  <div className="iwr-tray__cell-sub iwr-mono iwr-tabular">
                    {altAddrs.length > 0
                      ? `+${altAddrs.length} · ${altAddrs[0]}`
                      : fingerprint
                        ? shortFingerprint(fingerprint)
                        : ""}
                  </div>
                </div>

                <div className="iwr-tray__split-cell iwr-tray__split-cell--right">
                  <div className="iwr-tray__cell-head">
                    <span className="iwr-tray__cell-label">{t("app.tray.passcode")}</span>
                    <button
                      type="button"
                      className="iwr-tray__mini-icon"
                      aria-label={t("app.host.refreshPassword")}
                      title={t("app.host.refreshPassword")}
                      disabled={!canUseTempPassword || refreshingPw}
                      onClick={() => {
                        if (!host || !canUseTempPassword || refreshingPw) return;
                        setRefreshingPw(true);
                        const started = Date.now();
                        void host.refreshTempPassword().finally(() => {
                          const wait = Math.max(0, 260 - (Date.now() - started));
                          if (wait === 0) {
                            if (mountedRef.current) setRefreshingPw(false);
                          } else {
                            refreshPwTimerRef.current = setTimeout(() => {
                              refreshPwTimerRef.current = null;
                              if (mountedRef.current) setRefreshingPw(false);
                            }, wait);
                          }
                        });
                      }}
                    >
                      <RefreshCw size={11} className={refreshingPw ? "iwr-spin" : undefined} aria-hidden />
                    </button>
                  </div>
                  <button
                    type="button"
                    className="iwr-tray__code-btn"
                    aria-label={copied === "pw" ? t("common.copied") : t("app.host.copyPassword")}
                    title={copied === "pw" ? t("common.copied") : t("app.host.copyPassword")}
                    disabled={!canUseTempPassword}
                    onClick={() => {
                      if (canUseTempPassword) copyWithReaction("pw", tempPassword);
                    }}
                  >
                    <OdometerCode value={canUseTempPassword ? tempPassword : "—"} className="iwr-tray__code" />
                  </button>
                  <div className="iwr-tray__cell-sub">
                    {copied === "pw" ? (
                      <span className="iwr-tray__copied-hint">
                        <Check size={10} aria-hidden /> {t("common.copied")}
                      </span>
                    ) : fingerprint ? (
                      <span className="iwr-mono iwr-tabular">{shortFingerprint(fingerprint)}</span>
                    ) : null}
                  </div>
                </div>
              </section>
            ) : null}

            <section className="iwr-tray__card">
              <form
                className="iwr-tray__connect-form"
                onSubmit={(e) => {
                  e.preventDefault();
                  void submitConnect();
                }}
              >
                <div className="iwr-tray__input-row">
                  <input
                    className="iwr-tray__input iwr-mono iwr-tabular"
                    aria-label={t("app.connect.addr")}
                    placeholder={t("app.connect.addrPlaceholder")}
                    autoComplete="off"
                    spellCheck={false}
                    value={addrInput}
                    onPaste={onAddrPaste}
                    onChange={(e) => onAddrChange(e.target.value)}
                  />
                  <button
                    type="submit"
                    className="iwr-tray__submit"
                    disabled={busy || !normalizedAddr}
                    aria-busy={busy || undefined}
                  >
                    <span>{busy ? t("common.connecting") : t("common.connect")}</span>
                    {busy ? <Loader2 size={12} className="iwr-spin" aria-hidden /> : <ArrowRight size={12} aria-hidden />}
                  </button>
                </div>

                <div className="iwr-tray__pills">
                  <button
                    type="button"
                    className={useVirtualDisplay ? "iwr-tray__pill iwr-tray__pill--active" : "iwr-tray__pill"}
                    aria-pressed={useVirtualDisplay}
                    onClick={() => setUseVirtualDisplay((v) => !v)}
                  >
                    <MonitorSmartphone size={11} aria-hidden />
                    <span>{t("app.connect.virtualToggle")}</span>
                  </button>
                  <button
                    type="button"
                    className={viewOnly ? "iwr-tray__pill iwr-tray__pill--active" : "iwr-tray__pill"}
                    aria-pressed={viewOnly}
                    onClick={() => setViewOnly((v) => !v)}
                  >
                    <Eye size={11} aria-hidden />
                    <span>{t("app.mode.view")}</span>
                  </button>
                </div>

                {authError || errorKey ? (
                  <div className="iwr-tray__error" role="alert">
                    {authError ? authError : errorKey ? t(errorKey) : null}
                  </div>
                ) : null}
              </form>

              <div className="iwr-tray__nearby">
                <div className="iwr-tray__nearby-head">
                  <span className="iwr-tray__nearby-title">{t("app.tray.nearby")}</span>
                  {adapter.listLanPeers ? (
                    <button
                      type="button"
                      className="iwr-tray__mini-icon"
                      aria-label={t("common.refresh")}
                      title={t("common.refresh")}
                      disabled={probing}
                      onClick={() => void probe()}
                    >
                      <RefreshCw size={11} className={probing ? "iwr-spin" : undefined} aria-hidden />
                    </button>
                  ) : null}
                </div>

                {nearbyPeers.length === 0 ? (
                  <div className="iwr-tray__empty">
                    <BlinkyScene kind={probing ? "probing" : "lan-empty"} size="xs" />
                    <span>{t("app.recents.empty")}</span>
                  </div>
                ) : (
                  <ul className="iwr-tray__peer-list">
                    {nearbyPeers.map((peer) => (
                      <li key={peer.key} className="iwr-tray__peer-row">
                        <span className="iwr-tray__peer-icon">
                          <PlatformIcon platform={peer.platform} size={14} />
                          {peer.online ? <span className="iwr-tray__online-dot" aria-hidden /> : null}
                        </span>
                        <div className="iwr-tray__peer-meta">
                          <span className="iwr-tray__peer-name">{peer.name}</span>
                          <span className="iwr-tray__peer-addr iwr-mono iwr-tabular">{peer.addr}</span>
                        </div>
                        <div className="iwr-tray__peer-actions">
                          <button
                            type="button"
                            className="iwr-tray__icon-btn iwr-tray__file-btn"
                            aria-label={t("app.devices.connectFile")}
                            title={t("app.devices.connectFile")}
                            disabled={busy}
                            onClick={() => void connectPeer(peer, "file")}
                          >
                            <FolderOpen size={13} aria-hidden />
                          </button>
                          <button
                            type="button"
                            className="iwr-tray__connect-btn"
                            disabled={busy}
                            onClick={() => void connectPeer(peer)}
                          >
                            {t("common.connect")}
                          </button>
                        </div>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            </section>
          </div>
        ) : null}

        {tab === "devices" ? (
          <div key="devices" className="iwr-tray__pane iwr-tray__pane--devices">
            <div className="iwr-tray__search">
              <Search size={13} className="iwr-tray__search-icon" aria-hidden />
              <input
                type="search"
                className="iwr-tray__search-input"
                aria-label={t("app.devices.search")}
                placeholder={t("app.devices.searchPlaceholder")}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
              />
              {query ? (
                <button
                  type="button"
                  className="iwr-tray__search-clear"
                  aria-label={t("common.clear")}
                  title={t("common.clear")}
                  onClick={() => setQuery("")}
                >
                  <X size={12} aria-hidden />
                </button>
              ) : null}
            </div>

            {authError || errorKey ? (
              <div className="iwr-tray__error" role="alert">
                {authError ? authError : errorKey ? t(errorKey) : null}
              </div>
            ) : null}

            <div className="iwr-tray__devices-card">
              {filteredDevices.length === 0 ? (
                <div className="iwr-tray__empty iwr-tray__empty--padded">
                  <BlinkyScene kind={query ? "no-match" : "lan-empty"} size="sm" />
                  <span>{query ? t("app.devices.noMatch") : t("app.recents.empty")}</span>
                </div>
              ) : (
                <ul className="iwr-tray__peer-list iwr-tray__peer-list--scroll">
                  {filteredDevices.map((device) => (
                    <li key={device.key} className="iwr-tray__peer-row">
                      <span className="iwr-tray__peer-icon">
                        <PlatformIcon platform={device.platform} size={14} />
                        {device.online ? <span className="iwr-tray__online-dot" aria-hidden /> : null}
                      </span>
                      <div className="iwr-tray__peer-meta">
                        <span className="iwr-tray__peer-name">{device.name}</span>
                        <span className="iwr-tray__peer-addr iwr-mono iwr-tabular">
                          {device.addr}
                          {device.note ? ` · ${device.note}` : ""}
                        </span>
                      </div>
                      <div className="iwr-tray__peer-actions">
                        <button
                          type="button"
                          className="iwr-tray__icon-btn iwr-tray__file-btn"
                          aria-label={t("app.devices.connectFile")}
                          title={t("app.devices.connectFile")}
                          disabled={busy}
                          onClick={() => void connectPeer(device, "file")}
                        >
                          <FolderOpen size={13} aria-hidden />
                        </button>
                        <button
                          type="button"
                          className="iwr-tray__connect-btn"
                          disabled={busy}
                          onClick={() => void connectPeer(device)}
                        >
                          {t("common.connect")}
                        </button>
                      </div>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          </div>
        ) : null}

        {tab === "prefs" ? (
          <div key="prefs" className="iwr-tray__pane">
            <div className="iwr-tray__prefs-card">
              <div className="iwr-tray__pref-row">
                <label htmlFor={autoStartId} className="iwr-tray__pref-label">
                  {t("app.settings.autoStart")}
                </label>
                <Switch
                  id={autoStartId}
                  checked={settings.autoStart}
                  onChange={(autoStart) => void update({ autoStart })}
                />
              </div>

              <div className="iwr-tray__pref-row">
                <label htmlFor={allowIncomingId} className="iwr-tray__pref-label">
                  {t("app.settings.allowIncoming")}
                </label>
                <Switch
                  id={allowIncomingId}
                  checked={settings.allowIncoming}
                  onChange={(allowIncoming) => void update({ allowIncoming })}
                />
              </div>

              <div className="iwr-tray__pref-row" title={privacyTooltip}>
                <label htmlFor={privacyPrefId} className="iwr-tray__pref-label">
                  {t("app.host.privacyCurtain")}
                </label>
                <SegmentedControl
                  id={privacyPrefId}
                  groupLabel={t("app.host.privacyCurtain")}
                  size="sm"
                  accent={vdState?.privacyCurtain ? "snug" : "brand"}
                  disabled={privacyDisabled}
                  value={privacyPolicy}
                  options={[
                    { value: "off", label: t("app.privacy.tray.off"), title: t("app.privacy.hint.off") },
                    { value: "auto", label: t("app.privacy.tray.auto"), title: t("app.privacy.hint.auto") },
                    { value: "always", label: t("app.privacy.tray.always"), title: t("app.privacy.hint.always") },
                  ]}
                  onChange={applyPrivacyPolicy}
                  className="iwr-tray__pref-seg"
                />
              </div>

              <div className="iwr-tray__pref-row">
                <span className="iwr-tray__pref-label">{t("app.settings.quality")}</span>
                <SegmentedControl
                  size="sm"
                  ariaLabel={t("app.settings.quality")}
                  value={quickQualityValue}
                  options={qualityOptions}
                  onChange={(choice) =>
                    void update({
                      quality:
                        choice === "ultra"
                          ? { ...ULTRA_QUALITY, codec: settings.quality.codec }
                          : { preset: choice, codec: settings.quality.codec },
                    })
                  }
                  className="iwr-tray__pref-seg iwr-tray__pref-seg--quality"
                />
              </div>

              <div className="iwr-tray__pref-row">
                <label htmlFor={themePrefId} className="iwr-tray__pref-label iwr-tray__pref-label--icon">
                  {isDark ? <Moon size={13} aria-hidden /> : <Sun size={13} aria-hidden />}
                  <span>{t("app.settings.theme")}</span>
                </label>
                <Switch
                  id={themePrefId}
                  checked={isDark}
                  onChange={(dark) => void update({ theme: dark ? "dark" : "light" })}
                />
              </div>
            </div>
          </div>
        ) : null}
      </div>

      <footer className="iwr-tray__footer">
        <span className="iwr-tray__encrypted">
          <Lock size={11} aria-hidden />
          <span>{t("app.tray.encrypted")}</span>
        </span>
        <div className="iwr-tray__footer-actions">
          <button type="button" className="iwr-tray__footer-btn" onClick={openMain}>
            {t("app.tray.openMain")}
          </button>
          <button
            type="button"
            className="iwr-tray__footer-btn iwr-tray__footer-btn--quit"
            onClick={() => adapter.windowControls?.quitApp?.()}
          >
            {t("app.tray.quit")}
          </button>
        </div>
      </footer>
    </div>
  );
}
