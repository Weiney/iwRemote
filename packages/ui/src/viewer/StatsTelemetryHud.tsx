import { useEffect, useState, type CSSProperties } from "react";
import type { ConnectionStats, QualitySettings, ScaleMode } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { formatBitrate, formatNumber } from "./format";
import { StatsHudCard } from "./StatsHudCard";
import {
  appendRttSample,
  buildSparklinePoints,
  clampHudOpacity,
  getRttTier,
  loadStatsHudPrefs,
  nextOpacityPreset,
  saveStatsHudPrefs,
  type StatsHudPrefs,
} from "./statsHudModel";
import { useHudDragPosition } from "./useHudDragPosition";
import type { ClientRenderTelemetry } from "./videoPipeline";

export interface StatsTelemetryHudProps {
  readonly stats: ConnectionStats | null;
  readonly clientTelemetry?: ClientRenderTelemetry | null;
  readonly quality?: QualitySettings;
  readonly scaleMode?: ScaleMode;
  readonly zoomScale?: number;
  readonly activeDisplayLabel?: string | null;
  readonly connectedAddr?: string | null;
  readonly audioEnabled?: boolean;
  readonly virtualDisplayActive?: boolean;
  readonly isMobile?: boolean;
  readonly onClose?: () => void;
}

export function StatsTelemetryHud({
  stats,
  clientTelemetry = null,
  quality,
  scaleMode = "fit",
  zoomScale = 1,
  activeDisplayLabel = null,
  connectedAddr = null,
  audioEnabled = false,
  virtualDisplayActive = false,
  isMobile = false,
  onClose,
}: StatsTelemetryHudProps) {
  const t = useT();
  const [prefs, setPrefs] = useState<StatsHudPrefs>(() => loadStatsHudPrefs());
  const [rttHistory, setRttHistory] = useState<readonly number[]>([]);

  useEffect(() => {
    setRttHistory((prev) => appendRttSample(prev, stats?.rttMs ?? null));
  }, [stats]);

  const commitPrefs = (updater: (prev: StatsHudPrefs) => StatsHudPrefs) => {
    setPrefs((prev) => {
      const next = updater(prev);
      saveStatsHudPrefs(next);
      return next;
    });
  };

  const setExpanded = (expanded: boolean) => {
    commitPrefs((prev) => ({ ...prev, expanded }));
  };

  const setOpacity = (nextOpacity: number) => {
    const clamped = clampHudOpacity(nextOpacity);
    commitPrefs((prev) => ({ ...prev, opacity: clamped }));
  };

  const drag = useHudDragPosition({
    x: prefs.x,
    y: prefs.y,
    expanded: prefs.expanded,
    isMobile,
    onCommitPosition: (nextPos) => commitPrefs((prev) => ({ ...prev, x: nextPos.x, y: nextPos.y })),
    onTapCompact: () => setExpanded(true),
  });

  const rtt = stats?.rttMs ?? null;
  const tier = getRttTier(rtt);
  const compactBitrate = formatBitrate(stats?.bitrateKbps ?? null).replace(" Mbps", "M").replace(" kbps", "k");
  const hudStyle: CSSProperties & { "--iwr-stats-opacity": string } = {
    left: `${drag.pos.x}px`,
    top: `${drag.pos.y}px`,
    "--iwr-stats-opacity": String(prefs.opacity),
  };

  return (
    <div
      ref={drag.hudRef}
      data-testid="viewer-stats"
      data-rtt={tier}
      data-expanded={prefs.expanded ? "true" : "false"}
      className={`iwr-stats iwr-stats--${tier}${prefs.expanded ? " iwr-stats--expanded" : " iwr-stats--compact"}${
        drag.dragging ? " iwr-stats--dragging" : ""
      }`}
      style={hudStyle}
      onPointerDown={drag.onPointerDown}
      onPointerMove={drag.onPointerMove}
      onPointerUp={drag.onPointerUp}
      onPointerCancel={drag.onPointerCancel}
      onLostPointerCapture={drag.onLostPointerCapture}
      onClick={drag.onClick}
    >
      {!prefs.expanded ? (
        <>
          <span className="iwr-stats__dot" aria-hidden="true" />
          <svg className="iwr-stats__sparkline iwr-stats__sparkline--mini" width="36" height="14" viewBox="0 0 36 14" aria-hidden="true">
            {rttHistory.length > 0 && (
              <polyline
                fill="none"
                stroke="currentColor"
                strokeWidth="1.5"
                strokeLinecap="round"
                strokeLinejoin="round"
                points={buildSparklinePoints(rttHistory, 36, 14)}
              />
            )}
          </svg>
          <span className="iwr-stats__compact-metrics">
            {t("viewer.stats.lineCompact", {
              rtt: formatNumber(rtt),
              fps: formatNumber(stats?.fps ?? clientTelemetry?.paintedFps ?? null),
              bitrate: compactBitrate,
              w: stats?.width ?? "–",
              h: stats?.height ?? "–",
            })}
          </span>
          <button
            type="button"
            className="iwr-stats__icon-btn"
            data-testid="stats-expand-btn"
            aria-label={t("viewer.stats.expand")}
            aria-expanded={false}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              setExpanded(true);
            }}
          >
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
              <path d="M2.5 4.5L6 8l3.5-3.5" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </button>
        </>
      ) : (
        <StatsHudCard
          stats={stats}
          clientTelemetry={clientTelemetry}
          quality={quality}
          scaleMode={scaleMode}
          zoomScale={zoomScale}
          activeDisplayLabel={activeDisplayLabel}
          connectedAddr={connectedAddr}
          audioEnabled={audioEnabled}
          virtualDisplayActive={virtualDisplayActive}
          rttHistory={rttHistory}
          opacity={prefs.opacity}
          onCycleOpacity={() => setOpacity(nextOpacityPreset(prefs.opacity))}
          onChangeOpacity={setOpacity}
          onCollapse={() => setExpanded(false)}
          onClose={onClose}
        />
      )}
    </div>
  );
}
