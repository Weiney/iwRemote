import type { Platform, SpecialAction, TouchMode } from "@iwr/protocol";
import type { TFunction } from "../shared/i18n";
import type { ViewerPooledSessionItem } from "./sessionPoolTypes";

export interface QuickConnectDeviceItem {
  readonly key: string;
  readonly title: string;
  readonly subtitle: string;
  readonly platform?: Platform;
  readonly online: boolean;
}

export type RadialSide = "left" | "right";
export type RadialStatusTone = "connected" | "reconnecting" | "online" | "none";
export type RadialIconKind =
  | "session" | "device" | "new-connection" | "touch-mode" | "clipboard"
  | "screenshot" | "audio" | "unlock" | "reset-zoom" | "privacy" | "show-desktop";

export interface RadialMenuItem {
  readonly id: string;
  readonly label: string;
  readonly shortLabel: string;
  readonly subtitle: string;
  readonly icon: RadialIconKind;
  readonly platform?: Platform;
  readonly statusTone: RadialStatusTone;
  readonly thumbnailDataUrl?: string | null;
  readonly badgeText?: string;
  readonly active?: boolean;
  readonly highlightedAccent?: boolean;
  readonly disabled?: boolean;
  readonly onSelect: () => void;
}

export interface RadialPlacement {
  readonly angleDeg: number;
  readonly offsetX: number;
  readonly offsetY: number;
}

export interface BuildLeftRadialItemsInput {
  readonly t: TFunction;
  readonly currentSessionId?: string;
  readonly pooledSessions?: readonly ViewerPooledSessionItem[];
  readonly quickConnectDevices?: readonly QuickConnectDeviceItem[];
  readonly onSelectPooledSession?: (sessionId: string) => void;
  readonly onQuickConnectDevice?: (key: string) => void;
  readonly onStartNewConnection?: () => void;
  readonly onCollapseToHome?: () => void;
}

export interface BuildRightRadialItemsInput {
  readonly t: TFunction;
  readonly canControl: boolean;
  readonly touchMode: TouchMode;
  readonly clipboardPermitted: boolean;
  readonly capturingScreenshot: boolean;
  readonly audioEnabled: boolean;
  readonly audioPermitted: boolean;
  readonly remoteLocked?: boolean;
  readonly zoomScale?: number;
  readonly canPrivacyCurtain?: boolean;
  readonly privacyCurtain: boolean;
  readonly onChangeTouchMode: (mode: TouchMode) => void;
  readonly onSyncClipboard: () => void;
  readonly onCaptureScreenshot: () => void;
  readonly onToggleAudio: () => void;
  readonly onOpenUnlock?: () => void;
  readonly onResetZoom?: () => void;
  readonly onTogglePrivacy: () => void;
  readonly onSpecialAction: (action: SpecialAction) => void;
}

const LEFT_RADIUS_PX = 136;
const RIGHT_RADIUS_PX = 146;
const ARC_START_DEG = 5;
const ARC_END_DEG = 89;
const DEADZONE_ENTER_PX = 34;
const DEADZONE_EXIT_PX = 28;
const MAX_RADIAL_HIT_PX = 235;
const MAX_MOBILE_POOL_SLOTS = 4;

export function computeRadialSlotAngleDeg(index: number, count: number): number {
  if (count <= 1) return (ARC_START_DEG + ARC_END_DEG) / 2;
  const clamped = Math.max(0, Math.min(count - 1, index));
  return ARC_START_DEG + (clamped * (ARC_END_DEG - ARC_START_DEG)) / (count - 1);
}

export function computeRadialPlacement(side: RadialSide, index: number, count: number): RadialPlacement {
  const angleDeg = computeRadialSlotAngleDeg(index, count);
  const rad = (angleDeg * Math.PI) / 180;
  const radius = side === "left" ? LEFT_RADIUS_PX : RIGHT_RADIUS_PX;
  return { angleDeg, offsetX: Math.round(Math.cos(rad) * radius), offsetY: Math.round(Math.sin(rad) * radius) };
}

