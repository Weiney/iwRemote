import { Fragment, useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { ChevronDown, MonitorSmartphone, ShieldCheck } from "lucide-react";
import {
  MAX_CUSTOM_FPS,
  MIN_CUSTOM_FPS,
  ULTRA_QUALITY,
  isUltraQuality,
  normalizeRelayBaseUrl,
  resolveQuality,
  type AutoLockPolicy,
  type CloseBehavior,
  type CodecPreference,
  type HostControl,
  type KeyboardPopupMode,
  type Language,
  type OutputScalePermille,
  type PrivacyCurtainPolicy,
  type QualityPreset,
  type ScaleMode,
  type Settings,
  type TempPasswordPolicy,
  type ThemeSetting,
  type TouchMode,
  type VirtualDisplayStatus,
  type WinlogonServiceStatus,
} from "@iwr/protocol";
import { BlinkyMark } from "../../shared/BrandMascot";
import { useAdapter } from "../../shared/context";
import { useT } from "../../shared/i18n";
import { ModalPresence, SegmentedControl, SelectPopover, SmoothAccordion, StatusPill, usePresence } from "../../shared/primitives";
import { Switch } from "../components";
import { isValidListenPort } from "../format";
import { useLive, useSettings } from "../hooks";
import { PermanentPasswordDialog } from "./home/HostCard";
import { VirtualDisplaySetupModal } from "./home/VirtualDisplaySetupModal";
import { SoftwareUpdateSection } from "./SoftwareUpdateSection";

const LANGUAGES: Language[] = ["zh-CN", "en"];
const THEMES: ThemeSetting[] = ["light", "dark", "system"];
const CLOSE_BEHAVIORS: readonly CloseBehavior[] = ["ask", "minimize", "quit"] as const;
const AUTO_LOCK_POLICIES: readonly AutoLockPolicy[] = ["auto", "always", "if_was_locked", "never"] as const;
const PRIVACY_CURTAIN_POLICIES: readonly PrivacyCurtainPolicy[] = ["auto", "always", "off"] as const;
const TEMP_POLICIES: TempPasswordPolicy[] = ["after-session", "never", "manual"];
const PERMISSIONS = ["control", "clipboard", "files", "audio", "terminal"] as const;
type QualityChoice = QualityPreset | "ultra";
const QUALITY_CHOICES: readonly QualityChoice[] = ["smooth", "balanced", "hd", "ultra", "custom"];
const CODECS: CodecPreference[] = ["auto", "jpeg", "png", "h264"];
const SCALE_MODES: ScaleMode[] = ["fit", "original", "stretch"];
const OUTPUT_SCALE_OPTIONS: readonly OutputScalePermille[] = [1000, 500];
const TOUCH_MODES: TouchMode[] = ["inertial", "touchpad", "touch"];
const KEYBOARD_POPUP_MODES: KeyboardPopupMode[] = ["auto", "pill", "manual"];

const clamp = (n: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, n));

