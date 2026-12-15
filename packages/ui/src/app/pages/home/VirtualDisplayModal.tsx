import { useMemo, useState } from "react";
import { MonitorSmartphone, Trash2 } from "lucide-react";
import type { HostControl, VirtualDisplayPreset, VirtualDisplayStatus } from "@iwr/protocol";
import { useAdapter } from "../../../shared/context";
import { useT } from "../../../shared/i18n";
import { SegmentedControl, SpringModal, StatusPill, type SegmentOption } from "../../../shared/primitives";
import { Field, IconButton } from "../../components";

type ModalPreset = Exclude<VirtualDisplayPreset, "auto">;

const PRESET_SPECS: Record<Exclude<ModalPreset, "custom">, { width: number; height: number; scale: number }> = {
  phone: { width: 1179, height: 2556, scale: 2 },
  tablet: { width: 2360, height: 1640, scale: 2 },
  desktop: { width: 1920, height: 1080, scale: 1 },
};

export interface VirtualDisplayModalProps {
  host: HostControl;
  vdState: VirtualDisplayStatus;
  onOpenSetup?: () => void;
  onClose: () => void;
}

export function VirtualDisplayModal({ host, vdState, onOpenSetup, onClose }: VirtualDisplayModalProps) {
  const t = useT();
  const adapter = useAdapter();
  const [preset, setPreset] = useState<ModalPreset>("phone");
  const [width, setWidth] = useState("1920");
  const [height, setHeight] = useState("1080");
  const [scale, setScale] = useState("2");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const options = useMemo<SegmentOption<ModalPreset>[]>(
    () => [
      { value: "phone", label: t("app.host.vdd.preset.phone") },
      { value: "tablet", label: t("app.host.vdd.preset.tablet") },
      { value: "desktop", label: t("app.host.vdd.preset.desktop") },
      { value: "custom", label: t("app.host.vdd.preset.custom") },
    ],
    [t],
  );

  const previewSpec =
    preset === "custom"
      ? {
          width: Math.min(7680, Math.max(320, Number.parseInt(width, 10) || 1920)),
          height: Math.min(7680, Math.max(320, Number.parseInt(height, 10) || 1080)),
          scale: Math.min(4, Math.max(1, Number.parseFloat(scale) || 1)),
        }
      : PRESET_SPECS[preset];

  const handleCreate = async () => {
    if (!host.createVirtualDisplay) return;
    setError(null);
    setBusy(true);
    try {
      const created = await host.createVirtualDisplay({
        preset,
        width: previewSpec.width,
        height: previewSpec.height,
        scaleFactor: previewSpec.scale,
      });
      if (created) {
        onClose();
      } else {
        setError(t("app.host.vdd.errCreate"));
      }
    } catch {
      setError(t("app.host.vdd.errCreate"));
    } finally {
      setBusy(false);
    }
  };

  const driverHintKey =
    adapter.platform === "macos"
      ? "app.host.vdd.driverHintMac"
      : adapter.platform === "linux"
        ? "app.host.vdd.driverHintLinux"
        : "app.host.vdd.driverHint";

  return (
    <SpringModal
      title={t("app.host.vdd.modalTitle")}
      subtitle={t("app.host.vdd.modalSubtitle")}
      width={460}
      onClose={onClose}
    >
      <div className="iwr-vdd-modal">
        {!vdState.supported ? (
          <div className="iwr-banner iwr-banner--warning">
            <span className="iwr-banner__text">{t(driverHintKey)}</span>
            {onOpenSetup ? (
              <div className="iwr-banner__actions">
                <button type="button" className="iwr-btn iwr-btn--compact" onClick={onOpenSetup}>
                  {t("app.host.vdd.openSetup")}
                </button>
              </div>
            ) : null}
          </div>
        ) : null}
        {error ? (
          <div className="iwr-banner iwr-banner--error" role="alert">
            {error}
          </div>
        ) : null}

        <Field label={t("app.host.vdd.presetLabel")}>
          {(id) => (
            <SegmentedControl
              id={id}
              value={preset}
              options={options}
              onChange={setPreset}
              accent="snug"
            />
          )}
        </Field>

        <div className="iwr-vdd-modal__preview iwr-tabular">
          <MonitorSmartphone size={15} aria-hidden />
          <span>
            {previewSpec.width} × {previewSpec.height} · {previewSpec.scale}x HiDPI
          </span>
          <StatusPill tone="snug">{t(`app.host.vdd.driver.${vdState.driver}`)}</StatusPill>
        </div>

        {preset === "custom" ? (
          <div className="iwr-vdd-modal__custom">
            <Field label={t("app.host.vdd.width")}>
              {(id) => (
                <input
                  id={id}
                  className="iwr-input iwr-tabular"
                  type="number"
                  min={320}
                  max={7680}
                  value={width}
                  onChange={(e) => setWidth(e.target.value)}
                />
              )}
            </Field>
            <Field label={t("app.host.vdd.height")}>
              {(id) => (
                <input
                  id={id}
                  className="iwr-input iwr-tabular"
                  type="number"
                  min={320}
                  max={7680}
                  value={height}
                  onChange={(e) => setHeight(e.target.value)}
                />
              )}
            </Field>
            <Field label={t("app.host.vdd.scale")}>
              {(id) => (
                <input
                  id={id}
                  className="iwr-input iwr-tabular"
                  type="number"
                  min={1}
                  max={4}
                  step={0.5}
                  value={scale}
                  onChange={(e) => setScale(e.target.value)}
                />
              )}
            </Field>
          </div>
        ) : null}

        {vdState.displays.length > 0 ? (
          <div className="iwr-vdd-modal__list">
            {vdState.displays.map((d) => (
              <div key={d.id} className="iwr-vdd-chip iwr-tabular">
                <span className="iwr-vdd-chip__name">{d.name}</span>
                <span className="iwr-vdd-chip__res">
                  {d.width}×{d.height}
                </span>
                <IconButton
                  label={t("app.host.vdd.removeItem", { name: d.name })}
                  className="iwr-icon-btn--danger"
                  onClick={() => void host.removeVirtualDisplay?.(d.id)}
                >
                  <Trash2 size={14} />
                </IconButton>
              </div>
            ))}
          </div>
        ) : null}

        <div className="iwr-dialog__actions">
          <button type="button" className="iwr-btn" onClick={onClose}>
            {t("common.cancel")}
          </button>
          <button
            type="button"
            className="iwr-btn iwr-btn--primary"
            disabled={busy || !vdState.supported || vdState.displays.length >= vdState.maxDisplays}
            onClick={() => void handleCreate()}
          >
            <MonitorSmartphone size={15} aria-hidden />
            {t("app.host.vdd.create")}
          </button>
        </div>
      </div>
    </SpringModal>
  );
}
