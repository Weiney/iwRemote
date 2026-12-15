import { useEffect, useId, useMemo, useState } from "react";
import { MonitorSmartphone, RefreshCw, Search, X } from "lucide-react";
import type {
  DisplayInfo,
  HapticFeedbackKind,
  IControllerPeer,
  RemoteWindowInfo,
  VirtualDisplayClarity,
  VirtualDisplayPreset,
  WindowWorkbenchAction,
} from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { BottomSheet, SmoothAccordion } from "../shared/primitives";
import { matchesAppQuery } from "./pinyinMatch";
import { useWorkbenchData } from "./useWorkbenchData";
import { VirtualDisplayQuickControls } from "./VirtualDisplayQuickControls";
import { DEFAULT_CUSTOM_VIRTUAL_SIZE, type CustomVirtualDisplaySize } from "./virtualDisplayPrefs";
import { WorkbenchAppGrid } from "./WorkbenchAppGrid";
import { WorkbenchRunningView } from "./WorkbenchRunningView";
import { WorkbenchSearchResults } from "./WorkbenchSearchResults";

export interface WorkbenchSheetProps {
  open: boolean;
  peer: IControllerPeer | null;
  isVirtualDisplay?: boolean;
  isEmptyVirtualDisplay?: boolean;
  initialWindows?: readonly RemoteWindowInfo[];
  activeDisplay?: DisplayInfo | null;
  virtualDisplayPreset?: VirtualDisplayPreset;
  virtualDisplayClarity?: VirtualDisplayClarity;
  customVirtualSize?: CustomVirtualDisplaySize;
  onConfigureVirtualDisplay?: (
    preset: VirtualDisplayPreset | "remove",
    clarity?: VirtualDisplayClarity,
    custom?: CustomVirtualDisplaySize,
  ) => void;
  onDismissEmptyDesktop?: () => void;
  onHaptic?: (kind: HapticFeedbackKind) => void;
  onWindowSummoned?(): void;
  onActionExecuted?(action: WindowWorkbenchAction): void;
  onClose(): void;
}

type ConsoleTab = "running" | "apps";