/** "设置": Compact narrow personal preferences card + collapsible "高级选项" accordion drawer. */
export function SettingsPage() {
  const t = useT();
  const adapter = useAdapter();
  const { settings: s, update } = useSettings();
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [pwDialog, setPwDialog] = useState(false);
  const [vddSetupDialog, setVddSetupDialog] = useState(false);

  const save = (patch: Partial<Settings>) => void update(patch);
  const q = s.quality;
  const [customExpanded, setCustomExpanded] = useState(() => q.preset === "custom" && !isUltraQuality(q));
  useEffect(() => {
    if (q.preset !== "custom") {
      setCustomExpanded(false);
    } else if (!isUltraQuality(q)) {
      setCustomExpanded(true);
    }
  }, [q]);
  const selectedQuality: QualityChoice =
    customExpanded && q.preset === "custom"
      ? "custom"
      : isUltraQuality(q)
        ? "ultra"
        : q.preset;
  const custom = selectedQuality === "custom";
  const isDesktop = adapter.kind === "desktop";
  const isMobile = adapter.kind === "mobile";
  const canHost = adapter.canHost && adapter.kind !== "mobile";
  const host = canHost ? adapter.host : undefined;

  const loadPasswords = useCallback(() => host!.getPasswords(), [host]);
  const subPasswords = useCallback((cb: Parameters<HostControl["onPasswords"]>[0]) => host!.onPasswords(cb), [host]);
  const passwords = useLive(host ? loadPasswords : null, host ? subPasswords : null);

  const loadVdd = useCallback(() => host!.getVirtualDisplayState!(), [host]);
  const subVdd = useCallback((cb: (s: VirtualDisplayStatus) => void) => host!.onVirtualDisplayState!(cb), [host]);
  const hasVdd = Boolean(host?.getVirtualDisplayState && host?.onVirtualDisplayState);
  const vdState = useLive(hasVdd ? loadVdd : null, hasVdd ? subVdd : null);

  const hasPermanent = passwords ? passwords.hasPermanent : s.permanentPasswordSet;
  const pwPresence = usePresence(pwDialog && Boolean(host), 165);
  const vddSetupPresence = usePresence(vddSetupDialog && Boolean(host && vdState), 165);
  const lastVdStateRef = useRef<VirtualDisplayStatus | null>(null);
  if (vdState) lastVdStateRef.current = vdState;
  const modalVdState = vdState ?? lastVdStateRef.current;
  const showWinlogon = canHost && adapter.platform === "windows" && Boolean(host?.getWinlogonServiceStatus);
  const [winlogonStatus, setWinlogonStatus] = useState<WinlogonServiceStatus | null>(null);
  const [winlogonBusy, setWinlogonBusy] = useState(false);

  useEffect(() => {
    if (!showWinlogon || !host?.getWinlogonServiceStatus) {
      setWinlogonStatus(null);
      return;
    }
    let alive = true;
    void host
      .getWinlogonServiceStatus()
      .then((st) => {
        if (alive) setWinlogonStatus(st);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [showWinlogon, host]);

  const handleInstallWinlogon = async () => {
    if (!host?.installWinlogonService || winlogonBusy) return;
    setWinlogonBusy(true);
    try {
      const st = await host.installWinlogonService();
      setWinlogonStatus(st);
    } finally {
      setWinlogonBusy(false);
    }
  };

  const setPreset = (choice: QualityChoice) => {
    if (choice === "ultra") {
      setCustomExpanded(false);
      save({ quality: { ...ULTRA_QUALITY, codec: q.codec } });
    } else if (choice === "custom") {
      const cur = resolveQuality(q);
      setCustomExpanded(true);
      save({ quality: { preset: "custom", codec: q.codec, bitrateKbps: cur.maxBitrateKbps, fps: cur.maxFps } });
    } else {
      setCustomExpanded(false);
      save({ quality: { preset: choice, codec: q.codec } });
    }
  };

  const showHostCard = canHost;

  return (
    <div className={isMobile ? "iwr-page iwr-settings iwr-m-settings" : "iwr-page iwr-settings"}>
      <h1 className="iwr-sr-only">{t("app.settings.title")}</h1>

      {isMobile ? (
        <div className="iwr-m-settings-groups">
          {/* Group 1: 触控与输入 */}
          <section className="iwr-m-settings-group" aria-label={t("app.settings.section.input")}>
            <h2 className="iwr-sr-only">{t("app.settings.section.input")}</h2>
            <div className="iwr-m-section-caption" aria-hidden="true">
              {t("app.settings.section.input")}
            </div>
            <div className="iwr-card iwr-m-settings-card">
              <div className="iwr-settings__rows">
                <SelectSetting
                  label={t("app.settings.touchMode")}
                  hint={t(`app.settings.touchHint.${s.viewer.touchMode}`)}
                  value={s.viewer.touchMode}
                  control="segmented"
                  options={TOUCH_MODES.map((v) => [v, t(`app.settings.touch.${v}`)])}
                  onChange={(touchMode) => save({ viewer: { ...s.viewer, touchMode } })}
                />
                <SelectSetting
                  label={t("app.settings.keyboardPopupMode")}
                  hint={
                    (s.viewer.keyboardPopupMode ?? "auto") === "auto"
                      ? t("app.settings.keyboardPopupHintMobile.auto")
                      : t(`app.settings.keyboardPopupHint.${s.viewer.keyboardPopupMode ?? "auto"}`)
                  }
                  value={s.viewer.keyboardPopupMode ?? "auto"}
                  control="segmented"
                  options={KEYBOARD_POPUP_MODES.map((v) => [v, t(`app.settings.keyboardPopup.${v}`)])}
                  onChange={(keyboardPopupMode) => save({ viewer: { ...s.viewer, keyboardPopupMode } })}
                />
                <SwitchSetting
                  label={t("app.settings.clipboardSync")}
                  checked={s.clipboardSync}
                  onChange={(clipboardSync) => save({ clipboardSync })}
                />
              </div>
            </div>
          </section>

          {/* Group 2: 画面与显示 */}
          <section className="iwr-m-settings-group" aria-label={t("app.settings.section.display")}>
            <h2 className="iwr-sr-only">{t("app.settings.section.display")}</h2>
            <div className="iwr-m-section-caption" aria-hidden="true">
              {t("app.settings.section.display")}
            </div>
            <div className="iwr-card iwr-m-settings-card">
              <div className="iwr-settings__rows">
                <SelectSetting
                  label={t("app.settings.quality")}
                  hint={t("app.settings.qualityHint")}
                  value={selectedQuality}
                  control="segmented"
                  options={QUALITY_CHOICES.map((v) => [v, t(`app.quality.${v}`)])}
                  onChange={setPreset}
                />
                <SmoothAccordion open={custom} durationMs={220}>
                  <div className="iwr-settings__custom-rows">
                    <NumberSetting
                      label={t("app.settings.bitrate")}
                      value={Math.round((q.bitrateKbps ?? 8000) / 1000)}
                      min={1}
                      max={100}
                      onCommit={(mbps) => save({ quality: { ...q, bitrateKbps: mbps * 1000 } })}
                    />
                    <NumberSetting
                      label={t("app.settings.fps")}
                      value={q.fps ?? 60}
                      min={MIN_CUSTOM_FPS}
                      max={MAX_CUSTOM_FPS}
                      onCommit={(fps) => save({ quality: { ...q, fps } })}
                    />
                  </div>
                </SmoothAccordion>

                <SelectSetting
                  label={t("app.settings.resolution")}
                  hint={t("app.settings.resolutionHint")}
                  value={String(s.viewer.outputScalePermille ?? 1000)}
                  control="segmented"
                  options={OUTPUT_SCALE_OPTIONS.map((v) => [String(v), t(`app.resolution.${v}`)])}
                  onChange={(v) =>
                    save({
                      viewer: {
                        ...s.viewer,
                        outputScalePermille: (Number(v) === 500 ? 500 : 1000) as OutputScalePermille,
                      },
                    })
                  }
                />
                <SelectSetting
                  label={t("app.settings.scaleMode")}
                  hint={t("app.settings.scaleModeHint")}
                  value={s.viewer.scaleMode}
                  control="segmented"
                  options={SCALE_MODES.map((v) => [v, t(`app.scale.${v}`)])}
                  onChange={(scaleMode) => save({ viewer: { ...s.viewer, scaleMode } })}
                />
                <SelectSetting
                  label={t("app.settings.codec")}
                  value={q.codec}
                  control="segmented"
                  options={CODECS.map((v) => [
                    v,
                    v === "auto" ? t("app.codec.auto") : v === "h264" ? t("app.codec.h264") : v.toUpperCase(),
                  ])}
                  onChange={(codec) => save({ quality: { ...q, codec } })}
                />
                <SwitchSetting
                  label={t("app.settings.showStats")}
                  checked={s.viewer.showStats}
                  onChange={(showStats) => save({ viewer: { ...s.viewer, showStats } })}
                />
              </div>
            </div>
          </section>

          {/* Group 3: 安全与锁屏 */}
          <section className="iwr-m-settings-group" aria-label={t("app.settings.section.security")}>
            <h2 className="iwr-sr-only">{t("app.settings.section.security")}</h2>
            <div className="iwr-m-section-caption" aria-hidden="true">
              {t("app.settings.section.security")}
            </div>
            <div className="iwr-card iwr-m-settings-card">
              <div className="iwr-settings__rows">
                <SwitchSetting
                  label={t("app.settings.requireAuthForSavedPassword")}
                  hint={t("app.settings.requireAuthForSavedPasswordHintMobile")}
                  checked={Boolean(s.requireAuthForSavedPassword)}
                  onChange={(requireAuthForSavedPassword) => save({ requireAuthForSavedPassword })}
                />
              </div>
            </div>
          </section>

          {/* Group 4: 外观与设备 */}
          <section className="iwr-m-settings-group" aria-label={t("app.settings.section.appearance")}>
            <h2 className="iwr-sr-only">{t("app.settings.section.appearance")}</h2>
            <div className="iwr-m-section-caption" aria-hidden="true">
              {t("app.settings.section.appearance")}
            </div>
            <div className="iwr-card iwr-m-settings-card">
              <div className="iwr-settings__rows">
                <SelectSetting
                  label={t("app.settings.theme")}
                  hint={t("app.settings.themeHint")}
                  value={s.theme}
                  control="segmented"
                  options={THEMES.map((v) => [v, t(`app.theme.${v}`)])}
                  onChange={(theme) => save({ theme })}
                />
                <SelectSetting
                  label={t("app.settings.language")}
                  hint={t("app.settings.languageHint")}
                  value={s.language}
                  control="segmented"
                  options={LANGUAGES.map((v) => [v, t(`app.lang.${v}`)])}
                  onChange={(language) => save({ language })}
                />
                <TextSetting
                  label={t("app.settings.deviceName")}
                  value={s.deviceName}
                  validate={(v) => (v ? null : t("app.settings.err.deviceName"))}
                  onCommit={(deviceName) => save({ deviceName })}
                />
              </div>
            </div>
          </section>
          <SoftwareUpdateSection mobile />
        </div>
      ) : (
        <>
          {/* Core Personal Preferences: Symmetrical 2-Column Bento on Desktop */}
          <div className={showHostCard ? "iwr-settings__bento" : "iwr-settings__bento iwr-settings__bento--single"}>
            {showHostCard ? (
              <section className="iwr-card iwr-settings__section iwr-settings__core">
                <h2 className="iwr-settings__card-title">{t("app.settings.section.host")}</h2>
                <div className="iwr-settings__rows">
                  {isDesktop && canHost ? (
                    <SwitchSetting
                      label={t("app.settings.autoStart")}
                      hint={t("app.settings.autoStartHint")}
                      checked={s.autoStart}
                      onChange={(autoStart) => save({ autoStart })}
                    />
                  ) : null}

                  {isDesktop ? (
                    <SelectSetting
                      label={t("app.settings.closeBehavior")}
                      hint={t("app.settings.closeBehaviorHint")}
                      value={s.closeBehavior}
                      control="popover"
                      options={CLOSE_BEHAVIORS.map((v) => [v, t(`app.closeBehavior.${v}`)])}
                      onChange={(closeBehavior) => save({ closeBehavior })}
                    />
                  ) : null}

                  {canHost ? (
                    <SwitchSetting
                      label={t("app.settings.allowIncoming")}
                      hint={t("app.settings.allowIncomingHint")}
                      checked={s.allowIncoming}
                      onChange={(allowIncoming) => save({ allowIncoming })}
                    />
                  ) : null}

                  {canHost ? (
                    <Row label={t("app.settings.acceptMethods")} hint={t("app.settings.acceptMethodsHint")}>
                      <div className="iwr-checks">
                        {(["password", "approve"] as const).map((m) => {
                          const other = m === "password" ? "approve" : "password";
                          const isLastChecked = s.acceptMethods[m] && !s.acceptMethods[other];
                          return (
                            <CheckItem
                              key={m}
                              label={t(`app.settings.accept.${m}`)}
                              checked={s.acceptMethods[m]}
                              disabled={isLastChecked}
                              onChange={(v) => {
                                if (!v && isLastChecked) return;
                                save({ acceptMethods: { ...s.acceptMethods, [m]: v } });
                              }}
                            />
                          );
                        })}
                      </div>
                    </Row>
                  ) : null}

                  {host ? (
                    <Row label={t("app.host.permanent")} hint={t("app.settings.permanentHint")}>
                      <div className="iwr-setting__inline-group">
                        <span className={hasPermanent ? "iwr-tag iwr-tag--ok" : "iwr-tag"}>
                          {hasPermanent ? t("app.host.permanentSet") : t("app.host.permanentUnset")}
                        </span>
                        <button type="button" className="iwr-btn iwr-btn--link" onClick={() => setPwDialog(true)}>
                          {hasPermanent ? t("app.host.permanentChange") : t("app.host.permanentSetAction")}
                        </button>
                        {hasPermanent ? (
                          <button
                            type="button"
                            className="iwr-btn iwr-btn--link iwr-btn--danger"
                            onClick={() => void host.setPermanentPassword(null)}
                          >
                            {t("app.host.permanentClear")}
                          </button>
                        ) : null}
                      </div>
                    </Row>
                  ) : null}
                </div>
              </section>
            ) : null}

            <section className="iwr-card iwr-settings__section iwr-settings__core">
              <h2 className="iwr-settings__card-title">{t("app.settings.section.display")}</h2>
              <div className="iwr-settings__rows">
                <SelectSetting
                  label={t("app.settings.quality")}
                  hint={t("app.settings.qualityHint")}
                  value={selectedQuality}
                  control="segmented"
                  options={QUALITY_CHOICES.map((v) => [v, t(`app.quality.${v}`)])}
                  onChange={setPreset}
                />
                <SmoothAccordion open={custom} durationMs={220}>
                  <div className="iwr-settings__custom-rows">
                    <NumberSetting
                      label={t("app.settings.bitrate")}
                      value={Math.round((q.bitrateKbps ?? 8000) / 1000)}
                      min={1}
                      max={100}
                      onCommit={(mbps) => save({ quality: { ...q, bitrateKbps: mbps * 1000 } })}
                    />
                    <NumberSetting
                      label={t("app.settings.fps")}
                      value={q.fps ?? 60}
                      min={MIN_CUSTOM_FPS}
                      max={MAX_CUSTOM_FPS}
                      onCommit={(fps) => save({ quality: { ...q, fps } })}
                    />
                  </div>
                </SmoothAccordion>

                <SelectSetting
                  label={t("app.settings.scaleMode")}
                  hint={t("app.settings.scaleModeHint")}
                  value={s.viewer.scaleMode}
                  options={SCALE_MODES.map((v) => [v, t(`app.scale.${v}`)])}
                  onChange={(scaleMode) => save({ viewer: { ...s.viewer, scaleMode } })}
                />

                <SelectSetting
                  label={t("app.settings.theme")}
                  hint={t("app.settings.themeHint")}
                  value={s.theme}
                  options={THEMES.map((v) => [v, t(`app.theme.${v}`)])}
                  onChange={(theme) => save({ theme })}
                />

                <SelectSetting
                  label={t("app.settings.language")}
                  hint={t("app.settings.languageHint")}
                  value={s.language}
                  options={LANGUAGES.map((v) => [v, t(`app.lang.${v}`)])}
                  onChange={(language) => save({ language })}
                />
              </div>
            </section>
          </div>

          <SoftwareUpdateSection />

          {/* Collapsible Advanced Options Drawer */}
          <section className="iwr-card iwr-settings__section iwr-settings__advanced">
            <button
              type="button"
              className="iwr-accordion-trigger"
              data-testid="settings-advanced-toggle"
              aria-expanded={advancedOpen}
              onClick={() => setAdvancedOpen((prev) => !prev)}
            >
              <div className="iwr-accordion-trigger__text">
                <span className="iwr-accordion-trigger__title">{t("app.settings.advanced")}</span>
                <span className="iwr-accordion-trigger__hint">
                  {(canHost ? t("app.settings.advancedHint") : t("app.settings.advancedHintClient"))
                    .split(" · ")
                    .map((seg, idx) => (
                      <Fragment key={seg}>
                        {idx > 0 ? " · " : null}
                        <span className="iwr-accordion-trigger__hint-seg">{seg}</span>
                      </Fragment>
                    ))}
                </span>
              </div>
              <span className="iwr-accordion-trigger__icon" aria-hidden>
                <ChevronDown
                  size={15}
                  aria-hidden
                  className={
                    advancedOpen
                      ? "iwr-accordion-trigger__chevron iwr-accordion-trigger__chevron--open"
                      : "iwr-accordion-trigger__chevron"
                  }
                />
              </span>
            </button>

            <SmoothAccordion open={advancedOpen} durationMs={240}>
              <section className="iwr-settings__subcard">
                <h3 className="iwr-settings__card-title">{t("app.settings.section.security")}</h3>
                <div className="iwr-settings__rows">
                  {showHostCard ? (
                    <>
                      <SelectSetting
                        label={t("app.settings.autoLockOnDisconnect")}
                        hint={t("app.settings.autoLockOnDisconnectHint")}
                        value={s.autoLockOnDisconnect ?? "auto"}
                        control="segmented"
                        options={AUTO_LOCK_POLICIES.map((v) => [v, t(`app.autoLock.${v}`)])}
                        onChange={(autoLockOnDisconnect) => save({ autoLockOnDisconnect })}
                      />
                      <SelectSetting
                        label={t("app.settings.privacyCurtainPolicy")}
                        hint={t("app.settings.privacyCurtainPolicyHint")}
                        value={s.privacyCurtainPolicy ?? vdState?.privacyCurtainPolicy ?? "auto"}
                        control="segmented"
                        disabled={vdState?.privacyCurtainSupported === false}
                        options={PRIVACY_CURTAIN_POLICIES.map((v) => [
                          v,
                          t(`app.privacyPolicy.${v}`),
                          t(`app.privacy.hint.${v}`),
                        ])}
                        onChange={(privacyCurtainPolicy) => {
                          save({ privacyCurtainPolicy });
                          if (host?.setPrivacyCurtainPolicy) {
                            void host.setPrivacyCurtainPolicy(privacyCurtainPolicy);
                          } else if (host?.setPrivacyCurtain) {
                            void host.setPrivacyCurtain(privacyCurtainPolicy !== "off");
                          }
                        }}
                      />
                      <SwitchSetting
                        label={t("app.settings.allowRemoteUnlock")}
                        hint={t(
                          adapter.platform === "macos"
                            ? "app.settings.allowRemoteUnlockHintMac"
                            : "app.settings.allowRemoteUnlockHint",
                        )}
                        checked={s.allowRemoteUnlock ?? true}
                        onChange={(allowRemoteUnlock) => save({ allowRemoteUnlock })}
                      />
                      {showWinlogon ? (
                        <Row
                          label={t("app.settings.winlogonService")}
                          hint={winlogonStatus?.error || t("app.settings.winlogonServiceHint")}
                        >
                          <div className="iwr-setting__inline-group">
                            <StatusPill
                              tone={winlogonStatus?.running ? "online" : "warning"}
                              icon={<ShieldCheck size={11} aria-hidden />}
                            >
                              {winlogonStatus?.running
                                ? t("app.settings.winlogon.running")
                                : t("app.settings.winlogon.stopped")}
                            </StatusPill>
                            {!winlogonStatus?.running && host?.installWinlogonService ? (
                              <button
                                type="button"
                                className="iwr-btn iwr-btn--small"
                                disabled={winlogonBusy}
                                onClick={() => void handleInstallWinlogon()}
                              >
                                {winlogonBusy
                                  ? t("app.settings.winlogon.enabling")
                                  : t("app.settings.winlogon.enable")}
                              </button>
                            ) : null}
                          </div>
                        </Row>
                      ) : null}
                    </>
                  ) : null}
                  <SwitchSetting
                    label={t("app.settings.requireAuthForSavedPassword")}
                    hint={t("app.settings.requireAuthForSavedPasswordHint")}
                    checked={Boolean(s.requireAuthForSavedPassword)}
                    onChange={(requireAuthForSavedPassword) => save({ requireAuthForSavedPassword })}
                  />
                </div>
              </section>
              <div className="iwr-settings__rows iwr-settings__advanced-body">
                <TextSetting
                  label={t("app.settings.deviceName")}
                  value={s.deviceName}
                  validate={(v) => (v ? null : t("app.settings.err.deviceName"))}
                  onCommit={(deviceName) => save({ deviceName })}
                />
                {canHost ? (
                  <>
                    <PortSetting
                      label={t("app.settings.listenPort")}
                      hint={t("app.settings.listenPortHint")}
                      value={s.listenPort}
                      errorText={t("app.settings.err.listenPort")}
                      onCommit={(listenPort) => update({ listenPort })}
                    />
                    <SwitchSetting
                      label={t("app.settings.lanDiscovery")}
                      hint={t("app.settings.lanDiscoveryHint")}
                      checked={s.lanDiscovery}
                      onChange={(lanDiscovery) => save({ lanDiscovery })}
                    />
                    <TextSetting
                      label={t("app.settings.relayUrl")}
                      hint={t("app.settings.relayUrlHint")}
                      placeholder={t("app.settings.relayUrlPlaceholder")}
                      value={s.relayUrl ?? ""}
                      validate={(v) => (!v || normalizeRelayBaseUrl(v) ? null : t("app.settings.err.relayUrl"))}
                      onCommit={(v) => save({ relayUrl: v ? (normalizeRelayBaseUrl(v) ?? v) : "" })}
                    />
                    <TextSetting
                      label={t("app.settings.relayToken")}
                      hint={t("app.settings.relayTokenHint")}
                      inputType="password"
                      value={s.relayToken ?? ""}
                      validate={() => null}
                      onCommit={(relayToken) => save({ relayToken })}
                    />
                  </>
                ) : null}
                <SwitchSetting
                  label={t("app.settings.clipboardSync")}
                  checked={s.clipboardSync}
                  onChange={(clipboardSync) => save({ clipboardSync })}
                />
                {canHost ? (
                  <SwitchSetting
                    label={t("app.settings.shareAudio")}
                    checked={s.shareAudio}
                    onChange={(shareAudio) => save({ shareAudio })}
                  />
                ) : null}

                {canHost ? (
                  <>
                    <Row label={t("app.settings.permissions")}>
                      <div className="iwr-checks">
                        {PERMISSIONS.map((p) => (
                          <CheckItem
                            key={p}
                            label={t(`app.perm.${p}`)}
                            checked={s.defaultPermissions[p] ?? true}
                            onChange={(v) => save({ defaultPermissions: { ...s.defaultPermissions, [p]: v } })}
                          />
                        ))}
                      </div>
                    </Row>
                    <SelectSetting
                      label={t("app.settings.tempPolicy")}
                      value={s.tempPasswordPolicy}
                      options={TEMP_POLICIES.map((v) => [v, t(`app.tempPolicy.${v}`)])}
                      onChange={(tempPasswordPolicy) => save({ tempPasswordPolicy })}
                    />
                    {vdState ? (
                      <Row
                        label={t("app.settings.vddDriver")}
                        hint={t(
                          adapter.platform === "macos"
                            ? "app.host.vdd.driverHintMac"
                            : adapter.platform === "linux"
                              ? "app.host.vdd.driverHintLinux"
                              : "app.host.vdd.driverHint",
                        )}
                      >
                        <div className="iwr-setting__inline-group">
                          <StatusPill
                            tone={vdState.supported ? "online" : "warning"}
                            icon={<MonitorSmartphone size={11} aria-hidden />}
                          >
                            {t(`app.host.vdd.driver.${vdState.driver}`)}
                          </StatusPill>
                          <button
                            type="button"
                            className="iwr-btn iwr-btn--compact"
                            onClick={() => setVddSetupDialog(true)}
                          >
                            {!vdState.supported ||
                            (adapter.platform === "macos" &&
                              vdState.snugInstalled &&
                              !vdState.snugRunning)
                              ? t("app.host.vddGuide.open")
                              : t("app.host.vddGuide.viewGuide")}
                          </button>
                        </div>
                      </Row>
                    ) : null}
                  </>
                ) : null}

                <SelectSetting
                  label={t("app.settings.touchMode")}
                  hint={t(`app.settings.touchHint.${s.viewer.touchMode}`)}
                  value={s.viewer.touchMode}
                  options={TOUCH_MODES.map((v) => [v, t(`app.settings.touch.${v}`)])}
                  onChange={(touchMode) => save({ viewer: { ...s.viewer, touchMode } })}
                />
                <SelectSetting
                  label={t("app.settings.keyboardPopupMode")}
                  hint={t(`app.settings.keyboardPopupHint.${s.viewer.keyboardPopupMode ?? "auto"}`)}
                  value={s.viewer.keyboardPopupMode ?? "auto"}
                  control="segmented"
                  options={KEYBOARD_POPUP_MODES.map((v) => [v, t(`app.settings.keyboardPopup.${v}`)])}
                  onChange={(keyboardPopupMode) => save({ viewer: { ...s.viewer, keyboardPopupMode } })}
                />
                <SelectSetting
                  label={t("app.settings.resolution")}
                  hint={t("app.settings.resolutionHint")}
                  value={String(s.viewer.outputScalePermille ?? 1000)}
                  control="segmented"
                  options={OUTPUT_SCALE_OPTIONS.map((v) => [String(v), t(`app.resolution.${v}`)])}
                  onChange={(v) =>
                    save({
                      viewer: {
                        ...s.viewer,
                        outputScalePermille: (Number(v) === 500 ? 500 : 1000) as OutputScalePermille,
                      },
                    })
                  }
                />
                <SelectSetting
                  label={t("app.settings.codec")}
                  value={q.codec}
                  options={CODECS.map((v) => [
                    v,
                    v === "auto" ? t("app.codec.auto") : v === "h264" ? t("app.codec.h264") : v.toUpperCase(),
                  ])}
                  onChange={(codec) => save({ quality: { ...q, codec } })}
                />
                <SwitchSetting
                  label={t("app.settings.showStats")}
                  checked={s.viewer.showStats}
                  onChange={(showStats) => save({ viewer: { ...s.viewer, showStats } })}
                />
                <Row label={t("app.settings.version")}>
                  <span className="iwr-mono iwr-tabular">
                    {t("app.brand")} {adapter.appVersion}
                  </span>
                </Row>
              </div>
            </SmoothAccordion>
          </section>
        </>
      )}

      <footer className="iwr-settings__footer" data-testid="settings-footer">
        <span className="iwr-settings__footer-brand iwr-mono iwr-tabular">
          <BlinkyMark
            size={16}
            variant="glyph"
            mood="ready"
            interactive
            pokeLabel={t("app.brand.poke")}
            onPoke={(combo) => {
              adapter.triggerHaptic?.(combo >= 3 ? "medium" : "light");
            }}
          />
          <span>
            {t("app.brand")} {adapter.appVersion}
          </span>
        </span>
        <span>{t("app.settings.footerMeta")}</span>
      </footer>

      {pwPresence.present && host ? (
        <ModalPresence open={pwDialog}>
          <PermanentPasswordDialog host={host} onClose={() => setPwDialog(false)} />
        </ModalPresence>
      ) : null}
      {vddSetupPresence.present && host && modalVdState ? (
        <ModalPresence open={vddSetupDialog && Boolean(vdState)}>
          <VirtualDisplaySetupModal
            host={host}
            vdState={modalVdState}
            onClose={() => setVddSetupDialog(false)}
          />
        </ModalPresence>
      ) : null}
    </div>
  );
}

function Row(props: { label: string; htmlFor?: string; hint?: string; error?: string | null; rowClassName?: string; children: ReactNode }) {
  return (
    <div className={props.rowClassName ? `iwr-setting ${props.rowClassName}` : "iwr-setting"}>
      <div className="iwr-setting__text">
        {props.htmlFor ? (
          <label className="iwr-setting__label" htmlFor={props.htmlFor}>
            {props.label}
          </label>
        ) : (
          <span className="iwr-setting__label">{props.label}</span>
        )}
        {props.hint ? <span className="iwr-setting__hint">{props.hint}</span> : null}
      </div>
      <div className="iwr-setting__control">
        {props.children}
        {props.error ? (
          <div className="iwr-field__error" role="alert">
            {props.error}
          </div>
        ) : null}
      </div>
    </div>
  );
}

/** Validated listenPort (1024..65535) committed on blur / Enter; out-of-range values show an alert and do not save. */
function PortSetting(props: {
  label: string;
  hint?: string;
  value: number;
  errorText: string;
  onCommit: (v: number) => Promise<unknown> | void;
}) {
  const id = useId();
  const [draft, setDraft] = useState(String(props.value));
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setDraft(String(props.value));
    setError(null);
  }, [props.value]);

  const commit = async () => {
    const trimmed = draft.trim();
    if (!/^\d+$/.test(trimmed)) {
      setError(props.errorText);
      return;
    }
    const n = Number(trimmed);
    if (!isValidListenPort(n)) {
      setError(props.errorText);
      return;
    }
    setError(null);
    setDraft(String(n));
    if (n !== props.value) {
      try {
        await props.onCommit(n);
      } catch (err) {
        setDraft(String(props.value));
        setError(err instanceof Error && err.message ? err.message : props.errorText);
      }
    }
  };

  return (
    <Row label={props.label} htmlFor={id} hint={props.hint} error={error}>
      <input
        id={id}
        className={`iwr-input iwr-input--number iwr-tabular ${error ? "iwr-input--invalid" : ""}`.trim()}
        type="number"
        inputMode="numeric"
        min={1024}
        max={65535}
        value={draft}
        aria-invalid={error ? true : undefined}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => void commit()}
        onKeyDown={(e) => {
          if (e.key === "Enter") void commit();
        }}
      />
    </Row>
  );
}

