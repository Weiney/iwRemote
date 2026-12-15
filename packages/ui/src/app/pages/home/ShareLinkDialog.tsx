import { useId, useMemo, useState } from "react";
import { Check, Copy, Link2 } from "lucide-react";
import { buildConnectLink, hasWsScheme } from "@iwr/protocol";
import { BlinkyMark, emitBlinkyReaction } from "../../../shared/BrandMascot";
import { useAdapter } from "../../../shared/context";
import { useT } from "../../../shared/i18n";
import { QrCodeSvg, SegmentedControl, SpringModal, type SegmentOption } from "../../../shared/primitives";
import { Field, Switch } from "../../components";
import { shortFingerprint } from "../../format";
import { useCopy } from "../../hooks";

type ShareScheme = "iwr" | "web";

export interface ShareLinkDialogProps {
  addrs: string[];
  relayUrl?: string;
  fingerprint?: string;
  tempPassword?: string;
  privacyCurtainSupported?: boolean;
  vdSupported?: boolean;
  onOpenVddSetup?: () => void;
  onClose: () => void;
}

export function ShareLinkDialog({
  addrs,
  relayUrl,
  fingerprint,
  tempPassword,
  privacyCurtainSupported,
  vdSupported,
  onOpenVddSetup,
  onClose,
}: ShareLinkDialogProps) {
  const adapter = useAdapter();
  const t = useT();
  const [copied, copy] = useCopy();
  const [lastCopiedValue, setLastCopiedValue] = useState<string | null>(null);
  const [scheme, setScheme] = useState<ShareScheme>("iwr");
  const [includePassword, setIncludePassword] = useState(() => Boolean(tempPassword));
  const [autoVirtual, setAutoVirtual] = useState(true);
  const [privacyCurtain, setPrivacyCurtain] = useState(false);

  const pwSwitchId = useId();
  const vdSwitchId = useId();
  const privacySwitchId = useId();

  const directAddrs = useMemo(() => addrs.filter((a) => !hasWsScheme(a)), [addrs]);
  const resolvedRelayUrl = useMemo(
    () => relayUrl ?? addrs.find((a) => hasWsScheme(a)),
    [relayUrl, addrs],
  );
  const primaryAddr = directAddrs[0] ?? addrs[0] ?? "127.0.0.1:21120";
  const altAddrs = useMemo(() => directAddrs.slice(1), [directAddrs]);

  const webOrigin = useMemo(() => {
    if (adapter.kind !== "web" || typeof window === "undefined") return null;
    const { origin, protocol, hostname } = window.location;
    if (protocol !== "http:" && protocol !== "https:") return null;
    const host = hostname.toLowerCase();
    if (host === "iwr.localhost" || host.endsWith(".localhost")) return null;
    return origin;
  }, [adapter.kind]);

  const schemeOptions = useMemo<SegmentOption<ShareScheme>[]>(() => {
    if (!webOrigin) return [];
    return [
      { value: "iwr", label: t("app.share.scheme.iwr") },
      { value: "web", label: t("app.share.scheme.web") },
    ];
  }, [t, webOrigin]);

  const shareLink = useMemo(() => {
    const target = scheme === "web" && webOrigin ? { webOrigin } : "iwr";
    return buildConnectLink(
      {
        addr: primaryAddr,
        ...(altAddrs.length > 0 ? { altAddrs } : {}),
        ...(resolvedRelayUrl ? { relay: resolvedRelayUrl } : {}),
        ...(fingerprint ? { fingerprint } : {}),
        ...(includePassword && tempPassword ? { password: tempPassword } : {}),
        mode: "control",
        ...(autoVirtual ? { virtualDisplay: "auto" } : {}),
        ...(privacyCurtain ? { privacy: true } : {}),
      },
      target,
    );
  }, [primaryAddr, altAddrs, resolvedRelayUrl, fingerprint, includePassword, tempPassword, autoVirtual, privacyCurtain, scheme, webOrigin]);

  const inviteText = useMemo(() => {
    const altLine = altAddrs.length > 0 ? t("app.share.inviteAltLine", { alt: altAddrs.join(",") }) : "";
    const fpLine = fingerprint ? t("app.share.inviteFpLine", { fp: fingerprint }) : "";
    const pwdLine = includePassword && tempPassword ? t("app.share.invitePwdLine", { pwd: tempPassword }) : "";
    return t("app.share.inviteTemplate", {
      addr: primaryAddr,
      altLine,
      fpLine,
      pwdLine,
      link: shareLink,
    });
  }, [primaryAddr, altAddrs, fingerprint, includePassword, tempPassword, shareLink, t]);

  return (
    <SpringModal title={t("app.share.title")} subtitle={t("app.share.subtitle")} width={440} onClose={onClose}>
      <div className="iwr-share">
        <div className="iwr-share__qr-stage">
          <div className="iwr-qr-box">
            <QrCodeSvg value={shareLink} size={148} data-testid="share-qr-svg" ariaLabel={t("app.share.title")} />
          </div>
          <div className="iwr-share__id-chip iwr-tabular">
            <BlinkyMark size={16} mood={copied ? "happy" : privacyCurtain ? "privacy" : "ready"} />
            <span>{primaryAddr}</span>
            {fingerprint ? <span>· {shortFingerprint(fingerprint)}</span> : null}
          </div>
        </div>

        {webOrigin ? (
          <Field label={t("app.share.scheme")}>
            {(id) => (
              <SegmentedControl
                id={id}
                value={scheme}
                options={schemeOptions}
                onChange={setScheme}
              />
            )}
          </Field>
        ) : null}

        <div className="iwr-share__toggles">
          <div className="iwr-share__toggle-row">
            <label htmlFor={pwSwitchId} className="iwr-share__toggle-label">
              {t("app.share.includePassword")}
            </label>
            <Switch
              id={pwSwitchId}
              checked={includePassword}
              disabled={!tempPassword}
              onChange={setIncludePassword}
            />
          </div>
          <div className="iwr-share__toggle-row">
            <label htmlFor={vdSwitchId} className="iwr-share__toggle-label">
              {t("app.share.autoVirtual")}
            </label>
            <Switch
              id={vdSwitchId}
              checked={autoVirtual}
              onChange={setAutoVirtual}
            />
          </div>
          <div className="iwr-share__toggle-row">
            <label htmlFor={privacySwitchId} className="iwr-share__toggle-label">
              {t("app.share.privacyCurtain")}
            </label>
            <Switch
              id={privacySwitchId}
              checked={privacyCurtain}
              disabled={privacyCurtainSupported === false}
              onChange={setPrivacyCurtain}
            />
          </div>
        </div>

        {autoVirtual && vdSupported === false && onOpenVddSetup ? (
          <div className="iwr-share__vdd-hint">
            <span className="iwr-share__vdd-hint-text">{t("app.share.vddMissingHint")}</span>
            <button type="button" className="iwr-btn iwr-btn--link" onClick={onOpenVddSetup}>
              {t("app.share.vddSetupAction")}
            </button>
          </div>
        ) : null}

        <div className="iwr-share__url-box">
          <Link2 size={14} aria-hidden className="iwr-share__url-icon" />
          <input
            readOnly
            aria-label={t("app.share.linkUrl")}
            className="iwr-share__url-input iwr-mono"
            value={shareLink}
            onFocus={(e) => e.currentTarget.select()}
          />
        </div>

        <div className="iwr-dialog__actions iwr-share__actions">
          <button
            type="button"
            className="iwr-btn"
            onClick={() => {
              setLastCopiedValue(inviteText);
              copy("invite", inviteText);
              emitBlinkyReaction("happy");
            }}
          >
            {copied === "invite" && lastCopiedValue === inviteText ? <Check size={14} aria-hidden /> : <Copy size={14} aria-hidden />}
            {copied === "invite" && lastCopiedValue === inviteText ? t("common.copied") : t("app.share.copyInvite")}
          </button>
          <button
            type="button"
            className="iwr-btn iwr-btn--primary"
            onClick={() => {
              setLastCopiedValue(shareLink);
              copy("link", shareLink);
              emitBlinkyReaction("happy");
            }}
          >
            {copied === "link" && lastCopiedValue === shareLink ? <Check size={14} aria-hidden /> : <Copy size={14} aria-hidden />}
            {copied === "link" && lastCopiedValue === shareLink ? t("common.copied") : t("app.share.copyLink")}
          </button>
        </div>
      </div>
    </SpringModal>
  );
}