export function WorkbenchSheet({
  open,
  peer,
  isVirtualDisplay = false,
  isEmptyVirtualDisplay = false,
  initialWindows,
  activeDisplay = null,
  virtualDisplayPreset = "auto",
  virtualDisplayClarity = "readable",
  customVirtualSize = DEFAULT_CUSTOM_VIRTUAL_SIZE,
  onConfigureVirtualDisplay,
  onDismissEmptyDesktop,
  onHaptic,
  onWindowSummoned,
  onActionExecuted,
  onClose,
}: WorkbenchSheetProps) {
  const t = useT();
  const baseId = useId();
  const runningTabId = `${baseId}-tab-running`;
  const appsTabId = `${baseId}-tab-apps`;
  const panelId = `${baseId}-tabpanel`;
  const [tab, setTab] = useState<ConsoleTab>("running");
  const [searchQuery, setSearchQuery] = useState("");
  const [resOpen, setResOpen] = useState(false);

  const data = useWorkbenchData({
    open,
    peer,
    initialWindows,
    onHaptic,
    onWindowSummoned,
    onActionExecuted,
    onClose,
  });

  useEffect(() => {
    if (!open) {
      setResOpen(false);
      setSearchQuery("");
    }
  }, [open]);

  const handleClose = () => {
    if (isVirtualDisplay && isEmptyVirtualDisplay) onDismissEmptyDesktop?.();
    onClose();
  };

  const handleDismissEmptyDesktop = () => {
    onDismissEmptyDesktop?.();
    onClose();
  };

  const pinnedSet = useMemo(() => new Set(data.pinnedIds), [data.pinnedIds]);
  const hasSearch = searchQuery.trim().length > 0;

  const filteredWindows = useMemo(
    () =>
      hasSearch
        ? data.windows.filter((w) => matchesAppQuery(searchQuery, w.title, w.appName, w.executable))
        : data.windows,
    [data.windows, hasSearch, searchQuery],
  );

  const filteredApps = useMemo(
    () => (hasSearch ? data.apps.filter((a) => matchesAppQuery(searchQuery, a.name, a.id)) : data.apps),
    [data.apps, hasSearch, searchQuery],
  );

  const clarityLabel = t(
    virtualDisplayClarity === "sharpest"
      ? "viewer.vdisplay.clarity.sharpestShort"
      : "viewer.vdisplay.clarity.readableShort",
  );
  const resChipText = activeDisplay
    ? `${activeDisplay.width}×${activeDisplay.height} · ${clarityLabel}`
    : clarityLabel;

  const headerExtra = (
    <div className="iwr-workbench__header-actions">
      {isVirtualDisplay && onConfigureVirtualDisplay ? (
          <button
            type="button"
            data-testid="workbench-res-chip"
            className={resOpen ? "iwr-workbench__res-chip iwr-workbench__res-chip--active" : "iwr-workbench__res-chip"}
            title={t("viewer.vdisplay.sectionTitle")}
            aria-expanded={resOpen}
            onClick={() => setResOpen((v) => !v)}
          >
          <MonitorSmartphone size={13} aria-hidden="true" />
          <span>{resChipText}</span>
        </button>
      ) : null}
      <button
        type="button"
        className="iwr-icon-btn"
        aria-label={t("viewer.workbench.refresh")}
        title={t("viewer.workbench.refresh")}
        disabled={data.loadingWin || data.loadingApps}
        onClick={() => {
          void data.refreshWindows();
          if (data.supportsApps) void data.refreshApps();
        }}
      >
        <RefreshCw size={15} className={data.loadingWin || data.loadingApps ? "iwr-v-spin" : undefined} aria-hidden="true" />
      </button>
    </div>
  );

  return (
    <BottomSheet
      title={t("viewer.workbench.title")}
      headerExtra={headerExtra}
      open={open}
      onClose={handleClose}
      className="iwr-workbench-sheet"
    >
      <div className="iwr-workbench">
        {isVirtualDisplay && onConfigureVirtualDisplay ? (
          <SmoothAccordion open={resOpen} durationMs={200} baseClass="iwr-v-accordion">
            <VirtualDisplayQuickControls
              compact
              virtualDisplayActive={isVirtualDisplay}
              preset={virtualDisplayPreset}
              clarity={virtualDisplayClarity}
              customSize={customVirtualSize}
              activeDisplay={activeDisplay}
              onApply={(nextPreset, nextClarity, nextCustom) =>
                onConfigureVirtualDisplay(nextPreset, nextClarity, nextCustom)
              }
            />
          </SmoothAccordion>
        ) : null}

        <div className="iwr-workbench__search-wrap">
          <Search size={14} className="iwr-workbench__search-icon" aria-hidden="true" />
          <input
            type="text"
            data-testid="workbench-search"
            data-iwr-local-input="true"
            className="iwr-workbench__search"
            placeholder={t("viewer.workbench.searchPlaceholder")}
            aria-label={t("viewer.workbench.searchPlaceholder")}
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
          />
          {searchQuery ? (
            <button
              type="button"
              className="iwr-workbench__search-clear"
              aria-label={t("viewer.workbench.clearSearch")}
              title={t("viewer.workbench.clearSearch")}
              onClick={() => setSearchQuery("")}
            >
              <X size={13} aria-hidden="true" />
            </button>
          ) : null}
        </div>

        {data.supportsApps && !hasSearch ? (
          <div className="iwr-workbench__tabs">
            <div className="iwr-workbench__tab-group" role="tablist" aria-label={t("viewer.workbench.title")}>
              <button
                type="button"
                id={runningTabId}
                role="tab"
                data-testid="workbench-tab-running"
                aria-controls={panelId}
                aria-selected={tab === "running"}
                className={`iwr-workbench__tab ${tab === "running" ? "iwr-workbench__tab--active" : ""}`}
                onClick={() => setTab("running")}
              >
                <span>{t("viewer.workbench.tabRunning")}</span>
                <span className="iwr-workbench__tab-count">{data.windows.length}</span>
              </button>
              <button
                type="button"
                id={appsTabId}
                role="tab"
                data-testid="workbench-tab-apps"
                aria-controls={panelId}
                aria-selected={tab === "apps"}
                className={`iwr-workbench__tab ${tab === "apps" ? "iwr-workbench__tab--active" : ""}`}
                onClick={() => {
                  setTab("apps");
                  if (!data.appsLoadedOnce) void data.refreshApps();
                }}
              >
                <span>{t("viewer.workbench.tabApps")}</span>
                {data.apps.length > 0 ? <span className="iwr-workbench__tab-count">{data.apps.length}</span> : null}
              </button>
            </div>
          </div>
        ) : null}

        {data.error ? (
          <p className="iwr-v-alert iwr-v-alert--error" role="alert">
            {data.error}
          </p>
        ) : null}

        {hasSearch ? (
          <WorkbenchSearchResults
            searchQuery={searchQuery}
            windows={filteredWindows}
            apps={filteredApps}
            supportsApps={data.supportsApps}
            loadingWin={data.loadingWin}
            loadingApps={data.loadingApps}
            isVirtualDisplay={isVirtualDisplay}
            launchingAppId={data.launchingAppId}
            pinnedIds={pinnedSet}
            onAction={data.runAction}
            onTogglePin={data.togglePin}
            onLaunchApp={(app) => void data.handleLaunchApp(app)}
          />
        ) : data.supportsApps ? (
          <div
            id={panelId}
            role="tabpanel"
            aria-labelledby={tab === "apps" ? appsTabId : runningTabId}
            className="iwr-workbench__tabpanel"
          >
            {tab === "apps" ? (
              <WorkbenchAppGrid
                apps={data.apps}
                loading={data.loadingApps}
                launchingAppId={data.launchingAppId}
                pinnedIds={pinnedSet}
                onTogglePin={data.togglePin}
                onLaunchApp={(app) => void data.handleLaunchApp(app)}
              />
            ) : (
              <WorkbenchRunningView
                windows={filteredWindows}
                loading={data.loadingWin}
                isVirtualDisplay={isVirtualDisplay}
                hasSearch={false}
                searchQuery=""
                onAction={data.runAction}
              />
            )}
          </div>
        ) : (
          <WorkbenchRunningView
            windows={filteredWindows}
            loading={data.loadingWin}
            isVirtualDisplay={isVirtualDisplay}
            hasSearch={false}
            searchQuery=""
            onAction={data.runAction}
          />
        )}

        {isVirtualDisplay && (isEmptyVirtualDisplay || data.windows.length === 0) ? (
          <div className="iwr-workbench__footer">
            <button
              type="button"
              data-testid="workbench-view-empty-desktop"
              className="iwr-v-btn iwr-workbench__empty-desktop-btn"
              onClick={handleDismissEmptyDesktop}
            >
              {t("viewer.workbench.viewEmptyDesktop")}
            </button>
          </div>
        ) : null}
      </div>
    </BottomSheet>
  );
}
