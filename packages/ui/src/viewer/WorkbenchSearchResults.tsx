import type { RemoteAppInfo, RemoteWindowInfo, WindowWorkbenchAction } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { EmptyState } from "../shared/primitives";
import { WorkbenchAppGrid } from "./WorkbenchAppGrid";
import { WorkbenchRunningView } from "./WorkbenchRunningView";

export interface WorkbenchSearchResultsProps {
  readonly searchQuery: string;
  readonly windows: readonly RemoteWindowInfo[];
  readonly apps: readonly RemoteAppInfo[];
  readonly supportsApps: boolean;
  readonly loadingWin: boolean;
  readonly loadingApps: boolean;
  readonly isVirtualDisplay: boolean;
  readonly launchingAppId: string | null;
  readonly pinnedIds: ReadonlySet<string>;
  readonly onAction: (win: RemoteWindowInfo, action: WindowWorkbenchAction) => void;
  readonly onTogglePin: (appId: string) => void;
  readonly onLaunchApp: (app: RemoteAppInfo) => void;
}

export function WorkbenchSearchResults({
  searchQuery,
  windows,
  apps,
  supportsApps,
  loadingWin,
  loadingApps,
  isVirtualDisplay,
  launchingAppId,
  pinnedIds,
  onAction,
  onTogglePin,
  onLaunchApp,
}: WorkbenchSearchResultsProps) {
  const t = useT();
  const showApps = supportsApps && apps.length > 0;

  return (
    <div className="iwr-workbench__search-results">
      {windows.length > 0 ? (
        <div className="iwr-workbench__group">
          <h3 className="iwr-workbench__section-title">{t("viewer.workbench.tabRunning")}</h3>
          <WorkbenchRunningView
            windows={windows}
            loading={loadingWin}
            isVirtualDisplay={isVirtualDisplay}
            hasSearch
            searchQuery={searchQuery}
            onAction={onAction}
          />
        </div>
      ) : null}
      {showApps ? (
        <div className="iwr-workbench__group">
          <h3 className="iwr-workbench__section-title">{t("viewer.workbench.tabApps")}</h3>
          <WorkbenchAppGrid
            apps={apps}
            loading={loadingApps}
            launchingAppId={launchingAppId}
            pinnedIds={pinnedIds}
            showSectionHeaders={false}
            onTogglePin={onTogglePin}
            onLaunchApp={onLaunchApp}
          />
        </div>
      ) : null}
      {windows.length === 0 && !showApps ? (
        <EmptyState compact title={t("viewer.workbench.noSearchMatches", { query: searchQuery.trim() })} />
      ) : null}
    </div>
  );
}
