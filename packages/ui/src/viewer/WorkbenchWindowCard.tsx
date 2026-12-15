import { Maximize2, Minimize2, PanelLeft, PanelRight, RotateCcw, X } from "lucide-react";
import type { RemoteWindowInfo, WindowWorkbenchAction } from "@iwr/protocol";
import { useT } from "../shared/i18n";

export interface WorkbenchWindowCardProps {
  readonly win: RemoteWindowInfo;
  readonly isVirtualDisplay: boolean;
  readonly onAction: (win: RemoteWindowInfo, action: WindowWorkbenchAction) => void;
}

const MONOGRAM_COLORS = [
  "#2563eb",
  "#7c3aed",
  "#059669",
  "#d97706",
  "#db2777",
  "#0891b2",
] as const;

function badgeColor(name: string): string {
  let h = 0;
  for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) | 0;
  return MONOGRAM_COLORS[Math.abs(h) % MONOGRAM_COLORS.length]!;
}

export function WorkbenchWindowCard({ win, isVirtualDisplay, onAction }: WorkbenchWindowCardProps) {
  const t = useT();
  const primaryAction: WindowWorkbenchAction = isVirtualDisplay ? "snug-fit" : "focus";
  const primaryLabel = isVirtualDisplay ? t("viewer.workbench.snugFit") : t("viewer.workbench.focus");
  const showRestore = isVirtualDisplay && (win.onActiveDisplay === true || win.canRestore === true);
  const titleText = win.title || win.appName;
  const badgeText = (win.appName || titleText).trim().slice(0, 1).toUpperCase() || "?";

  return (
    <div
      role="listitem"
      data-window-id={win.id}
      className="iwr-workbench__row iwr-workbench__row--interactive"
      onClick={() => onAction(win, primaryAction)}
    >
      <div className="iwr-workbench__row-main">
        <span
          className="iwr-workbench__icon"
          style={!win.iconDataUrl ? { background: badgeColor(win.appName || titleText) } : undefined}
          aria-hidden="true"
        >
          {win.iconDataUrl ? (
            <img src={win.iconDataUrl} alt="" className="iwr-workbench__icon-img" />
          ) : (
            <span className="iwr-workbench__icon-glyph">{badgeText}</span>
          )}
        </span>

        <div className="iwr-workbench__info">
          <div className="iwr-workbench__title-row">
            <span className="iwr-workbench__win-title">{titleText}</span>
            {isVirtualDisplay && win.onActiveDisplay === true && !win.minimized ? (
              <span className="iwr-workbench__tag iwr-workbench__tag--active">
                {t("viewer.workbench.activeFill")}
              </span>
            ) : null}
            {win.minimized ? (
              <span className="iwr-workbench__tag">{t("viewer.workbench.minimized")}</span>
            ) : null}
          </div>
          {win.appName && win.appName !== titleText ? (
            <span className="iwr-workbench__app">{win.appName}</span>
          ) : null}
        </div>

        <button
          type="button"
          className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm iwr-workbench__primary-btn"
          aria-label={primaryLabel}
          title={primaryLabel}
          onClick={(e) => {
            e.stopPropagation();
            onAction(win, primaryAction);
          }}
        >
          <Maximize2 size={13} aria-hidden="true" />
          <span>{primaryLabel}</span>
        </button>
      </div>

      <div className="iwr-workbench__actions" onClick={(e) => e.stopPropagation()}>
        {showRestore ? (
          <button
            type="button"
            className="iwr-v-btn iwr-v-btn--sm"
            aria-label={t("viewer.workbench.restore")}
            title={t("viewer.workbench.restore")}
            onClick={() => onAction(win, "restore")}
          >
            <RotateCcw size={12} aria-hidden="true" />
            <span>{t("viewer.workbench.restore")}</span>
          </button>
        ) : null}
        {!isVirtualDisplay ? (
          <button
            type="button"
            className="iwr-v-btn iwr-v-btn--sm"
            aria-label={t("viewer.workbench.maximize")}
            title={t("viewer.workbench.maximize")}
            onClick={() => onAction(win, "maximize")}
          >
            <Maximize2 size={12} aria-hidden="true" />
            <span>{t("viewer.workbench.maximize")}</span>
          </button>
        ) : null}
        <button
          type="button"
          className="iwr-v-btn iwr-v-btn--sm"
          aria-label={t("viewer.workbench.leftHalf")}
          title={t("viewer.workbench.leftHalf")}
          onClick={() => onAction(win, "left-half")}
        >
          <PanelLeft size={12} aria-hidden="true" />
          <span>{t("viewer.workbench.leftHalf")}</span>
        </button>
        <button
          type="button"
          className="iwr-v-btn iwr-v-btn--sm"
          aria-label={t("viewer.workbench.rightHalf")}
          title={t("viewer.workbench.rightHalf")}
          onClick={() => onAction(win, "right-half")}
        >
          <PanelRight size={12} aria-hidden="true" />
          <span>{t("viewer.workbench.rightHalf")}</span>
        </button>
        <button
          type="button"
          className="iwr-v-iconbtn"
          aria-label={t("viewer.workbench.minimize")}
          title={t("viewer.workbench.minimize")}
          onClick={() => onAction(win, "minimize")}
        >
          <Minimize2 size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="iwr-v-iconbtn iwr-workbench__close-btn"
          aria-label={t("viewer.workbench.closeWindow")}
          title={t("viewer.workbench.closeWindow")}
          onClick={() => onAction(win, "close")}
        >
          <X size={14} aria-hidden="true" />
        </button>
      </div>
    </div>
  );
}
