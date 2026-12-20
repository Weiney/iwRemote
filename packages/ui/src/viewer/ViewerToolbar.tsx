import { useEffect, useRef, useState, type ReactNode } from "react";
import {
  Activity,
  ArrowLeftRight,
  Camera,
  ChevronDown,
  ChevronUp,
  Clipboard,
  ClipboardPaste,
  Command,
  Crosshair,
  EyeOff,
  FolderOpen,
  Hand,
  Keyboard,
  LayoutGrid,
  Loader2,
  Lock,
  Maximize2,
  Minimize2,
  Monitor,
  MonitorSmartphone,
  PhoneOff,
  Scaling,
  ShieldAlert,
  Sliders,
  SquareTerminal,
  Volume2,
  VolumeX,
} from "lucide-react";
import {
  ULTRA_QUALITY,
  isUltraQuality,
  resolveQuality,
  type CodecPreference,
  type DisplayInfo,
  type OutputScalePermille,
  type Platform,
  type PlatformAdapter,
  type QualityPreset,
  type QualitySettings,
  type ScaleMode,
  type ShortcutGrabState,
  type SpecialAction,
  type TouchMode,
  type VirtualDisplayClarity,
  type VirtualDisplayPreset,
} from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { usePresence } from "../shared/primitives";
import { QualityCustomFields } from "./QualityCustomFields";
import { VirtualDisplayQuickControls } from "./VirtualDisplayQuickControls";
import { DEFAULT_CUSTOM_VIRTUAL_SIZE, type CustomVirtualDisplaySize } from "./virtualDisplayPrefs";

export interface ViewerToolbarProps {
  adapterKind: PlatformAdapter["kind"];
  clientPlatform?: Platform;
  canControl: boolean;
  hostPlatform?: Platform;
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
  audioEnabled: boolean;
  audioPermitted: boolean;
  clipboardPermitted: boolean;
  canPullClipboard?: boolean;
  workbenchSupported?: boolean;
  showStats: boolean;
  fullscreen: boolean;
  gameMode: boolean;
  keyboardOpen: boolean;
  filesOpen: boolean;
  terminalOpen?: boolean;
  showTerminal?: boolean;
  drawerOpen?: boolean;
  workbenchOpen: boolean;
  capturingScreenshot: boolean;
  activeTransfersCount: number;
  swapCmdCtrl?: boolean;
  shortcutGrabState?: ShortcutGrabState | null;
  onToggleShortcutGrab?(): void;
  onOpenShortcutGrabPermission?(): void;
  onCycleDisplay(delta?: 1 | -1): void;
  onToggleVirtualDisplay(): void;
  onConfigureVirtualDisplay?: (
    preset: VirtualDisplayPreset | "remove",
    clarity?: VirtualDisplayClarity,
    custom?: CustomVirtualDisplaySize,
  ) => void;
  onToggleSwapCmdCtrl?(): void;
  onTogglePrivacy(): void;
  onChangeQuality(q: QualitySettings): void;
  onChangeOutputScalePermille?(n: OutputScalePermille): void;
  onChangeScaleMode(m: ScaleMode): void;
  onChangeTouchMode(m: TouchMode): void;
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
  onToggleGameMode(): void;
  onMenuOpenChange?(open: boolean): void;
  closeMenuRef?: React.MutableRefObject<(() => void) | null>;
  onReturnFocus?(): void;
  remoteLocked?: boolean;
  onOpenUnlock?(): void;
  onDisconnect(): void;
}

type OpenMenu = "quality" | "scale" | "touch" | "special" | "vdisplay" | null;

const SPECIAL_ACTIONS: SpecialAction[] = [
  "ctrl-alt-del",
  "lock-screen",
  "task-manager",
  "show-desktop",
  "alt-tab",
  "win",
  "print-screen",
];

const CODECS: { value: CodecPreference; labelKey?: string; raw?: string }[] = [
  { value: "auto", labelKey: "viewer.quality.codecAuto" },
  { value: "jpeg", raw: "JPEG" },
  { value: "png", raw: "PNG" },
  { value: "h264", labelKey: "viewer.quality.codecH264" },
];