/** Text input committed on blur / Enter; invalid values show an error and are not saved. */
function TextSetting(props: {
  label: string;
  hint?: string;
  placeholder?: string;
  inputType?: "text" | "password";
  value: string;
  validate: (v: string) => string | null;
  onCommit: (v: string) => void;
}) {
  const id = useId();
  const [draft, setDraft] = useState(props.value);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setDraft(props.value);
    setError(null);
  }, [props.value]);

  const commit = () => {
    const v = draft.trim();
    const err = props.validate(v);
    setError(err);
    if (!err) {
      setDraft(v);
      if (v !== props.value) props.onCommit(v);
    }
  };

  return (
    <Row label={props.label} htmlFor={id} hint={props.hint} error={error} rowClassName="iwr-setting--text">
      <input
        id={id}
        type={props.inputType ?? "text"}
        placeholder={props.placeholder}
        className={error ? "iwr-input iwr-input--invalid" : "iwr-input"}
        value={draft}
        aria-invalid={error ? true : undefined}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") commit();
        }}
      />
    </Row>
  );
}

/** Number input committed on blur / Enter, clamped to [min, max]. */
function NumberSetting(props: { label: string; value: number; min: number; max: number; onCommit: (v: number) => void }) {
  const id = useId();
  const [draft, setDraft] = useState(String(props.value));
  useEffect(() => setDraft(String(props.value)), [props.value]);

  const commit = () => {
    const n = Number.parseInt(draft, 10);
    const v = Number.isFinite(n) ? clamp(n, props.min, props.max) : props.value;
    setDraft(String(v));
    if (v !== props.value) props.onCommit(v);
  };

  return (
    <Row label={props.label} htmlFor={id} hint={`${props.min}–${props.max}`} rowClassName="iwr-setting--number">
      <input
        id={id}
        className="iwr-input iwr-input--number iwr-tabular"
        type="number"
        inputMode="numeric"
        min={props.min}
        max={props.max}
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === "Enter") commit();
        }}
      />
    </Row>
  );
}

