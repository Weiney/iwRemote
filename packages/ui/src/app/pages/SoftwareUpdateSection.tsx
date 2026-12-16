import { useState } from "react";
import { CheckCircle2, Download, RefreshCw, ShieldCheck } from "lucide-react";
import type { UpdateCheckResult, UpdateInstallResult } from "@iwr/protocol";
import { useAdapter } from "../../shared/context";
import { useT } from "../../shared/i18n";
import { StatusPill } from "../../shared/primitives";

type UpdatePhase = "idle" | "checking" | "installing" | "installed";

const MAX_SNIPPET_CHARS = 220;

function stripLeadingV(ver: string): string {
  return ver.trim().replace(/^v/i, "");
}

function summarizeReleaseNotes(notes: string | undefined): string | null {
  if (!notes) return null;
  const cleaned = notes
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .join(" · ");
  if (!cleaned) return null;
  return cleaned.length > MAX_SNIPPET_CHARS
    ? `${cleaned.slice(0, MAX_SNIPPET_CHARS).trimEnd()}…`
    : cleaned;
}

export function SoftwareUpdateSection(props: { readonly mobile?: boolean }) {
  const t = useT();
  const adapter = useAdapter();
  const [phase, setPhase] = useState<UpdatePhase>("idle");
  const [checkResult, setCheckResult] = useState<UpdateCheckResult | null>(null);
  const [installResult, setInstallResult] = useState<UpdateInstallResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  if (typeof adapter.checkForUpdates !== "function") {
    return null;
  }

  const checkForUpdates = adapter.checkForUpdates.bind(adapter);
  const installUpdate =
    typeof adapter.installUpdate === "function" ? adapter.installUpdate.bind(adapter) : null;
  const busy = phase === "checking" || phase === "installing";
  const currentVer = stripLeadingV(checkResult?.currentVersion ?? adapter.appVersion);
  const notesSnippet = checkResult?.updateAvailable ? summarizeReleaseNotes(checkResult.releaseNotes) : null;

  const handleCheck = async () => {
    if (busy) return;
    setPhase("checking");
    setError(null);
    setInstallResult(null);
    try {
      const next = await checkForUpdates();
      setCheckResult(next);
      setPhase("idle");
    } catch (err) {
      if (err instanceof Error) {
        setError(err.message || t("app.settings.update.checkFailed"));
        setPhase("idle");
        return;
      }
      setPhase("idle");
      throw err;
    }
  };

  const handleInstall = async () => {
    if (!installUpdate || busy) return;
    setPhase("installing");
    setError(null);
    try {
      const res = await installUpdate({ relaunch: true });
      if (res.ok) {
        setInstallResult(res);
        setPhase("installed");
      } else {
        setError(res.error || t("app.settings.update.installFailed"));
        setPhase("idle");
      }
    } catch (err) {
      if (err instanceof Error) {
        setError(err.message || t("app.settings.update.installFailed"));
        setPhase("idle");
        return;
      }
      setPhase("idle");
      throw err;
    }
  };

  const installedVer = stripLeadingV(
    installResult?.installedVersion ?? checkResult?.latestVersion ?? adapter.appVersion,
  );
  const subtitle =
    phase === "installed"
      ? t(
          installResult?.relaunching
            ? "app.settings.update.relaunching"
            : "app.settings.update.installed",
          { version: installedVer },
        )
      : notesSnippet ?? t("app.settings.update.currentHint", { version: currentVer });

  const rowContent = (
    <div className="iwr-settings__rows">
      <div className="iwr-setting" data-testid="software-update-row">
        <div className="iwr-setting__text">
          <span className="iwr-setting__label">{t("app.settings.update.title")}</span>
          <span className="iwr-setting__hint" data-testid="software-update-hint">
            {subtitle}
          </span>
        </div>
        <div className="iwr-setting__control">
          <div className="iwr-setting__inline-group">
            {checkResult && !checkResult.updateAvailable ? (
              <StatusPill tone="online" icon={<CheckCircle2 size={11} aria-hidden />}>
                {t("app.settings.update.upToDate")}
              </StatusPill>
            ) : null}
            {checkResult?.updateAvailable ? (
              <StatusPill tone="brand" dot>
                {t("app.settings.update.available", {
                  tag: checkResult.releaseTag || `v${stripLeadingV(checkResult.latestVersion)}`,
                })}
              </StatusPill>
            ) : null}
            {checkResult?.updateAvailable && checkResult.verifiedSignature ? (
              <StatusPill tone="online" icon={<ShieldCheck size={11} aria-hidden />}>
                {t("app.settings.update.signed")}
              </StatusPill>
            ) : null}
            {checkResult?.updateAvailable && checkResult.releaseUrl ? (
              <button
                type="button"
                className="iwr-btn iwr-btn--link"
                onClick={() => adapter.openExternal(checkResult.releaseUrl ?? "")}
              >
                {t("app.settings.update.viewRelease")}
              </button>
            ) : null}
            {checkResult?.updateAvailable && installUpdate && phase !== "installed" ? (
              <button
                type="button"
                className="iwr-btn iwr-btn--primary iwr-btn--small"
                disabled={busy}
                onClick={() => void handleInstall()}
              >
                <Download size={12} aria-hidden />
                <span>
                  {phase === "installing"
                    ? t("app.settings.update.installing")
                    : t("app.settings.update.install")}
                </span>
              </button>
            ) : null}
            <button
              type="button"
              className="iwr-btn iwr-btn--small"
              disabled={busy}
              onClick={() => void handleCheck()}
            >
              <RefreshCw size={12} aria-hidden />
              <span>
                {phase === "checking"
                  ? t("app.settings.update.checking")
                  : t("app.settings.update.check")}
              </span>
            </button>
          </div>
          {error ? (
            <div className="iwr-field__error" role="alert">
              {error}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );

  if (props.mobile) {
    return (
      <section className="iwr-m-settings-group" aria-label={t("app.settings.update.title")}>
        <h2 className="iwr-sr-only">{t("app.settings.update.title")}</h2>
        <div className="iwr-m-section-caption" aria-hidden="true">
          {t("app.settings.update.title")}
        </div>
        <div className="iwr-card iwr-m-settings-card">{rowContent}</div>
      </section>
    );
  }

  return (
    <section
      className="iwr-card iwr-settings__section iwr-settings__update"
      aria-label={t("app.settings.update.title")}
      data-testid="software-update-section"
    >
      {rowContent}
    </section>
  );
}
