import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  ArrowLeftRight,
  Camera,
  Check,
  ChevronLeft,
  Clipboard,
  ClipboardPaste,
  Command,
  EyeOff,
  FolderOpen,
  Keyboard,
  LayoutGrid,
  Loader2,
  Lock,
  Maximize2,
  Minimize2,
  Monitor,
  MonitorSmartphone,
  PhoneOff,
  RotateCw,
  SquareTerminal,
  Unlock,
  Volume2,
  VolumeX,
} from "lucide-react";
import {
  ULTRA_QUALITY,
  isUltraQuality,
  resolveQuality,
  type ConnectionStats,
  type DisplayInfo,
  type HapticFeedbackKind,
  type KeyboardPopupMode,
  type OutputScalePermille,
  type Platform,
  type QualityPreset,
  type QualitySettings,
  type ScaleMode,
  type SpecialAction,
  type TouchMode,
  type VirtualDisplayClarity,
  type VirtualDisplayPreset,
} from "@iwr/protocol";
import { BlinkyMark, type BlinkyMood } from "../shared/BrandMascot";
import { useT } from "../shared/i18n";
import { BottomSheet, SegmentedControl, SmoothAccordion } from "../shared/primitives";
import { MobileCornerRadialMenu } from "./MobileCornerRadialMenu";
import {
  buildLeftRadialItems,
  buildRightRadialItems,
  type QuickConnectDeviceItem,
  type RadialSide,
} from "./mobileRadialModel";
import { QualityCustomFields } from "./QualityCustomFields";
import type { ViewerPooledSessionItem } from "./sessionPoolTypes";
import { useCapsuleGesture } from "./useCapsuleGesture";
import { ViewerSessionStrip } from "./ViewerSessionStrip";
import { VirtualDisplayQuickControls } from "./VirtualDisplayQuickControls";
import { DEFAULT_CUSTOM_VIRTUAL_SIZE, type CustomVirtualDisplaySize } from "./virtualDisplayPrefs";

export type { QuickConnectDeviceItem };

export interface MobileViewerDockProps {
  active?: boolean;
  canControl: boolean;
  hostPlatform?: Platform;
  isIosPhone?: boolean;
  isLandscape?: boolean;
  displays: DisplayInfo[];
  activeDisplayId: string | null;
  canCycleDisplay: boolean;
  virtualDisplayActive: boolean;
  isMacSnugHost?: boolean;
  virtualDisplayPreset?: VirtualDisplayPreset;
  virtualDisplayClarity?: VirtualDisplayClarity;
  customVirtualSize?: CustomVirtualDisplaySize;
  canPrivacyCurtain?: boolean;
  privacyCurtain: boolean;
  quality: QualitySettings;
  outputScalePermille?: OutputScalePermille;
  scaleMode: ScaleMode;
  touchMode: TouchMode;
  keyboardPopupMode?: KeyboardPopupMode;
  audioEnabled: boolean;
  audioPermitted: boolean;
  clipboardPermitted: boolean;
  canPullClipboard?: boolean;
  workbenchSupported?: boolean;
  showStats: boolean;
  fullscreen: boolean;
  keyboardOpen: boolean;
  orphanKeyboardInset?: number;
  filesOpen: boolean;
  terminalOpen?: boolean;
  showTerminal?: boolean;
  workbenchOpen: boolean;
  capturingScreenshot: boolean;
  activeTransfersCount: number;
  stats: ConnectionStats | null;
  swapCmdCtrl?: boolean;
  onCycleDisplay(delta?: 1 | -1): void;
  onHaptic?(kind: HapticFeedbackKind): void;
  onToggleVirtualDisplay(): void;
  onConfigureVirtualDisplay?: (
    preset: VirtualDisplayPreset | "remove",
    clarity?: VirtualDisplayClarity,
    custom?: CustomVirtualDisplaySize,
  ) => void;
  onIslandElevatedChange?: (elevated: boolean) => void;
  onToggleSwapCmdCtrl?(): void;
  onTogglePrivacy(): void;
  onChangeQuality(q: QualitySettings): void;
  onChangeOutputScalePermille?(n: OutputScalePermille): void;
  onChangeScaleMode(m: ScaleMode): void;
  onChangeTouchMode(m: TouchMode): void;
  onChangeKeyboardPopupMode?(m: KeyboardPopupMode): void;
  onToggleAudio(): void;
  onSyncClipboard(): void;
  onPullClipboard?(): void;
  onSpecialAction(action: SpecialAction): void;
  onToggleKeyboard(): void;
  onToggleFiles(): void;
  onToggleTerminal?(): void;
  onToggleWorkbench(): void;
  onCaptureScreenshot(): void;
  onToggleStats(): void;
  onToggleFullscreen(): void;
  onToggleOrientation?(): void;
  onSheetOpenChange?(open: boolean): void;
  onRadialOpenChange?(open: boolean): void;
  closeSheetRef?: React.MutableRefObject<(() => void) | null>;
  remoteLocked?: boolean;
  onOpenUnlock?(): void;
  zoomScale?: number;
  onResetZoom?: () => void;
  currentSessionId?: string;
  pooledSessions?: readonly ViewerPooledSessionItem[];
  quickConnectDevices?: readonly QuickConnectDeviceItem[];
  onQuickConnectDevice?: (key: string) => void;
  onCollapseToHome?: () => void;
  onSelectPooledSession?: (sessionId: string) => void;
  onStartNewConnection?: () => void;
  onDisconnect(): void;
}

const SPECIAL_ACTIONS: SpecialAction[] = [
  "ctrl-alt-del",
  "lock-screen",
  "task-manager",
  "show-desktop",
  "alt-tab",
  "win",
  "print-screen",
];