export function resolveDraggedRadialIndex(
  side: RadialSide, dx: number, dy: number, itemCount: number, currentIndex: number | null = null,
): number | null {
  if (itemCount <= 0) return null;
  const dist = Math.hypot(dx, dy);
  if (dist < (currentIndex !== null ? DEADZONE_EXIT_PX : DEADZONE_ENTER_PX) || dist > MAX_RADIAL_HIT_PX) return null;
  if (side === "left" ? dx < -24 || dy > 24 : dx > 24 || dy > 24) return null;
  const vx = side === "left" ? Math.max(0, dx) : Math.max(0, -dx);
  const angleDeg = Math.max(0, Math.min(90, (Math.atan2(Math.max(0, -dy), vx) * 180) / Math.PI));
  let bestIdx = 0;
  let bestDelta = Infinity;
  for (let i = 0; i < itemCount; i += 1) {
    const delta = Math.abs(computeRadialSlotAngleDeg(i, itemCount) - angleDeg);
    if (delta < bestDelta) { bestDelta = delta; bestIdx = i; }
  }
  return bestIdx;
}

function orbWidthUnits(text: string): number {
  let units = 0;
  for (const ch of text) units += (ch.codePointAt(0) ?? 0) > 0x024f ? 5 : 3;
  return units;
}

export function formatOrbShortLabel(title: string): string {
  const trimmed = title.trim();
  if (!trimmed) return "";
  if (!/\s/.test(trimmed) && orbWidthUnits(trimmed) <= 15) return trimmed;
  const token = trimmed.split(/[\s.\-_]+/).find(Boolean) ?? trimmed;
  if (orbWidthUnits(token) <= 15) return token;
  const chars = Array.from(token);
  if (!chars.some((ch) => (ch.codePointAt(0) ?? 0) > 0x024f)) return chars.slice(0, 4).join("");
  let out = "";
  let units = 0;
  for (const ch of chars) {
    const w = (ch.codePointAt(0) ?? 0) > 0x024f ? 5 : 3;
    if (units + w > 15) break;
    out += ch;
    units += w;
  }
  return out || chars.slice(0, 3).join("");
}

export function nextTouchMode(mode: TouchMode): TouchMode {
  return mode === "touchpad" ? "touch" : mode === "touch" ? "inertial" : "touchpad";
}

function touchModeShortLabel(mode: TouchMode, t: TFunction): string {
  return t(mode === "touchpad" ? "viewer.radial.touchpadShort" : mode === "touch" ? "viewer.radial.touchShort" : "viewer.radial.inertialShort");
}

export function buildLeftRadialItems(input: BuildLeftRadialItemsInput): readonly RadialMenuItem[] {
  const { t, currentSessionId, pooledSessions = [], quickConnectDevices = [] } = input;
  const items: RadialMenuItem[] = [];
  for (const s of pooledSessions.filter((item) => item.sessionId !== currentSessionId).slice(0, 3)) {
    const status = s.rttMs !== null ? `${Math.round(s.rttMs)}ms`
      : s.peerState === "reconnecting" ? t("viewer.session.reconnecting") : t("viewer.session.standby");
    items.push({
      id: `session-${s.sessionId}`, label: s.title, shortLabel: formatOrbShortLabel(s.title),
      subtitle: s.displayLabel ? `${s.displayLabel} · ${status}` : status,
      icon: "session", platform: s.platform,
      statusTone: s.peerState === "reconnecting" ? "reconnecting" : "connected",
      thumbnailDataUrl: s.thumbnailDataUrl, onSelect: () => input.onSelectPooledSession?.(s.sessionId),
    });
  }
  for (const dev of quickConnectDevices.slice(0, Math.max(0, 3 - items.length))) {
    const badge = dev.online ? t("viewer.radial.directOnline") : undefined;
    items.push({
      id: `device-${dev.key}`, label: dev.title, shortLabel: formatOrbShortLabel(dev.title),
      subtitle: badge ? `${badge} · ${dev.subtitle}` : dev.subtitle,
      icon: "device", platform: dev.platform, statusTone: dev.online ? "online" : "none",
      badgeText: badge, onSelect: () => input.onQuickConnectDevice?.(dev.key),
    });
  }
  items.push({
    id: "new-connection", label: t("viewer.radial.newConnection"), shortLabel: t("viewer.radial.newConnectionShort"),
    subtitle: pooledSessions.length > 0
      ? t("viewer.radial.newConnectionCountSub", { count: pooledSessions.length, max: MAX_MOBILE_POOL_SLOTS })
      : t("viewer.radial.newConnectionEmptySub"),
    icon: "new-connection", statusTone: "none",
    onSelect: () => (input.onStartNewConnection ?? input.onCollapseToHome)?.(),
  });
  return items;
}

