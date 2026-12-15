import { useEffect, useState } from "react";
import { Check } from "lucide-react";
import type { DisplayInfo, VirtualDisplayClarity, VirtualDisplayPreset } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { SegmentedControl } from "../shared/primitives";
import type { CustomVirtualDisplaySize } from "./virtualDisplayPrefs";

export interface VirtualDisplayQuickControlsProps {
  readonly virtualDisplayActive: boolean;
  readonly preset: VirtualDisplayPreset;
  readonly clarity: VirtualDisplayClarity;
  readonly customSize: CustomVirtualDisplaySize;
  readonly activeDisplay?: DisplayInfo | null;
  readonly compact?: boolean;
  readonly onApply: (
    preset: VirtualDisplayPreset,
    clarity: VirtualDisplayClarity,
    customSize?: CustomVirtualDisplaySize,
  ) => void;
  readonly onRemove?: () => void;
}

const PRESETS: readonly VirtualDisplayPreset[] = ["auto", "phone", "tablet", "desktop", "custom"];

const QUICK_CUSTOM_SIZES: ReadonlyArray<CustomVirtualDisplaySize> = [
  { width: 1080, height: 1900 },
  { width: 1320, height: 2322 },
  { width: 1920, height: 1200 },
  { width: 2560, height: 1440 },
];

export function VirtualDisplayQuickControls({
  virtualDisplayActive,
  preset,
  clarity,
  customSize,
  activeDisplay,
  compact = false,
  onApply,
  onRemove,
}: VirtualDisplayQuickControlsProps) {
  const t = useT();
  const [widthStr, setWidthStr] = useState(String(customSize.width));
  const [heightStr, setHeightStr] = useState(String(customSize.height));

  useEffect(() => {
    setWidthStr(String(customSize.width));
    setHeightStr(String(customSize.height));
  }, [customSize.width, customSize.height]);

  const applyCustom = (nextW?: number, nextH?: number) => {
    const parsedW = nextW ?? (Number.parseInt(widthStr, 10) || customSize.width);
    const parsedH = nextH ?? (Number.parseInt(heightStr, 10) || customSize.height);
    const width = Math.min(7680, Math.max(320, Math.round(parsedW)));
    const height = Math.min(7680, Math.max(320, Math.round(parsedH)));
    setWidthStr(String(width));
    setHeightStr(String(height));
    onApply("custom", clarity, { width, height });
  };

  const clarityOptions = [
    { value: "readable" as const, label: t("viewer.vdisplay.clarity.readable") },
    { value: "sharpest" as const, label: t("viewer.vdisplay.clarity.sharpest") },
  ];

  return (
    <div
      className={compact ? "iwr-vd-controls iwr-vd-controls--compact" : "iwr-vd-controls"}
      data-testid="vd-quick-controls"
    >
      <div className="iwr-vd-controls__header">
        <span className="iwr-vd-controls__title">{t("viewer.vdisplay.sectionTitle")}</span>
        {virtualDisplayActive && activeDisplay ? (
          <span className="iwr-vd-controls__res" data-testid="vd-active-resolution">
            {activeDisplay.width}×{activeDisplay.height}
          </span>
        ) : null}
      </div>

      <div className="iwr-vd-controls__presets" role="group" aria-label={t("viewer.vdisplay.sectionTitle")}>
        {PRESETS.map((p) => {
          const active = preset === p;
          return (
            <button
              key={p}
              type="button"
              data-testid={`vd-preset-${p}`}
              className={active ? "iwr-vd-chip iwr-vd-chip--active" : "iwr-vd-chip"}
              aria-pressed={active}
              onClick={() => onApply(p, clarity)}
            >
              {active ? <Check size={12} aria-hidden="true" /> : null}
              <span>{t(`viewer.vdisplay.preset.${p}`)}</span>
            </button>
          );
        })}
      </div>

      <div className="iwr-vd-controls__clarity">
        <span className="iwr-vd-controls__label">{t("viewer.vdisplay.clarity.label")}</span>
        <SegmentedControl
          ariaLabel={t("viewer.vdisplay.clarity.label")}
          groupLabel={t("viewer.vdisplay.clarity.label")}
          size="sm"
          value={clarity}
          options={clarityOptions}
          onChange={(nextClarity) => onApply(preset, nextClarity)}
        />
      </div>

      {preset === "custom" ? (
        <div className="iwr-vd-controls__custom" data-testid="vd-custom-panel">
          <div className="iwr-vd-controls__quick-chips">
            {QUICK_CUSTOM_SIZES.map((sz) => {
              const label = `${sz.width}×${sz.height}`;
              const active = customSize.width === sz.width && customSize.height === sz.height;
              return (
                <button
                  key={label}
                  type="button"
                  className={active ? "iwr-vd-chip iwr-vd-chip--active" : "iwr-vd-chip"}
                  aria-pressed={active}
                  onClick={() => applyCustom(sz.width, sz.height)}
                >
                  {active ? <Check size={12} aria-hidden="true" /> : null}
                  <span>{label}</span>
                </button>
              );
            })}
          </div>
          <div className="iwr-vd-controls__inputs">
            <label className="iwr-vd-controls__dim-field">
              <span>{t("viewer.vdisplay.customWidth")}</span>
              <input
                type="number"
                inputMode="numeric"
                pattern="[0-9]*"
                data-iwr-local-input="true"
                aria-label={t("viewer.vdisplay.customWidth")}
                min={320}
                max={7680}
                value={widthStr}
                onChange={(e) => setWidthStr(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    applyCustom();
                  }
                }}
              />
            </label>
            <span className="iwr-vd-controls__times" aria-hidden="true">
              ×
            </span>
            <label className="iwr-vd-controls__dim-field">
              <span>{t("viewer.vdisplay.customHeight")}</span>
              <input
                type="number"
                inputMode="numeric"
                pattern="[0-9]*"
                data-iwr-local-input="true"
                aria-label={t("viewer.vdisplay.customHeight")}
                min={320}
                max={7680}
                value={heightStr}
                onChange={(e) => setHeightStr(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    applyCustom();
                  }
                }}
              />
            </label>
            <button
              type="button"
              data-testid="vd-custom-apply"
              className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm"
              onClick={() => applyCustom()}
            >
              {t("viewer.vdisplay.applyCustom")}
            </button>
          </div>
        </div>
      ) : null}

      {virtualDisplayActive && onRemove ? (
        <button
          type="button"
          className="iwr-v-btn iwr-v-btn--sm iwr-vd-controls__remove"
          onClick={onRemove}
        >
          {t("viewer.vdisplay.remove")}
        </button>
      ) : null}
    </div>
  );
}
