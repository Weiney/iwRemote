import type { RemoteWindowInfo, WindowWorkbenchAction } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { EmptyState } from "../shared/primitives";
import { WorkbenchWindowCard } from "./WorkbenchWindowCard";

export interface WorkbenchRunningViewProps {
  readonly windows: readonly RemoteWindowInfo[];
  readonly loading: boolean;
  readonly isVirtualDisplay: boolean;
  readonly hasSearch: boolean;
  readonly searchQuery: string;
  readonly onAction: (win: RemoteWindowInfo, action: WindowWorkbenchAction) => void;
}

export function WorkbenchRunningView({
  windows,
  loading,
  isVirtualDisplay,
  hasSearch,
  searchQuery,
  onAction,
}: WorkbenchRunningViewProps) {
  const t = useT();

  if (loading && windows.length === 0) {
    return (
      <div className="iwr-workbench__loading" role="status" aria-busy="true">
        <span className="iwr-sr-only">{t("common.loading")}</span>
        {[0, 1, 2].map((idx) => (
          <div key={idx} className="iwr-workbench__skeleton-card" aria-hidden="true">
            <div className="iwr-workbench__skeleton-info">
              <span
                className="iwr-skeleton-block iwr-skeleton-block--label"
                style={{ width: `${68 - idx * 11}%` }}
              />
              <span className="iwr-skeleton-block iwr-skeleton-block--sub" />
            </div>
            <div className="iwr-workbench__skeleton-actions">
              <span className="iwr-skeleton-block iwr-skeleton-block--pill" />
              <span className="iwr-skeleton-block iwr-skeleton-block--pill" />
            </div>
          </div>
        ))}
      </div>
    );
  }

  if (windows.length === 0) {
    return (
      <EmptyState
        compact
        title={
          hasSearch
            ? t("viewer.workbench.noSearchMatches", { query: searchQuery.trim() })
            : t("viewer.workbench.empty")
        }
        description={!hasSearch && isVirtualDisplay ? t("viewer.workbench.emptyHint") : undefined}
      />
    );
  }

  const hasPerDisplayFlag = windows.some((w) => w.onActiveDisplay !== undefined);
  const activeDisplayWins =
    isVirtualDisplay && hasPerDisplayFlag ? windows.filter((w) => w.onActiveDisplay === true) : [];
  const otherDisplayWins =
    isVirtualDisplay && hasPerDisplayFlag ? windows.filter((w) => w.onActiveDisplay !== true) : windows;

  return (
    <div className={loading ? "iwr-workbench__list iwr-workbench__list--loading" : "iwr-workbench__list"} role="list">
      {activeDisplayWins.length > 0 ? (
        <>
          <h3 className="iwr-workbench__section-title">{t("viewer.workbench.onCurrentScreen")}</h3>
          {activeDisplayWins.map((win) => (
            <WorkbenchWindowCard key={win.id} win={win} isVirtualDisplay={isVirtualDisplay} onAction={onAction} />
          ))}
        </>
      ) : null}
      {otherDisplayWins.length > 0 ? (
        <>
          {isVirtualDisplay && hasPerDisplayFlag ? (
            <h3 className="iwr-workbench__section-title">{t("viewer.workbench.onOtherScreen")}</h3>
          ) : null}
          {otherDisplayWins.map((win) => (
            <WorkbenchWindowCard key={win.id} win={win} isVirtualDisplay={isVirtualDisplay} onAction={onAction} />
          ))}
        </>
      ) : null}
    </div>
  );
}
