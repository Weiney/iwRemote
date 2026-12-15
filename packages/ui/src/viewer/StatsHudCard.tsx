import type { ConnectionStats, QualitySettings, ScaleMode } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { formatNumber } from "./format";
import { buildTelemetryCells } from "./statsHudCardModel";
import { buildSparklinePoints, computeRttJitter } from "./statsHudModel";
import type { ClientRenderTelemetry } from "./videoPipeline";

export interface StatsHudCardProps {
  readonly stats: ConnectionStats | null;
  readonly clientTelemetry: ClientRenderTelemetry | null;
  readonly quality?: QualitySettings;
  readonly scaleMode: ScaleMode;
  readonly zoomScale: number;
  readonly activeDisplayLabel: string | null;
  readonly connectedAddr: string | null;
  readonly audioEnabled: boolean;
  readonly virtualDisplayActive: boolean;
  readonly rttHistory: readonly number[];
  readonly opacity: number;
  readonly onCycleOpacity: () => void;
  readonly onChangeOpacity: (opacity: number) => void;
  readonly onCollapse: () => void;
  readonly onClose?: () => void;
}

export function StatsHudCard({
  stats,
  clientTelemetry,
  quality,
  scaleMode,
  zoomScale,
  activeDisplayLabel,
  connectedAddr,
  audioEnabled,
  virtualDisplayActive,
  rttHistory,
  opacity,
  onCycleOpacity,
  onChangeOpacity,
  onCollapse,
  onClose,
}: StatsHudCardProps) {
  const t = useT();
  const route = stats?.route === "direct" ? t("viewer.stats.direct") : t("viewer.stats.unknown");
  const rttText = formatNumber(stats?.rttMs ?? null);
  const jitter = computeRttJitter(rttHistory);
  const jitterLabel =
    jitter === null ? t("viewer.stats.jitterEmpty") : t("viewer.stats.jitter", { jitter: jitter.toFixed(1) });
  const opacityPct = Math.round(opacity * 100);
  const cells = buildTelemetryCells({
    stats,
    clientTelemetry,
    quality,
    scaleMode,
    zoomScale,
    activeDisplayLabel,
    audioEnabled,
    virtualDisplayActive,
    t,
  });

  return (
    <div className="iwr-stats__card">
      <div className="iwr-stats__header">
        <div className="iwr-stats__title-wrap">
          <svg className="iwr-stats__grip" width="10" height="14" viewBox="0 0 10 14" fill="currentColor" aria-hidden="true">
            <circle cx="2.5" cy="2.5" r="1.1" />
            <circle cx="7.5" cy="2.5" r="1.1" />
            <circle cx="2.5" cy="7" r="1.1" />
            <circle cx="7.5" cy="7" r="1.1" />
            <circle cx="2.5" cy="11.5" r="1.1" />
            <circle cx="7.5" cy="11.5" r="1.1" />
          </svg>
          <span className="iwr-stats__dot" aria-hidden="true" />
          <span className="iwr-stats__route">{connectedAddr ? `${route} · ${connectedAddr}` : route}</span>
        </div>
        <div className="iwr-stats__actions">
          <button
            type="button"
            className="iwr-stats__preset-btn"
            data-testid="stats-opacity-preset"
            aria-label={t("viewer.stats.opacityPreset")}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              onCycleOpacity();
            }}
          >
            {opacityPct}%
          </button>
          <button
            type="button"
            className="iwr-stats__icon-btn"
            data-testid="stats-collapse-btn"
            aria-label={t("viewer.stats.collapse")}
            aria-expanded={true}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.stopPropagation();
              onCollapse();
            }}
          >
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
              <path d="M2.5 6h7" strokeLinecap="round" />
            </svg>
          </button>
          {onClose && (
            <button
              type="button"
              className="iwr-stats__icon-btn"
              data-testid="stats-close-btn"
              aria-label={t("common.close")}
              onPointerDown={(e) => e.stopPropagation()}
              onClick={(e) => {
                e.stopPropagation();
                onClose();
              }}
            >
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
                <path d="M3 3l6 6M9 3l-6 6" strokeLinecap="round" />
              </svg>
            </button>
          )}
        </div>
      </div>

      <div className="iwr-stats__rtt-strip">
        <div className="iwr-stats__rtt-readout">
          <span className="iwr-stats__rtt-val">{rttText} ms</span>
          <span className="iwr-stats__rtt-jitter">{jitterLabel}</span>
        </div>
        <svg className="iwr-stats__sparkline iwr-stats__sparkline--card" width="64" height="20" viewBox="0 0 64 20" aria-hidden="true">
          {rttHistory.length > 0 && (
            <polyline
              fill="none"
              stroke="currentColor"
              strokeWidth="1.6"
              strokeLinecap="round"
              strokeLinejoin="round"
              points={buildSparklinePoints(rttHistory, 64, 20)}
            />
          )}
        </svg>
      </div>

      <div className="iwr-stats__grid">
        {cells.map((cell) => (
          <div key={cell.id} className="iwr-stats__cell">
            <span className="iwr-stats__label">{cell.label}</span>
            <span className="iwr-stats__value">{cell.value}</span>
            <span className="iwr-stats__sub">{cell.sub}</span>
          </div>
        ))}
      </div>

      <div className="iwr-stats__opacity-row">
        <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <circle cx="8" cy="8" r="3" />
          <path d="M8 1.5v1.5M8 13v1.5M1.5 8H3M13 8h1.5M3.4 3.4l1.1 1.1M11.5 11.5l1.1 1.1M12.6 3.4l-1.1 1.1M4.5 11.5l-1.1 1.1" strokeLinecap="round" />
        </svg>
        <span className="iwr-stats__opacity-label">{t("viewer.stats.opacity")}</span>
        <input
          type="range"
          min={25}
          max={100}
          step={5}
          value={opacityPct}
          data-testid="stats-opacity-slider"
          aria-label={t("viewer.stats.opacity")}
          className="iwr-stats__slider"
          onPointerDown={(e) => e.stopPropagation()}
          onChange={(e) => onChangeOpacity(Number(e.target.value) / 100)}
        />
        <span className="iwr-stats__opacity-val">{opacityPct}%</span>
      </div>
    </div>
  );
}
