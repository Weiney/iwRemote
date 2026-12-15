import { useState } from "react";
import type {
  HostAuthDialogActionResultPayload,
  HostAuthDialogOp,
  HostAuthDialogStatePayload,
} from "@iwr/protocol";
import { BlinkyMark } from "../../shared/BrandMascot";
import { useT } from "../../shared/i18n";

export interface TerminalHostAuthProps {
  readonly dialog: HostAuthDialogStatePayload | null | undefined;
  readonly expanded: boolean;
  readonly onToggleExpanded: () => void;
  readonly onAction: (
    op: HostAuthDialogOp,
    dialogId?: number,
  ) => Promise<HostAuthDialogActionResultPayload>;
  readonly onIgnore?: () => void;
}

export function TerminalHostAuthBanner({
  dialog,
  expanded,
  onToggleExpanded,
  onAction,
  onIgnore,
}: TerminalHostAuthProps) {
  const t = useT();
  const [busy, setBusy] = useState(false);

  if (!dialog?.active) return null;

  const handleEsc = async () => {
    if (!dialog.canInteract || busy) return;
    setBusy(true);
    try {
      await onAction({ kind: "key", key: "escape" }, dialog.dialogId);
    } catch {
      // Errors surface inside expanded card or next state push
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="iwr-term-auth-banner"
      data-testid="terminal-host-auth-banner"
      role="region"
      aria-label={t("viewer.terminal.authDialog.bannerTitle")}
    >
      <div className="iwr-term-auth-banner__lead">
        <BlinkyMark
          size={17}
          variant="glyph"
          mood={busy ? "connecting" : !dialog.canInteract ? "peek" : expanded ? "active" : "peek"}
          calm
        />
        <span className="iwr-term-auth-banner__title">
          {t("viewer.terminal.authDialog.bannerTitle")}
        </span>
        {dialog.owner ? (
          <span className="iwr-term-auth-banner__owner">{dialog.owner}</span>
        ) : null}
      </div>
      <div className="iwr-term-auth-banner__actions">
        <button
          type="button"
          className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm iwr-term-auth-banner__btn"
          data-testid="terminal-host-auth-toggle-btn"
          aria-expanded={expanded}
          onClick={onToggleExpanded}
        >
          {expanded
            ? t("viewer.terminal.authDialog.minimize")
            : t("viewer.terminal.authDialog.verify")}
        </button>
        {dialog.canInteract ? (
          <button
            type="button"
            className="iwr-v-btn iwr-v-btn--sm iwr-term-auth-banner__btn"
            data-testid="terminal-host-auth-esc-btn"
            disabled={busy}
            onClick={() => void handleEsc()}
          >
            {t("viewer.terminal.authDialog.dismissEsc")}
          </button>
        ) : null}
        {onIgnore ? (
          <button
            type="button"
            className="iwr-v-btn iwr-v-btn--sm iwr-term-auth-banner__btn"
            data-testid="terminal-host-auth-ignore-btn"
            disabled={busy}
            onClick={onIgnore}
          >
            {t("viewer.terminal.authDialog.ignore")}
          </button>
        ) : null}
      </div>
    </div>
  );
}