function SelectSetting<T extends string>(props: {
  label: string;
  hint?: string;
  value: T;
  options: ([T, string] | [T, string, string])[];
  accent?: "brand" | "snug";
  control?: "auto" | "popover" | "segmented";
  disabled?: boolean;
  onChange: (v: T) => void;
}) {
  const id = useId();
  const mapped = useMemo(
    () => props.options.map(([value, label, title]) => ({ value, label, ...(title ? { title } : {}) })),
    [props.options],
  );
  const usePopover =
    props.control === "popover" || (props.control !== "segmented" && mapped.length > 4);

  return (
    <Row label={props.label} htmlFor={id} hint={props.hint} rowClassName={!usePopover ? "iwr-setting--stacked" : undefined}>
      {usePopover ? (
        <SelectPopover
          id={id}
          ariaLabel={props.label}
          value={props.value}
          options={mapped}
          disabled={props.disabled}
          onChange={props.onChange}
        />
      ) : (
        <SegmentedControl
          id={id}
          groupLabel={props.label}
          size="sm"
          accent={props.accent}
          disabled={props.disabled}
          value={props.value}
          options={mapped}
          onChange={props.onChange}
        />
      )}
    </Row>
  );
}

function SwitchSetting(props: { label: string; hint?: string; checked: boolean; onChange: (v: boolean) => void }) {
  const id = useId();
  return (
    <Row label={props.label} htmlFor={id} hint={props.hint} rowClassName="iwr-setting--switch">
      <Switch id={id} checked={props.checked} onChange={props.onChange} />
    </Row>
  );
}

function CheckItem(props: { label: string; checked: boolean; disabled?: boolean; onChange: (v: boolean) => void }) {
  return (
    <label
      className={[
        "iwr-check-pill",
        props.checked ? "iwr-check-pill--active" : "",
        props.disabled ? "iwr-check-pill--disabled" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <input
        type="checkbox"
        checked={props.checked}
        disabled={props.disabled}
        onChange={(e) => props.onChange(e.target.checked)}
      />
      <span>{props.label}</span>
    </label>
  );
}
