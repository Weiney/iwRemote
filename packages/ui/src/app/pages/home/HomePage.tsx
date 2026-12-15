import type { ConnectLinkData } from "@iwr/protocol";
import { useAdapter } from "../../../shared/context";
import { useT } from "../../../shared/i18n";
import { ConnectCard } from "./ConnectCard";
import { HostCard } from "./HostCard";
import { HostSessions } from "./HostSessions";

export interface IncomingConnectEvent {
  seq: number;
  data: ConnectLinkData;
}

export function HomePage({
  incomingLink,
  onConsumeLink,
}: {
  incomingLink?: IncomingConnectEvent | null;
  onConsumeLink?: (seq: number) => void;
}) {
  const adapter = useAdapter();
  const t = useT();
  const host = adapter.canHost && adapter.kind !== "mobile" ? adapter.host : undefined;

  return (
    <div
      className={[
        "iwr-page",
        host ? "iwr-page--bento" : "",
        "iwr-home",
        adapter.kind === "mobile" ? "iwr-home--mobile" : "",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <h1 className="iwr-sr-only">{t("app.nav.home")}</h1>
      <div className={host ? "iwr-bento-grid" : "iwr-bento-single"}>
        {host ? <HostSessions host={host} /> : null}
        {host ? <HostCard host={host} /> : null}
        <ConnectCard incomingLink={incomingLink} onConsumeLink={onConsumeLink} />
      </div>
    </div>
  );
}
