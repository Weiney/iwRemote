import { useEffect, type CSSProperties } from "react";
import {
  Camera,
  ClipboardPaste,
  EyeOff,
  Globe,
  Laptop,
  Maximize2,
  Monitor,
  MousePointerClick,
  Plus,
  Smartphone,
  Terminal,
  Unlock,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import type { HapticFeedbackKind, Platform } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import {
  computeRadialPlacement,
  type RadialIconKind,
  type RadialMenuItem,
  type RadialSide,
} from "./mobileRadialModel";

export interface MobileCornerRadialMenuProps {
  readonly active?: boolean;
  readonly side: RadialSide | null;
  readonly items: readonly RadialMenuItem[];
  readonly hoveredIndex: number | null;
  readonly onHaptic?: (kind: HapticFeedbackKind) => void;
  readonly onClose: () => void;
}

function assertNever(value: never): never {
  throw new Error(`Unexpected value: ${String(value)}`);
}

function PlatformStrokeIcon({ platform }: { readonly platform?: Platform }) {
  switch (platform) {
    case "macos": return <Laptop size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "ios":
    case "android": return <Smartphone size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "linux": return <Terminal size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "web": return <Globe size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "windows":
    case undefined: return <Monitor size={15} strokeWidth={1.9} aria-hidden="true" />;
    default: return assertNever(platform);
  }
}

function RadialGlyph({ icon, platform, active }: { readonly icon: RadialIconKind; readonly platform?: Platform; readonly active?: boolean }) {
  switch (icon) {
    case "session":
    case "device": return <PlatformStrokeIcon platform={platform} />;
    case "new-connection": return <Plus size={16} strokeWidth={2} aria-hidden="true" />;
    case "touch-mode": return <MousePointerClick size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "clipboard": return <ClipboardPaste size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "screenshot": return <Camera size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "audio": return active ? <VolumeX size={15} strokeWidth={1.9} aria-hidden="true" /> : <Volume2 size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "unlock": return <Unlock size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "reset-zoom": return <Maximize2 size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "privacy": return <EyeOff size={15} strokeWidth={1.9} aria-hidden="true" />;
    case "show-desktop": return <Monitor size={15} strokeWidth={1.9} aria-hidden="true" />;
    default: return assertNever(icon);
  }
}

export function MobileCornerRadialMenu({ active = true, side, items, hoveredIndex, onHaptic, onClose }: MobileCornerRadialMenuProps) {
  const t = useT();

  useEffect(() => {
    if (!active || side === null) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onHaptic?.("light");
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [active, side, onHaptic, onClose]);

  if (side === null) return null;

  const previewItem = hoveredIndex !== null ? (items[hoveredIndex] ?? null) : null;
  const menuLabel = side === "left" ? t("viewer.radial.leftMenuLabel") : t("viewer.radial.rightMenuLabel");
  const neutralSub = side === "left" ? t("viewer.radial.dragOrTapHint") : t("viewer.radial.dragOrTapActionHint");

  return (
    <>
      <div
        className={`iwr-radial-backdrop iwr-radial-backdrop--${side}`}
        data-testid="mobile-radial-backdrop"
        aria-hidden="true"
        onClick={() => {
          onHaptic?.("light");
          onClose();
        }}
      />
      <div className={`iwr-radial-menu iwr-radial-menu--${side}`} data-testid={`mobile-radial-menu-${side}`} role="menu" aria-label={menuLabel}>
        <div className={`iwr-radial-arc iwr-radial-arc--${side}`} aria-hidden="true" />
        <div className={`iwr-radial-preview iwr-radial-preview--${side}`} data-testid={`mobile-radial-preview-${side}`} aria-live="polite">
          {previewItem ? (
            <>
              {previewItem.thumbnailDataUrl ? (
                <img className="iwr-radial-preview__thumb" src={previewItem.thumbnailDataUrl} width={56} height={36} alt="" />
              ) : null}
              <div className="iwr-radial-preview__meta">
                <div className="iwr-radial-preview__title-row">
                  {previewItem.statusTone !== "none" ? (
                    <span className={`iwr-radial-dot iwr-radial-dot--${previewItem.statusTone}`} aria-hidden="true" />
                  ) : null}
                  <span className="iwr-radial-preview__title">{previewItem.label}</span>
                  {previewItem.badgeText ? <span className="iwr-radial-preview__badge">{previewItem.badgeText}</span> : null}
                </div>
                <div className="iwr-radial-preview__sub">{previewItem.subtitle}</div>
              </div>
            </>
          ) : (
            <div className="iwr-radial-preview__meta">
              <div className="iwr-radial-preview__title-row">
                <span className="iwr-radial-preview__title">{menuLabel}</span>
              </div>
              <div className="iwr-radial-preview__sub">{neutralSub}</div>
            </div>
          )}
        </div>
        {items.map((item, idx) => {
          const placement = computeRadialPlacement(side, idx, items.length);
          const isHighlighted = hoveredIndex === idx;
          const orbTx = side === "left" ? placement.offsetX : -placement.offsetX;
          const orbTy = -placement.offsetY;
          const orbStyle: CSSProperties & {
            "--iwr-radial-delay": string;
            "--iwr-orb-tx": string;
            "--iwr-orb-ty": string;
          } = {
            ...(side === "left"
              ? { left: "calc(max(12px, env(safe-area-inset-left, 0px)) + 27px)" }
              : { right: "calc(max(12px, env(safe-area-inset-right, 0px)) + 27px)" }),
            bottom: "calc(max(10px, env(safe-area-inset-bottom, 0px)) + 27px)",
            "--iwr-radial-delay": `${idx * 26}ms`,
            "--iwr-orb-tx": `${orbTx}px`,
            "--iwr-orb-ty": `${orbTy}px`,
          };
          const cls = [
            "iwr-radial-orb",
            `iwr-radial-orb--${side}`,
            isHighlighted ? "iwr-radial-orb--highlighted" : "",
            item.active ? "iwr-radial-orb--active" : "",
            item.highlightedAccent ? "iwr-radial-orb--accent" : "",
          ].filter(Boolean).join(" ");

          return (
            <button
              key={item.id}
              type="button"
              role="menuitem"
              className={cls}
              style={orbStyle}
              data-testid={`mobile-radial-item-${item.id}`}
              data-highlighted={isHighlighted ? "true" : "false"}
              data-active={item.active ? "true" : "false"}
              aria-label={item.label}
              title={item.label}
              disabled={item.disabled}
              onClick={() => {
                if (item.disabled) return;
                onHaptic?.("medium");
                item.onSelect();
                onClose();
              }}
            >
              {item.statusTone !== "none" ? (
                <span className={`iwr-radial-orb__dot iwr-radial-orb__dot--${item.statusTone}`} aria-hidden="true" />
              ) : null}
              <span className="iwr-radial-orb__icon">
                <RadialGlyph icon={item.icon} platform={item.platform} active={item.active} />
              </span>
              <span className="iwr-radial-orb__label">{item.shortLabel}</span>
            </button>
          );
        })}
        <button
          type="button"
          className={`iwr-radial-hub iwr-radial-hub--${side}`}
          data-testid={`mobile-radial-hub-${side}`}
          aria-label={t("common.close")}
          title={t("common.close")}
          onClick={() => {
            onHaptic?.("light");
            onClose();
          }}
        >
          <X size={18} strokeWidth={2.2} aria-hidden="true" />
        </button>
      </div>
    </>
  );
}
