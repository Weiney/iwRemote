import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Copy,
  Eye,
  EyeOff,
  Fingerprint,
  MonitorSmartphone,
  QrCode,
  RefreshCw,
  Shield,
  X,
} from "lucide-react";
import {
  buildRelayConnectEndpoint,
  hasWsScheme,
  type ActiveHostSession,
  type HostControl,
  type OsPermissionState,
  type PrivacyCurtainPolicy,
  type VirtualDisplayStatus,
} from "@iwr/protocol";
import { BlinkyMark, emitBlinkyReaction, setBlinkyTransientMood } from "../../../shared/BrandMascot";
import { useAdapter } from "../../../shared/context";
import { useT } from "../../../shared/i18n";
import { ModalPresence, OdometerCode, SegmentedControl, StatusPill, usePresence } from "../../../shared/primitives";
import { Dialog, Field, IconButton, Switch } from "../../components";
import { isActiveConnectedSession, shortFingerprint } from "../../format";
import { useCopy, useHostListenStatus, useLive, useSettings } from "../../hooks";
import { ShareLinkDialog } from "./ShareLinkDialog";
import { VirtualDisplayModal } from "./VirtualDisplayModal";
import { VirtualDisplaySetupModal } from "./VirtualDisplaySetupModal";

function needsGrant(s: OsPermissionState): boolean {
  return s === "denied" || s === "not-determined";
}

function extractHostFromAddr(addr: string): string {
  const trimmed = addr.trim().toLowerCase();
  const bracket = /^\[([^\]]+)\]/.exec(trimmed);
  if (bracket?.[1]) return bracket[1];
  const firstColon = trimmed.indexOf(":");
  const lastColon = trimmed.lastIndexOf(":");
  if (firstColon > 0 && firstColon === lastColon) {
    return trimmed.slice(0, lastColon);
  }
  return trimmed;
}

function hostAddrPriority(addr: string): number {
  if (hasWsScheme(addr)) return 5;
  const host = extractHostFromAddr(addr);
  if (host === "localhost" || host === "::1" || host.startsWith("127.")) return 6;
  if (host.startsWith("169.254.") || host.startsWith("fe80:")) return 5;
  if (host.includes(":")) return 4;
  if (
    host.startsWith("192.168.") ||
    host.startsWith("10.") ||
    /^172\.(1[6-9]|2\d|3[0-1])\./.test(host)
  ) {
    return 0;
  }
  if (/^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\./.test(host)) return 1;
  if (/^\d{1,3}(?:\.\d{1,3}){3}$/.test(host)) return 2;
  return 3;
}

/** Sorts host endpoints so private LAN/VPN IPv4 addresses appear before IPv6 and loopback. */
export function sortHostAddrs(addrs: readonly string[]): string[] {
  return addrs
    .map((addr, idx) => ({ addr, idx, prio: hostAddrPriority(addr) }))
    .sort((a, b) => a.prio - b.prio || a.idx - b.idx)
    .map((item) => item.addr);
}

/**
 * Sorts and filters host endpoints for compact UI display:
 * - Drops ULA IPv6 (`fc00::/7`: `fc*` / `fd*`) and link-local (`169.254.*`, `fe80:*`).
 * - When at least one non-loopback IPv4 address exists, hides raw IPv6 addresses to avoid SLAAC spam.
 * - On pure IPv6-only hosts, keeps at most the primary IPv6 address.
 */
