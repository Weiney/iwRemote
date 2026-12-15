import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  Copy,
  Download,
  ExternalLink,
  Monitor,
  MonitorSmartphone,
  Play,
  RefreshCw,
  Terminal,
} from "lucide-react";
import type {
  HostControl,
  OsPermissionState,
  Platform,
  VirtualDisplayInstallTarget,
  VirtualDisplaySetupInfo,
  VirtualDisplayStatus,
} from "@iwr/protocol";
import { BlinkyMark, emitBlinkyReaction } from "../../../shared/BrandMascot";
import { useAdapter } from "../../../shared/context";
import { useT } from "../../../shared/i18n";
import {
  SegmentedControl,
  SmoothAccordion,
  SpringModal,
  StatusPill,
  type SegmentOption,
} from "../../../shared/primitives";
import { useCopy } from "../../hooks";

type LinuxDistro = "debian" | "fedora" | "arch";
type InstallFeedback = "launched" | "canceled" | "winget_unavailable" | "launch_failed";

const PARSEC_RELEASE_URL = "https://github.com/nomi-san/parsec-vdd/releases/latest";
const MTT_RELEASE_URL = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest";
const SNUG_RELEASE_URL = "https://github.com/zephyr4123/snug/releases/latest";
const SNUG_GITHUB_URL = "https://github.com/zephyr4123/snug";

const PARSEC_WINGET_CMD = "winget install -e --id Parsec.ParsecVDD";
const MTT_WINGET_CMD = "winget install -e --id VirtualDrivers.Virtual-Display-Driver";
const SNUG_XATTR_CMD = "xattr -cr /Applications/Snug.app";

const LINUX_DUMMY_CMDS: Record<LinuxDistro, string> = {
  debian: "sudo apt install -y xserver-xorg-video-dummy",
  fedora: "sudo dnf install -y xorg-x11-drv-dummy",
  arch: "sudo pacman -S --noconfirm xf86-video-dummy",
};

function needsGrant(s: OsPermissionState): boolean {
  return s === "denied" || s === "not-determined";
}

function deriveFallbackInfo(platform: Platform, status: VirtualDisplayStatus): VirtualDisplaySetupInfo {
  const ready =
    platform === "macos"
      ? status.displays.length > 0 ||
        Boolean(status.snugInstalled && status.snugRunning) ||
        (status.supported && !status.snugInstalled)
      : status.supported;
  return {
    platform,
    status,
    ready,
    ...(platform === "windows" ? { wingetAvailable: true } : {}),
    ...(typeof status.snugInstalled === "boolean" ? { snugInstalled: status.snugInstalled } : {}),
    ...(typeof status.snugRunning === "boolean" ? { snugRunning: status.snugRunning } : {}),
    ...(platform === "linux" ? { linuxDisplayEnv: "x11" as const } : {}),
    companionDisplays: status.displays.filter((d) => !d.primary),
  };
}

export interface VirtualDisplaySetupModalProps {
  host: HostControl;
  vdState: VirtualDisplayStatus;
  perms?: { screen: OsPermissionState; accessibility: OsPermissionState } | null;
  onOpenVddCreate?: () => void;
  onClose: () => void;
}

