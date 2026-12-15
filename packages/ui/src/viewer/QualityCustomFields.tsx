import { useEffect, useState } from "react";
import {
  MAX_CUSTOM_FPS,
  MIN_CUSTOM_FPS,
  type CodecPreference,
  type QualitySettings,
} from "@iwr/protocol";
import { useT } from "../shared/i18n";

const CUSTOM_CODECS: readonly CodecPreference[] = ["auto", "jpeg", "png", "h264"];

export interface QualityCustomFieldsProps {
  readonly quality: QualitySettings;
  readonly onApply: (next: QualitySettings) => void;
  readonly showCodec?: boolean;
}

export function QualityCustomFields({
  quality,
  onApply,
  showCodec = true,
}: QualityCustomFieldsProps) {
  const t = useT();
  const [customMbps, setCustomMbps] = useState(() =>
    Math.round((quality.bitrateKbps ?? 8_000) / 1_000),
  );
  const [customFps, setCustomFps] = useState(() => quality.fps ?? 60);
  const [customCodec, setCustomCodec] = useState<CodecPreference>(() =>
    CUSTOM_CODECS.includes(quality.codec) ? quality.codec : "auto",
  );

  useEffect(() => {
    if (quality.bitrateKbps !== undefined) {
      setCustomMbps(Math.round(quality.bitrateKbps / 1_000));
    }
    if (quality.fps !== undefined) {
      setCustomFps(quality.fps);
    }
    setCustomCodec(CUSTOM_CODECS.includes(quality.codec) ? quality.codec : "auto");
  }, [quality.bitrateKbps, quality.codec, quality.fps]);

  const applyCustomQuality = () => {
    const mbps = Math.min(100, Math.max(1, Number(customMbps) || 8));
    const fps = Math.min(MAX_CUSTOM_FPS, Math.max(MIN_CUSTOM_FPS, Number(customFps) || 60));
    setCustomMbps(mbps);
    setCustomFps(fps);
    onApply({
      preset: "custom",
      bitrateKbps: mbps * 1_000,
      fps,
      codec: showCodec ? customCodec : quality.codec,
    });
  };

  return (
    <div className="iwr-quality-custom">
      <label className="iwr-mini-field">
        <span>{t("viewer.quality.bitrate")}</span>
        <input
          type="number"
          min={1}
          max={100}
          value={customMbps}
          onChange={(e) => setCustomMbps(Number(e.target.value))}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              applyCustomQuality();
            }
          }}
        />
      </label>
      <label className="iwr-mini-field">
        <span>{t("viewer.quality.fps")}</span>
        <input
          type="number"
          min={MIN_CUSTOM_FPS}
          max={MAX_CUSTOM_FPS}
          value={customFps}
          onChange={(e) => setCustomFps(Number(e.target.value))}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              applyCustomQuality();
            }
          }}
        />
      </label>
      {showCodec && (
        <label className="iwr-mini-field iwr-quality-codec">
          <span>{t("viewer.quality.codec")}</span>
          <select
            value={customCodec}
            onChange={(e) => setCustomCodec(e.target.value as CodecPreference)}
          >
            {CUSTOM_CODECS.map((codec) => (
              <option key={codec} value={codec}>
                {codec === "auto"
                  ? t("viewer.quality.codecAuto")
                  : codec === "h264"
                    ? t("viewer.quality.codecH264")
                    : codec.toUpperCase()}
              </option>
            ))}
          </select>
        </label>
      )}
      <button
        type="button"
        className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm"
        onClick={applyCustomQuality}
      >
        {t("viewer.quality.apply")}
      </button>
    </div>
  );
}
