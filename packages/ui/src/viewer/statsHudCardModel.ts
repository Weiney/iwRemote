import { isUltraQuality, type ConnectionStats, type QualityPreset, type QualitySettings, type ScaleMode } from "@iwr/protocol";
import type { TFunction } from "../shared/i18n";
import { formatBitrate, formatNumber } from "./format";
import type { ClientRenderTelemetry } from "./videoPipeline";

export interface TelemetryCell {
  readonly id: string;
  readonly label: string;
  readonly value: string;
  readonly sub: string;
}

export interface TelemetryCardModelInput {
  readonly stats: ConnectionStats | null;
  readonly clientTelemetry: ClientRenderTelemetry | null;
  readonly quality?: QualitySettings;
  readonly scaleMode: ScaleMode;
  readonly zoomScale: number;
  readonly activeDisplayLabel: string | null;
  readonly audioEnabled: boolean;
  readonly virtualDisplayActive: boolean;
  readonly t: TFunction;
}

function assertNever(value: never): never {
  throw new Error(`Unexpected variant: ${String(value)}`);
}

function qualityPresetKey(quality: QualitySettings): string {
  if (isUltraQuality(quality)) return "viewer.quality.ultra";
  const preset: QualityPreset = quality.preset;
  switch (preset) {
    case "smooth": return "viewer.quality.smooth";
    case "balanced": return "viewer.quality.balanced";
    case "hd": return "viewer.quality.hd";
    case "custom": return "viewer.quality.custom";
    default: return assertNever(preset);
  }
}

function scaleModeKey(mode: ScaleMode): string {
  switch (mode) {
    case "fit": return "viewer.stats.scaleFitShort";
    case "original": return "viewer.stats.scaleOriginalShort";
    case "stretch": return "viewer.stats.scaleStretchShort";
    default: return assertNever(mode);
  }
}

function formatDecodeMs(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return "–";
  return ms.toFixed(1);
}

function formatLossPct(loss: number | null | undefined): string {
  if (loss === null || loss === undefined || !Number.isFinite(loss)) return "0";
  return loss < 1 && loss > 0 ? loss.toFixed(1) : String(Math.round(loss));
}

/** Build the 6 structured telemetry cells for the expanded HUD grid. */
export function buildTelemetryCells({
  stats,
  clientTelemetry,
  quality,
  scaleMode,
  zoomScale,
  activeDisplayLabel,
  audioEnabled,
  virtualDisplayActive,
  t,
}: TelemetryCardModelInput): readonly TelemetryCell[] {
  const bitrate = formatBitrate(stats?.bitrateKbps ?? null);
  const fpsText = formatNumber(stats?.fps ?? null);
  const w = stats?.width ?? "–";
  const h = stats?.height ?? "–";
  const codec = stats?.codec ?? "–";
  const droppedCount = (clientTelemetry?.droppedFrames ?? 0) + (stats?.framesDropped ?? 0);
  const frameKb =
    clientTelemetry?.frameBytes && clientTelemetry.frameBytes > 0
      ? (clientTelemetry.frameBytes / 1024).toFixed(1)
      : null;

  const qualityLabel = quality ? t(qualityPresetKey(quality)) : "–";
  const fpsSub =
    clientTelemetry?.paintedFps !== null && clientTelemetry?.paintedFps !== undefined
      ? `${qualityLabel} · ${t("viewer.stats.paintedFps", { fps: clientTelemetry.paintedFps })}`
      : qualityLabel;

  return [
    {
      id: "fps",
      label: t("viewer.stats.fpsLabel"),
      value: `${fpsText} fps`,
      sub: fpsSub,
    },
    {
      id: "bitrate",
      label: t("viewer.stats.bitrateLabel"),
      value: bitrate,
      sub: frameKb ? t("viewer.stats.frameSize", { kb: frameKb }) : "–",
    },
    {
      id: "decode",
      label: t("viewer.stats.decodeLabel"),
      value: `${formatDecodeMs(clientTelemetry?.decodeMs)} ms`,
      sub: t("viewer.stats.dropped", { n: droppedCount }),
    },
    {
      id: "stream",
      label: t("viewer.stats.streamLabel"),
      value: `${w}×${h}`,
      sub: activeDisplayLabel ? `${codec} · ${activeDisplayLabel}` : codec,
    },
    {
      id: "view",
      label: t("viewer.stats.viewLabel"),
      value: `${Math.round(zoomScale * 100)}%`,
      sub: t(scaleModeKey(scaleMode)),
    },
    {
      id: "link",
      label: t("viewer.stats.linkLabel"),
      value: t("viewer.stats.loss", { pct: formatLossPct(stats?.packetLossPct) }),
      sub: `${t(audioEnabled ? "viewer.stats.audioOnShort" : "viewer.stats.audioOffShort")} · ${t(
        virtualDisplayActive ? "viewer.stats.virtualScreenShort" : "viewer.stats.physicalScreenShort",
      )}`,
    },
  ];
}