export function VirtualDisplaySetupModal({
  host,
  vdState,
  perms,
  onOpenVddCreate,
  onClose,
}: VirtualDisplaySetupModalProps) {
  const t = useT();
  const adapter = useAdapter();
  const [copied, copy] = useCopy();

  const [probedInfo, setProbedInfo] = useState<VirtualDisplaySetupInfo | null>(null);
  const [probing, setProbing] = useState(false);
  const [winDriver, setWinDriver] = useState<VirtualDisplayInstallTarget>("parsec-vdd");
  const [installing, setInstalling] = useState(false);
  const [installFeedback, setInstallFeedback] = useState<InstallFeedback | null>(null);
  const [hwAccordionOpen, setHwAccordionOpen] = useState(false);
  const [gatekeeperOpen, setGatekeeperOpen] = useState(false);
  const [launchingSnug, setLaunchingSnug] = useState(false);
  const [linuxDistro, setLinuxDistro] = useState<LinuxDistro>("debian");

  const mountedRef = useRef(true);
  const probingRef = useRef(false);
  const spinnerTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const vdStateRef = useRef(vdState);
  vdStateRef.current = vdState;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (spinnerTimerRef.current !== null) {
        clearTimeout(spinnerTimerRef.current);
        spinnerTimerRef.current = null;
      }
    };
  }, []);

  const triggerCopy = useCallback(
    (key: string, text: string) => {
      copy(key, text);
      emitBlinkyReaction("happy");
    },
    [copy],
  );

  const runProbe = useCallback(
    async (manual = false) => {
      if (probingRef.current) return;
      probingRef.current = true;
      const started = Date.now();
      if (manual && mountedRef.current) {
        if (spinnerTimerRef.current !== null) {
          clearTimeout(spinnerTimerRef.current);
          spinnerTimerRef.current = null;
        }
        setProbing(true);
      }

      try {
        const next = host.probeVirtualDisplaySetup
          ? await host.probeVirtualDisplaySetup()
          : deriveFallbackInfo(adapter.platform, vdStateRef.current);
        if (mountedRef.current) {
          setProbedInfo(next);
        }
      } catch {
        // Keep current info when transient probe fails
      } finally {
        probingRef.current = false;
        if (manual && mountedRef.current) {
          const wait = Math.max(0, 260 - (Date.now() - started));
          if (wait === 0) {
            setProbing(false);
          } else {
            spinnerTimerRef.current = setTimeout(() => {
              spinnerTimerRef.current = null;
              if (mountedRef.current) setProbing(false);
            }, wait);
          }
        }
      }
    },
    [adapter.platform, host],
  );

  useEffect(() => {
    void runProbe(false);
    const onVisibleProbe = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      void runProbe(false);
    };
    window.addEventListener("focus", onVisibleProbe);
    document.addEventListener("visibilitychange", onVisibleProbe);
    const timer = window.setInterval(() => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      void runProbe(false);
    }, 1800);
    return () => {
      window.removeEventListener("focus", onVisibleProbe);
      document.removeEventListener("visibilitychange", onVisibleProbe);
      window.clearInterval(timer);
    };
  }, [runProbe]);

  const vdKey = `${vdState.supported}:${vdState.driver}:${vdState.snugInstalled ?? ""}:${vdState.snugRunning ?? ""}:${vdState.displays.length}`;
  const prevVdKeyRef = useRef(vdKey);
  useEffect(() => {
    if (prevVdKeyRef.current === vdKey) return;
    prevVdKeyRef.current = vdKey;
    if (host.probeVirtualDisplaySetup) {
      void runProbe(false);
    } else {
      setProbedInfo(deriveFallbackInfo(adapter.platform, vdState));
    }
  }, [adapter.platform, host.probeVirtualDisplaySetup, runProbe, vdKey, vdState]);

  const fallbackInfo = useMemo(
    () => deriveFallbackInfo(adapter.platform, vdState),
    [adapter.platform, vdState],
  );
  const effectiveInfo = host.probeVirtualDisplaySetup ? (probedInfo ?? fallbackInfo) : fallbackInfo;
  const platform = effectiveInfo.platform;
  const isReady = effectiveInfo.ready;

  const prevReadyRef = useRef(isReady);
  useEffect(() => {
    if (!prevReadyRef.current && isReady) {
      emitBlinkyReaction("happy");
    }
    prevReadyRef.current = isReady;
  }, [isReady]);

  const driverLabel =
    effectiveInfo.snugRunning && effectiveInfo.status.driver === "none"
      ? t("app.host.vdd.driver.snug")
      : t(`app.host.vdd.driver.${effectiveInfo.status.driver}`);

  const subtitle =
    platform === "macos"
      ? t("app.host.vddGuide.modalSubtitleMac")
      : platform === "linux"
        ? t("app.host.vddGuide.modalSubtitleLinux")
        : t("app.host.vddGuide.modalSubtitleWin");

  // Windows helpers
  const winOptions = useMemo<SegmentOption<VirtualDisplayInstallTarget>[]>(
    () => [
      { value: "parsec-vdd", label: t("app.host.vddGuide.win.driver.parsec") },
      { value: "mtt-vdd", label: t("app.host.vddGuide.win.driver.mtt") },
    ],
    [t],
  );
  const winCmd = winDriver === "parsec-vdd" ? PARSEC_WINGET_CMD : MTT_WINGET_CMD;
  const winDownloadUrl = winDriver === "parsec-vdd" ? PARSEC_RELEASE_URL : MTT_RELEASE_URL;
  const canWingetInstall =
    effectiveInfo.wingetAvailable !== false && Boolean(host.installVirtualDisplayDriver);

  const handleWingetInstall = async () => {
    if (!host.installVirtualDisplayDriver || installing) return;
    setInstalling(true);
    setInstallFeedback(null);
    try {
      const res = await host.installVirtualDisplayDriver(winDriver);
      if (!mountedRef.current) return;
      if (res.launched) {
        setInstallFeedback("launched");
        void runProbe(true);
      } else if (res.error === "canceled") {
        setInstallFeedback("canceled");
      } else if (res.error === "winget_unavailable") {
        setInstallFeedback("winget_unavailable");
      } else {
        setInstallFeedback("launch_failed");
      }
    } catch {
      if (mountedRef.current) setInstallFeedback("launch_failed");
    } finally {
      if (mountedRef.current) setInstalling(false);
    }
  };

  const winStep2Connected =
    isReady ||
    (winDriver === "parsec-vdd"
      ? Boolean(effectiveInfo.parsecVddReady)
      : Boolean(effectiveInfo.mttVddReady));

  // macOS helpers
  const missingPerms = perms
    ? (["screen", "accessibility"] as const).filter((k) => needsGrant(perms[k]))
    : [];
  const permLabel =
    missingPerms.length === 2
      ? t("app.host.perm.bothShort")
      : missingPerms[0] === "screen"
        ? t("app.host.perm.screenShort")
        : t("app.host.perm.accessibilityShort");
  const permTooltip = missingPerms.map((k) => t(`app.host.perm.${k}`)).join("\n");
  const snugInstalled = Boolean(effectiveInfo.snugInstalled ?? vdState.snugInstalled);
  const snugRunning = Boolean(effectiveInfo.snugRunning ?? vdState.snugRunning);

  const handleLaunchSnug = async () => {
    if (!host.launchSnugCompanion || launchingSnug) return;
    setLaunchingSnug(true);
    try {
      await host.launchSnugCompanion();
      await runProbe(true);
    } finally {
      if (mountedRef.current) setLaunchingSnug(false);
    }
  };

  // Linux helpers
  const linuxEnv = effectiveInfo.linuxDisplayEnv ?? "x11";
  const linuxDistroOptions = useMemo<SegmentOption<LinuxDistro>[]>(
    () => [
      { value: "debian", label: t("app.host.vddGuide.linux.distro.debian") },
      { value: "fedora", label: t("app.host.vddGuide.linux.distro.fedora") },
      { value: "arch", label: t("app.host.vddGuide.linux.distro.arch") },
    ],
    [t],
  );
  const linuxCmd = LINUX_DUMMY_CMDS[linuxDistro];

  return (
    <SpringModal
      title={t("app.host.vddGuide.modalTitle")}
      subtitle={subtitle}
      headerIcon={<BlinkyMark size={20} mood={isReady ? "happy" : "ready"} />}
      width={472}
      onClose={onClose}
    >
      <div className="iwr-vdd-setup">
        <div className="iwr-vdd-setup__hero">
          {isReady ? (
            <div className="iwr-vdd-setup__ready-card">
              <CheckCircle2 size={18} aria-hidden className="iwr-vdd-setup__ready-icon" />
              <div className="iwr-vdd-setup__ready-body">
                <div className="iwr-vdd-setup__ready-title">
                  {t("app.host.vddGuide.readyTitle", { driver: driverLabel })}
                </div>
                <p className="iwr-vdd-setup__ready-desc">{t("app.host.vddGuide.readyDesc")}</p>
              </div>
            </div>
          ) : (
            <div className="iwr-vdd-setup__compare">
              <div className="iwr-vdd-setup__compare-card">
                <div className="iwr-vdd-setup__compare-head">
                  <Monitor size={14} aria-hidden />
                  <span>{t("app.host.vddGuide.heroCompareLeftTitle")}</span>
                </div>
                <p className="iwr-vdd-setup__compare-desc">
                  {t("app.host.vddGuide.heroCompareLeftDesc")}
                </p>
              </div>
              <div className="iwr-vdd-setup__compare-card iwr-vdd-setup__compare-card--target">
                <div className="iwr-vdd-setup__compare-head">
                  <MonitorSmartphone size={14} aria-hidden />
                  <span>{t("app.host.vddGuide.heroCompareRightTitle")}</span>
                </div>
                <p className="iwr-vdd-setup__compare-desc">
                  {t("app.host.vddGuide.heroCompareRightDesc")}
                </p>
              </div>
            </div>
          )}
        </div>

        {platform === "windows" ? (
          <div className="iwr-vdd-setup__steps">
            <SegmentedControl
              size="sm"
              accent="brand"
              groupLabel={t("app.host.vddGuide.win.step1Title")}
              value={winDriver}
              options={winOptions}
              onChange={(next) => {
                setWinDriver(next);
                setInstallFeedback(null);
              }}
            />

            <div className="iwr-vdd-setup__step">
              <div className="iwr-vdd-setup__step-head">
                <span className="iwr-vdd-setup__step-title">
                  {t("app.host.vddGuide.win.step1Title")}
                </span>
              </div>
              <p className="iwr-vdd-setup__step-desc">{t("app.host.vddGuide.win.step1Desc")}</p>

              <div className="iwr-vdd-setup__actions">
                {canWingetInstall ? (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--compact"
                    disabled={installing}
                    onClick={() => void handleWingetInstall()}
                  >
                    <Terminal size={12} aria-hidden />
                    <span>
                      {installing
                        ? t("app.host.vddGuide.win.wingetBusy")
                        : t("app.host.vddGuide.win.wingetBtn")}
                    </span>
                  </button>
                ) : null}
                <button
                  type="button"
                  className="iwr-btn iwr-btn--compact"
                  onClick={() => adapter.openExternal(winDownloadUrl)}
                >
                  <Download size={12} aria-hidden />
                  <span>{t("app.host.vddGuide.win.downloadBtn")}</span>
                </button>
              </div>

              <div className="iwr-vdd-setup__cmd">
                <code className="iwr-vdd-setup__cmd-code">{winCmd}</code>
                <button
                  type="button"
                  className="iwr-btn iwr-btn--compact"
                  aria-label={copied === `win:${winDriver}` ? t("common.copied") : t("common.copy")}
                  onClick={() => triggerCopy(`win:${winDriver}`, winCmd)}
                >
                  {copied === `win:${winDriver}` ? (
                    <Check size={12} aria-hidden />
                  ) : (
                    <Copy size={12} aria-hidden />
                  )}
                  <span>
                    {copied === `win:${winDriver}` ? t("common.copied") : t("common.copy")}
                  </span>
                </button>
              </div>

              {installFeedback ? (
                <div
                  className={
                    installFeedback === "launched" || installFeedback === "canceled"
                      ? "iwr-banner iwr-banner--info iwr-vdd-setup__feedback"
                      : "iwr-banner iwr-banner--warning iwr-vdd-setup__feedback"
                  }
                  role="status"
                >
                  <span className="iwr-banner__text">
                    {t(`app.host.vddGuide.win.feedback.${installFeedback}`)}
                  </span>
                </div>
              ) : null}
            </div>

            <div className="iwr-vdd-setup__step">
              <div className="iwr-vdd-setup__step-head">
                <span className="iwr-vdd-setup__step-title">
                  {t("app.host.vddGuide.win.step2Title")}
                </span>
                <div className="iwr-vdd-setup__actions">
                  <StatusPill
                    tone={probing ? "neutral" : winStep2Connected ? "online" : "warning"}
                  >
                    {probing
                      ? t("app.host.vddGuide.checking")
                      : winStep2Connected
                        ? t("app.host.vddGuide.connected")
                        : t("app.host.vddGuide.pending")}
                  </StatusPill>
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--compact"
                    disabled={probing}
                    onClick={() => void runProbe(true)}
                  >
                    <RefreshCw size={12} aria-hidden className={probing ? "iwr-spin" : undefined} />
                    <span>{t("app.host.vddGuide.recheck")}</span>
                  </button>
                </div>
              </div>
              <p className="iwr-vdd-setup__step-desc">{t("app.host.vddGuide.win.step2Desc")}</p>

              <div className="iwr-vdd-setup__disclosure">
                <button
                  type="button"
                  className="iwr-vdd-setup__disclosure-btn"
                  aria-expanded={hwAccordionOpen}
                  onClick={() => setHwAccordionOpen((prev) => !prev)}
                >
                  <span>{t("app.host.vddGuide.win.hardwareTitle")}</span>
                  <ChevronDown
                    size={14}
                    aria-hidden
                    className={
                      hwAccordionOpen
                        ? "iwr-accordion-trigger__chevron iwr-accordion-trigger__chevron--open"
                        : "iwr-accordion-trigger__chevron"
                    }
                  />
                </button>
                <SmoothAccordion open={hwAccordionOpen}>
                  <div className="iwr-vdd-setup__disclosure-body">
                    {effectiveInfo.companionDisplays.length > 0 ? (
                      <>
                        <p className="iwr-vdd-setup__step-desc">
                          {t("app.host.vddGuide.win.hardwareDetected", {
                            n: effectiveInfo.companionDisplays.length,
                          })}
                        </p>
                        <div className="iwr-vdd-setup__companion-list">
                          {effectiveInfo.companionDisplays.map((d) => (
                            <span key={d.id} className="iwr-vdd-chip iwr-tabular">
                              <span className="iwr-vdd-chip__name">{d.name}</span>
                              <span className="iwr-vdd-chip__res">
                                {d.width}×{d.height}
                              </span>
                            </span>
                          ))}
                        </div>
                      </>
                    ) : (
                      <p className="iwr-vdd-setup__step-desc">
                        {t("app.host.vddGuide.win.hardwareEmpty")}
                      </p>
                    )}
                  </div>
                </SmoothAccordion>
              </div>
            </div>
          </div>
        ) : platform === "macos" ? (
          <div className="iwr-vdd-setup__steps">
            {missingPerms.length > 0 ? (
              <div className="iwr-perm-strip iwr-vdd-setup__perm-strip" role="alert">
                <AlertTriangle size={12} aria-hidden className="iwr-perm-strip__icon" />
                <span className="iwr-perm-strip__label" title={permTooltip}>
                  {permLabel}
                </span>
                <div className="iwr-perm-strip__actions">
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--compact"
                    title={t("app.host.perm.resetHint")}
                    onClick={() => void host.openOsPermissionSettings(missingPerms[0]!)}
                  >
                    {t("app.host.perm.dragGrant")}
                  </button>
                </div>
              </div>
            ) : null}

            <div className="iwr-vdd-setup__step">
              <div className="iwr-vdd-setup__step-head">
                <span className="iwr-vdd-setup__step-title">
                  {t("app.host.vddGuide.mac.step1Title")}
                </span>
                <StatusPill tone={snugInstalled ? "online" : "warning"}>
                  {snugInstalled
                    ? t("app.host.vddGuide.installed")
                    : t("app.host.vddGuide.pending")}
                </StatusPill>
              </div>
              <p className="iwr-vdd-setup__step-desc">{t("app.host.vddGuide.mac.step1Desc")}</p>
              <div className="iwr-vdd-setup__actions">
                <button
                  type="button"
                  className="iwr-btn iwr-btn--compact"
                  onClick={() => adapter.openExternal(SNUG_RELEASE_URL)}
                >
                  <Download size={12} aria-hidden />
                  <span>{t("app.host.vddGuide.mac.downloadDmg")}</span>
                </button>
                <button
                  type="button"
                  className="iwr-btn iwr-btn--compact"
                  onClick={() => adapter.openExternal(SNUG_GITHUB_URL)}
                >
                  <ExternalLink size={12} aria-hidden />
                  <span>{t("app.host.vddGuide.mac.githubHome")}</span>
                </button>
              </div>

              <div className="iwr-vdd-setup__disclosure">
                <button
                  type="button"
                  className="iwr-vdd-setup__disclosure-btn"
                  aria-expanded={gatekeeperOpen}
                  onClick={() => setGatekeeperOpen((prev) => !prev)}
                >
                  <span>{t("app.host.vddGuide.mac.gatekeeperTitle")}</span>
                  <ChevronDown
                    size={14}
                    aria-hidden
                    className={
                      gatekeeperOpen
                        ? "iwr-accordion-trigger__chevron iwr-accordion-trigger__chevron--open"
                        : "iwr-accordion-trigger__chevron"
                    }
                  />
                </button>
                <SmoothAccordion open={gatekeeperOpen}>
                  <div className="iwr-vdd-setup__disclosure-body">
                    <p className="iwr-vdd-setup__step-desc">
                      {t("app.host.vddGuide.mac.gatekeeperDesc")}
                    </p>
                    <div className="iwr-vdd-setup__cmd">
                      <code className="iwr-vdd-setup__cmd-code">{SNUG_XATTR_CMD}</code>
                      <button
                        type="button"
                        className="iwr-btn iwr-btn--compact"
                        aria-label={copied === "mac:xattr" ? t("common.copied") : t("common.copy")}
                        onClick={() => triggerCopy("mac:xattr", SNUG_XATTR_CMD)}
                      >
                        {copied === "mac:xattr" ? (
                          <Check size={12} aria-hidden />
                        ) : (
                          <Copy size={12} aria-hidden />
                        )}
                        <span>
                          {copied === "mac:xattr" ? t("common.copied") : t("common.copy")}
                        </span>
                      </button>
                    </div>
                  </div>
                </SmoothAccordion>
              </div>
            </div>

            <div className="iwr-vdd-setup__step">
              <div className="iwr-vdd-setup__step-head">
                <span className="iwr-vdd-setup__step-title">
                  {t("app.host.vddGuide.mac.step2Title")}
                </span>
                <StatusPill tone={snugRunning ? "online" : snugInstalled ? "warning" : "neutral"}>
                  {snugRunning
                    ? t("app.host.vddGuide.running")
                    : snugInstalled
                      ? t("app.host.vddGuide.waitingLaunch")
                      : t("app.host.vddGuide.waitingInstall")}
                </StatusPill>
              </div>
              <p className="iwr-vdd-setup__step-desc">{t("app.host.vddGuide.mac.step2Desc")}</p>
              <div className="iwr-vdd-setup__actions">
                <button
                  type="button"
                  className="iwr-btn iwr-btn--compact"
                  disabled={!snugInstalled || snugRunning || launchingSnug}
                  onClick={() => void handleLaunchSnug()}
                >
                  <Play size={12} aria-hidden />
                  <span>{t("app.host.snug.launch")}</span>
                </button>
                <button
                  type="button"
                  className="iwr-btn iwr-btn--compact"
                  disabled={probing}
                  onClick={() => void runProbe(true)}
                >
                  <RefreshCw size={12} aria-hidden className={probing ? "iwr-spin" : undefined} />
                  <span>{t("app.host.vddGuide.recheck")}</span>
                </button>
              </div>
            </div>

            <div className="iwr-vdd-setup__step">
              <div className="iwr-vdd-setup__step-head">
                <span className="iwr-vdd-setup__step-title">
                  {t("app.host.vddGuide.mac.step3Title")}
                </span>
                <StatusPill tone={isReady ? "online" : "neutral"}>
                  {isReady
                    ? t("app.host.vddGuide.readyBadge")
                    : t("app.host.vddGuide.waitingReady")}
                </StatusPill>
              </div>
              <p className="iwr-vdd-setup__step-desc">
                {effectiveInfo.snugConfiguredScreens !== undefined ||
                effectiveInfo.status.displays.length > 0
                  ? t("app.host.vddGuide.mac.step3Desc", {
                      n: effectiveInfo.snugConfiguredScreens ?? effectiveInfo.status.displays.length,
                      active: effectiveInfo.status.displays.length,
                    })
                  : t("app.host.vddGuide.mac.step3DescFallback")}
              </p>
              {effectiveInfo.companionDisplays.length > 0 && !snugInstalled ? (
                <p className="iwr-vdd-setup__step-desc">
                  {t("app.host.vddGuide.mac.companionNote")}
                </p>
              ) : null}
            </div>
          </div>
        ) : (
          <div className="iwr-vdd-setup__steps">
            <div className="iwr-vdd-setup__env-row">
              <span>{t("app.host.vddGuide.linux.envLabel")}</span>
              <StatusPill tone="brand">{t(`app.host.vddGuide.linux.env.${linuxEnv}`)}</StatusPill>
            </div>

            <div className="iwr-vdd-setup__step">
              <div className="iwr-vdd-setup__step-head">
                <span className="iwr-vdd-setup__step-title">
                  {t("app.host.vddGuide.linux.hwTitle")}
                </span>
              </div>
              <p className="iwr-vdd-setup__step-desc">{t("app.host.vddGuide.linux.hwDesc")}</p>
            </div>

            <div className="iwr-vdd-setup__step">
              <div className="iwr-vdd-setup__step-head">
                <span className="iwr-vdd-setup__step-title">
                  {t("app.host.vddGuide.linux.swTitle")}
                </span>
              </div>
              <p className="iwr-vdd-setup__step-desc">{t("app.host.vddGuide.linux.swDesc")}</p>
              <SegmentedControl
                size="sm"
                accent="brand"
                groupLabel={t("app.host.vddGuide.linux.swTitle")}
                value={linuxDistro}
                options={linuxDistroOptions}
                onChange={setLinuxDistro}
              />
              <div className="iwr-vdd-setup__cmd">
                <code className="iwr-vdd-setup__cmd-code">{linuxCmd}</code>
                <button
                  type="button"
                  className="iwr-btn iwr-btn--compact"
                  aria-label={copied === `linux:${linuxDistro}` ? t("common.copied") : t("common.copy")}
                  onClick={() => triggerCopy(`linux:${linuxDistro}`, linuxCmd)}
                >
                  {copied === `linux:${linuxDistro}` ? (
                    <Check size={12} aria-hidden />
                  ) : (
                    <Copy size={12} aria-hidden />
                  )}
                  <span>
                    {copied === `linux:${linuxDistro}` ? t("common.copied") : t("common.copy")}
                  </span>
                </button>
              </div>
            </div>
          </div>
        )}

        <div className="iwr-dialog__actions">
          {isReady ? (
            <>
              {platform === "windows" && onOpenVddCreate ? (
                <button
                  type="button"
                  className="iwr-btn"
                  onClick={() => {
                    onClose();
                    onOpenVddCreate();
                  }}
                >
                  {t("app.host.vddGuide.tryCreate")}
                </button>
              ) : null}
              <button type="button" className="iwr-btn iwr-btn--primary" onClick={onClose}>
                {t("app.host.vddGuide.done")}
              </button>
            </>
          ) : (
            <>
              <button type="button" className="iwr-btn" onClick={onClose}>
                {t("app.host.vddGuide.skip")}
              </button>
              {platform === "windows" ? (
                canWingetInstall &&
                installFeedback !== "launched" &&
                installFeedback !== "winget_unavailable" &&
                installFeedback !== "launch_failed" ? (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--primary"
                    disabled={installing}
                    onClick={() => void handleWingetInstall()}
                  >
                    {installing
                      ? t("app.host.vddGuide.win.wingetBusy")
                      : t("app.host.vddGuide.win.wingetBtn")}
                  </button>
                ) : installFeedback === "launched" ? (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--primary"
                    disabled={probing}
                    onClick={() => void runProbe(true)}
                  >
                    {t("app.host.vddGuide.recheck")}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--primary"
                    onClick={() => adapter.openExternal(winDownloadUrl)}
                  >
                    {t("app.host.vddGuide.win.downloadBtn")}
                  </button>
                )
              ) : platform === "macos" ? (
                !snugInstalled ? (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--primary"
                    onClick={() => adapter.openExternal(SNUG_RELEASE_URL)}
                  >
                    {t("app.host.vddGuide.mac.downloadDmg")}
                  </button>
                ) : !snugRunning ? (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--primary"
                    disabled={launchingSnug}
                    onClick={() => void handleLaunchSnug()}
                  >
                    {t("app.host.snug.launch")}
                  </button>
                ) : (
                  <button
                    type="button"
                    className="iwr-btn iwr-btn--primary"
                    disabled={probing}
                    onClick={() => void runProbe(true)}
                  >
                    {t("app.host.vddGuide.recheck")}
                  </button>
                )
              ) : (
                <button type="button" className="iwr-btn iwr-btn--primary" onClick={onClose}>
                  {t("app.host.vddGuide.gotIt")}
                </button>
              )}
            </>
          )}
        </div>
      </div>
    </SpringModal>
  );
}
