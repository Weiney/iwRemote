import { ArrowLeft, Check, ChevronDown, Copy, Eraser, PhoneOff, RotateCcw, RotateCw, SquareTerminal, X } from "lucide-react";
import { useT } from "../../shared/i18n";
import type { TerminalTabState } from "./useTerminalTabs";

export interface TerminalDrawerHeaderProps {
  readonly standalone: boolean;
  readonly permitted: boolean;
  readonly isMobile: boolean;
  readonly isLandscape: boolean;
  readonly activeTab: TerminalTabState | null;
  readonly copied?: boolean;
  readonly hasSelection?: boolean;
  readonly onExit: () => void;
  readonly onCollapse?: () => void;
  readonly onClose: () => void;
  readonly onToggleOrientation?: () => void;
  readonly onReconnect: () => void;
  readonly onCopy: () => void;
  readonly onClear: () => void;
}

export function TerminalDrawerHeader({
  standalone,
  permitted,
  isMobile,
  isLandscape,
  activeTab,
  copied = false,
  hasSelection = false,
  onExit,
  onCollapse,
  onClose,
  onToggleOrientation,
  onReconnect,
  onCopy,
  onClear,
}: TerminalDrawerHeaderProps) {
  const t = useT();
  const rotateLabel = isLandscape
    ? t("viewer.toolbar.rotatePortrait")
    : t("viewer.toolbar.rotateLandscape");

  return (
    <header className="iwr-drawer__header iwr-term-drawer__header">
      <div className="iwr-drawer__header-lead">
        {standalone && (
          onCollapse ? (
            <button
              type="button"
              className="iwr-v-btn iwr-v-btn--sm iwr-drawer__exit-btn"
              data-testid="terminal-standalone-collapse-btn"
              aria-label={t("viewer.session.collapse")}
              onClick={onCollapse}
            >
              <ChevronDown size={15} aria-hidden="true" />
              <span>{t("viewer.session.collapse")}</span>
            </button>
          ) : (
            <button
              type="button"
              className="iwr-v-btn iwr-v-btn--sm iwr-drawer__exit-btn"
              onClick={onExit}
            >
              <ArrowLeft size={15} aria-hidden="true" />
              <span>{t("viewer.terminal.exit")}</span>
            </button>
          )
        )}
        <SquareTerminal size={16} className="iwr-term-drawer__lead-icon" aria-hidden="true" />
        <h3 className="iwr-drawer__title">{t("viewer.terminal.title")}</h3>
        {activeTab && permitted ? (
          <span className="iwr-term-drawer__dims iwr-tabular">
            {activeTab.cols}×{activeTab.rows}
          </span>
        ) : null}
      </div>

      <div className="iwr-drawer__header-actions">
        {standalone && isMobile && onToggleOrientation ? (
          <button
            type="button"
            className="iwr-v-btn iwr-v-btn--sm iwr-term-drawer__action-btn"
            data-testid="terminal-rotate-btn"
            aria-label={rotateLabel}
            title={rotateLabel}
            onClick={onToggleOrientation}
          >
            <RotateCw size={14} aria-hidden="true" />
            <span>{rotateLabel}</span>
          </button>
        ) : null}
        {permitted && activeTab ? (
          <>
            {(activeTab.status === "exited" || activeTab.status === "error") && (
              <button
                type="button"
                className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm iwr-term-drawer__action-btn"
                onClick={onReconnect}
              >
                <RotateCcw size={13} aria-hidden="true" />
                <span>{t("viewer.terminal.reconnect")}</span>
              </button>
            )}
            <button
              type="button"
              className={
                copied
                  ? "iwr-v-btn iwr-v-btn--sm iwr-term-drawer__action-btn iwr-term-drawer__action-btn--copied"
                  : hasSelection
                    ? "iwr-v-btn iwr-v-btn--sm iwr-term-drawer__action-btn iwr-term-drawer__action-btn--active"
                    : "iwr-v-btn iwr-v-btn--sm iwr-term-drawer__action-btn"
              }
              data-testid="terminal-header-copy-btn"
              aria-label={t("viewer.terminal.copy")}
              onMouseDown={(e) => e.preventDefault()}
              onClick={onCopy}
            >
              {copied ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}
              <span>{copied ? t("viewer.terminal.copied") : t("viewer.terminal.copy")}</span>
            </button>
            <button
              type="button"
              className="iwr-v-btn iwr-v-btn--sm iwr-term-drawer__action-btn"
              onClick={onClear}
            >
              <Eraser size={13} aria-hidden="true" />
              <span>{t("viewer.terminal.clear")}</span>
            </button>
          </>
        ) : null}
        {standalone && onCollapse ? (
          <button
            type="button"
            className="iwr-v-btn iwr-v-btn--sm iwr-v-btn--danger iwr-drawer__disconnect-btn"
            data-testid="terminal-standalone-disconnect-btn"
            aria-label={t("viewer.session.disconnect")}
            onClick={onExit}
          >
            <PhoneOff size={14} aria-hidden="true" />
            <span>{t("viewer.session.disconnect")}</span>
          </button>
        ) : null}
        {!standalone && (
          <button
            type="button"
            className="iwr-v-iconbtn"
            aria-label={t("common.close")}
            title={t("common.close")}
            onClick={onClose}
          >
            <X size={16} />
          </button>
        )}
      </div>
    </header>
  );
}