function buildSmartSlot(input: BuildRightRadialItemsInput): RadialMenuItem {
  const { t, canControl, privacyCurtain } = input;
  if (input.remoteLocked && input.onOpenUnlock) {
    return { id: "unlock", label: t("viewer.radial.unlock"), shortLabel: t("viewer.radial.unlock"), subtitle: t("viewer.radial.unlockSub"), icon: "unlock", statusTone: "none", highlightedAccent: true, onSelect: input.onOpenUnlock };
  }
  if ((input.zoomScale ?? 1) > 1.05 && input.onResetZoom) {
    return { id: "reset-zoom", label: t("viewer.radial.resetZoom"), shortLabel: t("viewer.radial.resetZoomShort"), subtitle: t("viewer.radial.resetZoomSub", { pct: Math.round((input.zoomScale ?? 1) * 100) }), icon: "reset-zoom", statusTone: "none", active: true, onSelect: input.onResetZoom };
  }
  if (input.canPrivacyCurtain !== false) {
    return { id: "privacy", label: t("viewer.radial.privacy"), shortLabel: t("viewer.radial.privacy"), subtitle: privacyCurtain ? t("viewer.radial.privacyOffSub") : t("viewer.radial.privacyOnSub"), icon: "privacy", statusTone: "none", active: privacyCurtain, disabled: !canControl, onSelect: input.onTogglePrivacy };
  }
  return { id: "show-desktop", label: t("viewer.radial.showDesktop"), shortLabel: t("viewer.radial.showDesktop"), subtitle: t("viewer.radial.showDesktopSub"), icon: "show-desktop", statusTone: "none", disabled: !canControl, onSelect: () => input.onSpecialAction("show-desktop") };
}

export function buildRightRadialItems(input: BuildRightRadialItemsInput): readonly RadialMenuItem[] {
  const { t, touchMode, canControl, audioEnabled } = input;
  const nextMode = nextTouchMode(touchMode);
  return [
    { id: "touch-mode", label: touchModeShortLabel(touchMode, t), shortLabel: touchModeShortLabel(touchMode, t), subtitle: t("viewer.radial.touchNext", { mode: touchModeShortLabel(nextMode, t) }), icon: "touch-mode", statusTone: "none", onSelect: () => input.onChangeTouchMode(nextMode) },
    { id: "sync-clipboard", label: t("viewer.radial.paste"), shortLabel: t("viewer.radial.paste"), subtitle: t("viewer.radial.pasteSub"), icon: "clipboard", statusTone: "none", disabled: !canControl || !input.clipboardPermitted, onSelect: input.onSyncClipboard },
    { id: "screenshot", label: t("viewer.radial.screenshot"), shortLabel: t("viewer.radial.screenshot"), subtitle: t("viewer.radial.screenshotSub"), icon: "screenshot", statusTone: "none", disabled: input.capturingScreenshot, onSelect: input.onCaptureScreenshot },
    { id: "audio-toggle", label: audioEnabled ? t("viewer.radial.mute") : t("viewer.radial.unmute"), shortLabel: audioEnabled ? t("viewer.radial.mute") : t("viewer.radial.unmute"), subtitle: audioEnabled ? t("viewer.radial.muteSub") : t("viewer.radial.unmuteSub"), icon: "audio", statusTone: "none", active: !audioEnabled, disabled: !input.audioPermitted, onSelect: input.onToggleAudio },
    buildSmartSlot(input),
  ];
}
