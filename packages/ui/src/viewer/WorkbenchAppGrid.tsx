import { Loader2, Star } from "lucide-react";
import type { RemoteAppInfo } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { EmptyState } from "../shared/primitives";

export interface WorkbenchAppGridProps {
  readonly apps: readonly RemoteAppInfo[];
  readonly loading: boolean;
  readonly launchingAppId: string | null;
  readonly pinnedIds: ReadonlySet<string>;
  readonly showSectionHeaders?: boolean;
  readonly onTogglePin: (appId: string) => void;
  readonly onLaunchApp: (app: RemoteAppInfo) => void;
}

const BADGE_PALETTE = [
  "#2563eb",
  "#7c3aed",
  "#059669",
  "#d97706",
  "#db2777",
  "#0891b2",
  "#4f46e5",
] as const;

function getMonogramColor(name: string): string {
  let hash = 0;
  for (let i = 0; i < name.length; i++) {
    hash = (hash * 31 + name.charCodeAt(i)) | 0;
  }
  return BADGE_PALETTE[Math.abs(hash) % BADGE_PALETTE.length]!;
}

function getMonogramGlyph(name: string): string {
  const trimmed = name.trim();
  return trimmed ? trimmed[0]!.toUpperCase() : "?";
}

export function WorkbenchAppGrid({
  apps,
  loading,
  launchingAppId,
  pinnedIds,
  showSectionHeaders = true,
  onTogglePin,
  onLaunchApp,
}: WorkbenchAppGridProps) {
  const t = useT();

  if (loading && apps.length === 0) {
    return (
      <div className="iwr-workbench__apps-loading" role="status" aria-busy="true">
        <Loader2 size={16} className="iwr-v-spin" aria-hidden="true" />
        <span>{t("viewer.workbench.appsLoading")}</span>
      </div>
    );
  }

  if (apps.length === 0) {
    return <EmptyState compact title={t("viewer.workbench.appsEmpty")} />;
  }

  const pinnedApps = apps.filter((a) => pinnedIds.has(a.id));
  const otherApps = apps.filter((a) => !pinnedIds.has(a.id));

  const renderTile = (app: RemoteAppInfo) => {
    const pinned = pinnedIds.has(app.id);
    const launching = launchingAppId === app.id;
    const pinLabel = pinned ? t("viewer.workbench.unpinApp") : t("viewer.workbench.pinApp");

    return (
      <div key={app.id} className="iwr-app-tile" data-app-id={app.id}>
        <button
          type="button"
          className="iwr-app-tile__btn"
          disabled={launchingAppId !== null}
          aria-label={app.name}
          onClick={() => onLaunchApp(app)}
        >
          <span
            className="iwr-app-tile__icon"
            style={!app.iconDataUrl ? { background: getMonogramColor(app.name) } : undefined}
          >
            {launching ? (
              <Loader2 size={18} className="iwr-v-spin" aria-hidden="true" />
            ) : app.iconDataUrl ? (
              <img src={app.iconDataUrl} alt="" className="iwr-app-tile__img" />
            ) : (
              <span className="iwr-app-tile__glyph" aria-hidden="true">
                {getMonogramGlyph(app.name)}
              </span>
            )}
          </span>
          <span className="iwr-app-tile__name">{app.name}</span>
        </button>
        <button
          type="button"
          className={`iwr-app-tile__pin ${pinned ? "iwr-app-tile__pin--active" : ""}`}
          data-testid={`app-pin-${app.id}`}
          aria-label={pinLabel}
          title={pinLabel}
          aria-pressed={pinned}
          onClick={(e) => {
            e.stopPropagation();
            onTogglePin(app.id);
          }}
        >
          <Star size={12} fill={pinned ? "currentColor" : "none"} aria-hidden="true" />
        </button>
      </div>
    );
  };

  return (
    <div className="iwr-app-sections" data-testid="workbench-app-grid">
      {pinnedApps.length > 0 ? (
        <div className="iwr-app-section">
          {showSectionHeaders ? (
            <h3 className="iwr-workbench__section-title">{t("viewer.workbench.pinnedApps")}</h3>
          ) : null}
          <div className="iwr-app-grid">{pinnedApps.map(renderTile)}</div>
        </div>
      ) : null}

      {otherApps.length > 0 ? (
        <div className="iwr-app-section">
          {showSectionHeaders && pinnedApps.length > 0 ? (
            <h3 className="iwr-workbench__section-title">{t("viewer.workbench.allApps")}</h3>
          ) : null}
          <div className="iwr-app-grid">{otherApps.map(renderTile)}</div>
        </div>
      ) : null}
    </div>
  );
}
