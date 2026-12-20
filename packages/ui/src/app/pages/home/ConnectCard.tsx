import { useCallback, useContext, useEffect, useId, useMemo, useRef, useState } from "react";
import { ArrowRight, ChevronDown, ChevronRight, FolderOpen, Link2, Loader2, MonitorSmartphone, QrCode, Radio, RefreshCw, X } from "lucide-react";
import {
  DEFAULT_DIRECT_PORT,
  isDesktopScreenMode,
  normalizeHostAddr,
  parseConnectLink,
  type ConnectLinkData,
  type LanPeer,
  type Platform,
  type RecentEntry,
  type SessionMode,
  type VirtualDisplayPreset,
} from "@iwr/protocol";
import { BlinkyScene, emitBlinkyReaction, setBlinkyTransientMood } from "../../../shared/BrandMascot";
import { useAdapter } from "../../../shared/context";
import { findMatchingBookEntry, resolvePeerDisplayName } from "../../../shared/deviceIdentity";
import { useT } from "../../../shared/i18n";
import { SegmentedControl, SmoothAccordion, StatusPill, type SegmentOption } from "../../../shared/primitives";
import { IconButton, PlatformIcon, Switch } from "../../components";
import { shortFingerprint } from "../../format";
import { SettingsContext, useAddressBook, useLanPeers, useLoopGuard, useRecents } from "../../hooks";
import { loopGuardErrorKey, type LoopGuardBlockReason } from "../../loopGuard";
import { hasSavedConnectionPassword, resolveSavedConnectionPassword } from "../../savedPasswordAuth";
import { MobileDeviceLiveBadge, MobileDeviceResumeButton } from "../../MobileDeviceLiveBadge";
import { useMobileSessions } from "../../mobileSessionTypes";
import { runMobileGatedConnect, useConnect } from "../../useConnect";
import { primeRemoteAudioContext } from "../../../viewer/useRemoteAudio";
import type { IncomingConnectEvent } from "./HomePage";
import { QrScannerModal } from "./QrScannerModal";

export const SESSION_MODES: SessionMode[] = ["control", "view", "file", "terminal"];
const VDISPLAY_QUICK_PRESETS: VirtualDisplayPreset[] = ["auto", "phone", "tablet", "desktop"];

function isRichConnectSnippet(raw: string): boolean {
  const trimmed = raw.trim();
  return (
    /^(?:iwr|https?|wss?):\/\//i.test(trimmed) ||
    /^#\/?connect\?/i.test(trimmed) ||
    /[\r\n]/.test(trimmed) ||
    /(?:密码|口令|直连链接|中继|password|pwd=|fp=|relay=)/i.test(trimmed)
  );
}

