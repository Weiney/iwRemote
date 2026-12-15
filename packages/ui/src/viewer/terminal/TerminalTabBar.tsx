import { Plus, X } from "lucide-react";
import { useT } from "../../shared/i18n";
import { formatShellTabLabel } from "./quickKeys";
import type { TerminalTabState } from "./useTerminalTabs";

export interface TerminalTabBarProps {
  readonly tabs: readonly TerminalTabState[];
  readonly activeTabId: string | undefined;
  readonly maxTabs: number;
  readonly onSelectTab: (tabId: string) => void;
  readonly onCloseTab: (tab: TerminalTabState) => void;
  readonly onAddTab: () => void;
}

export function TerminalTabBar({
  tabs,
  activeTabId,
  maxTabs,
  onSelectTab,
  onCloseTab,
  onAddTab,
}: TerminalTabBarProps) {
  const t = useT();

  return (
    <div className="iwr-term-tabs" role="tablist" aria-label={t("viewer.terminal.title")}>
      <div className="iwr-term-tabs__list">
        {tabs.map((tab) => {
          const isActive = tab.tabId === activeTabId;
          const label = formatShellTabLabel(tab.shell, tab.index);
          return (
            <div
              key={tab.tabId}
              className={isActive ? "iwr-term-tab iwr-term-tab--active" : "iwr-term-tab"}
            >
              <button
                type="button"
                role="tab"
                aria-selected={isActive}
                className="iwr-term-tab__select"
                onClick={() => onSelectTab(tab.tabId)}
              >
                <span
                  className={`iwr-term-tab__dot iwr-term-tab__dot--${tab.status}`}
                  aria-hidden="true"
                />
                <span className="iwr-term-tab__label iwr-tabular">{label}</span>
              </button>
              <button
                type="button"
                className="iwr-term-tab__close"
                aria-label={t("viewer.terminal.closeTab", { name: label })}
                title={t("viewer.terminal.closeTab", { name: label })}
                onClick={() => onCloseTab(tab)}
              >
                <X size={12} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </div>
      <button
        type="button"
        className="iwr-v-iconbtn iwr-term-tabs__add"
        aria-label={t("viewer.terminal.newTab")}
        title={t("viewer.terminal.newTab")}
        disabled={tabs.length >= maxTabs}
        onClick={onAddTab}
      >
        <Plus size={15} aria-hidden="true" />
      </button>
    </div>
  );
}