const OUTSIDE_COLLAPSE_OVERLAY_SELECTOR = [
  '[data-testid^="mobile-radial-"]',
  ".iwr-radial-backdrop",
  ".iwr-radial-menu",
  ".iwr-sheet-backdrop",
  ".iwr-sheet",
  ".iwr-keybar",
  ".iwr-soft-input",
  ".iwr-stats",
  ".iwr-snug-stage-bar",
  ".iwr-snug-edge-handle",
  ".iwr-summon-card",
  ".iwr-ime-pill",
  ".iwr-audio-pill",
  ".iwr-lock-overlay",
  ".iwr-lock-pill",
  ".iwr-viewer-top-stack",
  "[role='dialog']",
  "[data-testid='viewer-file-drawer']",
  "[data-testid='viewer-file-drawer-backdrop']",
  "[data-testid='viewer-terminal-drawer']",
  "[data-testid='viewer-terminal-drawer-backdrop']",
].join(", ");

export function MobileViewerDock(props: MobileViewerDockProps) {
  const t = useT();
  const active = props.active ?? true;
  const [sheetOpen, setSheetOpen] = useState(false);
  const [pebbleCollapsed, setPebbleCollapsed] = useState(true);
  const [islandCollapsed, setIslandCollapsed] = useState(false);
  const [radialSide, setRadialSide] = useState<RadialSide | null>(null);
  const [radialHoveredIndex, setRadialHoveredIndex] = useState<number | null>(null);
  const [specialExpanded, setSpecialExpanded] = useState(false);
  const [customExpanded, setCustomExpanded] = useState(
    () => props.quality.preset === "custom" && !isUltraQuality(props.quality),
  );
  const islandRef = useRef<HTMLDivElement | null>(null);
  const dockRef = useRef<HTMLDivElement | null>(null);
  const islandItemsRef = useRef<HTMLDivElement | null>(null);
  const dockItemsRef = useRef<HTMLDivElement | null>(null);
  const onSheetOpenChangeRef = useRef(props.onSheetOpenChange);
  onSheetOpenChangeRef.current = props.onSheetOpenChange;
  const onRadialOpenChangeRef = useRef(props.onRadialOpenChange);
  onRadialOpenChangeRef.current = props.onRadialOpenChange;

  useEffect(() => {
    onSheetOpenChangeRef.current?.(sheetOpen);
  }, [sheetOpen]);

  useEffect(() => {
    onRadialOpenChangeRef.current?.(radialSide !== null);
  }, [radialSide]);

  useEffect(() => {
    if (props.quality.preset !== "custom") {
      setCustomExpanded(false);
    } else if (!isUltraQuality(props.quality)) {
      setCustomExpanded(true);
    }
  }, [props.quality]);

  useEffect(() => {
    if (!props.closeSheetRef) return;
    props.closeSheetRef.current = () => setSheetOpen(false);
    return () => {
      if (props.closeSheetRef) props.closeSheetRef.current = null;
    };
  }, [props.closeSheetRef]);

  const rawDisplayIndex = props.displays.findIndex((d) => d.id === props.activeDisplayId);
  const activeDisplayIndex = rawDisplayIndex >= 0 ? rawDisplayIndex : 0;
  const activeDisplay = props.displays[activeDisplayIndex] ?? null;
  const workbenchSupported = props.workbenchSupported !== false;
  const terminalOpen = Boolean(props.terminalOpen);
  const showTerminal = Boolean(props.onToggleTerminal) && (props.showTerminal ?? props.canControl);
  const rotateLabel = props.isLandscape
    ? t("viewer.toolbar.rotatePortrait")
    : t("viewer.toolbar.rotateLandscape");

  const specialActions =
    props.hostPlatform === "macos"
      ? SPECIAL_ACTIONS.filter((action) => action !== "task-manager")
      : SPECIAL_ACTIONS;

  const rtt = props.stats?.rttMs ?? null;
  const rttRounded = rtt !== null ? Math.round(rtt) : null;
  const rttTier = rtt === null ? "unknown" : rtt < 50 ? "good" : rtt < 120 ? "fair" : "poor";
  const islandMood: BlinkyMood =
    rttTier === "poor"
      ? "dizzy"
      : props.privacyCurtain
        ? "privacy"
        : !props.canControl
          ? "peek"
          : "active";

  useLayoutEffect(() => {
    const islandEl = islandItemsRef.current;
    const dockEl = dockItemsRef.current;
    const measureItemsWidth = (el: HTMLDivElement): number => {
      const kids = Array.from(el.children) as HTMLElement[];
      let sum = 0;
      let count = 0;
      for (const child of kids) {
        const w = child.offsetWidth;
        if (w > 0) {
          sum += w;
          count += 1;
        }
      }
      if (count > 0) {
        const gap = Number.parseFloat(window.getComputedStyle(el).columnGap) || 3;
        return sum + (count - 1) * gap;
      }
      return el.scrollWidth;
    };
    const syncEl = (el: HTMLDivElement | null) => {
      if (!el) return;
      const w = measureItemsWidth(el);
      if (w > 0) {
        const nextPx = `${Math.ceil(w)}px`;
        if (el.style.getPropertyValue("--iwr-items-w") !== nextPx) {
          el.style.setProperty("--iwr-items-w", nextPx);
        }
      }
    };
    const syncAll = () => {
      syncEl(islandEl);
      syncEl(dockEl);
    };
    syncAll();

    let cancelled = false;
    if (typeof document !== "undefined") {
      void document.fonts?.ready?.then(() => {
        if (!cancelled) syncAll();
      });
    }

    if (typeof ResizeObserver !== "function") {
      return () => {
        cancelled = true;
      };
    }
    const ro = new ResizeObserver(syncAll);
    for (const el of [islandEl, dockEl]) {
      if (!el) continue;
      for (const child of Array.from(el.children)) {
        ro.observe(child);
      }
    }
    return () => {
      cancelled = true;
      ro.disconnect();
    };
  }, [
    t,
    islandCollapsed,
    pebbleCollapsed,
    rttRounded,
    props.virtualDisplayActive,
    props.displays.length,
    props.privacyCurtain,
    props.remoteLocked,
    Boolean(props.onOpenUnlock),
    props.canControl,
    showTerminal,
    Boolean(props.onToggleOrientation),
    Boolean(props.onCollapseToHome),
    props.activeTransfersCount,
  ]);

  const toggleDockCollapsed = () => {
    if (pebbleCollapsed) {
      setPebbleCollapsed(false);
      if (!islandCollapsed) {
        setIslandCollapsed(true);
      }
    } else {
      setPebbleCollapsed(true);
    }
  };

  const toggleIslandCollapsed = () => {
    if (islandCollapsed) {
      setIslandCollapsed(false);
      if (!pebbleCollapsed) {
        setPebbleCollapsed(true);
      }
    } else {
      setIslandCollapsed(true);
    }
  };

  const openRadialMenu = useCallback((side: RadialSide) => {
    setRadialHoveredIndex(null);
    setRadialSide(side);
  }, []);

  const closeRadialMenu = useCallback(() => {
    setRadialHoveredIndex(null);
    setRadialSide(null);
  }, []);

  useEffect(() => {
    if (
      !active ||
      props.keyboardOpen ||
      sheetOpen ||
      Boolean(props.remoteLocked) ||
      props.filesOpen ||
      Boolean(props.terminalOpen) ||
      Boolean(props.workbenchOpen)
    ) {
      closeRadialMenu();
    }
  }, [
    active,
    props.keyboardOpen,
    sheetOpen,
    props.remoteLocked,
    props.filesOpen,
    props.terminalOpen,
    props.workbenchOpen,
    closeRadialMenu,
  ]);

  const anyCapsuleExpanded = !islandCollapsed || !pebbleCollapsed;
  const outsideCollapseSuspended =
    !active ||
    !anyCapsuleExpanded ||
    props.keyboardOpen ||
    sheetOpen ||
    radialSide !== null ||
    Boolean(props.remoteLocked) ||
    props.filesOpen ||
    Boolean(props.terminalOpen) ||
    Boolean(props.workbenchOpen);

  useEffect(() => {
    if (outsideCollapseSuspended || typeof document === "undefined") return;
    const onDocumentPointerDown = (e: PointerEvent) => {
      if (e.button !== undefined && e.button !== 0 && e.button !== -1) return;
      const target =
        e.target instanceof Element
          ? e.target
          : e.target instanceof Node
            ? e.target.parentElement
            : null;
      if (!target) return;
      if (islandRef.current?.contains(target) || dockRef.current?.contains(target)) return;
      if (target.closest(OUTSIDE_COLLAPSE_OVERLAY_SELECTOR)) return;
      const viewerRoot =
        islandRef.current?.closest(".iwr-viewer") ?? dockRef.current?.closest(".iwr-viewer");
      const stageEl = viewerRoot?.querySelector('[data-testid="viewer-stage"]');
      if (stageEl && !stageEl.contains(target)) return;
      setIslandCollapsed(true);
      setPebbleCollapsed(true);
    };
    document.addEventListener("pointerdown", onDocumentPointerDown, true);
    return () => {
      document.removeEventListener("pointerdown", onDocumentPointerDown, true);
    };
  }, [outsideCollapseSuspended]);

  const leftRadialItems = useMemo(
    () =>
      buildLeftRadialItems({
        t,
        currentSessionId: props.currentSessionId,
        pooledSessions: props.pooledSessions,
        quickConnectDevices: props.quickConnectDevices,
        onSelectPooledSession: props.onSelectPooledSession,
        onQuickConnectDevice: props.onQuickConnectDevice,
        onStartNewConnection: props.onStartNewConnection,
        onCollapseToHome: props.onCollapseToHome,
      }),
    [
      t,
      props.currentSessionId,
      props.pooledSessions,
      props.quickConnectDevices,
      props.onSelectPooledSession,
      props.onQuickConnectDevice,
      props.onStartNewConnection,
      props.onCollapseToHome,
    ],
  );

  const rightRadialItems = useMemo(
    () =>
      buildRightRadialItems({
        t,
        canControl: props.canControl,
        touchMode: props.touchMode,
        clipboardPermitted: props.clipboardPermitted,
        capturingScreenshot: props.capturingScreenshot,
        audioEnabled: props.audioEnabled,
        audioPermitted: props.audioPermitted,
        remoteLocked: props.remoteLocked,
        zoomScale: props.zoomScale,
        canPrivacyCurtain: props.canPrivacyCurtain,
        privacyCurtain: props.privacyCurtain,
        onChangeTouchMode: props.onChangeTouchMode,
        onSyncClipboard: props.onSyncClipboard,
        onCaptureScreenshot: props.onCaptureScreenshot,
        onToggleAudio: props.onToggleAudio,
        onOpenUnlock: props.onOpenUnlock,
        onResetZoom: props.onResetZoom,
        onTogglePrivacy: props.onTogglePrivacy,
        onSpecialAction: props.onSpecialAction,
      }),
    [
      t,
      props.canControl,
      props.touchMode,
      props.clipboardPermitted,
      props.capturingScreenshot,
      props.audioEnabled,
      props.audioPermitted,
      props.remoteLocked,
      props.zoomScale,
      props.canPrivacyCurtain,
      props.privacyCurtain,
      props.onChangeTouchMode,
      props.onSyncClipboard,
      props.onCaptureScreenshot,
      props.onToggleAudio,
      props.onOpenUnlock,
      props.onResetZoom,
      props.onTogglePrivacy,
      props.onSpecialAction,
    ],
  );

  const leftGesture = useCapsuleGesture({
    side: "left",
    disabled: !active || props.keyboardOpen || sheetOpen,
    radialOpen: radialSide !== null,
    longPressEnabled: islandCollapsed,
    radialItems: leftRadialItems,
    onHaptic: props.onHaptic,
    onSwipeUpCommit: props.onToggleStats,
    onRadialOpen: openRadialMenu,
    onRadialHoverChange: setRadialHoveredIndex,
    onRadialClose: closeRadialMenu,
  });

  const rightGesture = useCapsuleGesture({
    side: "right",
    disabled: !active || props.keyboardOpen || sheetOpen,
    radialOpen: radialSide !== null,
    longPressEnabled: pebbleCollapsed,
    horizontalEnabled: !pebbleCollapsed,
    canCommitHorizontal: props.canCycleDisplay,
    radialItems: rightRadialItems,
    onHaptic: props.onHaptic,
    onSwipeUpCommit: () => setSheetOpen(true),
    onHorizontalCommit: (dir) => props.onCycleDisplay(dir),
    onRadialOpen: openRadialMenu,
    onRadialHoverChange: setRadialHoveredIndex,
    onRadialClose: closeRadialMenu,
  });

  const qualityOptions = (["smooth", "balanced", "hd", "ultra", "custom"] as const).map((p) => ({
    value: p,
    label: t(`viewer.quality.${p}`),
  }));

  const selectedQualityChoice: QualityPreset | "ultra" =
    customExpanded && props.quality.preset === "custom"
      ? "custom"
      : isUltraQuality(props.quality)
        ? "ultra"
        : props.quality.preset;

  const touchOptions = [
    { value: "touch" as const, label: t("viewer.touch.touchShort") },
    { value: "inertial" as const, label: t("viewer.touch.inertialShort") },
    { value: "touchpad" as const, label: t("viewer.touch.touchpadShort") },
  ];

  const keyboardPopupOptions = [
    { value: "auto" as const, label: t("viewer.keyboardPopup.auto") },
    { value: "pill" as const, label: t("viewer.keyboardPopup.pill") },
    { value: "manual" as const, label: t("viewer.keyboardPopup.manual") },
  ];

  const scaleOptions = (["fit", "original", "stretch"] as const).map((m) => ({
    value: m,
    label: t(`viewer.scale.${m}`),
  }));

  const selectQualityPreset = (choice: QualityPreset | "ultra") => {
    if (choice === "ultra") {
      setCustomExpanded(false);
      props.onChangeQuality({ ...ULTRA_QUALITY, codec: props.quality.codec });
    } else if (choice === "custom") {
      const cur = resolveQuality(props.quality);
      setCustomExpanded(true);
      props.onChangeQuality({
        preset: "custom",
        bitrateKbps: cur.maxBitrateKbps,
        fps: cur.maxFps,
        codec: props.quality.codec,
      });
    } else {
      setCustomExpanded(false);
      props.onChangeQuality({ preset: choice, codec: props.quality.codec });
    }
  };

  const keyboardHiddenIsland = Boolean(props.keyboardOpen);
  const onIslandElevatedChangeRef = useRef(props.onIslandElevatedChange);
  onIslandElevatedChangeRef.current = props.onIslandElevatedChange;
  useEffect(() => {
    onIslandElevatedChangeRef.current?.(false);
  }, []);
  const orphanKbBottom =
    !props.keyboardOpen && (props.orphanKeyboardInset ?? 0) > 0
      ? `calc(max(10px, env(safe-area-inset-bottom)) + ${props.orphanKeyboardInset}px)`
      : undefined;

  const islandHidden = keyboardHiddenIsland || radialSide !== null;
  const dockHidden = Boolean(props.keyboardOpen) || radialSide !== null;

  const islandStyle: React.CSSProperties | undefined =
    leftGesture.swipeY !== 0 || orphanKbBottom
      ? ({
          ...(leftGesture.swipeY !== 0 ? { "--iwr-capsule-swipe-y": `${leftGesture.swipeY}px` } : {}),
          ...(orphanKbBottom ? { bottom: orphanKbBottom } : {}),
        } as React.CSSProperties)
      : undefined;

  const dockStyle: React.CSSProperties | undefined =
    rightGesture.swipeX !== 0 || rightGesture.swipeY !== 0 || orphanKbBottom
      ? ({
          ...(rightGesture.swipeX !== 0 ? { "--iwr-dock-swipe-x": `${rightGesture.swipeX}px` } : {}),
          ...(rightGesture.swipeY !== 0 ? { "--iwr-capsule-swipe-y": `${rightGesture.swipeY}px` } : {}),
          ...(orphanKbBottom ? { bottom: orphanKbBottom } : {}),
        } as React.CSSProperties)
      : undefined;

  return (
    <>
      <div
        ref={islandRef}
        data-testid="mobile-dynamic-island"
        data-swipe-up-armed={leftGesture.verticalSwiping ? (leftGesture.swipeUpArmed ? "true" : "false") : undefined}
        data-press-charging={leftGesture.isPressCharging ? "true" : undefined}
        className={[
          "iwr-island",
          islandCollapsed ? "iwr-island--collapsed" : "",
          props.keyboardOpen ? "iwr-island--kb-open" : "",
          keyboardHiddenIsland ? "iwr-island--keyboard-hidden" : "",
          leftGesture.isSwiping ? "iwr-island--swiping" : "",
          leftGesture.isPressCharging ? "iwr-island--press-charging" : "",
          radialSide !== null ? "iwr-island--radial-open" : "",
        ]
          .filter(Boolean)
          .join(" ")}
        style={islandStyle}
        aria-hidden={islandHidden || undefined}
        {...leftGesture.handlers}
      >
        <button
          type="button"
          className={islandCollapsed ? "iwr-island__toggle iwr-island__pebble" : "iwr-island__toggle"}
          aria-label={islandCollapsed ? t("viewer.mobile.expandIsland") : t("viewer.mobile.collapseIsland")}
          title={islandCollapsed ? t("viewer.mobile.expandIsland") : t("viewer.mobile.collapseIsland")}
          aria-expanded={!islandCollapsed}
          tabIndex={islandHidden ? -1 : undefined}
          onClick={(e) => {
            if (e.detail > 0) e.currentTarget.blur();
            toggleIslandCollapsed();
          }}
        >
          {islandCollapsed ? (
            <span className={`iwr-island__dot iwr-island__dot--${rttTier}`} data-rtt-tier={rttTier} aria-hidden="true">
              <BlinkyMark size={16} variant="glyph" mood={islandMood} calm />
            </span>
          ) : null}
          <ChevronLeft size={15} className="iwr-island__chevron" aria-hidden />
        </button>

        <div
          ref={islandItemsRef}
          className="iwr-island__items"
          aria-hidden={islandCollapsed || islandHidden || undefined}
        >
          <button
            type="button"
            className="iwr-island__main"
            aria-label={t("viewer.mobile.controlCenter")}
            aria-expanded={sheetOpen}
            tabIndex={islandCollapsed || islandHidden ? -1 : undefined}
            onClick={(e) => {
              if (e.detail > 0) e.currentTarget.blur();
              setSheetOpen((v) => !v);
            }}
          >
            <span className={`iwr-island__dot iwr-island__dot--${rttTier}`} data-rtt-tier={rttTier} aria-hidden="true">
              <BlinkyMark size={16} variant="glyph" mood={islandMood} calm />
            </span>
            <span className="iwr-island__label">
              {rtt !== null ? `${Math.round(rtt)}ms` : t("viewer.mobile.direct")}
            </span>
            {props.virtualDisplayActive ? (
              <span className="iwr-island__tag">{t("viewer.vdisplay.badge")}</span>
            ) : null}
            {props.displays.length > 1 ? (
              <span className="iwr-island__screen" data-testid="island-screen-index">
                {`${activeDisplayIndex + 1}/${props.displays.length}`}
              </span>
            ) : null}
            {props.privacyCurtain ? <EyeOff size={12} className="iwr-island__icon" aria-hidden /> : null}
          </button>

          {props.remoteLocked && props.onOpenUnlock ? (
            <button
              type="button"
              className="iwr-island__unlock"
              data-testid="island-unlock-btn"
              aria-label={t("viewer.lock.reopen")}
              title={t("viewer.lock.reopen")}
              tabIndex={islandCollapsed || islandHidden ? -1 : undefined}
              onClick={(e) => {
                e.currentTarget.blur();
                props.onOpenUnlock?.();
              }}
            >
              <Lock size={13} />
            </button>
          ) : null}

          {props.onCollapseToHome ? (
            <button
              type="button"
              className="iwr-island__collapse"
              data-testid="island-collapse-btn"
              aria-label={t("viewer.session.collapseToHome")}
              title={t("viewer.session.collapseToHome")}
              tabIndex={islandCollapsed || islandHidden ? -1 : undefined}
              onClick={(e) => {
                e.currentTarget.blur();
                props.onCollapseToHome?.();
              }}
            >
              <Minimize2 size={14} />
            </button>
          ) : null}

          <button
            type="button"
            className="iwr-island__hangup"
            aria-label={t("common.disconnect")}
            title={t("common.disconnect")}
            tabIndex={islandCollapsed || islandHidden ? -1 : undefined}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onDisconnect();
            }}
          >
            <PhoneOff size={14} />
          </button>
        </div>
      </div>

      <div
        ref={dockRef}
        data-testid="mobile-dock-bar"
        data-swipe-armed={rightGesture.isHorizontalArmed ? "true" : undefined}
        data-swipe-up-armed={rightGesture.verticalSwiping ? (rightGesture.swipeUpArmed ? "true" : "false") : undefined}
        data-press-charging={rightGesture.isPressCharging ? "true" : undefined}
        className={[
          "iwr-dock-bar",
          pebbleCollapsed ? "iwr-dock-bar--collapsed" : "",
          props.keyboardOpen ? "iwr-dock-bar--keyboard-hidden" : "",
          rightGesture.isSwiping ? "iwr-dock-bar--swiping" : "",
          rightGesture.isPressCharging ? "iwr-dock-bar--press-charging" : "",
          radialSide !== null ? "iwr-dock-bar--radial-open" : "",
        ]
          .filter(Boolean)
          .join(" ")}
        style={dockStyle}
        role="toolbar"
        aria-hidden={dockHidden || undefined}
        {...rightGesture.handlers}
      >
        <div
          ref={dockItemsRef}
          className="iwr-dock-bar__items"
          aria-hidden={pebbleCollapsed || dockHidden || undefined}
        >
          {props.canControl && (
            <button
              type="button"
              className={`iwr-dock-bar__btn ${props.keyboardOpen ? "iwr-dock-bar__btn--active" : ""}`}
              aria-label={t("viewer.toolbar.keyboard")}
              title={t("viewer.toolbar.keyboard")}
              aria-pressed={props.keyboardOpen}
              tabIndex={pebbleCollapsed || dockHidden ? -1 : undefined}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onToggleKeyboard();
              }}
            >
              <Keyboard size={16} />
              {props.keyboardOpen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
            </button>
          )}
          {props.canControl && (
            <button
              type="button"
              className={`iwr-dock-bar__btn ${props.virtualDisplayActive ? "iwr-dock-bar__btn--vdd" : ""}`}
              aria-label={t("viewer.toolbar.virtualDisplay")}
              title={t("viewer.toolbar.virtualDisplay")}
              aria-pressed={props.virtualDisplayActive}
              tabIndex={pebbleCollapsed || dockHidden ? -1 : undefined}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onToggleVirtualDisplay();
              }}
            >
              <MonitorSmartphone size={16} />
              {props.virtualDisplayActive ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
            </button>
          )}
          <button
            type="button"
            className={`iwr-dock-bar__btn ${props.filesOpen ? "iwr-dock-bar__btn--active" : ""}`}
            aria-label={t("viewer.toolbar.files")}
            title={t("viewer.toolbar.files")}
            aria-pressed={props.filesOpen}
            tabIndex={pebbleCollapsed || dockHidden ? -1 : undefined}
            onClick={(e) => {
              if (e.detail > 0) e.currentTarget.blur();
              props.onToggleFiles();
            }}
          >
            <FolderOpen size={16} />
            {props.activeTransfersCount > 0 ? (
              <span className="iwr-toolbtn__dot">{props.activeTransfersCount}</span>
            ) : null}
            {props.filesOpen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
          {showTerminal && (
            <button
              type="button"
              className={`iwr-dock-bar__btn ${terminalOpen ? "iwr-dock-bar__btn--active" : ""}`}
              aria-label={t("viewer.toolbar.terminal")}
              title={t("viewer.toolbar.terminal")}
              aria-pressed={terminalOpen}
              tabIndex={pebbleCollapsed || dockHidden ? -1 : undefined}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onToggleTerminal?.();
              }}
            >
              <SquareTerminal size={16} />
              {terminalOpen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
            </button>
          )}
          {props.onToggleOrientation && (
            <button
              type="button"
              data-testid="mobile-dock-rotate"
              className={`iwr-dock-bar__btn ${props.isLandscape ? "iwr-dock-bar__btn--active" : ""}`}
              aria-label={rotateLabel}
              title={rotateLabel}
              aria-pressed={Boolean(props.isLandscape)}
              tabIndex={pebbleCollapsed || dockHidden ? -1 : undefined}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onToggleOrientation?.();
              }}
            >
              <RotateCw size={15} />
              {props.isLandscape ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
            </button>
          )}
        </div>
        <button
          type="button"
          className={
            pebbleCollapsed
              ? "iwr-dock-bar__btn iwr-dock-bar__toggle iwr-dock-bar__pebble"
              : "iwr-dock-bar__btn iwr-dock-bar__toggle"
          }
          aria-label={pebbleCollapsed ? t("viewer.mobile.expandBar") : t("viewer.mobile.collapseBar")}
          title={pebbleCollapsed ? t("viewer.mobile.expandBar") : t("viewer.mobile.collapseBar")}
          aria-expanded={!pebbleCollapsed}
          tabIndex={dockHidden ? -1 : undefined}
          onClick={(e) => {
            if (e.detail > 0) e.currentTarget.blur();
            toggleDockCollapsed();
          }}
        >
          <ChevronLeft size={15} className="iwr-dock-bar__chevron" aria-hidden />
        </button>
      </div>

      <MobileCornerRadialMenu
        active={active}
        side={radialSide}
        items={radialSide === "left" ? leftRadialItems : rightRadialItems}
        hoveredIndex={radialHoveredIndex}
        onHaptic={props.onHaptic}
        onClose={closeRadialMenu}
      />

      <BottomSheet
        title={t("viewer.mobile.controlCenter")}
        open={sheetOpen}
        onClose={() => setSheetOpen(false)}
        className="iwr-mobile-cc-sheet"
      >
        <div className="iwr-mobile-cc">
          {props.onCollapseToHome ? (
            <ViewerSessionStrip
              currentSessionId={props.currentSessionId}
              pooledSessions={props.pooledSessions}
              onCollapseToHome={() => {
                setSheetOpen(false);
                props.onCollapseToHome?.();
              }}
              onStartNewConnection={() => {
                setSheetOpen(false);
                (props.onStartNewConnection ?? props.onCollapseToHome)?.();
              }}
              onSelectSession={(targetSessionId) => {
                props.onHaptic?.("selection");
                setSheetOpen(false);
                props.onSelectPooledSession?.(targetSessionId);
              }}
            />
          ) : null}
          <div className="iwr-mobile-cc__grid">
            {props.remoteLocked && props.onOpenUnlock ? (
              <button
                type="button"
                data-testid="cc-unlock-screen"
                className="iwr-cc-tile iwr-cc-tile--vdd"
                aria-label={t("viewer.lock.reopen")}
                title={t("viewer.lock.reopen")}
                onClick={(e) => {
                  e.currentTarget.blur();
                  setSheetOpen(false);
                  props.onOpenUnlock?.();
                }}
              >
                <Unlock size={16} />
                <span>{t("viewer.lock.reopen")}</span>
              </button>
            ) : null}

            <button
              type="button"
              data-testid="cc-switch-display"
              className="iwr-cc-tile"
              aria-label={t("viewer.toolbar.switchDisplay")}
              aria-description={
                props.displays.length > 1 ? `${activeDisplayIndex + 1}/${props.displays.length}` : undefined
              }
              title={
                activeDisplay
                  ? `${activeDisplay.name} (${activeDisplayIndex + 1}/${Math.max(1, props.displays.length)})`
                  : t("viewer.toolbar.switchDisplay")
              }
              disabled={!props.canCycleDisplay}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onCycleDisplay(1);
              }}
            >
              <span className="iwr-cc-tile__icon-row">
                <Monitor size={16} aria-hidden="true" />
                {props.displays.length > 1 ? (
                  <span className="iwr-cc-tile__badge" data-testid="cc-display-count" aria-hidden="true">
                    {`${activeDisplayIndex + 1}/${props.displays.length}`}
                  </span>
                ) : null}
              </span>
              <span className="iwr-cc-tile__label">{t("viewer.toolbar.switchDisplay")}</span>
            </button>

            {props.audioPermitted && (
              <button
                type="button"
                data-testid="cc-audio-mute"
                className={`iwr-cc-tile ${!props.audioEnabled ? "iwr-cc-tile--active" : ""}`}
                aria-label={t(props.audioEnabled ? "viewer.toolbar.mute" : "viewer.toolbar.unmute")}
                title={t(props.audioEnabled ? "viewer.toolbar.mute" : "viewer.toolbar.unmute")}
                aria-pressed={!props.audioEnabled}
                onClick={(e) => {
                  if (e.detail > 0) e.currentTarget.blur();
                  props.onToggleAudio();
                }}
              >
                {!props.audioEnabled ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
                {props.audioEnabled ? <Volume2 size={16} /> : <VolumeX size={16} />}
                <span>{t(props.audioEnabled ? "viewer.toolbar.mute" : "viewer.toolbar.muted")}</span>
              </button>
            )}

            {props.canPrivacyCurtain !== false && (
              <button
                type="button"
                className={`iwr-cc-tile ${props.privacyCurtain ? "iwr-cc-tile--vdd" : ""}`}
                aria-label={t("viewer.toolbar.privacy")}
                title={t("viewer.toolbar.privacy")}
                aria-pressed={props.privacyCurtain}
                disabled={!props.canControl}
                onClick={(e) => {
                  if (e.detail > 0) e.currentTarget.blur();
                  props.onTogglePrivacy();
                }}
              >
                {props.privacyCurtain ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
                <EyeOff size={16} />
                <span>{t("viewer.toolbar.privacy")}</span>
              </button>
            )}

            <button
              type="button"
              data-testid="cc-virtual-display"
              className={`iwr-cc-tile ${props.virtualDisplayActive ? "iwr-cc-tile--vdd" : ""}`}
              aria-label={t("viewer.toolbar.virtualDisplay")}
              title={t("viewer.toolbar.virtualDisplay")}
              aria-pressed={props.virtualDisplayActive}
              disabled={!props.canControl}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onToggleVirtualDisplay();
              }}
            >
              {props.virtualDisplayActive ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
              <MonitorSmartphone size={16} />
              <span>{t("viewer.toolbar.virtualDisplay")}</span>
            </button>

            {workbenchSupported && (
              <button
                type="button"
                className="iwr-cc-tile"
                aria-label={t("viewer.toolbar.workbench")}
                title={t("viewer.toolbar.workbench")}
                disabled={!props.canControl}
                onClick={(e) => {
                  e.currentTarget.blur();
                  setSheetOpen(false);
                  props.onToggleWorkbench();
                }}
              >
                <LayoutGrid size={16} />
                <span>{t("viewer.toolbar.workbench")}</span>
              </button>
            )}

            <button
              type="button"
              className="iwr-cc-tile"
              aria-label={t("viewer.toolbar.screenshot")}
              title={t("viewer.toolbar.screenshot")}
              disabled={props.capturingScreenshot}
              aria-busy={props.capturingScreenshot || undefined}
              onClick={(e) => {
                e.currentTarget.blur();
                setSheetOpen(false);
                props.onCaptureScreenshot();
              }}
            >
              {props.capturingScreenshot ? <Loader2 size={16} className="iwr-v-spin" aria-hidden="true" /> : <Camera size={16} />}
              <span>{t("viewer.toolbar.screenshot")}</span>
            </button>

            <button
              type="button"
              className={`iwr-cc-tile ${props.keyboardOpen ? "iwr-cc-tile--active" : ""}`}
              aria-label={t("viewer.toolbar.keyboard")}
              title={t("viewer.toolbar.keyboard")}
              aria-pressed={props.keyboardOpen}
              disabled={!props.canControl}
              onClick={(e) => {
                e.currentTarget.blur();
                setSheetOpen(false);
                props.onToggleKeyboard();
              }}
            >
              {props.keyboardOpen ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
              <Keyboard size={16} />
              <span>{t("viewer.toolbar.keyboard")}</span>
            </button>

            {props.onToggleSwapCmdCtrl && (
              <button
                type="button"
                className={`iwr-cc-tile ${props.swapCmdCtrl ? "iwr-cc-tile--active" : ""}`}
                aria-label={t("viewer.toolbar.swapCmdCtrl")}
                title={t("viewer.toolbar.swapCmdCtrl")}
                aria-pressed={Boolean(props.swapCmdCtrl)}
                disabled={!props.canControl}
                onClick={(e) => {
                  if (e.detail > 0) e.currentTarget.blur();
                  props.onToggleSwapCmdCtrl?.();
                }}
              >
                {props.swapCmdCtrl ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
                <ArrowLeftRight size={16} />
                <span>{t("viewer.toolbar.swapCmdCtrl")}</span>
              </button>
            )}

            <button
              type="button"
              className={`iwr-cc-tile ${props.filesOpen ? "iwr-cc-tile--active" : ""}`}
              aria-label={t("viewer.toolbar.files")}
              title={t("viewer.toolbar.files")}
              aria-pressed={props.filesOpen}
              onClick={(e) => {
                e.currentTarget.blur();
                setSheetOpen(false);
                props.onToggleFiles();
              }}
            >
              {props.filesOpen ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
              <FolderOpen size={16} />
              <span>{t("viewer.toolbar.files")}</span>
            </button>

            {showTerminal && (
              <button
                type="button"
                className={`iwr-cc-tile ${terminalOpen ? "iwr-cc-tile--active" : ""}`}
                aria-label={t("viewer.toolbar.terminal")}
                title={t("viewer.toolbar.terminal")}
                aria-pressed={terminalOpen}
                onClick={(e) => {
                  e.currentTarget.blur();
                  setSheetOpen(false);
                  props.onToggleTerminal?.();
                }}
              >
                {terminalOpen ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
                <SquareTerminal size={16} />
                <span>{t("viewer.toolbar.terminal")}</span>
              </button>
            )}

            <button
              type="button"
              className="iwr-cc-tile"
              aria-label={t("viewer.toolbar.syncClipboard")}
              title={t("viewer.toolbar.syncClipboard")}
              disabled={!props.clipboardPermitted}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onSyncClipboard();
              }}
            >
              <Clipboard size={16} />
              <span>{t("viewer.toolbar.syncClipboard")}</span>
            </button>

            {props.onPullClipboard && (
              <button
                type="button"
                className="iwr-cc-tile"
                aria-label={t("viewer.toolbar.pullClipboard")}
                title={t("viewer.toolbar.pullClipboard")}
                disabled={!props.clipboardPermitted || !props.canPullClipboard}
                onClick={(e) => {
                  if (e.detail > 0) e.currentTarget.blur();
                  props.onPullClipboard?.();
                }}
              >
                <ClipboardPaste size={16} />
                <span>{t("viewer.toolbar.pullClipboard")}</span>
              </button>
            )}

            <button
              type="button"
              className={`iwr-cc-tile ${specialExpanded ? "iwr-cc-tile--active" : ""}`}
              aria-label={t("viewer.toolbar.special")}
              title={t("viewer.toolbar.special")}
              aria-expanded={specialExpanded}
              disabled={!props.canControl}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                setSpecialExpanded((v) => !v);
              }}
            >
              {specialExpanded ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
              <Command size={16} />
              <span>{t("viewer.toolbar.special")}</span>
            </button>

            <button
              type="button"
              className={`iwr-cc-tile ${props.showStats ? "iwr-cc-tile--active" : ""}`}
              aria-label={t("viewer.toolbar.stats")}
              title={t("viewer.toolbar.stats")}
              aria-pressed={props.showStats}
              onClick={(e) => {
                if (e.detail > 0) e.currentTarget.blur();
                props.onToggleStats();
              }}
            >
              {props.showStats ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
              <Activity size={16} />
              <span>{t("viewer.toolbar.stats")}</span>
            </button>

            {props.onToggleOrientation && (
              <button
                type="button"
                className={`iwr-cc-tile ${props.isLandscape ? "iwr-cc-tile--active" : ""}`}
                aria-label={rotateLabel}
                title={rotateLabel}
                aria-pressed={Boolean(props.isLandscape)}
                onClick={(e) => {
                  if (e.detail > 0) e.currentTarget.blur();
                  props.onToggleOrientation?.();
                }}
              >
                {props.isLandscape ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
                <RotateCw size={16} />
                <span>{rotateLabel}</span>
              </button>
            )}

            {!props.isIosPhone && (
              <button
                type="button"
                className={`iwr-cc-tile ${props.fullscreen ? "iwr-cc-tile--active" : ""}`}
                aria-label={props.fullscreen ? t("viewer.toolbar.exitFullscreen") : t("viewer.toolbar.fullscreen")}
                title={props.fullscreen ? t("viewer.toolbar.exitFullscreen") : t("viewer.toolbar.fullscreen")}
                aria-pressed={props.fullscreen}
                onClick={(e) => {
                  if (e.detail > 0) e.currentTarget.blur();
                  props.onToggleFullscreen();
                }}
              >
                {props.fullscreen ? <Check size={11} className="iwr-cc-tile__check" aria-hidden="true" /> : null}
                {props.fullscreen ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
                <span>{props.fullscreen ? t("viewer.toolbar.exitFullscreen") : t("viewer.toolbar.fullscreen")}</span>
              </button>
            )}
          </div>

          <SmoothAccordion
            open={Boolean(
              props.virtualDisplayActive &&
                props.canControl &&
                !props.isMacSnugHost &&
                props.onConfigureVirtualDisplay,
            )}
            durationMs={200}
            baseClass="iwr-v-accordion"
          >
            {props.onConfigureVirtualDisplay ? (
              <VirtualDisplayQuickControls
                compact
                virtualDisplayActive={props.virtualDisplayActive}
                preset={props.virtualDisplayPreset ?? "auto"}
                clarity={props.virtualDisplayClarity ?? "readable"}
                customSize={props.customVirtualSize ?? DEFAULT_CUSTOM_VIRTUAL_SIZE}
                activeDisplay={activeDisplay}
                onApply={(nextPreset, nextClarity, nextCustom) =>
                  props.onConfigureVirtualDisplay?.(nextPreset, nextClarity, nextCustom)
                }
              />
            ) : null}
          </SmoothAccordion>

          <SmoothAccordion open={specialExpanded && props.canControl} durationMs={200} baseClass="iwr-v-accordion">
            <div className="iwr-mobile-cc__chips">
              {specialActions.map((action) => (
                <button
                  key={action}
                  type="button"
                  className="iwr-v-chip"
                  onClick={() => {
                    props.onSpecialAction(action);
                    setSpecialExpanded(false);
                    setSheetOpen(false);
                  }}
                >
                  {t(props.hostPlatform === "macos" ? `viewer.special.mac.${action}` : `viewer.special.${action}`)}
                </button>
              ))}
            </div>
          </SmoothAccordion>

          <div className="iwr-mobile-cc__section">
            <span className="iwr-mobile-cc__label">{t("viewer.toolbar.touchMode")}</span>
            <SegmentedControl
              ariaLabel={t("viewer.toolbar.touchMode")}
              groupLabel={t("viewer.toolbar.touchMode")}
              size="sm"
              value={props.touchMode}
              options={touchOptions}
              onChange={props.onChangeTouchMode}
            />
            <p className="iwr-mdock__hint">{t(`viewer.touch.hint.${props.touchMode}`)}</p>
          </div>

          {props.onChangeKeyboardPopupMode && (
            <div className="iwr-mobile-cc__section">
              <span className="iwr-mobile-cc__label">{t("viewer.keyboardPopup.label")}</span>
              <SegmentedControl
                ariaLabel={t("viewer.keyboardPopup.label")}
                groupLabel={t("viewer.keyboardPopup.label")}
                size="sm"
                value={props.keyboardPopupMode ?? "auto"}
                options={keyboardPopupOptions}
                onChange={props.onChangeKeyboardPopupMode}
              />
              <p className="iwr-mdock__hint">
                {t(`viewer.keyboardPopup.hint.${props.keyboardPopupMode ?? "auto"}`)}
              </p>
            </div>
          )}

          <div className="iwr-mobile-cc__section">
            <span className="iwr-mobile-cc__label">{t("viewer.toolbar.quality")}</span>
            <SegmentedControl
              ariaLabel={t("viewer.toolbar.quality")}
              groupLabel={t("viewer.toolbar.quality")}
              size="sm"
              value={selectedQualityChoice}
              options={qualityOptions}
              onChange={selectQualityPreset}
            />
            {selectedQualityChoice === "custom" && (
              <QualityCustomFields quality={props.quality} onApply={props.onChangeQuality} />
            )}
          </div>

          {props.onChangeOutputScalePermille && (
            <div className="iwr-mobile-cc__section">
              <span className="iwr-mobile-cc__label">{t("viewer.resolution.label")}</span>
              <SegmentedControl
                ariaLabel={t("viewer.resolution.label")}
                groupLabel={t("viewer.resolution.label")}
                size="sm"
                value={String(props.outputScalePermille ?? 1000)}
                options={[
                  { value: "1000", label: t("viewer.resolution.1000") },
                  { value: "500", label: t("viewer.resolution.500") },
                ]}
                onChange={(v) =>
                  props.onChangeOutputScalePermille?.(
                    (Number(v) === 500 ? 500 : 1000) as OutputScalePermille,
                  )
                }
              />
            </div>
          )}

          <div className="iwr-mobile-cc__section">
            <span className="iwr-mobile-cc__label">{t("viewer.toolbar.scale")}</span>
            <SegmentedControl
              ariaLabel={t("viewer.toolbar.scale")}
              groupLabel={t("viewer.toolbar.scale")}
              size="sm"
              value={props.scaleMode}
              options={scaleOptions}
              onChange={props.onChangeScaleMode}
            />
          </div>

          <button
            type="button"
            className="iwr-v-btn iwr-v-btn--danger iwr-mobile-cc__hangup"
            aria-label={t("common.disconnect")}
            onClick={() => {
              setSheetOpen(false);
              props.onDisconnect();
            }}
          >
            <PhoneOff size={15} />
            <span>{t("common.disconnect")}</span>
          </button>
        </div>
      </BottomSheet>
    </>
  );
}