/** "远程控制设备": Two crisp stacked Paper cards — fused command bar + compact hairline LAN & Recents lists. */
export function ConnectCard({
  incomingLink,
  onConsumeLink,
}: {
  incomingLink?: IncomingConnectEvent | null;
  onConsumeLink?: (seq: number) => void;
}) {
  const t = useT();
  const adapter = useAdapter();
  const mobilePool = useMobileSessions();
  const settings = useContext(SettingsContext)?.settings;
  const requireAuthForSaved = Boolean(settings?.requireAuthForSavedPassword);
  const { connect, busy, errorKey } = useConnect();
  const { peers: lanPeers, probing, probe } = useLanPeers();
  const [recents, reloadRecents] = useRecents();
  const [book] = useAddressBook();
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

  const [addrInput, setAddrInput] = useState("");
  const [altAddrs, setAltAddrs] = useState<string[] | undefined>(undefined);
  const [expectedFp, setExpectedFp] = useState<string | undefined>(undefined);
  const [password, setPassword] = useState("");
  const [savedPasswordAvailable, setSavedPasswordAvailable] = useState(false);
  const [authError, setAuthError] = useState<string | null>(null);
  const [mode, setMode] = useState<SessionMode>("control");
  const [remember, setRemember] = useState(false);
  const [useVirtualDisplay, setUseVirtualDisplay] = useState(() => adapter.kind === "mobile");
  const [virtualDisplay, setVirtualDisplay] = useState<VirtualDisplayPreset>("auto");
  const [privacy, setPrivacy] = useState(false);
  const [linkRecognized, setLinkRecognized] = useState(false);
  const [scannerOpen, setScannerOpen] = useState(false);
  const [scanError, setScanError] = useState<string | null>(null);
  const [mobileOptionsOpen, setMobileOptionsOpen] = useState(false);

  const isMobile = adapter.kind === "mobile";

  const virtualSwitchId = useId();
  const modeId = useId();
  const addrInputRef = useRef<HTMLInputElement | null>(null);
  const passwordInputRef = useRef<HTMLInputElement | null>(null);
  const prefilled = useRef<{ addr: string; password: string } | null>(null);
  const protectedSavedAddrRef = useRef<string | null>(null);
  const passwordRef = useRef(password);
  passwordRef.current = password;
  const lastSeqRef = useRef<number>(0);
  const resolvingAuthRef = useRef(false);

  const applyConnectLink = useCallback(
    (link: ConnectLinkData) => {
      prefilled.current = null;
      protectedSavedAddrRef.current = null;
      setSavedPasswordAvailable(false);
      setAddrInput(link.addr);
      const mergedAlts = [...(link.altAddrs ?? []), ...(link.relay ? [link.relay] : [])];
      setAltAddrs(mergedAlts.length > 0 ? mergedAlts : undefined);
      setExpectedFp(link.fingerprint);
      const nextPw = link.password ?? "";
      passwordRef.current = nextPw;
      setPassword(nextPw);
      setRemember(false);
      setMode(link.mode ?? "control");
      setUseVirtualDisplay(link.virtualDisplay !== undefined || adapter.kind === "mobile");
      setVirtualDisplay(link.virtualDisplay ?? "auto");
      setPrivacy(link.privacy ?? false);
      setLinkRecognized(true);
      emitBlinkyReaction("happy");
    },
    [adapter.kind],
  );

  useEffect(() => {
    setBlinkyTransientMood("connect-busy", busy ? "connecting" : null);
    return () => {
      setBlinkyTransientMood("connect-busy", null);
    };
  }, [busy]);

  useEffect(() => {
    return () => {
      setBlinkyTransientMood("connect-pw-focus", null);
    };
  }, []);

  useEffect(() => {
    if (!incomingLink || incomingLink.seq === lastSeqRef.current) return;
    lastSeqRef.current = incomingLink.seq;
    applyConnectLink(incomingLink.data);
    onConsumeLink?.(incomingLink.seq);
  }, [incomingLink, applyConnectLink, onConsumeLink]);

  const normalizedAddr = useMemo(
    () => normalizeHostAddr(addrInput, DEFAULT_DIRECT_PORT),
    [addrInput],
  );

  // Prefill saved password (or check protected metadata when requireAuthForSavedPassword is enabled)
  useEffect(() => {
    if (!normalizedAddr) {
      setSavedPasswordAvailable(false);
      return;
    }
    let alive = true;
    if (requireAuthForSaved) {
      if (prefilled.current && passwordRef.current === prefilled.current.password) {
        passwordRef.current = "";
        setPassword("");
      }
      prefilled.current = null;
      void hasSavedConnectionPassword(adapter, [normalizedAddr, expectedFp]).then(
        (hasSaved) => {
          if (!alive) return;
          setSavedPasswordAvailable(hasSaved);
          if (hasSaved && !passwordRef.current) {
            protectedSavedAddrRef.current = normalizedAddr;
            setRemember(true);
          } else if (!hasSaved && protectedSavedAddrRef.current === normalizedAddr) {
            protectedSavedAddrRef.current = null;
            if (!passwordRef.current) setRemember(false);
          }
        },
        () => {
          if (alive) setSavedPasswordAvailable(false);
        },
      );
      return () => {
        alive = false;
      };
    }

    setSavedPasswordAvailable(false);
    protectedSavedAddrRef.current = null;
    const loadSaved = async () => {
      const byAddr = await adapter.getSavedPassword(normalizedAddr);
      if (byAddr) return byAddr;
      return expectedFp ? adapter.getSavedPassword(expectedFp) : null;
    };
    loadSaved().then(
      (saved) => {
        if (!alive || !saved || passwordRef.current) return;
        prefilled.current = { addr: normalizedAddr, password: saved };
        passwordRef.current = saved;
        setPassword(saved);
        setRemember(true);
      },
      () => {},
    );
    return () => {
      alive = false;
    };
  }, [adapter, normalizedAddr, expectedFp, requireAuthForSaved]);

  const onAddrChange = useCallback((raw: string) => {
    setScanError(null);
    setAuthError(null);
    if (isRichConnectSnippet(raw)) {
      const parsed = parseConnectLink(raw);
      if (parsed) {
        applyConnectLink(parsed);
        return;
      }
    }
    const nextNorm = normalizeHostAddr(raw, DEFAULT_DIRECT_PORT);
    if (prefilled.current && nextNorm !== prefilled.current.addr) {
      if (passwordRef.current === prefilled.current.password) {
        passwordRef.current = "";
        setPassword("");
        setRemember(false);
      }
      prefilled.current = null;
    }
    if (protectedSavedAddrRef.current && nextNorm !== protectedSavedAddrRef.current) {
      protectedSavedAddrRef.current = null;
      setSavedPasswordAvailable(false);
      if (!passwordRef.current) setRemember(false);
    }
    setAltAddrs(undefined);
    setExpectedFp(undefined);
    setPrivacy(false);
    setLinkRecognized(false);
    setAddrInput(raw);
  }, [applyConnectLink]);

  const onAddrPaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    const pasted = e.clipboardData?.getData("text") ?? "";
    if (!isRichConnectSnippet(pasted)) return;
    const parsed = parseConnectLink(pasted);
    if (parsed) {
      e.preventDefault();
      setScanError(null);
      applyConnectLink(parsed);
    }
  };

  const resolveTargetMeta = useCallback(
    (
      targetAddr: string,
      targetAlts?: readonly string[],
      targetFp?: string,
    ): { targetName?: string; targetPlatform?: Platform } => {
      const norm = normalizeHostAddr(targetAddr, DEFAULT_DIRECT_PORT) ?? targetAddr.trim();
      const cleanFp = targetFp?.trim().toLowerCase() || undefined;
      const matchedBook = findMatchingBookEntry(book, {
        fingerprint: cleanFp,
        addr: norm,
        altAddrs: targetAlts,
      });
      const addrSet = new Set<string>();
      if (norm) addrSet.add(norm);
      for (const a of targetAlts ?? []) {
        const n = normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a.trim().toLowerCase();
        if (n) addrSet.add(n);
      }
      const matchedLan = lanPeers.find((p) => {
        const pFp = p.fingerprint.trim().toLowerCase();
        if (cleanFp && pFp === cleanFp) return true;
        if (cleanFp && pFp && cleanFp !== pFp) return false;
        return p.addrs.some((a) => addrSet.has(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a.trim().toLowerCase()));
      });
      const matchedRecent = recents.find((r) => {
        const rFp = r.fingerprint?.trim().toLowerCase();
        if (cleanFp && rFp === cleanFp) return true;
        if (cleanFp && rFp && cleanFp !== rFp) return false;
        return [r.addr, ...(r.altAddrs ?? [])].some((a) =>
          addrSet.has(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a.trim().toLowerCase()),
        );
      });
      const targetName = matchedBook?.alias.trim() || matchedLan?.name || matchedRecent?.name;
      const targetPlatform = matchedBook?.platform ?? matchedLan?.platform ?? matchedRecent?.platform;
      return {
        ...(targetName ? { targetName } : {}),
        ...(targetPlatform ? { targetPlatform } : {}),
      };
    },
    [book, lanPeers, recents],
  );

  const handleScannedPayload = useCallback(
    (raw: string) => {
      const trimmed = raw.trim();
      if (!trimmed) {
        setScannerOpen(false);
        setScanError(t("app.connect.scanInvalidQr"));
        return;
      }

      const bareHost =
        !/\s/.test(trimmed) && !trimmed.includes("://") && !trimmed.startsWith("#")
          ? normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT)
          : null;

      if (bareHost) {
        setScanError(null);
        setScannerOpen(false);
        onAddrChange(bareHost);
        passwordInputRef.current?.focus();
        return;
      }

      const parsed = parseConnectLink(trimmed);
      if (parsed) {
        primeRemoteAudioContext();
        setScanError(null);
        setScannerOpen(false);
        applyConnectLink(parsed);
        const effectiveMode = parsed.mode ?? mode;
        const allowVdd = effectiveMode !== "file" && effectiveMode !== "terminal";
        const meta = resolveTargetMeta(parsed.addr, parsed.altAddrs, parsed.fingerprint);
        void connect({
          addr: parsed.addr,
          altAddrs: parsed.altAddrs,
          expectedFingerprint: parsed.fingerprint,
          ...meta,
          mode: effectiveMode,
          password: parsed.password ?? "",
          remember: undefined,
          ...(allowVdd && (parsed.virtualDisplay !== undefined || useVirtualDisplay)
            ? { virtualDisplay: parsed.virtualDisplay ?? virtualDisplay }
            : {}),
          ...(parsed.privacy ? { privacy: true } : {}),
        }).then(() => reloadRecents());
        return;
      }

      setScannerOpen(false);
      setScanError(t("app.connect.scanInvalidQr"));
    },
    [applyConnectLink, connect, mode, onAddrChange, reloadRecents, resolveTargetMeta, t, useVirtualDisplay, virtualDisplay],
  );

  const onMobileScanClick = async () => {
    emitBlinkyReaction("peek", 700);
    setScanError(null);
    if (typeof adapter.scanQrCode === "function") {
      try {
        const res = await adapter.scanQrCode();
        if ("cancelled" in res && res.cancelled) {
          return;
        }
        if ("text" in res) {
          handleScannedPayload(res.text);
          return;
        }
        if ("error" in res) {
          if (res.error === "camera_permission_denied") {
            setScanError(t("app.connect.scanPermDenied"));
            return;
          }
          if (res.error === "qr_not_found") {
            setScanError(t("app.connect.scanNotFound"));
            return;
          }
          setScannerOpen(true);
          return;
        }
      } catch {
        setScannerOpen(true);
        return;
      }
    }
    setScannerOpen(true);
  };

  const isScreenlessMode = mode === "file" || mode === "terminal";

  const submit = async () => {
    if (resolvingAuthRef.current) return;
    resolvingAuthRef.current = true;
    try {
      primeRemoteAudioContext();
      setAuthError(null);
      const parsedLink = isRichConnectSnippet(addrInput) ? parseConnectLink(addrInput) : null;
      const targetAddr = parsedLink?.addr ?? addrInput;
      const targetAlts = parsedLink?.altAddrs ?? altAddrs;
      const targetFp = parsedLink?.fingerprint ?? expectedFp;
      const normTarget = normalizeHostAddr(targetAddr, DEFAULT_DIRECT_PORT) ?? targetAddr;
      if (isMobile && mobilePool.enabled) {
        const existing = mobilePool.findMatchingSession({
          addr: normTarget,
          altAddrs: targetAlts,
          expectedFingerprint: targetFp,
          mode,
        });
        if (existing) {
          mobilePool.activateSession(existing.sessionId);
          return;
        }
      }
      const meta = resolveTargetMeta(targetAddr, targetAlts, targetFp);
      await runMobileGatedConnect(mobilePool, isMobile, async (skipCapacityCheck) => {
        let effectivePassword = password;
        let authSessionId: string | undefined;
        if (!effectivePassword && (savedPasswordAvailable || requireAuthForSaved)) {
          const res = await resolveSavedConnectionPassword(
            adapter,
            settings,
            [normTarget, targetFp],
            t("app.connect.authReasonSavedPassword"),
          );
          if (res.status === "canceled") return false;
          if (res.status === "error") {
            setAuthError(res.message || t("app.connect.authFailed"));
            return false;
          }
          if (res.status === "ok") {
            effectivePassword = res.password;
            authSessionId = res.sessionId;
          }
        }
        const hadSavedForTarget =
          Boolean(prefilled.current && prefilled.current.addr === normTarget) ||
          Boolean(protectedSavedAddrRef.current === normTarget && savedPasswordAvailable);
        const effectiveRemember: boolean | undefined = remember
          ? true
          : hadSavedForTarget
            ? false
            : undefined;
        const ok = await connect({
          sessionId: authSessionId,
          addr: targetAddr,
          altAddrs: targetAlts,
          expectedFingerprint: targetFp,
          ...meta,
          mode,
          password: effectivePassword,
          remember: effectiveRemember,
          ...(!isScreenlessMode && useVirtualDisplay ? { virtualDisplay } : {}),
          ...(privacy ? { privacy: true } : {}),
          ...(skipCapacityCheck ? { skipCapacityCheck: true } : {}),
        });
        await reloadRecents();
        return ok;
      });
    } finally {
      resolvingAuthRef.current = false;
    }
  };

  const connectLanPeer = async (peer: LanPeer, modeOverride?: SessionMode) => {
    if (resolvingAuthRef.current) return;
    resolvingAuthRef.current = true;
    try {
      primeRemoteAudioContext();
      setAuthError(null);
      const effectiveMode = modeOverride ?? mode;
      const allowVirtual = effectiveMode !== "file" && effectiveMode !== "terminal";
      const primary = peer.addrs[0] ?? `127.0.0.1:${peer.port}`;
      const targetNorm = normalizeHostAddr(primary, DEFAULT_DIRECT_PORT) ?? primary;
      const alts = peer.addrs.slice(1);
      if (isMobile && mobilePool.enabled) {
        const existing = mobilePool.findMatchingSession({
          addr: primary,
          altAddrs: alts,
          expectedFingerprint: peer.fingerprint,
          mode: effectiveMode,
        });
        if (existing) {
          mobilePool.activateSession(existing.sessionId);
          return;
        }
      }
      const isPrefilledForOther = Boolean(
        prefilled.current && prefilled.current.addr !== targetNorm && password === prefilled.current.password,
      );
      const isPrefilledForSame = Boolean(prefilled.current && prefilled.current.addr === targetNorm);
      const activeFormPw = isPrefilledForOther ? "" : password;
      await runMobileGatedConnect(mobilePool, isMobile, async (skipCapacityCheck) => {
        let saved: string | null = null;
        let authSessionId: string | undefined;
        if (!activeFormPw) {
          const res = await resolveSavedConnectionPassword(
            adapter,
            settings,
            [targetNorm, peer.fingerprint],
            t("app.connect.authReasonSavedPassword"),
          );
          if (res.status === "canceled") return false;
          if (res.status === "error") {
            setAuthError(res.message || t("app.connect.authFailed"));
            return false;
          }
          if (res.status === "ok") {
            saved = res.password;
            authSessionId = res.sessionId;
          }
        }
        const effectivePw = activeFormPw || saved || undefined;
        const effectiveRemember = activeFormPw
          ? remember
            ? true
            : isPrefilledForSame
              ? false
              : undefined
          : undefined;

        if (requireAuthForSaved) {
          prefilled.current = null;
          if (!activeFormPw) {
            passwordRef.current = "";
            setPassword("");
            setRemember(Boolean(saved));
            setSavedPasswordAvailable(Boolean(saved));
            protectedSavedAddrRef.current = saved ? targetNorm : null;
          }
        } else {
          prefilled.current = saved ? { addr: targetNorm, password: saved } : null;
          if (!activeFormPw) {
            const nextPw = saved ?? "";
            passwordRef.current = nextPw;
            setPassword(nextPw);
            setRemember(Boolean(saved));
          }
        }
        setAddrInput(primary);
        setAltAddrs(alts.length > 0 ? alts : undefined);
        setExpectedFp(peer.fingerprint);
        setPrivacy(false);

        const matchedBook = findMatchingBookEntry(book, {
          fingerprint: peer.fingerprint,
          addrs: peer.addrs,
        });
        const ok = await connect({
          sessionId: authSessionId,
          addr: primary,
          altAddrs: alts.length > 0 ? alts : undefined,
          expectedFingerprint: peer.fingerprint,
          targetName: matchedBook?.alias.trim() || peer.name,
          targetPlatform: peer.platform,
          mode: effectiveMode,
          password: effectivePw,
          ...(effectiveRemember !== undefined ? { remember: effectiveRemember } : {}),
          ...(allowVirtual && useVirtualDisplay ? { virtualDisplay } : {}),
          ...(skipCapacityCheck ? { skipCapacityCheck: true } : {}),
        });
        await reloadRecents();
        return ok;
      });
    } finally {
      resolvingAuthRef.current = false;
    }
  };

  const connectRecent = async (r: RecentEntry, modeOverride?: SessionMode) => {
    if (resolvingAuthRef.current) return;
    resolvingAuthRef.current = true;
    try {
      primeRemoteAudioContext();
      setAuthError(null);
      const effectiveMode = modeOverride ?? mode;
      const allowVirtual = effectiveMode !== "file" && effectiveMode !== "terminal";
      const targetNorm = normalizeHostAddr(r.addr, DEFAULT_DIRECT_PORT) ?? r.addr;
      if (isMobile && mobilePool.enabled) {
        const existing = mobilePool.findMatchingSession({
          addr: r.addr,
          altAddrs: r.altAddrs,
          expectedFingerprint: r.fingerprint,
          mode: effectiveMode,
        });
        if (existing) {
          mobilePool.activateSession(existing.sessionId);
          return;
        }
      }
      const isPrefilledForOther = Boolean(
        prefilled.current && prefilled.current.addr !== targetNorm && password === prefilled.current.password,
      );
      const isPrefilledForSame = Boolean(prefilled.current && prefilled.current.addr === targetNorm);
      const activeFormPw = isPrefilledForOther ? "" : password;
      await runMobileGatedConnect(mobilePool, isMobile, async (skipCapacityCheck) => {
        let saved: string | null = null;
        let authSessionId: string | undefined;
        if (!activeFormPw) {
          const res = await resolveSavedConnectionPassword(
            adapter,
            settings,
            [targetNorm, r.fingerprint],
            t("app.connect.authReasonSavedPassword"),
          );
          if (res.status === "canceled") return false;
          if (res.status === "error") {
            setAuthError(res.message || t("app.connect.authFailed"));
            return false;
          }
          if (res.status === "ok") {
            saved = res.password;
            authSessionId = res.sessionId;
          }
        }
        const effectivePw = activeFormPw || saved || undefined;
        const effectiveRemember = activeFormPw
          ? remember
            ? true
            : isPrefilledForSame
              ? false
              : undefined
          : undefined;

        if (requireAuthForSaved) {
          prefilled.current = null;
          if (!activeFormPw) {
            passwordRef.current = "";
            setPassword("");
            setRemember(Boolean(saved));
            setSavedPasswordAvailable(Boolean(saved));
            protectedSavedAddrRef.current = saved ? targetNorm : null;
          }
        } else {
          prefilled.current = saved ? { addr: targetNorm, password: saved } : null;
          if (!activeFormPw) {
            const nextPw = saved ?? "";
            passwordRef.current = nextPw;
            setPassword(nextPw);
            setRemember(Boolean(saved));
          }
        }
        setAddrInput(r.addr);
        setAltAddrs(r.altAddrs);
        setExpectedFp(r.fingerprint);
        setPrivacy(false);

        const matchedBook = findMatchingBookEntry(book, {
          fingerprint: r.fingerprint,
          addr: r.addr,
          altAddrs: r.altAddrs,
        });
        const ok = await connect({
          sessionId: authSessionId,
          addr: r.addr,
          altAddrs: r.altAddrs,
          expectedFingerprint: r.fingerprint,
          targetName: matchedBook?.alias.trim() || r.name,
          targetPlatform: r.platform,
          mode: effectiveMode,
          password: effectivePw,
          ...(effectiveRemember !== undefined ? { remember: effectiveRemember } : {}),
          ...(allowVirtual && useVirtualDisplay ? { virtualDisplay } : {}),
          ...(skipCapacityCheck ? { skipCapacityCheck: true } : {}),
        });
        await reloadRecents();
        return ok;
      });
    } finally {
      resolvingAuthRef.current = false;
    }
  };

  const modeOptions = useMemo<SegmentOption<SessionMode>[]>(
    () => SESSION_MODES.map((m) => ({ value: m, label: t(`app.mode.${m}`) })),
    [t],
  );

  const presetOptions = useMemo<SegmentOption<VirtualDisplayPreset>[]>(
    () => VDISPLAY_QUICK_PRESETS.map((p) => ({ value: p, label: t(`app.connect.preset.${p}`) })),
    [t],
  );

  const showLanSection = Boolean(adapter.listLanPeers);
  const activePreset = VDISPLAY_QUICK_PRESETS.includes(virtualDisplay) ? virtualDisplay : "auto";
  const mobileOptionsSummary =
    !isScreenlessMode && useVirtualDisplay
      ? `${t(`app.mode.${mode}`)} · ${t(`app.connect.preset.${activePreset}`)}`
      : t(`app.mode.${mode}`);

  return (
    <section className="iwr-connect" aria-labelledby="iwr-connect-title">
      {isMobile ? (
        <>
          <button
            type="button"
            className="iwr-mobile-scan-hero"
            data-testid="mobile-scan-hero"
            onClick={() => void onMobileScanClick()}
          >
            <span className="iwr-mobile-scan-hero__icon" aria-hidden="true">
              <QrCode size={19} />
            </span>
            <div className="iwr-mobile-scan-hero__text">
              <span className="iwr-mobile-scan-hero__title">{t("app.connect.mobileScanTitle")}</span>
              <span className="iwr-mobile-scan-hero__desc">{t("app.connect.mobileScanDesc")}</span>
            </div>
            <ChevronRight size={16} className="iwr-mobile-scan-hero__chevron" aria-hidden="true" />
          </button>

          <div className="iwr-card iwr-connect__command iwr-m-connect-card">
            <h2 id="iwr-connect-title" className="iwr-sr-only">
              {t("app.connect.title")}
            </h2>
            {linkRecognized ? (
              <div className="iwr-m-connect__recognized">
                <StatusPill className="iwr-connect__recognized" tone="online" icon={<MonitorSmartphone size={11} aria-hidden />}>
                  {t("app.connect.recognized")}
                </StatusPill>
              </div>
            ) : null}

            <form
              className="iwr-connect__form iwr-m-connect__form"
              onSubmit={(e) => {
                e.preventDefault();
                void submit();
              }}
            >
              <div className="iwr-m-connect-section">
                <label className="iwr-m-input-row">
                  <span className="iwr-m-input-row__label" aria-hidden="true">
                    {t("app.connect.mobileAddrLabel")}
                  </span>
                  <input
                    ref={addrInputRef}
                    aria-label={t("app.connect.addr")}
                    className="iwr-m-input-group__field iwr-mono iwr-tabular"
                    inputMode="url"
                    autoCapitalize="none"
                    autoCorrect="off"
                    autoComplete="off"
                    spellCheck={false}
                    placeholder={t("app.connect.mobileAddrPlaceholder")}
                    value={addrInput}
                    onPaste={onAddrPaste}
                    onChange={(e) => onAddrChange(e.target.value)}
                  />
                </label>
                <span className="iwr-m-inset-sep" aria-hidden="true" />
                <label className="iwr-m-input-row">
                  <span className="iwr-m-input-row__label" aria-hidden="true">
                    {t("app.connect.mobilePwLabel")}
                  </span>
                  <input
                    ref={passwordInputRef}
                    aria-label={t("app.connect.password")}
                    type="password"
                    autoComplete="off"
                    className="iwr-m-input-group__field iwr-m-input-group__pw"
                    placeholder={
                      savedPasswordAvailable && !password
                        ? t("app.connect.savedProtectedPlaceholder")
                        : t("app.connect.mobilePwPlaceholder")
                    }
                    value={password}
                    onFocus={() => setBlinkyTransientMood("connect-pw-focus", "shy")}
                    onBlur={() => setBlinkyTransientMood("connect-pw-focus", null)}
                    onChange={(e) => {
                      setAuthError(null);
                      setPassword(e.target.value);
                    }}
                  />
                </label>
              </div>

              <span className="iwr-m-section-sep" aria-hidden="true" />

              <div className="iwr-m-connect-section">
                <label className="iwr-m-option-row iwr-m-option-row--check">
                  <span className="iwr-m-option-row__label">{t("app.connect.remember")}</span>
                  <input
                    type="checkbox"
                    className="iwr-m-checkbox-input"
                    checked={remember}
                    onChange={(e) => setRemember(e.target.checked)}
                  />
                  <span
                    className="iwr-switch iwr-m-check-switch"
                    aria-hidden="true"
                    data-checked={remember ? "true" : "false"}
                  >
                    <span className="iwr-switch__track">
                      <span className="iwr-switch__thumb" />
                    </span>
                  </span>
                </label>

                {!isScreenlessMode ? (
                  <>
                    <span className="iwr-m-inset-sep" aria-hidden="true" />
                    <div className="iwr-m-option-row" title={t("app.connect.virtualHint")}>
                      <label htmlFor={virtualSwitchId} className="iwr-m-option-row__label">
                        {t("app.connect.virtualToggle")}
                      </label>
                      <Switch id={virtualSwitchId} checked={useVirtualDisplay} onChange={setUseVirtualDisplay} />
                    </div>
                  </>
                ) : null}

                <span className="iwr-m-inset-sep" aria-hidden="true" />

                <button
                  type="button"
                  className="iwr-m-option-row iwr-m-disclosure-btn"
                  data-testid="mobile-connect-options-toggle"
                  aria-expanded={mobileOptionsOpen}
                  onClick={() => setMobileOptionsOpen((prev) => !prev)}
                >
                  <span className="iwr-m-option-row__label">{t("app.connect.options")}</span>
                  <span className="iwr-m-disclosure-btn__right">
                    <span className="iwr-m-disclosure-btn__summary">{mobileOptionsSummary}</span>
                    <ChevronDown
                      size={15}
                      aria-hidden
                      className={
                        mobileOptionsOpen
                          ? "iwr-m-disclosure-chevron iwr-m-disclosure-chevron--open"
                          : "iwr-m-disclosure-chevron"
                      }
                    />
                  </span>
                </button>

                <div
                  className={
                    mobileOptionsOpen
                      ? "iwr-m-disclosure-panel iwr-m-disclosure-panel--open"
                      : "iwr-m-disclosure-panel"
                  }
                  data-testid="mobile-connect-options-panel"
                  aria-hidden={!mobileOptionsOpen || undefined}
                  inert={!mobileOptionsOpen || undefined}
                >
                  <div className="iwr-m-disclosure-panel__inner">
                    <div className="iwr-m-disclosure-section">
                      <label htmlFor={modeId} className="iwr-m-disclosure-label">
                        {t("app.connect.mode")}
                      </label>
                      <SegmentedControl
                        id={modeId}
                        size="sm"
                        value={mode}
                        options={modeOptions}
                        onChange={setMode}
                        buttonTabIndex={mobileOptionsOpen ? 0 : -1}
                        className="iwr-connect__mode-seg iwr-m-segmented"
                      />
                    </div>

                    {!isScreenlessMode && useVirtualDisplay ? (
                      <div className="iwr-m-disclosure-section">
                        <span className="iwr-m-disclosure-label">{t("app.connect.virtualPreset")}</span>
                        <SegmentedControl
                          size="sm"
                          accent="brand"
                          groupLabel={t("app.connect.virtualPreset")}
                          value={activePreset}
                          options={presetOptions}
                          onChange={setVirtualDisplay}
                          buttonTabIndex={mobileOptionsOpen ? 0 : -1}
                          className="iwr-m-segmented"
                        />
                      </div>
                    ) : null}
                  </div>
                </div>
              </div>

              <div className="iwr-m-connect-footer">
                {scanError ? (
                  <div className="iwr-banner iwr-banner--error" role="alert">
                    {scanError}
                  </div>
                ) : null}
                {authError ? (
                  <div className="iwr-banner iwr-banner--error" role="alert">
                    {authError}
                  </div>
                ) : null}
                {errorKey ? (
                  <div className="iwr-banner iwr-banner--error" role="alert">
                    {t(errorKey)}
                  </div>
                ) : null}

                <button
                  type="submit"
                  className="iwr-btn iwr-btn--primary iwr-m-connect-submit"
                  disabled={busy || !normalizedAddr}
                  aria-busy={busy || undefined}
                >
                  <span>{busy ? t("common.connecting") : t("common.connect")}</span>
                  {busy ? <Loader2 size={16} className="iwr-spin" aria-hidden /> : <ArrowRight size={16} aria-hidden />}
                </button>
              </div>
            </form>
          </div>

          <div className="iwr-card iwr-connect__peers iwr-m-peers-card">
            <div className="iwr-connect__peers-scroll">
              {showLanSection ? (
                <section className="iwr-lan" aria-label={t("app.connect.lanTitle")}>
                  <div className="iwr-lan__header">
                    <div className="iwr-lan__title-group">
                      <Radio size={14} className="iwr-lan__icon" aria-hidden />
                      <h3 className="iwr-sr-only">{t("app.connect.lanTitle")}</h3>
                      <span className="iwr-m-section-title" aria-hidden="true">
                        {t("app.connect.lanTitle")}
                      </span>
                      <span className="iwr-tag iwr-tabular">{lanPeers.length}</span>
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
                      {t("app.connect.lanRefresh")}
                    </button>
                  </div>

                  {lanPeers.length === 0 ? (
                    <div className="iwr-empty-row">
                      <BlinkyScene kind={probing ? "probing" : "lan-empty"} size="xs" />
                      <p className="iwr-empty-inline">{t("app.connect.lanEmpty")}</p>
                    </div>
                  ) : (
                    <ul className="iwr-list">
                      {lanPeers.map((p) => {
                        const primary = p.addrs[0] ?? `127.0.0.1:${p.port}`;
                        const altAddrs = p.addrs.slice(1);
                        const { displayName } = resolvePeerDisplayName(book, {
                          fingerprint: p.fingerprint,
                          addrs: p.addrs,
                          fallbackName: p.name,
                        });
                        const liveList = mobilePool.enabled
                          ? mobilePool.findDeviceSessions({
                              addr: primary,
                              altAddrs,
                              fingerprint: p.fingerprint,
                            })
                          : [];
                        const primaryLive = liveList[0];
                        const peerGuard = getPeerGuardStatus(p.fingerprint);
                        const desktopBlocked = Boolean(peerGuard && isDesktopScreenMode(mode));
                        return (
                          <li key={p.fingerprint} className="iwr-list__item">
                            <button
                              type="button"
                              className="iwr-list__main"
                              disabled={busy || desktopBlocked}
                              title={desktopBlocked && peerGuard ? t(loopGuardErrorKey(peerGuard)) : undefined}
                              onClick={() => void connectLanPeer(p)}
                            >
                              <span className="iwr-device-avatar">
                                <PlatformIcon platform={p.platform} size={16} />
                              </span>
                              <div className="iwr-list__meta iwr-list__meta--inline">
                                <div className="iwr-list__name-row">
                                  <span className="iwr-list__name">{displayName}</span>
                                  {renderPeerGuardBadge(peerGuard)}
                                  <MobileDeviceLiveBadge sessions={liveList} />
                                </div>
                                <div className="iwr-list__sub-row">
                                  <span className="iwr-list__sub iwr-tabular">{primary}</span>
                                  <span className="iwr-list__fp iwr-tabular">{shortFingerprint(p.fingerprint)}</span>
                                </div>
                              </div>
                              {!primaryLive ? <ArrowRight size={15} className="iwr-list__hint" aria-hidden /> : null}
                            </button>
                            {primaryLive ? (
                              <MobileDeviceResumeButton
                                session={primaryLive}
                                disabled={busy}
                                onResume={mobilePool.activateSession}
                              />
                            ) : null}
                            <IconButton
                              className="iwr-icon-btn--compact"
                              label={t("app.devices.connectFile")}
                              disabled={busy}
                              onClick={() => void connectLanPeer(p, "file")}
                            >
                              <FolderOpen size={15} />
                            </IconButton>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </section>
              ) : null}

              <section className="iwr-recents" aria-label={t("app.recents.title")}>
                {recents.length === 0 ? (
                  <div className="iwr-m-recents-quiet">
                    <h3 className="iwr-sr-only">{t("app.recents.title")}</h3>
                    <span className="iwr-m-section-title" aria-hidden="true">
                      {t("app.recents.title")}
                    </span>
                    <span className="iwr-m-recents-quiet__empty-wrap">
                      <BlinkyScene kind="recents-empty" size="xs" />
                      <span className="iwr-m-recents-quiet__empty">{t("app.recents.empty")}</span>
                    </span>
                  </div>
                ) : (
                  <>
                    <div className="iwr-recents__header">
                      <h3 className="iwr-sr-only">{t("app.recents.title")}</h3>
                      <span className="iwr-m-section-title" aria-hidden="true">
                        {t("app.recents.title")}
                      </span>
                      <span className="iwr-tag iwr-tabular">{recents.length}</span>
                    </div>
                    <ul className="iwr-list">
                      {recents.map((r) => {
                        const { displayName } = resolvePeerDisplayName(book, {
                          fingerprint: r.fingerprint,
                          addr: r.addr,
                          altAddrs: r.altAddrs,
                          fallbackName: r.name,
                        });
                        const liveList = mobilePool.enabled
                          ? mobilePool.findDeviceSessions({
                              addr: r.addr,
                              altAddrs: r.altAddrs,
                              fingerprint: r.fingerprint,
                            })
                          : [];
                        const primaryLive = liveList[0];
                        const peerGuard = getPeerGuardStatus(r.fingerprint);
                        const desktopBlocked = Boolean(peerGuard && isDesktopScreenMode(mode));
                        return (
                        <li key={r.addr} className="iwr-list__item">
                          <button
                            type="button"
                            className="iwr-list__main"
                            disabled={busy || desktopBlocked}
                            title={desktopBlocked && peerGuard ? t(loopGuardErrorKey(peerGuard)) : undefined}
                            onClick={() => void connectRecent(r)}
                          >
                            <span className="iwr-device-avatar">
                              <PlatformIcon platform={r.platform} size={16} />
                            </span>
                            <div className="iwr-list__meta iwr-list__meta--inline">
                              <div className="iwr-list__name-row">
                                <span className="iwr-list__name">{displayName}</span>
                                {renderPeerGuardBadge(peerGuard)}
                                <MobileDeviceLiveBadge sessions={liveList} />
                              </div>
                              <div className="iwr-list__sub-row">
                                <span className="iwr-list__sub iwr-tabular">{r.addr}</span>
                                {r.fingerprint ? (
                                  <span className="iwr-list__fp iwr-tabular">{shortFingerprint(r.fingerprint)}</span>
                                ) : null}
                              </div>
                            </div>
                            {!primaryLive ? <Link2 size={14} className="iwr-list__hint" aria-hidden /> : null}
                          </button>
                          {primaryLive ? (
                            <MobileDeviceResumeButton
                              session={primaryLive}
                              disabled={busy}
                              onResume={mobilePool.activateSession}
                            />
                          ) : null}
                          <IconButton
                            className="iwr-icon-btn--compact"
                            label={t("app.devices.connectFile")}
                            disabled={busy}
                            onClick={() => void connectRecent(r, "file")}
                          >
                            <FolderOpen size={15} />
                          </IconButton>
                          <IconButton
                            className="iwr-icon-btn--compact"
                            label={t("app.recents.remove")}
                            onClick={() => void adapter.removeRecent(r.addr).then(reloadRecents)}
                          >
                            <X size={15} />
                          </IconButton>
                        </li>
                        );
                      })}
                    </ul>
                  </>
                )}
              </section>
            </div>
          </div>
        </>
      ) : (
        <>
          {/* Inner Card 1: Fused Command Bar + Compact Control Strip */}
          <div className="iwr-card iwr-connect__command">
            <header className="iwr-connect__head">
              <h2 id="iwr-connect-title" className="iwr-card__title">
                {t("app.connect.title")}
              </h2>
              {linkRecognized ? (
                <StatusPill className="iwr-connect__recognized" tone="online" icon={<MonitorSmartphone size={11} aria-hidden />}>
                  {t("app.connect.recognized")}
                </StatusPill>
              ) : (
                <span className="iwr-connect__inline-hint">{t("app.connect.hintInline")}</span>
              )}
            </header>

            <form
              className="iwr-connect__form"
              onSubmit={(e) => {
                e.preventDefault();
                void submit();
              }}
            >
              <div className="iwr-cmdbar">
                <div className="iwr-cmdbar__addr-group">
                  <input
                    ref={addrInputRef}
                    aria-label={t("app.connect.addr")}
                    className="iwr-cmdbar__addr iwr-mono iwr-tabular"
                    inputMode="url"
                    autoCapitalize="none"
                    autoCorrect="off"
                    autoComplete="off"
                    spellCheck={false}
                    placeholder={t("app.connect.addrPlaceholder")}
                    value={addrInput}
                    onPaste={onAddrPaste}
                    onChange={(e) => onAddrChange(e.target.value)}
                  />
                  {adapter.kind !== "desktop" ? (
                    <IconButton
                      className="iwr-icon-btn--compact iwr-cmdbar__scan"
                      label={t("app.connect.scanBtn")}
                      onClick={() => void onMobileScanClick()}
                    >
                      <QrCode size={15} aria-hidden />
                    </IconButton>
                  ) : null}
                </div>
                <span className="iwr-cmdbar__sep" aria-hidden="true" />
                <input
                  ref={passwordInputRef}
                  aria-label={t("app.connect.password")}
                  type="password"
                  autoComplete="off"
                  className="iwr-cmdbar__pw"
                  placeholder={
                    savedPasswordAvailable && !password
                      ? t("app.connect.savedProtectedPlaceholder")
                      : t("app.connect.passwordShort")
                  }
                  value={password}
                  onFocus={() => setBlinkyTransientMood("connect-pw-focus", "shy")}
                  onBlur={() => setBlinkyTransientMood("connect-pw-focus", null)}
                  onChange={(e) => {
                    setAuthError(null);
                    setPassword(e.target.value);
                  }}
                />
                <button
                  type="submit"
                  className="iwr-btn iwr-btn--primary iwr-cmdbar__submit"
                  disabled={busy || !normalizedAddr}
                  aria-busy={busy || undefined}
                >
                  <span>{busy ? t("common.connecting") : t("common.connect")}</span>
                  {busy ? <Loader2 size={13} className="iwr-spin" aria-hidden /> : <ArrowRight size={13} aria-hidden />}
                </button>
              </div>

              <div className="iwr-connect__controls">
                {!isScreenlessMode ? (
                  <div
                    className={useVirtualDisplay ? "iwr-snug-bar iwr-snug-bar--active" : "iwr-snug-bar"}
                    title={t("app.connect.virtualHint")}
                  >
                    <MonitorSmartphone size={12} aria-hidden className="iwr-snug-bar__icon" />
                    <label htmlFor={virtualSwitchId} className="iwr-snug-bar__title">
                      {t("app.connect.virtualToggle")}
                    </label>
                    <Switch id={virtualSwitchId} checked={useVirtualDisplay} onChange={setUseVirtualDisplay} />
                  </div>
                ) : null}

                <label htmlFor={modeId} className="iwr-sr-only">
                  {t("app.connect.mode")}
                </label>
                <SegmentedControl
                  id={modeId}
                  size="sm"
                  value={mode}
                  options={modeOptions}
                  onChange={setMode}
                  className="iwr-connect__mode-seg"
                />

                <label className="iwr-check iwr-connect__remember">
                  <input type="checkbox" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
                  <span>{t("app.connect.remember")}</span>
                </label>
              </div>

              <SmoothAccordion open={!isScreenlessMode && useVirtualDisplay} durationMs={220}>
                <div className="iwr-snug-bar__presets">
                  <span className="iwr-snug-bar__preset-label">{t("app.connect.virtualPreset")}</span>
                  <SegmentedControl
                    size="sm"
                    accent="snug"
                    groupLabel={t("app.connect.virtualPreset")}
                    value={activePreset}
                    options={presetOptions}
                    onChange={setVirtualDisplay}
                  />
                </div>
              </SmoothAccordion>

              {adapter.kind === "web" && remember ? <div className="iwr-connect__hint">{t("app.connect.rememberWebHint")}</div> : null}
              {scanError ? (
                <div className="iwr-banner iwr-banner--error" role="alert">
                  {scanError}
                </div>
              ) : null}
              {authError ? (
                <div className="iwr-banner iwr-banner--error" role="alert">
                  {authError}
                </div>
              ) : null}
              {errorKey ? (
                <div className="iwr-banner iwr-banner--error" role="alert">
                  {t(errorKey)}
                </div>
              ) : null}
            </form>
          </div>

          {/* Inner Card 2: Compact LAN Online & Recent Connections */}
          <div className="iwr-card iwr-connect__peers">
            <div className="iwr-connect__peers-scroll">
              {showLanSection ? (
                <section className="iwr-lan" aria-label={t("app.connect.lanTitle")}>
                  <div className="iwr-lan__header">
                    <div className="iwr-lan__title-group">
                      <Radio size={12} className="iwr-lan__icon" aria-hidden />
                      <h3 className="iwr-lan__title">{t("app.connect.lanTitle")}</h3>
                      <span className="iwr-tag iwr-tabular">{lanPeers.length}</span>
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
                      <RefreshCw size={11} className={probing ? "iwr-spin" : undefined} aria-hidden />
                      {t("app.connect.lanRefresh")}
                    </button>
                  </div>

                  {lanPeers.length === 0 ? (
                    <div className="iwr-empty-row">
                      <BlinkyScene kind={probing ? "probing" : "lan-empty"} size="xs" />
                      <p className="iwr-empty-inline">{t("app.connect.lanEmpty")}</p>
                    </div>
                  ) : (
                    <ul className="iwr-list">
                      {lanPeers.map((p) => {
                        const primary = p.addrs[0] ?? `127.0.0.1:${p.port}`;
                        const { displayName } = resolvePeerDisplayName(book, {
                          fingerprint: p.fingerprint,
                          addrs: p.addrs,
                          fallbackName: p.name,
                        });
                        const peerGuard = getPeerGuardStatus(p.fingerprint);
                        const desktopBlocked = Boolean(peerGuard && isDesktopScreenMode(mode));
                        return (
                          <li key={p.fingerprint} className="iwr-list__item">
                            <button
                              type="button"
                              className="iwr-list__main"
                              disabled={busy || desktopBlocked}
                              title={desktopBlocked && peerGuard ? t(loopGuardErrorKey(peerGuard)) : undefined}
                              onClick={() => void connectLanPeer(p)}
                            >
                              <span className="iwr-device-avatar">
                                <PlatformIcon platform={p.platform} size={13} />
                              </span>
                              <div className="iwr-list__meta iwr-list__meta--inline">
                                <div className="iwr-list__name-row">
                                  <span className="iwr-list__name">{displayName}</span>
                                  {renderPeerGuardBadge(peerGuard)}
                                </div>
                                <div className="iwr-list__sub-row">
                                  <span className="iwr-list__sub iwr-tabular">{primary}</span>
                                  <span className="iwr-list__fp iwr-tabular">{shortFingerprint(p.fingerprint)}</span>
                                </div>
                              </div>
                              <ArrowRight size={13} className="iwr-list__hint" aria-hidden />
                            </button>
                            <IconButton
                              className="iwr-icon-btn--compact"
                              label={t("app.devices.connectFile")}
                              disabled={busy}
                              onClick={() => void connectLanPeer(p, "file")}
                            >
                              <FolderOpen size={13} />
                            </IconButton>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </section>
              ) : null}

              <section className="iwr-recents" aria-label={t("app.recents.title")}>
                <div className="iwr-recents__header">
                  <h3 className="iwr-section-title">{t("app.recents.title")}</h3>
                  {recents.length > 0 ? <span className="iwr-tag iwr-tabular">{recents.length}</span> : null}
                </div>
                {recents.length === 0 ? (
                  <div className="iwr-empty-row">
                    <BlinkyScene kind="recents-empty" size="xs" />
                    <p className="iwr-empty-inline">{t("app.recents.empty")}</p>
                  </div>
                ) : (
                  <ul className="iwr-list">
                    {recents.map((r) => {
                      const { displayName } = resolvePeerDisplayName(book, {
                        fingerprint: r.fingerprint,
                        addr: r.addr,
                        altAddrs: r.altAddrs,
                        fallbackName: r.name,
                      });
                      const peerGuard = getPeerGuardStatus(r.fingerprint);
                      const desktopBlocked = Boolean(peerGuard && isDesktopScreenMode(mode));
                      return (
                      <li key={r.addr} className="iwr-list__item">
                        <button
                          type="button"
                          className="iwr-list__main"
                          disabled={busy || desktopBlocked}
                          title={desktopBlocked && peerGuard ? t(loopGuardErrorKey(peerGuard)) : undefined}
                          onClick={() => void connectRecent(r)}
                        >
                          <span className="iwr-device-avatar">
                            <PlatformIcon platform={r.platform} size={13} />
                          </span>
                          <div className="iwr-list__meta iwr-list__meta--inline">
                            <div className="iwr-list__name-row">
                              <span className="iwr-list__name">{displayName}</span>
                              {renderPeerGuardBadge(peerGuard)}
                            </div>
                            <div className="iwr-list__sub-row">
                              <span className="iwr-list__sub iwr-tabular">{r.addr}</span>
                              {r.fingerprint ? (
                                <span className="iwr-list__fp iwr-tabular">{shortFingerprint(r.fingerprint)}</span>
                              ) : null}
                            </div>
                          </div>
                          <Link2 size={12} className="iwr-list__hint" aria-hidden />
                        </button>
                        <IconButton
                          className="iwr-icon-btn--compact"
                          label={t("app.devices.connectFile")}
                          disabled={busy}
                          onClick={() => void connectRecent(r, "file")}
                        >
                          <FolderOpen size={13} />
                        </IconButton>
                        <IconButton
                          className="iwr-icon-btn--compact"
                          label={t("app.recents.remove")}
                          onClick={() => void adapter.removeRecent(r.addr).then(reloadRecents)}
                        >
                          <X size={13} />
                        </IconButton>
                      </li>
                      );
                    })}
                  </ul>
                )}
              </section>
            </div>
          </div>
        </>
      )}

      <QrScannerModal
        open={scannerOpen}
        onClose={() => setScannerOpen(false)}
        onDetected={handleScannedPayload}
      />
    </section>
  );
}