function ToolbarPopover({
  open,
  wide,
  role,
  children,
}: {
  open: boolean;
  wide?: boolean;
  role?: string;
  children: ReactNode;
}) {
  const { present, closing } = usePresence(open, 130);
  if (!present) return null;
  const cls = ["iwr-popover", wide ? "iwr-popover--wide" : "", closing ? "iwr-popover--closing" : ""]
    .filter(Boolean)
    .join(" ");
  return (
    <div className={cls} role={role} aria-hidden={closing || undefined}>
      {children}
    </div>
  );
}

export function ViewerToolbar(props: ViewerToolbarProps) {
  const t = useT();
  const [collapsed, setCollapsed] = useState(false);
  const [idle, setIdle] = useState(false);
  const [menu, setMenu] = useState<OpenMenu>(null);
  const [customExpanded, setCustomExpanded] = useState(
    () => props.quality.preset === "custom" && !isUltraQuality(props.quality),
  );
  const hoverRef = useRef(false);
  const barRef = useRef<HTMLDivElement | null>(null);
  const onMenuOpenChangeRef = useRef(props.onMenuOpenChange);
  onMenuOpenChangeRef.current = props.onMenuOpenChange;

  useEffect(() => {
    if (props.quality.preset !== "custom") {
      setCustomExpanded(false);
    } else if (!isUltraQuality(props.quality)) {
      setCustomExpanded(true);
    }
  }, [props.quality]);

  useEffect(() => {
    onMenuOpenChangeRef.current?.(menu !== null);
  }, [menu]);

  useEffect(() => {
    if (!props.closeMenuRef) return;
    props.closeMenuRef.current = () => setMenu(null);
    return () => {
      if (props.closeMenuRef) props.closeMenuRef.current = null;
    };
  }, [props.closeMenuRef]);

  // Auto-hide after 3 s idle on desktop/web when no menu is open
  useEffect(() => {
    if (props.adapterKind === "mobile" || collapsed) {
      setIdle(false);
      return;
    }
    let timer: ReturnType<typeof setTimeout> | null = null;
    const arm = () => {
      if (timer) clearTimeout(timer);
      setIdle(false);
      if (menu !== null || hoverRef.current) return;
      timer = setTimeout(() => {
        if (!hoverRef.current && menu === null) setIdle(true);
      }, 3000);
    };
    arm();
    window.addEventListener("pointermove", arm, { passive: true });
    return () => {
      if (timer) clearTimeout(timer);
      window.removeEventListener("pointermove", arm);
    };
  }, [props.adapterKind, collapsed, menu]);

  // Close open popover when clicking outside toolbar
  useEffect(() => {
    if (!menu) return;
    const onDocDown = (e: MouseEvent) => {
      if (barRef.current && !barRef.current.contains(e.target as Node)) {
        setMenu(null);
      }
    };
    document.addEventListener("mousedown", onDocDown);
    return () => document.removeEventListener("mousedown", onDocDown);
  }, [menu]);

  const toggleMenu = (target: Exclude<OpenMenu, null>) => setMenu((cur) => (cur === target ? null : target));

  const selectedQualityChoice: QualityPreset | "ultra" =
    customExpanded && props.quality.preset === "custom"
      ? "custom"
      : isUltraQuality(props.quality)
        ? "ultra"
        : props.quality.preset;

  const selectPreset = (choice: QualityPreset | "ultra") => {
    if (choice === "ultra") {
      setCustomExpanded(false);
      props.onChangeQuality({ ...ULTRA_QUALITY, codec: props.quality.codec });
      setMenu(null);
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
      setMenu(null);
    }
  };

  const rawDisplayIndex = props.displays.findIndex((d) => d.id === props.activeDisplayId);
  const activeDisplayIndex = rawDisplayIndex >= 0 ? rawDisplayIndex : 0;
  const activeDisplay = props.displays[activeDisplayIndex] ?? null;
  const specialActions =
    props.hostPlatform === "macos"
      ? SPECIAL_ACTIONS.filter((action) => action !== "task-manager")
      : SPECIAL_ACTIONS;
  const workbenchSupported = props.workbenchSupported !== false;
  const terminalOpen = Boolean(props.terminalOpen);
  const showTerminal = Boolean(props.onToggleTerminal) && (props.showTerminal ?? props.canControl);
  const drawerOpen = (props.drawerOpen ?? props.filesOpen) && !terminalOpen;

  return (
    <div
      ref={barRef}
      data-testid="viewer-toolbar"
      className={[
        "iwr-toolbar-wrap",
        idle && !collapsed ? "iwr-toolbar-wrap--idle" : "",
        collapsed ? "iwr-toolbar-wrap--collapsed" : "",
        drawerOpen ? "iwr-toolbar-wrap--drawer-open" : "",
        terminalOpen ? "iwr-toolbar-wrap--term-drawer-open" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      onPointerEnter={() => {
        hoverRef.current = true;
        setIdle(false);
      }}
      onPointerLeave={() => {
        hoverRef.current = false;
      }}
    >
      <button
        type="button"
        className={collapsed ? "iwr-toolbar-handle iwr-toolbar-handle--visible" : "iwr-toolbar-handle iwr-toolbar-handle--hidden"}
        aria-label={t("viewer.toolbar.expand")}
        title={t("viewer.toolbar.expand")}
        aria-hidden={!collapsed || undefined}
        tabIndex={collapsed ? 0 : -1}
        onClick={() => setCollapsed(false)}
      >
        <ChevronDown size={16} />
      </button>
      <div
        className={collapsed ? "iwr-toolbar iwr-toolbar--hidden" : "iwr-toolbar"}
        role="toolbar"
        aria-hidden={collapsed || undefined}
      >
        {!props.canControl && <span className="iwr-toolbar__badge">{t("viewer.toolbar.viewOnly")}</span>}

        {props.adapterKind === "desktop" &&
          props.canControl &&
          props.shortcutGrabState?.platformSupported && (() => {
            const sg = props.shortcutGrabState;
            const isMacClient = props.clientPlatform === "macos";
            const isWarn = sg.permissionMissing;
            const isActive = !isWarn && sg.active;
            const label = isWarn
              ? t("viewer.toolbar.shortcutGrabNeedPerm")
              : isActive
                ? t("viewer.toolbar.shortcutGrabActive")
                : t("viewer.toolbar.shortcutGrabPaused");
            const hint = isWarn
              ? t("viewer.toolbar.shortcutGrabHintNeedPerm")
              : isActive
                ? t(isMacClient ? "viewer.toolbar.shortcutGrabHintActiveMac" : "viewer.toolbar.shortcutGrabHintActiveWin")
                : t(isMacClient ? "viewer.toolbar.shortcutGrabHintPausedMac" : "viewer.toolbar.shortcutGrabHintPausedWin");
            const cls = isWarn
              ? "iwr-shortcut-pill iwr-shortcut-pill--warn"
              : isActive
                ? "iwr-shortcut-pill iwr-shortcut-pill--active"
                : "iwr-shortcut-pill iwr-shortcut-pill--paused";
            return (
              <button
                type="button"
                data-testid="shortcut-grab-pill"
                className={cls}
                aria-label={hint}
                title={hint}
                aria-pressed={isWarn ? undefined : isActive}
                onClick={(e) => {
                  e.currentTarget.blur();
                  if (isWarn) {
                    props.onOpenShortcutGrabPermission?.();
                  } else {
                    props.onToggleShortcutGrab?.();
                    props.onReturnFocus?.();
                  }
                }}
              >
                {isWarn ? (
                  <ShieldAlert size={12} aria-hidden="true" />
                ) : (
                  <span className="iwr-shortcut-pill__dot" aria-hidden="true" />
                )}
                <span>{label}</span>
              </button>
            );
          })()}

        {(props.displays.length > 0 || props.canCycleDisplay) && (
          <button
            type="button"
            className={`iwr-toolbtn ${props.displays.length > 1 ? "iwr-toolbtn--with-count" : ""}`}
            aria-label={t("viewer.toolbar.switchDisplay")}
            title={
              activeDisplay
                ? `${activeDisplay.name} (${activeDisplayIndex + 1}/${Math.max(1, props.displays.length)})`
                : t("viewer.toolbar.switchDisplay")
            }
            disabled={!props.canCycleDisplay}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onCycleDisplay(1);
              props.onReturnFocus?.();
            }}
          >
            <Monitor size={16} />
            {props.displays.length > 1 && (
              <span className="iwr-toolbtn__count">{`${activeDisplayIndex + 1}/${props.displays.length}`}</span>
            )}
          </button>
        )}

        {props.canControl && (
          <div className="iwr-toolbar__group iwr-toolbar__group--vdd">
            <button
              type="button"
              className={`iwr-toolbtn ${props.virtualDisplayActive ? "iwr-toolbtn--vdd" : ""}`}
              aria-label={t("viewer.toolbar.virtualDisplay")}
              title={t("viewer.toolbar.virtualDisplay")}
              aria-pressed={props.virtualDisplayActive}
              onClick={(e) => {
                e.currentTarget.blur();
                props.onToggleVirtualDisplay();
                props.onReturnFocus?.();
              }}
            >
              <MonitorSmartphone size={16} />
              {props.virtualDisplayActive ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
            </button>
            {!props.isMacSnugHost && props.onConfigureVirtualDisplay ? (
              <>
                <button
                  type="button"
                  data-testid="toolbar-vdisplay-menu"
                  className={`iwr-toolbtn iwr-toolbtn--subtle ${menu === "vdisplay" ? "iwr-toolbtn--active" : ""}`}
                  aria-label={t("viewer.vdisplay.sectionTitle")}
                  title={t("viewer.vdisplay.sectionTitle")}
                  aria-expanded={menu === "vdisplay"}
                  onClick={() => toggleMenu("vdisplay")}
                >
                  <ChevronDown size={13} />
                </button>
                <ToolbarPopover open={menu === "vdisplay"} wide>
                  <VirtualDisplayQuickControls
                    virtualDisplayActive={props.virtualDisplayActive}
                    preset={props.virtualDisplayPreset ?? "auto"}
                    clarity={props.virtualDisplayClarity ?? "readable"}
                    customSize={props.customVirtualSize ?? DEFAULT_CUSTOM_VIRTUAL_SIZE}
                    activeDisplay={activeDisplay}
                    onApply={(nextPreset, nextClarity, nextCustom) => {
                      props.onConfigureVirtualDisplay?.(nextPreset, nextClarity, nextCustom);
                      if (nextPreset !== "custom") setMenu(null);
                    }}
                    onRemove={() => {
                      props.onConfigureVirtualDisplay?.("remove");
                      setMenu(null);
                    }}
                  />
                </ToolbarPopover>
              </>
            ) : null}
          </div>
        )}

        {props.canControl && props.canPrivacyCurtain !== false && (
          <button
            type="button"
            className={`iwr-toolbtn ${props.privacyCurtain ? "iwr-toolbtn--vdd" : ""}`}
            aria-label={t("viewer.toolbar.privacy")}
            title={t("viewer.toolbar.privacy")}
            aria-pressed={props.privacyCurtain}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onTogglePrivacy();
              props.onReturnFocus?.();
            }}
          >
            <EyeOff size={16} />
            {props.privacyCurtain ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
        )}

        <span className="iwr-toolbar__sep" aria-hidden="true" />

        <div className="iwr-toolbar__group">
          <button
            type="button"
            className="iwr-toolbtn"
            aria-label={t("viewer.toolbar.quality")}
            title={t("viewer.toolbar.quality")}
            aria-expanded={menu === "quality"}
            onClick={() => toggleMenu("quality")}
          >
            <Sliders size={16} />
          </button>
          <ToolbarPopover open={menu === "quality"} wide>
            <div className="iwr-quality-presets">
              {(["smooth", "balanced", "hd", "ultra", "custom"] as const).map((p) => (
                <button
                  key={p}
                  type="button"
                  className={`iwr-v-chip ${selectedQualityChoice === p ? "iwr-v-chip--active" : ""}`}
                  onClick={() => selectPreset(p)}
                >
                  {t(`viewer.quality.${p}`)}
                </button>
              ))}
            </div>
            {selectedQualityChoice === "custom" && (
              <QualityCustomFields
                quality={props.quality}
                showCodec={false}
                onApply={(next) => {
                  props.onChangeQuality(next);
                  setMenu(null);
                }}
              />
            )}
            <label className="iwr-mini-field iwr-quality-codec">
              <span>{t("viewer.quality.codec")}</span>
              <select
                value={CODECS.some((c) => c.value === props.quality.codec) ? props.quality.codec : "auto"}
                onChange={(e) => props.onChangeQuality({ ...props.quality, codec: e.target.value as CodecPreference })}
              >
                {CODECS.map((c) => (
                  <option key={c.value} value={c.value}>
                    {c.labelKey ? t(c.labelKey) : c.raw}
                  </option>
                ))}
              </select>
            </label>
            {props.onChangeOutputScalePermille ? (
              <label className="iwr-mini-field iwr-quality-codec">
                <span>{t("viewer.resolution.label")}</span>
                <select
                  aria-label={t("viewer.resolution.label")}
                  value={String(props.outputScalePermille ?? 1000)}
                  onChange={(e) =>
                    props.onChangeOutputScalePermille?.(
                      (Number(e.target.value) === 500 ? 500 : 1000) as OutputScalePermille,
                    )
                  }
                >
                  <option value="1000">{t("viewer.resolution.1000")}</option>
                  <option value="500">{t("viewer.resolution.500")}</option>
                </select>
              </label>
            ) : null}
          </ToolbarPopover>
        </div>

        <div className="iwr-toolbar__group">
          <button
            type="button"
            className="iwr-toolbtn"
            aria-label={t("viewer.toolbar.scale")}
            title={t("viewer.toolbar.scale")}
            aria-expanded={menu === "scale"}
            onClick={() => toggleMenu("scale")}
          >
            <Scaling size={16} />
          </button>
          <ToolbarPopover open={menu === "scale"} role="menu">
            {(["fit", "original", "stretch"] as const).map((m) => (
              <button
                key={m}
                type="button"
                role="menuitem"
                className={`iwr-popover__item ${props.scaleMode === m ? "iwr-popover__item--active" : ""}`}
                onClick={() => {
                  props.onChangeScaleMode(m);
                  setMenu(null);
                }}
              >
                {t(`viewer.scale.${m}`)}
              </button>
            ))}
          </ToolbarPopover>
        </div>

        <div className="iwr-toolbar__group">
          <button
            type="button"
            className="iwr-toolbtn"
            aria-label={t("viewer.toolbar.touchMode")}
            title={t("viewer.toolbar.touchMode")}
            aria-expanded={menu === "touch"}
            onClick={() => toggleMenu("touch")}
          >
            <Hand size={16} />
          </button>
          <ToolbarPopover open={menu === "touch"} role="menu">
            {(["inertial", "touchpad", "touch"] as const).map((m) => (
              <button
                key={m}
                type="button"
                role="menuitem"
                className={`iwr-popover__item ${props.touchMode === m ? "iwr-popover__item--active" : ""}`}
                onClick={() => {
                  props.onChangeTouchMode(m);
                  setMenu(null);
                }}
              >
                {t(`viewer.touch.${m}`)}
              </button>
            ))}
          </ToolbarPopover>
        </div>

        {props.audioPermitted && (
          <button
            type="button"
            className={`iwr-toolbtn ${props.audioEnabled ? "iwr-toolbtn--active" : ""}`}
            aria-label={t("viewer.toolbar.audio")}
            title={t(props.audioEnabled ? "viewer.toolbar.mute" : "viewer.toolbar.unmute")}
            aria-pressed={props.audioEnabled}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onToggleAudio();
              props.onReturnFocus?.();
            }}
          >
            {props.audioEnabled ? <Volume2 size={16} /> : <VolumeX size={16} />}
            {props.audioEnabled ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
        )}

        <span className="iwr-toolbar__sep" aria-hidden="true" />

        {props.canControl && workbenchSupported && (
          <button
            type="button"
            className={`iwr-toolbtn ${props.workbenchOpen ? "iwr-toolbtn--active" : ""}`}
            aria-label={t("viewer.toolbar.workbench")}
            title={t("viewer.toolbar.workbench")}
            aria-pressed={props.workbenchOpen}
            onClick={props.onToggleWorkbench}
          >
            <LayoutGrid size={16} />
            {props.workbenchOpen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
        )}

        <button
          type="button"
          className="iwr-toolbtn"
          aria-label={t("viewer.toolbar.screenshot")}
          title={t("viewer.toolbar.screenshot")}
          disabled={props.capturingScreenshot}
          aria-busy={props.capturingScreenshot || undefined}
          onClick={(e) => {
            e.currentTarget.blur();
            props.onCaptureScreenshot();
            props.onReturnFocus?.();
          }}
        >
          {props.capturingScreenshot ? <Loader2 size={16} className="iwr-v-spin" aria-hidden="true" /> : <Camera size={16} />}
        </button>

        <button
          type="button"
          className="iwr-toolbtn"
          aria-label={t("viewer.toolbar.syncClipboard")}
          title={t("viewer.toolbar.syncClipboard")}
          disabled={!props.clipboardPermitted}
          onClick={(e) => {
            e.currentTarget.blur();
            props.onSyncClipboard();
            props.onReturnFocus?.();
          }}
        >
          <Clipboard size={16} />
        </button>

        {props.onPullClipboard && (
          <button
            type="button"
            className="iwr-toolbtn"
            aria-label={t("viewer.toolbar.pullClipboard")}
            title={t("viewer.toolbar.pullClipboard")}
            disabled={!props.clipboardPermitted || !props.canPullClipboard}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onPullClipboard?.();
              props.onReturnFocus?.();
            }}
          >
            <ClipboardPaste size={16} />
          </button>
        )}

        {props.canControl && (
          <div className="iwr-toolbar__group">
            <button
              type="button"
              className="iwr-toolbtn"
              aria-label={t("viewer.toolbar.special")}
              title={t("viewer.toolbar.special")}
              aria-expanded={menu === "special"}
              onClick={() => toggleMenu("special")}
            >
              <Command size={16} />
            </button>
            <ToolbarPopover open={menu === "special"} role="menu">
              {specialActions.map((action) => (
                <button
                  key={action}
                  type="button"
                  role="menuitem"
                  className="iwr-popover__item"
                  onClick={() => {
                    props.onSpecialAction(action);
                    setMenu(null);
                  }}
                >
                  {t(props.hostPlatform === "macos" ? `viewer.special.mac.${action}` : `viewer.special.${action}`)}
                </button>
              ))}
            </ToolbarPopover>
          </div>
        )}

        {props.canControl && (
          <button
            type="button"
            className={`iwr-toolbtn ${props.keyboardOpen ? "iwr-toolbtn--active" : ""}`}
            aria-label={t("viewer.toolbar.keyboard")}
            title={t("viewer.toolbar.keyboard")}
            aria-pressed={props.keyboardOpen}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onToggleKeyboard();
            }}
          >
            <Keyboard size={16} />
            {props.keyboardOpen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
        )}

        {props.canControl && props.onToggleSwapCmdCtrl && (
          <button
            type="button"
            className={`iwr-toolbtn ${props.swapCmdCtrl ? "iwr-toolbtn--active" : ""}`}
            aria-label={t("viewer.toolbar.swapCmdCtrl")}
            title={t("viewer.toolbar.swapCmdCtrl")}
            aria-pressed={Boolean(props.swapCmdCtrl)}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onToggleSwapCmdCtrl?.();
              props.onReturnFocus?.();
            }}
          >
            <ArrowLeftRight size={16} />
            {props.swapCmdCtrl ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
        )}

        <button
          type="button"
          className={`iwr-toolbtn ${props.filesOpen ? "iwr-toolbtn--active" : ""}`}
          aria-label={t("viewer.toolbar.files")}
          title={t("viewer.toolbar.files")}
          aria-pressed={props.filesOpen}
          onClick={props.onToggleFiles}
        >
          <FolderOpen size={16} />
          {props.activeTransfersCount > 0 && <span className="iwr-toolbtn__dot">{props.activeTransfersCount}</span>}
          {props.filesOpen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
        </button>

        {showTerminal && (
          <button
            type="button"
            className={`iwr-toolbtn ${terminalOpen ? "iwr-toolbtn--active" : ""}`}
            aria-label={t("viewer.toolbar.terminal")}
            title={t("viewer.toolbar.terminal")}
            aria-pressed={terminalOpen}
            onClick={props.onToggleTerminal}
          >
            <SquareTerminal size={16} />
            {terminalOpen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
        )}

        <span className="iwr-toolbar__sep" aria-hidden="true" />

        <button
          type="button"
          className={`iwr-toolbtn ${props.showStats ? "iwr-toolbtn--active" : ""}`}
          aria-label={t("viewer.toolbar.stats")}
          title={t("viewer.toolbar.stats")}
          aria-pressed={props.showStats}
          onClick={(e) => {
            e.currentTarget.blur();
            props.onToggleStats();
            props.onReturnFocus?.();
          }}
        >
          <Activity size={16} />
          {props.showStats ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
        </button>

        <button
          type="button"
          className={`iwr-toolbtn ${props.fullscreen ? "iwr-toolbtn--active" : ""}`}
          aria-label={props.fullscreen ? t("viewer.toolbar.exitFullscreen") : t("viewer.toolbar.fullscreen")}
          title={props.fullscreen ? t("viewer.toolbar.exitFullscreen") : t("viewer.toolbar.fullscreen")}
          aria-pressed={props.fullscreen}
          onClick={(e) => {
            e.currentTarget.blur();
            props.onToggleFullscreen();
            props.onReturnFocus?.();
          }}
        >
          {props.fullscreen ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
          {props.fullscreen ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
        </button>

        {props.adapterKind !== "mobile" && props.canControl && (
          <button
            type="button"
            className={`iwr-toolbtn ${props.gameMode ? "iwr-toolbtn--active" : ""}`}
            aria-label={t("viewer.toolbar.gameMode")}
            title={t("viewer.toolbar.gameMode")}
            aria-pressed={props.gameMode}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onToggleGameMode();
              props.onReturnFocus?.();
            }}
          >
            <Crosshair size={16} />
            {props.gameMode ? <span className="iwr-active-dot" aria-hidden="true" /> : null}
          </button>
        )}

        {props.remoteLocked && props.onOpenUnlock ? (
          <button
            type="button"
            className="iwr-toolbtn iwr-toolbtn--active"
            data-testid="toolbar-unlock-btn"
            aria-label={t("viewer.lock.reopen")}
            title={t("viewer.lock.reopen")}
            onClick={(e) => {
              e.currentTarget.blur();
              props.onOpenUnlock?.();
            }}
          >
            <Lock size={15} />
            <span className="iwr-active-dot" aria-hidden="true" />
          </button>
        ) : null}

        <button
          type="button"
          className="iwr-toolbtn iwr-toolbtn--danger"
          aria-label={t("common.disconnect")}
          title={t("common.disconnect")}
          onClick={props.onDisconnect}
        >
          <PhoneOff size={16} />
        </button>

        <button
          type="button"
          className="iwr-toolbtn iwr-toolbtn--subtle"
          aria-label={t("viewer.toolbar.collapse")}
          title={t("viewer.toolbar.collapse")}
          onClick={(e) => {
            e.currentTarget.blur();
            setMenu(null);
            setCollapsed(true);
            props.onReturnFocus?.();
          }}
        >
          <ChevronUp size={16} />
        </button>
      </div>
    </div>
  );
}
