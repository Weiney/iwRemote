import { useCallback, useMemo } from "react";
import { MonitorSmartphone, Radio, Shield } from "lucide-react";
import type { ActiveHostSession, HostControl, VirtualDisplayStatus } from "@iwr/protocol";
import { useT } from "../../../shared/i18n";
import { StatusPill } from "../../../shared/primitives";
import { PlatformIcon } from "../../components";
import { formatDuration, formatPeerHost, isActiveConnectedSession } from "../../format";
import { useLive, useNow } from "../../hooks";

/** Live list of controllers currently connected to this device, spanning full Bento width. */
export function HostSessions({ host }: { host: HostControl }) {
  const t = useT();
  const rawSessions = useLive(
    useCallback(() => host.listSessions(), [host]),
    useCallback((cb: (s: ActiveHostSession[]) => void) => host.onSessions(cb), [host]),
  );
  const sessions = useMemo(
    () => (rawSessions ?? []).filter(isActiveConnectedSession),
    [rawSessions],
  );
  const loadVdd = useCallback(() => host.getVirtualDisplayState!(), [host]);
  const subVdd = useCallback((cb: (s: VirtualDisplayStatus) => void) => host.onVirtualDisplayState!(cb), [host]);
  const hasVdd = Boolean(host.getVirtualDisplayState && host.onVirtualDisplayState);
  const vdState = useLive(hasVdd ? loadVdd : null, hasVdd ? subVdd : null);
  const active = sessions.length > 0;
  const now = useNow(active);

  if (sessions.length === 0) return null;

  return (
    <section className="iwr-sessions" aria-label={t("app.sessions.title")}>
      <div className="iwr-sessions__bar">
        <div className="iwr-sessions__title-row">
          <span className="iwr-sessions__dot" aria-hidden="true" />
          <h2 className="iwr-sessions__title">{t("app.sessions.title")}</h2>
          <span className="iwr-sessions__count iwr-tabular">{sessions.length}</span>
          {vdState && vdState.displays.length > 0 ? (
            <StatusPill className="iwr-sessions__pill" tone="neutral" icon={<MonitorSmartphone size={10} aria-hidden />}>
              {t("app.host.vdd.active", { n: vdState.displays.length })}
            </StatusPill>
          ) : null}
          {vdState?.privacyCurtain ? (
            <StatusPill className="iwr-sessions__pill" tone="neutral" icon={<Shield size={10} aria-hidden />}>
              {t("app.host.privacyOn")}
            </StatusPill>
          ) : null}
        </div>
        {sessions.length > 1 ? (
          <button
            type="button"
            className="iwr-btn iwr-btn--small iwr-btn--compact iwr-btn--danger"
            onClick={() => void host.disconnectAll()}
          >
            {t("app.sessions.disconnectAll")}
          </button>
        ) : null}
      </div>

      <ul className="iwr-sessions__list">
        {sessions.map((s) => (
          <li key={s.sessionId} className="iwr-sessions__item">
            <span className="iwr-sessions__icon">
              <PlatformIcon platform={s.controller.platform} size={13} />
            </span>
            <span className="iwr-sessions__name">{s.controller.name}</span>
            <span className="iwr-sessions__addr iwr-mono iwr-tabular">{formatPeerHost(s.remoteAddr, s.controller.id)}</span>
            <span className="iwr-tag">{t(`app.mode.${s.mode}`)}</span>
            <span className="iwr-sessions__duration iwr-tabular">
              <Radio size={11} aria-hidden />
              {formatDuration(now - s.startedAt)}
            </span>
            <button
              type="button"
              className="iwr-btn iwr-btn--small iwr-btn--compact iwr-btn--danger"
              onClick={() => void host.disconnect(s.sessionId)}
            >
              {t("common.disconnect")}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