export function filterDisplayHostAddrs(addrs: readonly string[]): string[] {
  const seen = new Set<string>();
  const filtered = sortHostAddrs(addrs).filter((addr) => {
    const trimmed = addr.trim();
    if (!trimmed || seen.has(trimmed) || hasWsScheme(trimmed)) return false;
    seen.add(trimmed);
    const host = extractHostFromAddr(trimmed);
    if (/^\[?f[cd][0-9a-f]{2}:/i.test(trimmed)) return false;
    if (host.startsWith("169.254.") || host.startsWith("fe80:")) return false;
    return true;
  });
  const hasNonLoopbackIpv4 = filtered.some((addr) => {
    const host = extractHostFromAddr(addr);
    return /^\d{1,3}(?:\.\d{1,3}){3}$/.test(host) && !host.startsWith("127.");
  });
  if (hasNonLoopbackIpv4) {
    return filtered.filter((addr) => !addr.trim().startsWith("["));
  }
  let keptIpv6 = false;
  return filtered.filter((addr) => {
    if (!addr.trim().startsWith("[")) return true;
    if (keptIpv6) return false;
    keptIpv6 = true;
    return true;
  });
}

/** "本机设备" Compact Ticket Card: identity + switch, LAN-first endpoints (+N collapse), odometer passcode, hairline metadata & pinned dual footer. */
export function HostCard({ host }: { host: HostControl }) {
  const t = useT();
  const adapter = useAdapter();
  const listenStatus = useHostListenStatus();
  const { settings, update } = useSettings();
  const [copied, copy] = useCopy();
  const triggerCopy = useCallback(
    (key: string, text: string) => {
      copy(key, text);
      emitBlinkyReaction("happy");
    },
    [copy],
  );
  const [show, setShow] = useState(false);
  const [allAddrsOpen, setAllAddrsOpen] = useState(false);
  const [pwDialog, setPwDialog] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const [vddModalOpen, setVddModalOpen] = useState(false);
  const [setupModalOpen, setSetupModalOpen] = useState(false);
  const [refreshingPw, setRefreshingPw] = useState(false);
  const [resettingPerm, setResettingPerm] = useState<"screen" | "accessibility" | "all" | null>(null);
  const [perms, setPerms] = useState<{ screen: OsPermissionState; accessibility: OsPermissionState } | null>(null);
  const privacyPolicyId = useId();
  const mountedRef = useRef(true);
  const refreshPwTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const initialVdEvaluatedRef = useRef(false);
  const autoOpenedRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (refreshPwTimerRef.current !== null) clearTimeout(refreshPwTimerRef.current);
    };
  }, []);

  const passwords = useLive(
    useCallback(() => host.getPasswords(), [host]),
    useCallback((cb: Parameters<HostControl["onPasswords"]>[0]) => host.onPasswords(cb), [host]),
  );

  const loadVdd = useCallback(() => host.getVirtualDisplayState!(), [host]);
  const subVdd = useCallback((cb: (s: VirtualDisplayStatus) => void) => host.onVirtualDisplayState!(cb), [host]);
  const hasVdd = Boolean(host.getVirtualDisplayState && host.onVirtualDisplayState);
  const vdState = useLive(hasVdd ? loadVdd : null, hasVdd ? subVdd : null);

  const loadSessions = useCallback(async () => host.listSessions(), [host]);
  const subSessions = useCallback((cb: (s: ActiveHostSession[]) => void) => host.onSessions(cb), [host]);
  const rawSessions = useLive(loadSessions, subSessions);
  const activeSessionCount = useMemo(
    () => (rawSessions ?? []).filter(isActiveConnectedSession).length,
    [rawSessions],
  );

  useEffect(() => {
    let alive = true;
    const refreshPerms = () => {
      host.getOsPermissions().then(
        (p) => {
          if (alive) setPerms(p);
        },
        () => {},
      );
    };
    refreshPerms();
    const offOsPermissions = host.onOsPermissions?.((next) => {
      if (alive) setPerms(next);
    });
    const onFocus = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      refreshPerms();
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onFocus);
    const pollTimer =
      adapter.platform === "macos"
        ? window.setInterval(() => {
            refreshPerms();
          }, 3000)
        : null;
    return () => {
      alive = false;
      offOsPermissions?.();
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onFocus);
      if (pollTimer !== null) window.clearInterval(pollTimer);
    };
  }, [adapter.platform, host]);

  const handleResetPermission = async (kind: "screen" | "accessibility" | "all") => {
    if (!host.resetOsPermissions || resettingPerm) return;
    setResettingPerm(kind);
    try {
      await host.resetOsPermissions(kind);
      const refreshed = await host.getOsPermissions();
      if (mountedRef.current) setPerms(refreshed);
    } catch {
      // Ignore reset error so user can still open System Settings
    } finally {
      if (mountedRef.current) setResettingPerm(null);
    }
  };

  const port = listenStatus?.port ?? settings.listenPort;
  const fingerprint = listenStatus?.fingerprint ?? "";
  const relayShareUrl = useMemo(() => {
    if (listenStatus?.relayUrl) return listenStatus.relayUrl;
    if (settings.relayUrl && fingerprint) {
      return buildRelayConnectEndpoint(settings.relayUrl, fingerprint) ?? undefined;
    }
    return undefined;
  }, [listenStatus?.relayUrl, settings.relayUrl, fingerprint]);
  const sortedAddrs = useMemo(
    () => sortHostAddrs((listenStatus?.addrs ?? []).filter((a) => !hasWsScheme(a))),
    [listenStatus?.addrs],
  );
  const displayAddrs = useMemo(() => filterDisplayHostAddrs(listenStatus?.addrs ?? []), [listenStatus?.addrs]);
  const effectiveAddrs = displayAddrs.length > 0 ? displayAddrs : sortedAddrs.length > 0 ? sortedAddrs : [`127.0.0.1:${port}`];
  const visibleAddrs = displayAddrs.slice(0, 2);
  const hiddenAddrCount = Math.max(0, displayAddrs.length - 2);
  const hasPortError = Boolean(listenStatus?.error);
  const isListening = Boolean(listenStatus?.listening ?? true) && settings.allowIncoming && !hasPortError;
  const tempPassword = passwords?.temp?.trim() ?? "";
  const canUseTempPassword = isListening && Boolean(tempPassword);

  useEffect(() => {
    setBlinkyTransientMood("host-pw-peek", show && canUseTempPassword ? "peek" : null);
    return () => {
      setBlinkyTransientMood("host-pw-peek", null);
    };
  }, [show, canUseTempPassword]);

  useEffect(() => {
    setBlinkyTransientMood("host-pw-refresh", refreshingPw ? "dizzy" : null);
    return () => {
      setBlinkyTransientMood("host-pw-refresh", null);
    };
  }, [refreshingPw]);
  const addrsInitializing = listenStatus === undefined;
  const passwordInitializing = passwords === undefined && isListening;

  const missing = perms ? (["screen", "accessibility"] as const).filter((k) => needsGrant(perms[k])) : [];
  const permLabel =
    missing.length === 2
      ? t("app.host.perm.bothShort")
      : missing[0] === "screen"
        ? t("app.host.perm.screenShort")
        : t("app.host.perm.accessibilityShort");
  const permTooltip = missing.map((k) => t(`app.host.perm.${k}`)).join("\n");
  const allAddrsPresence = usePresence(allAddrsOpen && displayAddrs.length > 0, 165);
  const pwPresence = usePresence(pwDialog, 165);
  const sharePresence = usePresence(shareOpen, 165);
  const vddPresence = usePresence(vddModalOpen && Boolean(vdState) && adapter.platform !== "macos", 165);
  const setupPresence = usePresence(setupModalOpen && Boolean(vdState), 165);
  const lastVdStateRef = useRef<VirtualDisplayStatus | null>(null);
  if (vdState) lastVdStateRef.current = vdState;
  const modalVdState = vdState ?? lastVdStateRef.current;

  useEffect(() => {
    if (!vdState) return;
    const dependencyInstalled = vdState.supported || vdState.snugInstalled === true;
    if (!initialVdEvaluatedRef.current) {
      initialVdEvaluatedRef.current = true;
      if (dependencyInstalled) {
        autoOpenedRef.current = true;
        return;
      }
    }
    if (autoOpenedRef.current || dependencyInstalled) {
      autoOpenedRef.current = true;
      return;
    }
    const startMinimized =
      typeof window !== "undefined" &&
      Boolean(
        (window as { __IWR_NATIVE_BOOT__?: { startMinimized?: boolean } }).__IWR_NATIVE_BOOT__
          ?.startMinimized,
      );
    const isConnectHash =
      typeof window !== "undefined" && /^#\/?connect(?:\?|$)/i.test(window.location.hash);
    const visible = typeof document === "undefined" || document.visibilityState !== "hidden";
    if (
      adapter.kind === "desktop" &&
      adapter.canHost &&
      (adapter.platform === "windows" || adapter.platform === "macos") &&
      settings.allowIncoming === true &&
      !settings.vddGuideSeen &&
      !startMinimized &&
      !isConnectHash &&
      visible &&
      perms !== null &&
      missing.length === 0
    ) {
      autoOpenedRef.current = true;
      setSetupModalOpen(true);
      void update({ vddGuideSeen: true });
    }
  }, [
    vdState,
    adapter.kind,
    adapter.canHost,
    adapter.platform,
    settings.allowIncoming,
    settings.vddGuideSeen,
    perms,
    missing.length,
    update,
  ]);

  const privacyPolicy: PrivacyCurtainPolicy =
    vdState?.privacyCurtainPolicy ??
    settings?.privacyCurtainPolicy ??
    (vdState?.privacyCurtainEnabled ? "always" : "off");
  const privacySupported = vdState?.privacyCurtainSupported !== false;
  const canSetPrivacy = Boolean(host.setPrivacyCurtainPolicy || host.setPrivacyCurtain);
  const privacyDisabled = !privacySupported || !canSetPrivacy;
  const privacyTooltip = vdState?.privacyCurtain
    ? `${t("app.host.privacyOn")} · ${t(`app.privacy.hint.${privacyPolicy}`)}`
    : t(`app.privacy.hint.${privacyPolicy}`);
  const applyPrivacyPolicy = (next: PrivacyCurtainPolicy) => {
    if (privacyDisabled) return;
    if (host.setPrivacyCurtainPolicy) {
      void host.setPrivacyCurtainPolicy(next);
    } else {
      void host.setPrivacyCurtain?.(next !== "off");
    }
  };

  return (
    <section className="iwr-card iwr-ticket iwr-host" aria-labelledby="iwr-host-title">
      <div className="iwr-ticket__top">
        <header className="iwr-ticket__header">
          <div className="iwr-ticket__identity">
            <h2 id="iwr-host-title" className="iwr-card__title">
              {t("app.host.title")}
            </h2>
            <div className="iwr-ticket__meta-row">
              {settings.deviceName ? (
                <span className="iwr-ticket__device-name" title={settings.deviceName}>
                  {settings.deviceName}
                </span>
              ) : null}
              {!settings.allowIncoming ? (
                <StatusPill className="iwr-ticket__status-pill" tone="neutral">
                  {t("app.host.paused")}
                </StatusPill>
              ) : hasPortError ? (
                <StatusPill className="iwr-ticket__status-pill" tone="danger">
                  {t("app.host.portError")}
                </StatusPill>
              ) : (
                <StatusPill className="iwr-ticket__status-pill" tone="online" dot pulse={activeSessionCount > 0}>
                  {t("app.host.listening", { port })}
                </StatusPill>
              )}
            </div>
          </div>

          <Switch
            ariaLabel={t("app.settings.allowIncoming")}
            checked={settings.allowIncoming}
            onChange={(allowIncoming) => void update({ allowIncoming })}
          />
        </header>

        {listenStatus?.error ? (
          <div className="iwr-banner iwr-banner--error iwr-ticket__banner" role="alert">
            <AlertTriangle size={14} aria-hidden />
            <span className="iwr-banner__text">{listenStatus.error}</span>
          </div>
        ) : null}

        {missing.length > 0 ? (
          <div className="iwr-perm-strip" role="alert">
            <AlertTriangle size={12} aria-hidden className="iwr-perm-strip__icon" />
            <span className="iwr-perm-strip__label" title={permTooltip}>
              {permLabel}
            </span>
            <div className="iwr-perm-strip__actions">
              {host.resetOsPermissions ? (
                <button
                  type="button"
                  className="iwr-perm-strip__reset"
                  disabled={resettingPerm !== null}
                  title={t("app.host.perm.resetHint")}
                  aria-label={t("app.host.perm.reset")}
                  onClick={() => void handleResetPermission(missing.length > 1 ? "all" : missing[0]!)}
                >
                  {t("app.host.perm.resetShort")}
                </button>
              ) : null}
              <button
                type="button"
                className="iwr-btn iwr-btn--compact iwr-btn--primary"
                title={t("app.host.perm.resetHint")}
                onClick={() => void host.openOsPermissionSettings(missing[0]!)}
              >
                {adapter.platform === "macos" ? t("app.host.perm.dragGrant") : t("app.host.perm.go")}
              </button>
            </div>
          </div>
        ) : null}
      </div>

      <div className="iwr-ticket__divider" aria-hidden="true" />

      <div className="iwr-ticket__body">
        <div className="iwr-ticket__section">
          <div className="iwr-host__tile-head">
            <span className="iwr-host__label">{t("app.host.addrs")}</span>
            {fingerprint ? (
              <button
                type="button"
                className="iwr-fp-pill iwr-tabular"
                aria-label={copied === "fp" ? t("common.copied") : t("app.host.copyFingerprint")}
                title={`${t("app.host.fingerprint")}: ${fingerprint}`}
                onClick={() => triggerCopy("fp", fingerprint)}
              >
                <Fingerprint size={11} aria-hidden />
                <span>{shortFingerprint(fingerprint)}</span>
                {copied === "fp" ? <Check size={10} aria-hidden /> : <Copy size={10} aria-hidden />}
              </button>
            ) : null}
          </div>

          <div className="iwr-host__addrs">
            {addrsInitializing ? (
              <div className="iwr-host__addrs-skeleton" aria-busy="true" aria-label={t("app.host.addrsEmpty")}>
                <span className="iwr-skeleton iwr-skeleton--chip" />
                <span className="iwr-skeleton iwr-skeleton--chip iwr-skeleton--chip-sm" />
              </div>
            ) : displayAddrs.length === 0 ? (
              <span className="iwr-empty-inline">{t("app.host.addrsEmpty")}</span>
            ) : (
              <>
                {visibleAddrs.map((addr) => {
                  const key = `addr:${addr}`;
                  const isCopied = copied === key;
                  return (
                    <button
                      key={addr}
                      type="button"
                      className="iwr-addr-chip iwr-tabular"
                      aria-label={isCopied ? t("common.copied") : t("app.host.copyAddr", { addr })}
                      title={isCopied ? t("common.copied") : t("app.host.copyAddr", { addr })}
                      onClick={() => triggerCopy(key, addr)}
                    >
                      <span className="iwr-addr-chip__text">{addr}</span>
                      {isCopied ? (
                        <Check size={11} className="iwr-addr-chip__icon" aria-hidden />
                      ) : (
                        <Copy size={11} className="iwr-addr-chip__icon" aria-hidden />
                      )}
                    </button>
                  );
                })}
                {hiddenAddrCount > 0 ? (
                  <button
                    type="button"
                    className="iwr-addr-more iwr-tabular"
                    aria-haspopup="dialog"
                    aria-expanded={allAddrsOpen}
                    aria-label={t("app.host.moreAddrs", { n: hiddenAddrCount })}
                    title={t("app.host.moreAddrs", { n: hiddenAddrCount })}
                    onClick={() => setAllAddrsOpen(true)}
                  >
                    {`+${hiddenAddrCount}`}
                  </button>
                ) : null}
              </>
            )}
          </div>
        </div>

        <div className="iwr-host__pw-row">
          <span className="iwr-host__label iwr-host__pw-label">{t("app.host.tempPassword")}</span>
          {passwordInitializing ? (
            <span className="iwr-skeleton iwr-skeleton--code" aria-busy="true" aria-label={t("app.host.tempPassword")} />
          ) : (
            <OdometerCode
              value={canUseTempPassword ? tempPassword : "—"}
              masked={canUseTempPassword ? !show : false}
              className="iwr-code iwr-code--password"
            />
          )}
          <div className="iwr-host__pw-actions">
            <IconButton
              className="iwr-icon-btn--compact"
              label={show ? t("app.host.hidePassword") : t("app.host.showPassword")}
              disabled={!canUseTempPassword}
              onClick={() => setShow(!show)}
            >
              {show ? <EyeOff size={14} /> : <Eye size={14} />}
            </IconButton>
            <IconButton
              className="iwr-icon-btn--compact"
              label={copied === "pw" ? t("common.copied") : t("app.host.copyPassword")}
              disabled={!canUseTempPassword}
              onClick={() => {
                if (canUseTempPassword) triggerCopy("pw", tempPassword);
              }}
            >
              {copied === "pw" ? <Check size={14} /> : <Copy size={14} />}
            </IconButton>
            <IconButton
              className="iwr-icon-btn--compact"
              label={t("app.host.refreshPassword")}
              disabled={!canUseTempPassword || refreshingPw}
              onClick={() => {
                if (!canUseTempPassword || refreshingPw) return;
                setRefreshingPw(true);
                const started = Date.now();
                void host.refreshTempPassword().finally(() => {
                  const wait = Math.max(0, 280 - (Date.now() - started));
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
              <RefreshCw size={14} className={refreshingPw ? "iwr-spin" : undefined} />
            </IconButton>
          </div>
        </div>

        <div className="iwr-host__permanent">
          <span className="iwr-host__label">{t("app.host.permanent")}</span>
          <span className={passwords?.hasPermanent ? "iwr-tag iwr-tag--ok" : "iwr-tag"}>
            {passwords?.hasPermanent ? t("app.host.permanentSet") : t("app.host.permanentUnset")}
          </span>
          <div className="iwr-host__permanent-actions">
            <button type="button" className="iwr-btn iwr-btn--link" onClick={() => setPwDialog(true)}>
              {passwords?.hasPermanent ? t("app.host.permanentChange") : t("app.host.permanentSetAction")}
            </button>
            {passwords?.hasPermanent ? (
              <button
                type="button"
                className="iwr-btn iwr-btn--link iwr-btn--danger"
                onClick={() => void host.setPermanentPassword(null)}
              >
                {t("app.host.permanentClear")}
              </button>
            ) : null}
          </div>
        </div>

        {vdState ? (
          <div className="iwr-host__vdd-bar">
            <div className="iwr-host__vdd-status">
              {adapter.platform === "macos" ? (
                <div className="iwr-host__vdd-slot" data-testid="host-snug-status">
                  {vdState.displays.length > 0 ? (
                    <StatusPill className="iwr-host__vdd-pill" tone="online" icon={<MonitorSmartphone size={11} aria-hidden />}>
                      {t("app.host.vdd.active", { n: vdState.displays.length })}
                    </StatusPill>
                  ) : vdState.snugRunning ? (
                    <>
                      <StatusPill className="iwr-host__vdd-pill" tone="snug" icon={<MonitorSmartphone size={11} aria-hidden />}>
                        {t("app.host.snug.running")}
                      </StatusPill>
                      <button
                        type="button"
                        className="iwr-btn iwr-btn--compact"
                        onClick={() => setSetupModalOpen(true)}
                      >
                        {t("app.host.vddGuide.shortGuide")}
                      </button>
                    </>
                  ) : vdState.snugInstalled ? (
                    <>
                      <button
                        type="button"
                        className="iwr-btn iwr-btn--compact"
                        onClick={() => void host.launchSnugCompanion?.()}
                      >
                        <MonitorSmartphone size={11} aria-hidden />
                        <span>{t("app.host.snug.launch")}</span>
                      </button>
                      <button
                        type="button"
                        className="iwr-btn iwr-btn--compact"
                        onClick={() => setSetupModalOpen(true)}
                      >
                        {t("app.host.vddGuide.shortGuide")}
                      </button>
                    </>
                  ) : vdState.supported ? (
                    <StatusPill className="iwr-host__vdd-pill" tone="neutral" icon={<MonitorSmartphone size={11} aria-hidden />}>
                      {t("app.host.vdd.ready")}
                    </StatusPill>
                  ) : (
                    <button
                      type="button"
                      className="iwr-btn iwr-btn--link iwr-host__snug-link"
                      onClick={() => setSetupModalOpen(true)}
                    >
                      <MonitorSmartphone size={11} aria-hidden />
                      <span>{t("app.host.snug.install")}</span>
                    </button>
                  )}
                </div>
              ) : vdState.supported ? (
                <StatusPill
                  className="iwr-host__vdd-pill"
                  tone={vdState.displays.length > 0 ? "online" : "neutral"}
                  icon={<MonitorSmartphone size={11} aria-hidden />}
                >
                  {vdState.displays.length > 0
                    ? t("app.host.vdd.active", { n: vdState.displays.length })
                    : t("app.host.vdd.ready")}
                </StatusPill>
              ) : !settings.vddBannerDismissed ? (
                <div className="iwr-vdd-guide-inline">
                  <MonitorSmartphone size={11} aria-hidden className="iwr-vdd-guide-inline__icon" />
                  <span className="iwr-vdd-guide-inline__text">
                    {adapter.platform === "linux"
                      ? t("app.host.vddGuide.inlineLinux")
                      : t("app.host.vddGuide.inlineWin")}
                  </span>
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--compact iwr-vdd-guide-inline__action"
                    onClick={() => setSetupModalOpen(true)}
                  >
                    {adapter.platform === "linux"
                      ? t("app.host.vddGuide.inlineActionLinux")
                      : t("app.host.vddGuide.inlineActionWin")}
                  </button>
                  <button
                    type="button"
                    className="iwr-vdd-guide-inline__dismiss"
                    aria-label={t("app.host.vddGuide.dismissInline")}
                    title={t("app.host.vddGuide.dismissInline")}
                    onClick={() => void update({ vddBannerDismissed: true })}
                  >
                    <X size={11} aria-hidden />
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="iwr-pill iwr-pill--warning iwr-host__vdd-pill iwr-vdd-pill-trigger"
                  onClick={() => setSetupModalOpen(true)}
                >
                  <MonitorSmartphone size={11} aria-hidden />
                  <span>
                    {adapter.platform === "linux"
                      ? t("app.host.vddGuide.pillLinux")
                      : t("app.host.vddGuide.pillWin")}
                  </span>
                </button>
              )}

              {vdState.privacyCurtain ? (
                <StatusPill
                  className="iwr-host__vdd-pill iwr-host__privacy-active-pill"
                  tone="snug"
                  icon={<Shield size={10} aria-hidden />}
                >
                  {t("app.host.privacyOn")}
                </StatusPill>
              ) : null}
            </div>

            <div
              className={
                vdState.privacyCurtain
                  ? "iwr-host__privacy iwr-host__privacy--active"
                  : "iwr-host__privacy"
              }
              title={privacyTooltip}
            >
              <label htmlFor={privacyPolicyId} className="iwr-host__privacy-label">
                <BlinkyMark size={14} variant="glyph" mood={vdState.privacyCurtain ? "privacy" : "ready"} />
                <span>{t("app.host.privacyCurtain")}</span>
              </label>
              <SegmentedControl
                id={privacyPolicyId}
                groupLabel={t("app.host.privacyCurtain")}
                size="sm"
                accent={vdState.privacyCurtain ? "snug" : "brand"}
                disabled={privacyDisabled}
                value={privacyPolicy}
                options={[
                  { value: "off", label: t("app.privacy.short.off"), title: t("app.privacy.hint.off") },
                  { value: "auto", label: t("app.privacy.short.auto"), title: t("app.privacy.hint.auto") },
                  { value: "always", label: t("app.privacy.short.always"), title: t("app.privacy.hint.always") },
                ]}
                onChange={applyPrivacyPolicy}
                className="iwr-host__privacy-seg"
              />
            </div>

            {vdState.displays.length > 0 ? (
              <div className="iwr-host__vdd-chips">
                {vdState.displays.map((d) => (
                  <span key={d.id} className="iwr-vdd-chip iwr-tabular">
                    <span className="iwr-vdd-chip__name">{d.name}</span>
                    <span className="iwr-vdd-chip__res">
                      {d.width}×{d.height}
                    </span>
                    {vdState.driver !== "companion" && adapter.platform !== "macos" ? (
                      <IconButton
                        label={t("app.host.vdd.removeItem", { name: d.name })}
                        className="iwr-icon-btn--compact iwr-icon-btn--danger"
                        onClick={() => void host.removeVirtualDisplay?.(d.id)}
                      >
                        <X size={11} />
                      </IconButton>
                    ) : null}
                  </span>
                ))}
              </div>
            ) : null}
          </div>
        ) : null}
      </div>

      <footer className="iwr-ticket__footer">
        <button
          type="button"
          className="iwr-btn iwr-ticket__footer-btn"
          onClick={() => setShareOpen(true)}
        >
          <QrCode size={13} aria-hidden />
          <span>{t("app.host.shareLink")}</span>
        </button>
        {vdState ? (
          adapter.platform === "macos" ? (
            <button
              type="button"
              className="iwr-btn iwr-ticket__footer-btn"
              onClick={() => setSetupModalOpen(true)}
            >
              <MonitorSmartphone size={13} aria-hidden />
              <span>{t("app.host.vddGuide.openMac")}</span>
            </button>
          ) : vdState.supported ? (
            <button
              type="button"
              className="iwr-btn iwr-ticket__footer-btn"
              onClick={() => setVddModalOpen(true)}
            >
              <MonitorSmartphone size={13} aria-hidden />
              <span>{t("app.host.vdd.openModal")}</span>
            </button>
          ) : (
            <button
              type="button"
              className="iwr-btn iwr-ticket__footer-btn"
              onClick={() => setSetupModalOpen(true)}
            >
              <MonitorSmartphone size={13} aria-hidden />
              <span>
                {adapter.platform === "linux"
                  ? t("app.host.vddGuide.openLinux")
                  : t("app.host.vdd.openModal")}
              </span>
            </button>
          )
        ) : null}
      </footer>

      {allAddrsPresence.present ? (
        <ModalPresence open={allAddrsOpen && displayAddrs.length > 0}>
          <Dialog title={t("app.host.allAddrsTitle")} width={360} onClose={() => setAllAddrsOpen(false)}>
            <div className="iwr-addr-dialog-list">
              {displayAddrs.map((addr) => {
                const key = `addr:${addr}`;
                const isCopied = copied === key;
                return (
                  <div key={addr} className="iwr-addr-dialog-row">
                    <span className="iwr-addr-dialog-row__addr iwr-mono iwr-tabular">{addr}</span>
                    <button
                      type="button"
                      className="iwr-btn iwr-btn--compact"
                      aria-label={isCopied ? t("common.copied") : t("app.host.copyAddr", { addr })}
                      onClick={() => triggerCopy(key, addr)}
                    >
                      {isCopied ? <Check size={12} aria-hidden /> : <Copy size={12} aria-hidden />}
                      <span>{isCopied ? t("common.copied") : t("common.copy")}</span>
                    </button>
                  </div>
                );
              })}
            </div>
          </Dialog>
        </ModalPresence>
      ) : null}
      {pwPresence.present ? (
        <ModalPresence open={pwDialog}>
          <PermanentPasswordDialog host={host} onClose={() => setPwDialog(false)} />
        </ModalPresence>
      ) : null}
      {sharePresence.present ? (
        <ModalPresence open={shareOpen}>
          <ShareLinkDialog
            addrs={effectiveAddrs}
            relayUrl={relayShareUrl}
            fingerprint={fingerprint || undefined}
            tempPassword={canUseTempPassword ? tempPassword : undefined}
            privacyCurtainSupported={vdState?.privacyCurtainSupported}
            vdSupported={vdState?.supported}
            onOpenVddSetup={() => {
              setShareOpen(false);
              setSetupModalOpen(true);
            }}
            onClose={() => setShareOpen(false)}
          />
        </ModalPresence>
      ) : null}
      {vddPresence.present && modalVdState && adapter.platform !== "macos" ? (
        <ModalPresence open={vddModalOpen && Boolean(vdState)}>
          <VirtualDisplayModal
            host={host}
            vdState={modalVdState}
            onOpenSetup={() => {
              setVddModalOpen(false);
              setSetupModalOpen(true);
            }}
            onClose={() => setVddModalOpen(false)}
          />
        </ModalPresence>
      ) : null}
      {setupPresence.present && modalVdState ? (
        <ModalPresence open={setupModalOpen && Boolean(vdState)}>
          <VirtualDisplaySetupModal
            host={host}
            vdState={modalVdState}
            perms={perms}
            onOpenVddCreate={
              adapter.platform !== "macos" ? () => setVddModalOpen(true) : undefined
            }
            onClose={() => setSetupModalOpen(false)}
          />
        </ModalPresence>
      ) : null}
    </section>
  );
}

export function PermanentPasswordDialog({ host, onClose }: { host: HostControl; onClose: () => void }) {
  const t = useT();
  const [pw, setPw] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    return () => {
      setBlinkyTransientMood("perm-pw-focus", null);
    };
  }, []);

  const submit = async () => {
    if (pw.length < 6) return setError(t("app.host.err.tooShort"));
    if (pw !== confirm) return setError(t("app.host.err.mismatch"));
    try {
      await host.setPermanentPassword(pw);
      onClose();
    } catch {
      setError(t("common.error"));
    }
  };

  return (
    <Dialog title={t("app.host.permanentDialogTitle")} onClose={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <Field label={t("app.host.newPassword")}>
          {(id) => (
            <input
              id={id}
              className="iwr-input"
              type="password"
              autoFocus
              value={pw}
              onFocus={() => setBlinkyTransientMood("perm-pw-focus", "shy")}
              onBlur={() => setBlinkyTransientMood("perm-pw-focus", null)}
              onChange={(e) => setPw(e.target.value)}
            />
          )}
        </Field>
        <Field label={t("app.host.confirmPassword")} error={error}>
          {(id) => (
            <input
              id={id}
              className="iwr-input"
              type="password"
              value={confirm}
              onFocus={() => setBlinkyTransientMood("perm-pw-focus", "shy")}
              onBlur={() => setBlinkyTransientMood("perm-pw-focus", null)}
              onChange={(e) => setConfirm(e.target.value)}
            />
          )}
        </Field>
        <div className="iwr-dialog__actions">
          <button type="button" className="iwr-btn" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button type="submit" className="iwr-btn iwr-btn--primary">
            {t("common.save")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
