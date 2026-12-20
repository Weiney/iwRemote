import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Keyboard, ShieldAlert, Volume2, X } from "lucide-react";
import {
  DEFAULT_QUALITY,
  fileSourceFromBlob,
  fromBase64,
  type FileSink,
  type HostAuthDialogActionResultPayload,
  type HostAuthDialogOp,
  type HostAuthDialogStatePayload,
  type IControllerPeer,
  type InputEvent,
  type KeyboardPopupMode,
  type OutputScalePermille,
  type QualitySettings,
  type ScaleMode,
  type ShortcutGrabState,
  type TouchMode,
  type VirtualDisplayClarity,
  type VirtualDisplayPreset,
} from "@iwr/protocol";
import { useAdapter } from "../shared/context";
import { findMatchingBookEntry } from "../shared/deviceIdentity";
import { ErrorBoundary } from "../shared/ErrorBoundary";
import { useT } from "../shared/i18n";
import { hasSavedConnectionPassword, resolveSavedConnectionPassword } from "../app/savedPasswordAuth";
import { isIPadDevice } from "./device";
import { FileDrawer } from "./files/FileDrawer";
import {
  dispatchDroppedUploadItems,
  normalizeUploadItems,
  type QueuedUploadFile,
} from "./files/folderUpload";
import type { TouchHapticKind } from "./input";
import { MobileViewerDock, type QuickConnectDeviceItem } from "./MobileViewerDock";
import { RemoteLockOverlay, type LockOverlayMode } from "./RemoteLockOverlay";
import { SnugStageBar } from "./SnugStageBar";
import { SoftKeyboardBar } from "./SoftKeyboardBar";
import { TerminalDrawer } from "./terminal/TerminalDrawer";
import { useKeyboardViewportState } from "./terminal/useVisualViewportOffset";
import { useAutoSoftKeyboard } from "./useAutoSoftKeyboard";
import { extractClipboardImageFile, useClipboardSync } from "./useClipboardSync";
import { useExternalPeripherals } from "./useExternalPeripherals";
import { isLocalModalInputTarget, KEYSINK_ATTR, useKeyboardCapture } from "./useKeyboardCapture";
import { primeRemoteAudioContext, useRemoteAudio } from "./useRemoteAudio";
import { useScreenWakeLock } from "./useScreenWakeLock";
import { useSnugVirtualConsole } from "./useSnugVirtualConsole";
import { useViewerOrientation } from "./useViewerOrientation";
import { useViewerSession } from "./useViewerSession";
import { computeViewportAutoOutputScalePermille } from "./sessionLifecycle";
import { VideoStage, type ClientRenderTelemetry } from "./VideoStage";
import { StatsTelemetryHud } from "./StatsTelemetryHud";
import {
  AuthDialog,
  ClosedOverlay,
  ConnectingOverlay,
  MissingParamsScreen,
  ToastStack,
} from "./ViewerOverlays";
import { ViewerToolbar } from "./ViewerToolbar";
import {
  VIRTUAL_RESIZE_DEBOUNCE_MS,
  findMatchingSnugDisplay,
  isSnugDisplay,
  measureStageViewport,
  measureVirtualDisplayPhysical,
  resolveVirtualDisplaySpec,
  shouldEmitViewportUpdate,
  type MeasureViewportOptions,
} from "./virtualDisplay";
import {
  loadCustomVirtualDisplaySize,
  loadVirtualDisplayClarity,
  saveCustomVirtualDisplaySize,
  saveVirtualDisplayClarity,
  type CustomVirtualDisplaySize,
} from "./virtualDisplayPrefs";
import { VirtualWindowSummonCard } from "./VirtualWindowSummonCard";
import { ViewerCrashCard } from "./ViewerCrashCard";
import { WorkbenchSheet } from "./WorkbenchSheet";
import {
  buildViewerLiveSnapshot,
  summarizeSessionTransfers,
  type ViewerPooledSessionItem,
  type ViewerSessionLiveSnapshot,
  type ViewerSessionTransferBrief,
} from "./sessionPoolTypes";
import "./viewer.css";

export type {
  QuickConnectDeviceItem,
  ViewerPooledSessionItem,
  ViewerSessionLiveSnapshot,
  ViewerSessionTransferBrief,
};

export interface ViewerPageProps {
  sessionId: string;
  isActiveForeground?: boolean;
  pooledSessions?: readonly ViewerPooledSessionItem[];
  quickConnectDevices?: readonly QuickConnectDeviceItem[];
  onCollapseToHome?: () => void;
  onSelectPooledSession?: (sessionId: string) => void;
  onQuickConnectDevice?: (key: string) => void;
  onStartNewConnection?: () => void;
  onLiveSnapshotChange?: (snapshot: ViewerSessionLiveSnapshot) => void;
  onPooledSessionClosed?: (sessionId: string) => void;
  registerHangupHandler?: (sessionId: string, hangup: (() => void) | null) => void;
}

type NavigatorWithExtras = Navigator & {
  keyboard?: {
    lock?: () => Promise<void>;
    unlock?: () => void;
  };
};

type NativeBridgeLike = {
  onEvent?: (cb: (evt: { event: string; payload: unknown }) => void) => () => void;
};

function postNativePasteSinkActive(active: boolean): void {
  if (typeof window === "undefined") return;
  const wk = (
    window as unknown as {
      webkit?: {
        messageHandlers?: {
          iwrPasteSink?: { postMessage?: (msg: { active: boolean }) => void };
        };
      };
    }
  ).webkit;
  wk?.messageHandlers?.iwrPasteSink?.postMessage?.({ active });
}

function isRemotePasteAllowedTarget(target: EventTarget | null): boolean {
  if (target instanceof HTMLElement && target.getAttribute("data-testid") === "mobile-soft-keyboard-input") {
    return true;
  }
  return !isLocalModalInputTarget(target);
}

function qualityEquals(a: QualitySettings, b: QualitySettings): boolean {
  if (a.preset !== b.preset || a.codec !== b.codec) return false;
  if (a.preset === "custom") {
    return a.bitrateKbps === b.bitrateKbps && a.fps === b.fps;
  }
  return true;
}

export function ViewerPage({
  sessionId,
  isActiveForeground = true,
  pooledSessions,
  quickConnectDevices,
  onCollapseToHome,
  onSelectPooledSession,
  onQuickConnectDevice,
  onStartNewConnection,
  onLiveSnapshotChange,
  onPooledSessionClosed,
  registerHangupHandler,
}: ViewerPageProps) {
  const adapter = useAdapter();
  const t = useT();
  const session = useViewerSession(sessionId);
  const isPhone = adapter.kind === "mobile" && !isIPadDevice();
  const isIosPhone = isPhone && adapter.platform === "ios";
  const isMobileApp = adapter.kind === "mobile";
  const isNativeMobileApp = isMobileApp && adapter.platform !== "web" && !adapter.isBrowser;
  const isCoarseMobileWeb =
    adapter.kind === "web" &&
    (isPhone || (typeof window !== "undefined" && Boolean(window.matchMedia?.("(pointer: coarse)")?.matches)));
  const isTouchMobile = isMobileApp || isCoarseMobileWeb;
  const peripherals = useExternalPeripherals({ adapter, enabled: isTouchMobile });

  const stageRef = useRef<HTMLDivElement | null>(null);
  const viewerRootRef = useRef<HTMLDivElement | null>(null);
  const keysinkRef = useRef<HTMLInputElement | null>(null);
  const softInputRef = useRef<HTMLTextAreaElement | null>(null);
  const releaseStickyRef = useRef<(() => void) | null>(null);
  const softKeyboardComposingRef = useRef<(() => boolean) | null>(null);
  const liftToggleRef = useRef<(() => void) | null>(null);
  const resetZoomRef = useRef<(() => void) | null>(null);
  const closeToolbarMenuRef = useRef<(() => void) | null>(null);
  const closeMobileSheetRef = useRef<(() => void) | null>(null);
  const configuredPeerRef = useRef<IControllerPeer | null>(null);
  const lastVirtualSizeRef = useRef<{ width: number; height: number; scaleFactor: number } | null>(null);
  const lastReportedViewportRef = useRef<{
    peer: IControllerPeer;
    width: number;
    height: number;
    scaleFactor: number;
  } | null>(null);
  const lastSyncedTouchModeRef = useRef<TouchMode | null>(null);
  const savedTouchModeRef = useRef<TouchMode | null>(null);
  const lastPushedQualityRef = useRef<{ peer: IControllerPeer; quality: QualitySettings } | null>(null);
  const lastPushedOutputScaleRef = useRef<{ peer: IControllerPeer; scale: number } | null>(null);
  const sawActiveVirtualRef = useRef(false);
  const lastSentLandscapeRef = useRef<boolean | null>(null);
  const keyboardOpenRef = useRef(false);
  const userSessionKeyboardOverrideRef = useRef<KeyboardPopupMode | null>(null);
  const lastSettingsPopupModeRef = useRef<KeyboardPopupMode | null>(null);
  const keyboardPopupModeRef = useRef<KeyboardPopupMode>("auto");

  const [scaleMode, setScaleMode] = useState<ScaleMode>("fit");
  const [touchMode, setTouchMode] = useState<TouchMode>(adapter.kind === "mobile" ? "inertial" : "touchpad");
  const [keyboardPopupMode, setKeyboardPopupMode] = useState<KeyboardPopupMode>(() =>
    isTouchMobile && peripherals.hasExternalPeripheral ? "manual" : "auto",
  );
  const [outputScalePermille, setOutputScalePermille] = useState<OutputScalePermille>(1000);
  const [showStats, setShowStats] = useState(false);
  const [quality, setQuality] = useState<QualitySettings>(DEFAULT_QUALITY);
  const [audioEnabled, setAudioEnabled] = useState(false);
  const userAudioPrefRef = useRef<boolean | null>(null);
  const [fullscreen, setFullscreen] = useState(false);
  const [gameMode, setGameMode] = useState(false);
  const [swapCmdCtrl, setSwapCmdCtrl] = useState(false);
  const [shortcutGrabEnabled, setShortcutGrabEnabled] = useState(true);
  const [shortcutGrabState, setShortcutGrabState] = useState<ShortcutGrabState | null>(() =>
    adapter.kind === "desktop" && (adapter.platform === "macos" || adapter.platform === "windows")
      ? {
          active: false,
          enabled: true,
          pausedByEscape: false,
          permissionMissing: false,
          platformSupported: true,
        }
      : null,
  );
  const [localModalInputFocused, setLocalModalInputFocused] = useState(false);
  const [keyboardOpen, setKeyboardOpen] = useState(false);
  const [keyboardOcclusionPx, setKeyboardOcclusionPx] = useState(0);
  const [focusCaretTarget, setFocusCaretTarget] = useState<{ x: number; y: number; seq: number } | null>(null);
  const focusCaretSeqRef = useRef(0);
  const [stageLifted, setStageLifted] = useState(false);
  const [filesOpen, setFilesOpen] = useState(false);
  const [terminalOpen, setTerminalOpen] = useState(false);
  const [hostAuthDialog, setHostAuthDialog] = useState<HostAuthDialogStatePayload | null>(null);
  const prevHostAuthRef = useRef<{ active: boolean; dialogId: number | undefined }>({
    active: false,
    dialogId: undefined,
  });
  const [workbenchOpen, setWorkbenchOpen] = useState(false);
  const [toolbarMenuOpen, setToolbarMenuOpen] = useState(false);
  const [mobileSheetOpen, setMobileSheetOpen] = useState(false);
  const [mobileRadialOpen, setMobileRadialOpen] = useState(false);
  const [authRemember, setAuthRemember] = useState(false);
  const [hasSavedAuthPassword, setHasSavedAuthPassword] = useState(false);
  const [unlockingSavedAuth, setUnlockingSavedAuth] = useState(false);
  const [savedAuthError, setSavedAuthError] = useState<string | null>(null);
  const [capturingScreenshot, setCapturingScreenshot] = useState(false);
  const [adaptiveVirtualDisplay, setAdaptiveVirtualDisplay] = useState(false);
  const [virtualDisplayRequested, setVirtualDisplayRequested] = useState(false);
  const [virtualDisplayPreset, setVirtualDisplayPreset] = useState<VirtualDisplayPreset>("auto");
  const [virtualDisplayClarity, setVirtualDisplayClarity] = useState<VirtualDisplayClarity>(() =>
    loadVirtualDisplayClarity(),
  );
  const [customVirtualSize, setCustomVirtualSize] = useState<CustomVirtualDisplaySize>(() =>
    loadCustomVirtualDisplaySize(),
  );
  const [islandElevated, setIslandElevated] = useState(false);
  const [summonDismissedDisplayId, setSummonDismissedDisplayId] = useState<string | null>(null);
  const [currentRemoteDir, setCurrentRemoteDir] = useState<string | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [streamDimensions, setStreamDimensions] = useState<{ width: number; height: number }>({
    width: 0,
    height: 0,
  });
  const [zoomScale, setZoomScale] = useState(1);
  const [clientTelemetry, setClientTelemetry] = useState<ClientRenderTelemetry>({
    decodeMs: null,
    droppedFrames: 0,
    frameBytes: null,
    paintedFrames: 0,
    paintedFps: null,
  });
  const [thumbnailDataUrl, setThumbnailDataUrl] = useState<string | null>(null);
  const [firstFramePainted, setFirstFramePainted] = useState(false);
  const [connectSettled, setConnectSettled] = useState(false);
  const [overlayFadedOut, setOverlayFadedOut] = useState(false);
  const [lockMode, setLockMode] = useState<LockOverlayMode>("card");
  const [lockProbeTimedOut, setLockProbeTimedOut] = useState(false);
  const [secureBannerDismissed, setSecureBannerDismissed] = useState(false);
  const prevRemoteLockedRef = useRef(false);
  const lastWakeAtRef = useRef(0);
  const fallbackAuthScopeRef = useRef(`viewer-auth-${Math.random().toString(36).slice(2, 10)}`);
  const unlockAuthScopeId = sessionId.trim() || fallbackAuthScopeRef.current;

  useEffect(() => {
    const scopeId = unlockAuthScopeId;
    return () => {
      void adapter.clearLocalAuthSession?.(scopeId).catch(() => {});
    };
  }, [adapter, unlockAuthScopeId]);

  const hangupSilentlyRef = useRef(session.hangupSilently);
  hangupSilentlyRef.current = session.hangupSilently;
  const unlockScopeRef = useRef(unlockAuthScopeId);
  unlockScopeRef.current = unlockAuthScopeId;

  useEffect(() => {
    if (!registerHangupHandler) return;
    const handler = () => {
      void adapter.clearLocalAuthSession?.(unlockScopeRef.current).catch(() => {});
      hangupSilentlyRef.current();
    };
    registerHangupHandler(sessionId, handler);
    return () => {
      registerHangupHandler(sessionId, null);
    };
  }, [adapter, registerHangupHandler, sessionId]);

  const isActiveForegroundRef = useRef(isActiveForeground);
  isActiveForegroundRef.current = isActiveForeground;

  const handleDisconnect = useCallback(() => {
    void adapter.clearLocalAuthSession?.(unlockAuthScopeId).catch(() => {});
    onPooledSessionClosed?.(sessionId);
    if (isActiveForeground) {
      if (adapter.kind === "mobile" && onCollapseToHome) {
        session.hangupSilently();
        onCollapseToHome();
      } else {
        session.hangup();
      }
    } else {
      session.hangupSilently();
    }
  }, [
    adapter,
    isActiveForeground,
    onCollapseToHome,
    onPooledSessionClosed,
    session.hangup,
    session.hangupSilently,
    sessionId,
    unlockAuthScopeId,
  ]);

  const handleCloseViewer = useCallback(() => {
    void adapter.clearLocalAuthSession?.(unlockAuthScopeId).catch(() => {});
    onPooledSessionClosed?.(sessionId);
    if (isActiveForeground) {
      if (adapter.kind === "mobile" && onCollapseToHome) {
        session.hangupSilently();
        onCollapseToHome();
      } else {
        session.closeViewer();
      }
    } else {
      session.hangupSilently();
    }
  }, [
    adapter,
    isActiveForeground,
    onCollapseToHome,
    onPooledSessionClosed,
    session.closeViewer,
    session.hangupSilently,
    sessionId,
    unlockAuthScopeId,
  ]);

  const preferredQualityRef = useRef<QualitySettings | null>(null);
  preferredQualityRef.current = session.settings?.quality ?? null;
  savedTouchModeRef.current = session.settings?.viewer.touchMode ?? null;
  keyboardOpenRef.current = keyboardOpen;
  keyboardPopupModeRef.current = keyboardPopupMode;

  // Sync viewer preferences from settings and forward live quality updates to the connected peer
  useEffect(() => {
    if (!session.settings) return;
    setScaleMode(session.settings.viewer.scaleMode);
    if (lastSyncedTouchModeRef.current !== session.settings.viewer.touchMode) {
      lastSyncedTouchModeRef.current = session.settings.viewer.touchMode;
      setTouchMode(session.settings.viewer.touchMode);
    }
    const explicitScale = session.settings.viewer.outputScalePermille;
    const nextScale: OutputScalePermille = explicitScale === 500 ? 500 : 1000;
    setOutputScalePermille(nextScale);
    setShowStats(session.settings.viewer.showStats);
    setShortcutGrabEnabled(session.settings.viewer.shortcutGrabEnabled ?? true);
    setQuality(session.settings.quality);
    if (session.peer && session.peerState === "connected") {
      const prev = lastPushedQualityRef.current;
      if (!prev || prev.peer !== session.peer || !qualityEquals(prev.quality, session.settings.quality)) {
        lastPushedQualityRef.current = { peer: session.peer, quality: session.settings.quality };
        session.peer.setQuality(session.settings.quality);
      }
      if (explicitScale !== undefined) {
        const prevScale = lastPushedOutputScaleRef.current;
        if (!prevScale || prevScale.peer !== session.peer) {
          lastPushedOutputScaleRef.current = { peer: session.peer, scale: nextScale };
          if (nextScale !== 1000) {
            session.peer.setOutputScalePermille?.(nextScale);
          }
        } else if (prevScale.scale !== nextScale) {
          lastPushedOutputScaleRef.current = { peer: session.peer, scale: nextScale };
          session.peer.setOutputScalePermille?.(nextScale);
        }
      }
    }
  }, [session.settings, session.peer, session.peerState]);

  // Viewport-aware automatic output scaling when the user has not pinned a manual outputScalePermille
  useEffect(() => {
    if (!session.peer || session.peerState !== "connected" || !session.settings) return;
    if (session.settings.viewer.outputScalePermille !== undefined) return;
    const activeDisplay =
      session.displays.find((d) => d.id === session.activeDisplayId) ?? session.displays[0] ?? null;
    if (!activeDisplay) return;
    const viewport = measureStageViewport(stageRef.current, { isMobileApp: isNativeMobileApp });
    const autoScale = computeViewportAutoOutputScalePermille({
      hostDisplay: activeDisplay,
      viewport,
      scaleMode,
    });
    if (autoScale === null) return;
    const prevScale = lastPushedOutputScaleRef.current;
    if (!prevScale || prevScale.peer !== session.peer) {
      lastPushedOutputScaleRef.current = { peer: session.peer, scale: autoScale };
      if (autoScale !== 1000) {
        session.peer.setOutputScalePermille?.(autoScale);
      }
    } else if (prevScale.scale !== autoScale) {
      lastPushedOutputScaleRef.current = { peer: session.peer, scale: autoScale };
      session.peer.setOutputScalePermille?.(autoScale);
    }
  }, [
    isNativeMobileApp,
    scaleMode,
    session.activeDisplayId,
    session.displays,
    session.peer,
    session.peerState,
    session.settings,
  ]);

  // Sync host-reported state upon connection while preserving user's saved quality preference and explicit mute choice
  useEffect(() => {
    if (!session.hostInfo) return;
    const isPeerConnected = session.peerState === "connected" && session.peer?.state === "connected";
    const audioSupported =
      (session.hostInfo.capabilities as { audio?: boolean } | undefined)?.audio !== false &&
      Boolean(session.hostInfo.permissions.audio);
    if (!audioSupported) {
      setAudioEnabled(false);
    } else if (userAudioPrefRef.current === false) {
      setAudioEnabled(false);
      if (isPeerConnected) {
        session.peer?.setAudio(false);
      }
    } else if (session.hostInfo.audio) {
      setAudioEnabled(true);
      if (isPeerConnected && !isActiveForegroundRef.current) {
        session.peer?.setAudio(false);
      }
    } else if (userAudioPrefRef.current === true) {
      setAudioEnabled(true);
      if (isPeerConnected) {
        session.peer?.setAudio(isActiveForegroundRef.current);
      }
    } else {
      setAudioEnabled(false);
    }
    const preferred = preferredQualityRef.current;
    if (preferred) {
      setQuality(preferred);
      if (session.peer) {
        const prev = lastPushedQualityRef.current;
        const alreadyPushed = prev && prev.peer === session.peer && qualityEquals(prev.quality, preferred);
        if (!alreadyPushed && !qualityEquals(preferred, session.hostInfo.quality)) {
          lastPushedQualityRef.current = { peer: session.peer, quality: preferred };
          session.peer.setQuality(preferred);
        } else if (!alreadyPushed) {
          lastPushedQualityRef.current = { peer: session.peer, quality: preferred };
        }
      }
    } else {
      setQuality(session.hostInfo.quality);
      if (session.peer) {
        lastPushedQualityRef.current = { peer: session.peer, quality: session.hostInfo.quality };
      }
    }
  }, [session.hostInfo, session.peer, session.peerState]);

  // Reset per-session UI state when session params / manual retry attempt changes
  useEffect(() => {
    setCurrentRemoteDir(null);
    setWorkbenchOpen(false);
    setToolbarMenuOpen(false);
    setMobileSheetOpen(false);
    setAuthRemember(false);
    setAdaptiveVirtualDisplay(false);
    setVirtualDisplayRequested(false);
    setVirtualDisplayPreset(session.params?.virtualDisplay ?? "auto");
    setSummonDismissedDisplayId(null);
    setSwapCmdCtrl(false);
    setStreamDimensions({ width: 0, height: 0 });
    setZoomScale(1);
    setClientTelemetry({ decodeMs: null, droppedFrames: 0, frameBytes: null, paintedFrames: 0, paintedFps: null });
    setThumbnailDataUrl(null);
    setFirstFramePainted(false);
    setConnectSettled(false);
    setOverlayFadedOut(false);
    setLockMode("card");
    setLockProbeTimedOut(false);
    setSecureBannerDismissed(false);
    lastSyncedTouchModeRef.current = savedTouchModeRef.current;
    setTouchMode(savedTouchModeRef.current ?? (adapter.kind === "mobile" ? "inertial" : "touchpad"));
    setFilesOpen(false);
    setTerminalOpen(false);
    setFocusCaretTarget(null);
  }, [adapter.kind, session.attempt, session.params?.mode, session.params?.sessionId]);

  // Reset per-peer connection refs and subscribe to virtual display notices/changes
  useEffect(() => {
    lastVirtualSizeRef.current = null;
    lastReportedViewportRef.current = null;
    lastPushedQualityRef.current = null;
    lastPushedOutputScaleRef.current = null;
    sawActiveVirtualRef.current = false;
    lastSentLandscapeRef.current = null;
    const peer = session.peer;
    if (!peer) return;

    const clearVirtualFlags = () => {
      setVirtualDisplayRequested(false);
      setAdaptiveVirtualDisplay(false);
      lastVirtualSizeRef.current = null;
      sawActiveVirtualRef.current = false;
      lastSentLandscapeRef.current = null;
    };

    const offNotice = peer.on("notice", (n) => {
      if (n.code === "virtual_display_unavailable") {
        clearVirtualFlags();
      }
    });

    const offDisplayChanged = peer.on("display-changed", (displays, activeId) => {
      const active = displays.find((d) => d.id === activeId);
      if (active && (active.virtual || isSnugDisplay(active))) {
        sawActiveVirtualRef.current = true;
        lastSentLandscapeRef.current = active.width > active.height;
      } else if (active && sawActiveVirtualRef.current) {
        clearVirtualFlags();
      }
    });

    return () => {
      offNotice();
      offDisplayChanged();
    };
  }, [session.peer]);

  // Synchronize fullscreen state from DOM fullscreenchange and native desktop events; unlock keyboard on exit/unmount
  useEffect(() => {
    const onFsChange = () => {
      const active = Boolean(document.fullscreenElement);
      if (adapter.kind !== "desktop") {
        setFullscreen((prev) => {
          if (prev && !active) (navigator as NavigatorWithExtras).keyboard?.unlock?.();
          return active;
        });
      } else if (!active) {
        setFullscreen((prev) => {
          if (prev) (navigator as NavigatorWithExtras).keyboard?.unlock?.();
          return false;
        });
      }
    };
    document.addEventListener("fullscreenchange", onFsChange);

    const native = (window as unknown as { __IWR_NATIVE__?: NativeBridgeLike }).__IWR_NATIVE__;
    const offNative = native?.onEvent?.(({ event, payload }) => {
      if (event !== "viewer:fullscreen") return;
      let isFs: boolean | null = null;
      if (typeof payload === "boolean") {
        isFs = payload;
      } else if (payload && typeof payload === "object") {
        const p = payload as Record<string, unknown>;
        if (typeof p.on === "boolean") isFs = p.on;
        else if (typeof p.fullscreen === "boolean") isFs = p.fullscreen;
      }
      if (isFs === null) return;
      setFullscreen(isFs);
      if (!isFs) {
        (navigator as NavigatorWithExtras).keyboard?.unlock?.();
      }
    });

    const onNativeFs = (ev: Event) => {
      const detail = (ev as CustomEvent<{ fullscreen?: unknown }>).detail;
      if (typeof detail?.fullscreen !== "boolean") return;
      const isFs = detail.fullscreen;
      setFullscreen(isFs);
      if (!isFs) {
        (navigator as NavigatorWithExtras).keyboard?.unlock?.();
      }
    };
    window.addEventListener("iwr:native-fullscreen", onNativeFs);

    return () => {
      document.removeEventListener("fullscreenchange", onFsChange);
      window.removeEventListener("iwr:native-fullscreen", onNativeFs);
      offNative?.();
      (navigator as NavigatorWithExtras).keyboard?.unlock?.();
    };
  }, [adapter.kind]);

  // Auto-enter immersive fullscreen on native mobile Viewer mount (hiding iOS/iPadOS status bar) and restore on exit.
  // When pooled inside MobileSessionManager (onCollapseToHome present), MobileSessionManager owns fullscreen transitions centrally.
  useEffect(() => {
    if (onCollapseToHome) return;
    if (!isNativeMobileApp) return;
    if (!isActiveForeground) return;
    setFullscreen(true);
    void adapter.setFullscreen(true).catch(() => {});
    return () => {
      void adapter.setFullscreen(false).catch(() => {});
    };
  }, [adapter, isActiveForeground, isNativeMobileApp, onCollapseToHome]);

  const isConnected = session.peerState === "connected" || session.peerState === "reconnecting";
  const kbViewport = useKeyboardViewportState(isTouchMobile && isActiveForeground, viewerRootRef);

  // Dynamically toggle remote OS cursor compositing on mobile when switching between direct-touch and touchpad modes
  useEffect(() => {
    if (adapter.kind !== "mobile" || !isConnected || !session.peer) return;
    session.peer.setCursorShapeEnabled?.(touchMode !== "touchpad");
  }, [adapter.kind, isConnected, session.peer, touchMode]);
  const isClosed = session.peerState === "closed" || session.closedReason !== null;

  useEffect(() => {
    if (!isClosed) return;
    void adapter.clearLocalAuthSession?.(unlockAuthScopeId).catch(() => {});
  }, [adapter, isClosed, unlockAuthScopeId]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const clearScope = () => {
      void adapter.clearLocalAuthSession?.(unlockAuthScopeId).catch(() => {});
    };
    window.addEventListener("iwr:app-will-terminate", clearScope);
    window.addEventListener("pagehide", clearScope);
    window.addEventListener("beforeunload", clearScope);
    return () => {
      window.removeEventListener("iwr:app-will-terminate", clearScope);
      window.removeEventListener("pagehide", clearScope);
      window.removeEventListener("beforeunload", clearScope);
    };
  }, [adapter, unlockAuthScopeId]);
  const isStandaloneFileMode = session.params?.mode === "file";
  const isStandaloneTerminalMode = session.params?.mode === "terminal";
  const remoteLocked = isConnected && !isClosed && session.screenLockState?.locked === true;
  const lockStateKnown = !isConnected || isClosed || session.screenLockState !== null;

  useEffect(() => {
    if (
      !isConnected ||
      isClosed ||
      session.screenLockState !== null ||
      (!isStandaloneFileMode && !isStandaloneTerminalMode)
    ) {
      setLockProbeTimedOut(false);
      return;
    }
    const timer = window.setTimeout(() => {
      setLockProbeTimedOut(true);
    }, 120);
    return () => window.clearTimeout(timer);
  }, [isClosed, isConnected, isStandaloneFileMode, isStandaloneTerminalMode, session.peer, session.screenLockState]);

  const standaloneLockGateOpen =
    isConnected && !isClosed && !remoteLocked && (lockStateKnown || lockProbeTimedOut);
  const effectiveFilesOpen =
    !remoteLocked && (isStandaloneFileMode ? standaloneLockGateOpen : filesOpen);
  const effectiveTerminalOpen =
    !remoteLocked && (isStandaloneTerminalMode ? standaloneLockGateOpen : terminalOpen);
  const { isLandscape, toggleOrientation } = useViewerOrientation({
    adapter,
    loading: session.loading,
    mode: session.params?.mode,
    isClosed,
    active: isActiveForeground,
  });
  const stageReady =
    isStandaloneFileMode ||
    isStandaloneTerminalMode ||
    firstFramePainted ||
    connectSettled ||
    (streamDimensions.width > 0 && streamDimensions.height > 0);

  // Settle stage promptly if connected peer hasn't pushed a video frame yet (e.g. FakePeer in tests)
  useEffect(() => {
    if (session.peerState !== "connected" || isClosed || firstFramePainted) return;
    const timer = window.setTimeout(() => setConnectSettled(true), 220);
    return () => window.clearTimeout(timer);
  }, [session.peerState, isClosed, firstFramePainted]);

  // Cross-fade ConnectingOverlay out over 180ms once connected and stage is ready
  useEffect(() => {
    if (!isConnected || isClosed || !stageReady || overlayFadedOut) return;
    const timer = window.setTimeout(() => setOverlayFadedOut(true), 180);
    return () => window.clearTimeout(timer);
  }, [isConnected, isClosed, stageReady, overlayFadedOut]);
  const hostPlatform = session.hostInfo?.platform ?? session.params?.targetPlatform;
  const isMacHost = hostPlatform === "macos";
  const isMacSnugHost =
    isMacHost &&
    (Boolean(session.hostInfo?.capabilities?.snugCompanion) || session.displays.some(isSnugDisplay));
  const phonePreferLandscape = isPhone ? isLandscape : undefined;
  const measureOpts = useMemo<MeasureViewportOptions>(
    () => ({
      isMobileApp: isNativeMobileApp,
      isTouchMobile,
      preferLandscape: phonePreferLandscape,
      clarity: virtualDisplayClarity,
      isMacSnugHost,
      customSize: customVirtualSize,
    }),
    [customVirtualSize, isMacSnugHost, isNativeMobileApp, isTouchMobile, phonePreferLandscape, virtualDisplayClarity],
  );
  const permissions = session.hostInfo?.permissions;
  const canControl = isConnected && session.params?.mode === "control" && (permissions?.control ?? true);
  const filesPermitted = permissions?.files ?? true;
  const terminalPermitted = Boolean(permissions?.terminal ?? true);
  const showInSessionTerminal =
    session.params?.mode === "control" && session.hostInfo?.capabilities?.terminal !== false;
  const canDropFiles = session.peerState === "connected" && Boolean(permissions?.files) && !remoteLocked;
  const clipboardPermitted = permissions?.clipboard ?? true;
  const audioPermitted = permissions?.audio ?? false;

  const { audioBlocked, unlockAudio } = useRemoteAudio({
    peer: session.peer,
    connected: isConnected && !isClosed,
    permitted: audioPermitted,
    enabled: audioEnabled && isActiveForeground,
    adapter,
  });

  const prevForegroundAudioRef = useRef(isActiveForeground);
  useEffect(() => {
    const wasForeground = prevForegroundAudioRef.current;
    prevForegroundAudioRef.current = isActiveForeground;
    if (wasForeground === isActiveForeground) return;
    if (!audioEnabled || session.peerState !== "connected") return;
    session.peer?.setAudio(isActiveForeground);
  }, [audioEnabled, isActiveForeground, session.peer, session.peerState]);

  const authAllowsPassword = Boolean(
    session.auth && (session.auth.methods.includes("password") || session.auth.methods.length === 0),
  );
  const authSavedPwKeys = useMemo(
    () => [
      session.auth?.host.fingerprint,
      session.hostInfo?.fingerprint,
      session.params?.expectedFingerprint,
      session.params?.addr,
      session.peer?.connectedAddr,
      ...(session.params?.altAddrs ?? []),
    ],
    [
      session.auth?.host.fingerprint,
      session.hostInfo?.fingerprint,
      session.params?.expectedFingerprint,
      session.params?.addr,
      session.peer?.connectedAddr,
      session.params?.altAddrs,
    ],
  );

  useEffect(() => {
    if (!authAllowsPassword) {
      setHasSavedAuthPassword(false);
      setUnlockingSavedAuth(false);
      setSavedAuthError(null);
      return;
    }
    let alive = true;
    setSavedAuthError(null);
    setUnlockingSavedAuth(false);
    void hasSavedConnectionPassword(adapter, authSavedPwKeys).then(
      (hasSaved) => {
        if (alive) setHasSavedAuthPassword(hasSaved);
      },
      () => {
        if (alive) setHasSavedAuthPassword(false);
      },
    );
    return () => {
      alive = false;
    };
  }, [adapter, authAllowsPassword, authSavedPwKeys]);

  const handleUseSavedAuthPassword = useCallback(async () => {
    if (!session.auth || unlockingSavedAuth) return;
    setUnlockingSavedAuth(true);
    setSavedAuthError(null);
    try {
      const res = await resolveSavedConnectionPassword(
        adapter,
        session.settings,
        authSavedPwKeys,
        t("app.connect.authReasonSavedPassword"),
        { sessionScopeId: unlockAuthScopeId },
      );
      if (res.status === "ok") {
        session.submitPassword(res.password, true);
      } else if (res.status === "canceled") {
        setSavedAuthError(t("viewer.lock.authCanceled"));
      } else if (res.status === "error") {
        setSavedAuthError(res.message || t("app.connect.authFailed"));
      } else {
        setHasSavedAuthPassword(false);
      }
    } finally {
      setUnlockingSavedAuth(false);
    }
  }, [adapter, authSavedPwKeys, session, t, unlockAuthScopeId, unlockingSavedAuth]);
  const workbenchSupported = session.hostInfo?.capabilities?.windowWorkbench !== false;
  const canPrivacyCurtain = session.hostInfo?.capabilities?.privacyCurtain !== false;
  const activeDisplay =
    session.displays.find((d) => d.id === session.activeDisplayId) ?? session.displays[0] ?? null;
  const virtualDisplayActive =
    Boolean(activeDisplay && (activeDisplay.virtual || isSnugDisplay(activeDisplay))) || virtualDisplayRequested;
  const virtualDisplayKey = activeDisplay?.id ?? session.activeDisplayId ?? "__virtual__";

  useEffect(() => {
    if (!virtualDisplayActive) {
      setSummonDismissedDisplayId(null);
    }
  }, [virtualDisplayActive]);
  const canWakeVirtualDisplay =
    canControl &&
    (isMacSnugHost || hostPlatform === "macos" || Boolean(session.hostInfo?.capabilities?.virtualDisplay));
  const canCycleDisplay = session.displays.length > 1 || canWakeVirtualDisplay;
  const lockOverlayBlocking = remoteLocked && lockMode === "card";

  useEffect(() => {
    if (remoteLocked && !prevRemoteLockedRef.current) {
      setLockMode("card");
      setFilesOpen(false);
      setTerminalOpen(false);
      softInputRef.current?.blur();
      setKeyboardOpen(false);
    }
    prevRemoteLockedRef.current = remoteLocked;
  }, [remoteLocked]);

  const handleWakeDisplay = useCallback(() => {
    lastWakeAtRef.current = Date.now();
    session.peer?.wakeDisplay?.();
  }, [session.peer]);

  const triggerWakeDisplay = useCallback(() => {
    const peer = session.peer;
    if (!peer?.wakeDisplay) return;
    const now = Date.now();
    if (now - lastWakeAtRef.current < 1500) return;
    lastWakeAtRef.current = now;
    peer.wakeDisplay();
  }, [session.peer]);

  useEffect(() => {
    if (!isActiveForeground || !remoteLocked || lockOverlayBlocking) return;
    const stageEl = stageRef.current;
    const onStagePointerDown = () => {
      triggerWakeDisplay();
    };
    const onStageKeyDown = (e: KeyboardEvent) => {
      if (isLocalModalInputTarget(e.target)) return;
      if (
        e.target instanceof HTMLElement &&
        e.target.closest("button, a, .iwr-toolbar-wrap, .iwr-dock-bar, .iwr-island, .iwr-lock-pill")
      ) {
        return;
      }
      triggerWakeDisplay();
    };
    stageEl?.addEventListener("pointerdown", onStagePointerDown, { passive: true });
    window.addEventListener("keydown", onStageKeyDown, { passive: true });
    return () => {
      stageEl?.removeEventListener("pointerdown", onStagePointerDown);
      window.removeEventListener("keydown", onStageKeyDown);
    };
  }, [isActiveForeground, lockOverlayBlocking, remoteLocked, triggerWakeDisplay]);

  useEffect(() => {
    if (!remoteLocked || lockMode !== "pill") return;
    const stageEl = stageRef.current;
    if (!stageEl) return;
    const hidePill = () => setLockMode("hidden");
    stageEl.addEventListener("pointerdown", hidePill, { passive: true });
    stageEl.addEventListener("touchstart", hidePill, { passive: true });
    return () => {
      stageEl.removeEventListener("pointerdown", hidePill);
      stageEl.removeEventListener("touchstart", hidePill);
    };
  }, [lockMode, remoteLocked]);

  useEffect(() => {
    if (!session.secureDesktopNotice) {
      setSecureBannerDismissed(false);
      return;
    }
    setSecureBannerDismissed(false);
    const timer = window.setTimeout(() => {
      setSecureBannerDismissed(true);
    }, 8000);
    return () => window.clearTimeout(timer);
  }, [session.secureDesktopNotice]);
  const blockingOverlayOpen =
    effectiveFilesOpen ||
    effectiveTerminalOpen ||
    workbenchOpen ||
    toolbarMenuOpen ||
    mobileSheetOpen ||
    Boolean(session.auth) ||
    lockOverlayBlocking;
  const anyLocalOverlayOpen = blockingOverlayOpen || keyboardOpen;

  const triggerHaptic = useCallback(
    (kind: TouchHapticKind) => {
      if (adapter.triggerHaptic) {
        adapter.triggerHaptic(kind);
        return;
      }
      if (adapter.kind === "mobile" || isCoarseMobileWeb) {
        if (typeof navigator !== "undefined" && "vibrate" in navigator) {
          try {
            let durationMs: number;
            switch (kind) {
              case "medium":
                durationMs = 20;
                break;
              case "rigid":
                durationMs = 14;
                break;
              case "light":
                durationMs = 10;
                break;
              case "selection":
                durationMs = 5;
                break;
            }
            navigator.vibrate?.(durationMs);
          } catch {
            // Ignore if vibration API is unavailable
          }
        }
      }
    },
    [adapter, isCoarseMobileWeb],
  );

  const snugConsoleEnabled =
    isActiveForeground &&
    isConnected &&
    !isClosed &&
    canControl &&
    workbenchSupported &&
    virtualDisplayActive &&
    !isMacSnugHost;
  const otherOverlayBlocking =
    remoteLocked ||
    Boolean(session.auth) ||
    effectiveFilesOpen ||
    effectiveTerminalOpen ||
    mobileSheetOpen ||
    mobileRadialOpen ||
    toolbarMenuOpen ||
    keyboardOpen;
  const snugConsole = useSnugVirtualConsole({
    enabled: snugConsoleEnabled,
    peer: session.peer,
    displayKey: virtualDisplayKey,
    workbenchOpen,
    otherOverlayBlocking,
    onAutoOpenWorkbench: () => setWorkbenchOpen(true),
    onNotifyWindowSwitch: (win) => {
      session.notify(
        "info",
        t("viewer.snugBar.switchedApp", { name: win.appName || win.title }),
        undefined,
        "snug_window_switched",
      );
    },
    onHaptic: triggerHaptic,
  });

  useEffect(() => {
    const peer = session.peer;
    if (!peer) {
      setHostAuthDialog(null);
      return;
    }
    setHostAuthDialog(peer.hostAuthDialog ?? { active: false, canInteract: false });
    return peer.on("host-auth-dialog-changed", (next) => {
      setHostAuthDialog(next);
    });
  }, [session.peer]);

  useEffect(() => {
    const active = Boolean(hostAuthDialog?.active);
    const dialogId = hostAuthDialog?.dialogId;
    const prev = prevHostAuthRef.current;
    prevHostAuthRef.current = { active, dialogId };
    if (!effectiveTerminalOpen || !active) return;
    if (!prev.active || (dialogId !== undefined && dialogId !== prev.dialogId)) {
      triggerHaptic("medium");
    }
  }, [effectiveTerminalOpen, hostAuthDialog?.active, hostAuthDialog?.dialogId, triggerHaptic]);

  const handleHostAuthDialogAction = useCallback(
    async (op: HostAuthDialogOp, dialogId?: number): Promise<HostAuthDialogActionResultPayload> => {
      const peer = session.peer;
      if (!peer?.performHostAuthDialogAction) {
        return { reqId: "", ok: false, active: Boolean(hostAuthDialog?.active), error: "unsupported" };
      }
      return peer.performHostAuthDialogAction(op, dialogId);
    },
    [hostAuthDialog?.active, session.peer],
  );

  // Dynamically sync textFocus capability on mobile / coarse touch mobile web
  useEffect(() => {
    if ((!isMobileApp && !isCoarseMobileWeb) || !isConnected || !session.peer) return;
    session.peer.setTextFocusEnabled?.(canControl);
  }, [canControl, isCoarseMobileWeb, isConnected, isMobileApp, session.peer]);

  const autoKeyboard = useAutoSoftKeyboard({
    enabled:
      isActiveForeground &&
      (isMobileApp || isCoarseMobileWeb) &&
      canControl &&
      !isClosed &&
      !isStandaloneFileMode &&
      !isStandaloneTerminalMode,
    mode: keyboardPopupMode,
    keyboardOpen,
    setKeyboardOpen,
    softInputRef,
    isComposingRef: softKeyboardComposingRef,
    blockingOverlayOpen,
    isMobileWebFallbackEligible: isCoarseMobileWeb && !isMobileApp,
    onFocusCaretTarget: (pt) => {
      if (!pt) {
        setFocusCaretTarget(null);
        return;
      }
      focusCaretSeqRef.current += 1;
      setFocusCaretTarget({ x: pt.x, y: pt.y, seq: focusCaretSeqRef.current });
    },
    onHaptic: triggerHaptic,
  });

  const autoKeyboardOpenSourceRef = useRef(autoKeyboard.openSource);
  autoKeyboardOpenSourceRef.current = autoKeyboard.openSource;
  const dismissKeyboardManuallyRef = useRef(autoKeyboard.dismissKeyboardManually);
  dismissKeyboardManuallyRef.current = autoKeyboard.dismissKeyboardManually;

  useEffect(() => {
    userSessionKeyboardOverrideRef.current = null;
    lastSettingsPopupModeRef.current = null;
  }, [sessionId]);

  const settingsPopupMode: KeyboardPopupMode | null = session.settings
    ? (session.settings.viewer.keyboardPopupMode ?? "auto")
    : null;
  useEffect(() => {
    if (settingsPopupMode === null) {
      if (
        isTouchMobile &&
        peripherals.hasExternalPeripheral &&
        userSessionKeyboardOverrideRef.current === null &&
        keyboardPopupModeRef.current !== "manual"
      ) {
        setKeyboardPopupMode("manual");
      }
      return;
    }

    const savedMode = settingsPopupMode;
    if (lastSettingsPopupModeRef.current !== null && lastSettingsPopupModeRef.current !== savedMode) {
      userSessionKeyboardOverrideRef.current = savedMode;
    }
    lastSettingsPopupModeRef.current = savedMode;

    const autoManualForPeripheral =
      isTouchMobile &&
      peripherals.hasExternalPeripheral &&
      userSessionKeyboardOverrideRef.current === null;
    const effectiveMode: KeyboardPopupMode =
      userSessionKeyboardOverrideRef.current ?? (autoManualForPeripheral ? "manual" : savedMode);

    if (keyboardPopupModeRef.current !== effectiveMode) {
      setKeyboardPopupMode(effectiveMode);
    }
    if (
      autoManualForPeripheral &&
      keyboardOpenRef.current &&
      autoKeyboardOpenSourceRef.current === "auto"
    ) {
      dismissKeyboardManuallyRef.current();
    }
  }, [isTouchMobile, peripherals.hasExternalPeripheral, sessionId, settingsPopupMode]);

  useEffect(() => {
    session.onTextInputFocus((focusState) => {
      autoKeyboard.handleTextInputFocus(focusState);
    });
    return () => session.onTextInputFocus(null);
  }, [autoKeyboard.handleTextInputFocus, session.onTextInputFocus]);

  const handleWakeAndDirectInput = useCallback(() => {
    if (typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
    keysinkRef.current?.blur();
    softInputRef.current?.blur();
    handleWakeDisplay();
    setLockMode("pill");
    if (isTouchMobile) {
      autoKeyboard.dismissKeyboardManually();
      return;
    }
    if (session.params?.mode === "control") {
      keysinkRef.current?.focus({ preventScroll: true });
    }
  }, [autoKeyboard.dismissKeyboardManually, handleWakeDisplay, isTouchMobile, session.params?.mode]);

  const handleOpenUnlock = useCallback(() => {
    autoKeyboard.dismissKeyboardManually();
    if (typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
      document.activeElement.blur();
    }
    keysinkRef.current?.blur();
    softInputRef.current?.blur();
    setLockMode("card");
  }, [autoKeyboard.dismissKeyboardManually]);

  // Prevent browser/WebView Back/Forward navigation on Mouse buttons 3 & 4 while viewer is foregrounded.
  useEffect(() => {
    if (!isActiveForeground) return;
    const suppressHistoryNav = (e: MouseEvent) => {
      if (e.button === 3 || e.button === 4) {
        e.preventDefault();
      }
    };
    window.addEventListener("mouseup", suppressHistoryNav, true);
    window.addEventListener("auxclick", suppressHistoryNav, true);
    return () => {
      window.removeEventListener("mouseup", suppressHistoryNav, true);
      window.removeEventListener("auxclick", suppressHistoryNav, true);
    };
  }, [isActiveForeground]);

  const prevActiveForegroundRef = useRef(isActiveForeground);
  useEffect(() => {
    const wasForeground = prevActiveForegroundRef.current;
    prevActiveForegroundRef.current = isActiveForeground;
    if (!wasForeground || isActiveForeground) return;

    session.peer?.sendInput({ t: "reset" });
    releaseStickyRef.current?.();
    autoKeyboard.dismissKeyboardManually();
    closeMobileSheetRef.current?.();
    setMobileSheetOpen(false);
    closeToolbarMenuRef.current?.();
    setToolbarMenuOpen(false);
    setWorkbenchOpen(false);
    if (
      typeof document !== "undefined" &&
      document.activeElement instanceof HTMLElement &&
      viewerRootRef.current?.contains(document.activeElement)
    ) {
      document.activeElement.blur();
    }
  }, [autoKeyboard.dismissKeyboardManually, isActiveForeground, session.peer]);

  // Auto-focus keysink on desktop whenever connected with no local overlay open (including when drawers/sheets/menus close).
  // On mobile/iPadOS, focusing an <input> pops up the virtual keyboard / predictive bar; hardware Magic Keyboard works on window directly.
  useEffect(() => {
    if (isTouchMobile || !isActiveForeground) return;
    if (session.peerState !== "connected" || !canControl || anyLocalOverlayOpen) return;
    keysinkRef.current?.focus({ preventScroll: true });
  }, [isTouchMobile, isActiveForeground, session.peerState, canControl, anyLocalOverlayOpen]);

  // Capture Escape when any local viewer overlay is open so it closes locally without leaking to the remote host.
  // CRITICAL: Never intercept or swallow Escape when effectiveTerminalOpen is true so vim/htop/less inside the PTY receive \x1b!
  useEffect(() => {
    if (!isActiveForeground || effectiveTerminalOpen) return;
    if (!toolbarMenuOpen && !mobileSheetOpen && !workbenchOpen && !effectiveFilesOpen && !keyboardOpen) return;
    const onEscapeCapture = (e: KeyboardEvent) => {
      if (!isActiveForeground || effectiveTerminalOpen) return;
      if ((e.key !== "Escape" && e.code !== "Escape") || e.isComposing) return;
      if (document.querySelector(".iwr-select-menu")) return;
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      if (toolbarMenuOpen) {
        closeToolbarMenuRef.current?.();
        setToolbarMenuOpen(false);
      } else if (mobileSheetOpen) {
        closeMobileSheetRef.current?.();
        setMobileSheetOpen(false);
      } else if (workbenchOpen) {
        setWorkbenchOpen(false);
      } else if (effectiveFilesOpen) {
        if (isStandaloneFileMode) {
          handleDisconnect();
        } else {
          setFilesOpen(false);
        }
      } else if (keyboardOpen) {
        autoKeyboard.dismissKeyboardManually();
      }
    };
    window.addEventListener("keydown", onEscapeCapture, true);
    return () => window.removeEventListener("keydown", onEscapeCapture, true);
  }, [
    autoKeyboard.dismissKeyboardManually,
    effectiveTerminalOpen,
    isActiveForeground,
    toolbarMenuOpen,
    mobileSheetOpen,
    workbenchOpen,
    effectiveFilesOpen,
    isStandaloneFileMode,
    keyboardOpen,
    handleDisconnect,
  ]);

  // Prevent screen dimming / OS auto-lock while foregrounded & connected and release cleanly on background/disconnect/unmount
  useScreenWakeLock(adapter, isActiveForeground && isConnected && !isClosed);

  // Always report viewport on connect and on debounced resize / orientation changes
  useEffect(() => {
    const peer = session.peer;
    if (!isActiveForeground || !peer || !isConnected || isClosed || !session.hostInfo || typeof peer.reportViewport !== "function") return;

    const reportNow = () => {
      const vp = measureStageViewport(stageRef.current, measureOpts);
      const prev = lastReportedViewportRef.current;
      const prevForThisPeer =
        prev && prev.peer === peer
          ? { width: prev.width, height: prev.height, scaleFactor: prev.scaleFactor }
          : null;
      if (
        !shouldEmitViewportUpdate(prevForThisPeer, vp, {
          lockSteadyState: isMacHost || isMobileApp || isCoarseMobileWeb,
          keyboardOpen: keyboardOpenRef.current,
        })
      ) {
        return;
      }
      lastReportedViewportRef.current = { peer, ...vp };
      peer.reportViewport?.(vp);
    };

    reportNow();

    let timer: ReturnType<typeof setTimeout> | null = null;
    const scheduleReport = () => {
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        reportNow();
      }, VIRTUAL_RESIZE_DEBOUNCE_MS);
    };

    window.addEventListener("resize", scheduleReport);
    window.addEventListener("orientationchange", scheduleReport);

    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && stageRef.current) {
      ro = new ResizeObserver(scheduleReport);
      ro.observe(stageRef.current);
    }

    return () => {
      if (timer !== null) clearTimeout(timer);
      window.removeEventListener("resize", scheduleReport);
      window.removeEventListener("orientationchange", scheduleReport);
      ro?.disconnect();
    };
  }, [
    isActiveForeground,
    isClosed,
    isCoarseMobileWeb,
    isConnected,
    isMacHost,
    isMobileApp,
    measureOpts,
    session.hostInfo,
    session.peer,
  ]);

  // Initial virtual display / Mac Snug companion synergy & privacy curtain setup upon connection
  useEffect(() => {
    const peer = session.peer;
    if (!peer || !isConnected || isClosed || !session.hostInfo || !canControl || !session.params) return;
    if (lockOverlayBlocking) return;
    if (configuredPeerRef.current === peer) return;
    configuredPeerRef.current = peer;

    if (session.params.virtualDisplay) {
      const preset = session.params.virtualDisplay;
      const isAdaptive = preset === "auto";
      const spec = resolveVirtualDisplaySpec(preset, stageRef.current, measureOpts);
      sawActiveVirtualRef.current = Boolean(
        session.displays.find((d) => d.id === session.activeDisplayId && (d.virtual || isSnugDisplay(d))),
      );
      lastSentLandscapeRef.current = spec.width > spec.height;
      setVirtualDisplayPreset(preset);
      setAdaptiveVirtualDisplay(isAdaptive);
      setVirtualDisplayRequested(true);
      setScaleMode("fit");
      if (isAdaptive) {
        lastVirtualSizeRef.current = {
          width: spec.width,
          height: spec.height,
          scaleFactor: spec.scaleFactor,
        };
      }
      peer.configureVirtualDisplay({
        action: "ensure",
        preset: spec.preset,
        clarity: spec.clarity,
        width: spec.width,
        height: spec.height,
        scaleFactor: spec.scaleFactor,
      });
    }

    if (session.params.privacy && canPrivacyCurtain) {
      peer.setPrivacyCurtain(true);
    }
  }, [
    canControl,
    canPrivacyCurtain,
    isClosed,
    isConnected,
    isMacSnugHost,
    lockOverlayBlocking,
    measureOpts,
    session.activeDisplayId,
    session.displays,
    session.hostInfo,
    session.params,
    session.peer,
  ]);

  // Live debounced resize / orientation sync when adaptive virtual display is active
  useEffect(() => {
    const peer = session.peer;
    if (!isActiveForeground || !peer || !isConnected || isClosed || !canControl || !adaptiveVirtualDisplay) return;
    const isMacHost = hostPlatform === "macos" || isMacSnugHost;

    let timer: ReturnType<typeof setTimeout> | null = null;
    const scheduleResize = () => {
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        if (isMacHost && !sawActiveVirtualRef.current) {
          return;
        }
        const phys = measureVirtualDisplayPhysical(stageRef.current, measureOpts);
        const nextLandscape = phys.width > phys.height;
        if (isPhone && nextLandscape !== isLandscape) {
          return;
        }
        const prev = lastVirtualSizeRef.current;
        if (isMacHost) {
          if (lastSentLandscapeRef.current === nextLandscape) {
            return;
          }
          lastSentLandscapeRef.current = nextLandscape;
        } else if (keyboardOpenRef.current && prev && prev.width > prev.height === nextLandscape) {
          return;
        }
        if (
          prev &&
          prev.width === phys.width &&
          prev.height === phys.height &&
          prev.scaleFactor === phys.scaleFactor
        ) {
          return;
        }
        lastVirtualSizeRef.current = phys;
        lastSentLandscapeRef.current = nextLandscape;
        peer.configureVirtualDisplay({
          action: "resize",
          preset: "auto",
          clarity: virtualDisplayClarity,
          width: phys.width,
          height: phys.height,
          scaleFactor: phys.scaleFactor,
        });
      }, VIRTUAL_RESIZE_DEBOUNCE_MS);
    };

    if (isPhone && lastSentLandscapeRef.current !== null && lastSentLandscapeRef.current !== isLandscape) {
      scheduleResize();
    }

    window.addEventListener("resize", scheduleResize);
    window.addEventListener("orientationchange", scheduleResize);

    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && stageRef.current) {
      ro = new ResizeObserver(scheduleResize);
      ro.observe(stageRef.current);
    }

    return () => {
      if (timer !== null) clearTimeout(timer);
      window.removeEventListener("resize", scheduleResize);
      window.removeEventListener("orientationchange", scheduleResize);
      ro?.disconnect();
    };
  }, [
    adaptiveVirtualDisplay,
    canControl,
    hostPlatform,
    isActiveForeground,
    isClosed,
    isConnected,
    isLandscape,
    isMacSnugHost,
    isPhone,
    measureOpts,
    session.peer,
  ]);

  const sendInput = useCallback(
    (evt: InputEvent) => {
      session.peer?.sendInput(evt);
    },
    [session.peer],
  );

  const handleThreeFingerSwipeUp = useCallback(() => {
    if (!workbenchSupported) return;
    triggerHaptic("light");
    setWorkbenchOpen(true);
  }, [triggerHaptic, workbenchSupported]);

  useEffect(() => {
    if (!remoteLocked) setLockMode("card");
  }, [remoteLocked]);

  const { syncNow, pullNow, pasteToRemote, pasteImageBlobToRemote, markRemoteCopy } = useClipboardSync({
    active: isActiveForeground,
    connected: isConnected,
    autoSync: session.settings?.clipboardSync ?? true,
    permitted: clipboardPermitted,
    peer: session.peer,
    onRemoteClipboard: session.onRemoteClipboard,
    onRemoteClipboardImage: session.onRemoteClipboardImage,
    notify: session.notify,
  });

  const sendRemotePasteChord = useCallback(() => {
    const mod = isMacHost ? "MetaLeft" : "ControlLeft";
    sendInput({ t: "kd", code: mod });
    sendInput({ t: "kd", code: "KeyV" });
    sendInput({ t: "ku", code: "KeyV" });
    sendInput({ t: "ku", code: mod });
    releaseStickyRef.current?.();
  }, [isMacHost, sendInput]);

  const shortcutCaptureEligible =
    adapter.kind === "desktop" &&
    canControl &&
    isActiveForeground &&
    !isClosed &&
    !session.auth &&
    !effectiveTerminalOpen &&
    !lockOverlayBlocking &&
    !anyLocalOverlayOpen &&
    !localModalInputFocused;

  // Track local modal/drawer input focus so native shortcut grab pauses while typing in local controls.
  useEffect(() => {
    if (adapter.kind !== "desktop" || typeof document === "undefined") return;
    const syncLocalModalFocus = (target: EventTarget | null) => {
      setLocalModalInputFocused(isLocalModalInputTarget(target));
    };
    syncLocalModalFocus(document.activeElement);
    const onFocusIn = (e: FocusEvent) => {
      syncLocalModalFocus(e.target ?? document.activeElement);
    };
    const onFocusOut = (e: FocusEvent) => {
      syncLocalModalFocus(e.relatedTarget);
    };
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("focusout", onFocusOut);
    return () => {
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("focusout", onFocusOut);
    };
  }, [adapter.kind]);

  // Subscribe to native desktop shortcut-grab state pushes (active, escape-paused, permission missing).
  useEffect(() => {
    if (adapter.kind !== "desktop" || typeof adapter.onShortcutGrabState !== "function") return;
    return adapter.onShortcutGrabState((next) => {
      setShortcutGrabState(next);
    });
  }, [adapter]);

  // Sync enabled + captureEligible to native desktop shell whenever eligibility or preference changes.
  useEffect(() => {
    if (adapter.kind !== "desktop" || typeof adapter.setShortcutGrabState !== "function") return;
    void adapter
      .setShortcutGrabState({
        enabled: shortcutGrabEnabled,
        captureEligible: shortcutCaptureEligible,
      })
      .catch(() => {});
  }, [adapter, shortcutGrabEnabled, shortcutCaptureEligible]);

  // Always release native shortcut grab cleanly on Viewer unmount.
  useEffect(() => {
    if (adapter.kind !== "desktop" || typeof adapter.setShortcutGrabState !== "function") return;
    return () => {
      void adapter.setShortcutGrabState?.({ captureEligible: false }).catch(() => {});
    };
  }, [adapter]);

  useKeyboardCapture({
    active: canControl && isActiveForeground && !session.auth && !effectiveTerminalOpen && !lockOverlayBlocking,
    send: sendInput,
    onAfterKey: () => releaseStickyRef.current?.(),
    swapCmdCtrl,
    isMacHost,
    onPasteShortcut: (trigger) => void pasteToRemote(trigger, { explicitLocal: false }),
    onCopyShortcut: markRemoteCopy,
    onHardwareKeyDown: () => {
      if (isMobileApp || isCoarseMobileWeb) {
        peripherals.notifyRuntimePeripheral("keyboard");
        autoKeyboard.handleHardwareKeyDown();
      }
    },
  });

  useEffect(() => {
    if (!isActiveForeground) return;
    const canInterceptRemotePaste =
      canControl &&
      clipboardPermitted &&
      !isClosed &&
      !session.auth &&
      !lockOverlayBlocking &&
      !effectiveTerminalOpen;
    if (!canInterceptRemotePaste) {
      postNativePasteSinkActive(false);
      return;
    }

    let lastActive: boolean | null = null;
    const syncPasteSink = (target: EventTarget | null) => {
      const nextActive = isRemotePasteAllowedTarget(target);
      if (lastActive !== nextActive) {
        lastActive = nextActive;
        postNativePasteSinkActive(nextActive);
      }
    };

    syncPasteSink(typeof document !== "undefined" ? document.activeElement : null);

    const onFocusIn = (e: FocusEvent) => {
      syncPasteSink(e.target ?? (typeof document !== "undefined" ? document.activeElement : null));
    };
    const onFocusOut = (e: FocusEvent) => {
      syncPasteSink(e.relatedTarget);
    };
    const onNativePaste = () => {
      if (typeof document !== "undefined" && !isRemotePasteAllowedTarget(document.activeElement)) return;
      void pasteToRemote(sendRemotePasteChord, { explicitLocal: true });
    };
    const onWindowPaste = (e: ClipboardEvent) => {
      if (e.defaultPrevented) return;
      if (!isRemotePasteAllowedTarget(e.target)) return;
      if (typeof document !== "undefined" && !isRemotePasteAllowedTarget(document.activeElement)) return;
      const imageFile = extractClipboardImageFile(e.clipboardData);
      if (!imageFile) return;
      e.preventDefault();
      void pasteImageBlobToRemote(imageFile, sendRemotePasteChord);
    };
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("focusout", onFocusOut);
    window.addEventListener("iwr:native-paste", onNativePaste);
    window.addEventListener("paste", onWindowPaste);
    return () => {
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("focusout", onFocusOut);
      window.removeEventListener("iwr:native-paste", onNativePaste);
      window.removeEventListener("paste", onWindowPaste);
      postNativePasteSinkActive(false);
    };
  }, [
    canControl,
    clipboardPermitted,
    effectiveTerminalOpen,
    isActiveForeground,
    isClosed,
    lockOverlayBlocking,
    pasteImageBlobToRemote,
    pasteToRemote,
    sendRemotePasteChord,
    session.auth,
  ]);

  const persistViewerPatch = (
    patch: Partial<{
      scaleMode: ScaleMode;
      showStats: boolean;
      touchMode: TouchMode;
      keyboardPopupMode: KeyboardPopupMode;
      outputScalePermille: OutputScalePermille;
      shortcutGrabEnabled: boolean;
    }>,
  ) => {
    if (!session.settings) return;
    void adapter.updateSettings({ viewer: { ...session.settings.viewer, ...patch } }).catch(() => {});
  };

  const handleToggleShortcutGrab = () => {
    if (shortcutGrabState?.pausedByEscape) {
      setShortcutGrabEnabled(true);
      persistViewerPatch({ shortcutGrabEnabled: true });
      void adapter
        .setShortcutGrabState?.({
          enabled: true,
          captureEligible: shortcutCaptureEligible,
          pausedByEscape: false,
        })
        .catch(() => {});
      return;
    }
    const next = !shortcutGrabEnabled;
    setShortcutGrabEnabled(next);
    persistViewerPatch({ shortcutGrabEnabled: next });
    void adapter
      .setShortcutGrabState?.({
        enabled: next,
        captureEligible: shortcutCaptureEligible,
        pausedByEscape: false,
      })
      .catch(() => {});
  };

  const handleOpenShortcutGrabPermission = () => {
    void adapter.host?.openOsPermissionSettings("accessibility").catch(() => {});
  };

  const handleOutputScalePermille = (next: OutputScalePermille) => {
    setOutputScalePermille(next);
    if (session.peer) {
      lastPushedOutputScaleRef.current = { peer: session.peer, scale: next };
      session.peer.setOutputScalePermille?.(next);
    }
    persistViewerPatch({ outputScalePermille: next });
  };

  const handleScaleMode = (next: ScaleMode) => {
    setScaleMode(next);
    persistViewerPatch({ scaleMode: next });
  };

  const handleTouchMode = (next: TouchMode) => {
    setTouchMode(next);
    persistViewerPatch({ touchMode: next });
  };

  const handleKeyboardPopupMode = (next: KeyboardPopupMode) => {
    userSessionKeyboardOverrideRef.current = next;
    lastSettingsPopupModeRef.current = next;
    if (next !== "manual") {
      autoKeyboard.resetHardwareKeyboardSuppression();
    }
    setKeyboardPopupMode(next);
    persistViewerPatch({ keyboardPopupMode: next });
  };

  const handleToggleStats = () => {
    const next = !showStats;
    setShowStats(next);
    persistViewerPatch({ showStats: next });
  };

  const handleQualityChange = (next: QualitySettings) => {
    setQuality(next);
    if (session.peer) {
      lastPushedQualityRef.current = { peer: session.peer, quality: next };
      session.peer.setQuality(next);
    }
    void adapter.updateSettings({ quality: next }).catch(() => {});
  };

  const handleToggleAudio = () => {
    const next = !audioEnabled;
    userAudioPrefRef.current = next;
    if (next) {
      primeRemoteAudioContext();
    }
    setAudioEnabled(next);
    session.peer?.setAudio(next);
  };

  const handleSelectDisplay = (id: string) => {
    const target = session.displays.find((d) => d.id === id);
    if (!target || (!target.virtual && !isSnugDisplay(target))) {
      setVirtualDisplayRequested(false);
      setAdaptiveVirtualDisplay(false);
      lastVirtualSizeRef.current = null;
      sawActiveVirtualRef.current = false;
      lastSentLandscapeRef.current = null;
    } else {
      setVirtualDisplayRequested(true);
      setAdaptiveVirtualDisplay(isSnugDisplay(target) || virtualDisplayPreset === "auto");
      sawActiveVirtualRef.current = true;
      lastSentLandscapeRef.current = target.width > target.height;
      if (target.virtual && !isMacSnugHost && hostPlatform !== "macos" && virtualDisplayPreset === "auto") {
        lastVirtualSizeRef.current = null;
      }
    }
    session.peer?.selectDisplay(id);
  };

  const handleConfigureVirtualDisplay = (
    choice: VirtualDisplayPreset | "remove",
    nextClarity?: VirtualDisplayClarity,
    nextCustom?: CustomVirtualDisplaySize,
  ) => {
    if (!session.peer || !canControl) return;
    if (choice === "remove") {
      setAdaptiveVirtualDisplay(false);
      setVirtualDisplayRequested(false);
      lastVirtualSizeRef.current = null;
      sawActiveVirtualRef.current = false;
      lastSentLandscapeRef.current = null;
      session.peer.configureVirtualDisplay({ action: "remove" });
      return;
    }
    const effectiveClarity = nextClarity ?? virtualDisplayClarity;
    const effectiveCustom = nextCustom ?? customVirtualSize;
    if (nextClarity && nextClarity !== virtualDisplayClarity) {
      setVirtualDisplayClarity(nextClarity);
      saveVirtualDisplayClarity(nextClarity);
    }
    if (nextCustom) {
      setCustomVirtualSize(nextCustom);
      saveCustomVirtualDisplaySize(nextCustom);
    }
    setVirtualDisplayPreset(choice);
    const spec = resolveVirtualDisplaySpec(choice, stageRef.current, {
      ...measureOpts,
      clarity: effectiveClarity,
      customSize: effectiveCustom,
    });
    const isAdaptive = choice === "auto";
    const action = virtualDisplayActive && !isMacSnugHost ? "resize" : "ensure";
    if (action === "ensure") {
      sawActiveVirtualRef.current = false;
    }
    lastSentLandscapeRef.current = spec.width > spec.height;
    setAdaptiveVirtualDisplay(isAdaptive);
    setVirtualDisplayRequested(true);
    setScaleMode("fit");
    if (isAdaptive) {
      lastVirtualSizeRef.current = {
        width: spec.width,
        height: spec.height,
        scaleFactor: spec.scaleFactor,
      };
    } else {
      lastVirtualSizeRef.current = null;
    }
    session.peer.configureVirtualDisplay({
      action,
      preset: spec.preset,
      clarity: spec.clarity,
      width: spec.width,
      height: spec.height,
      scaleFactor: spec.scaleFactor,
    });
  };

  const handleToggleVirtualDisplay = () => {
    if (!session.peer || !canControl) return;
    if (virtualDisplayActive) {
      const physical =
        session.displays.find((d) => d.primary && !isSnugDisplay(d) && !d.virtual) ??
        session.displays.find((d) => !isSnugDisplay(d) && !d.virtual);
      if ((activeDisplay && isSnugDisplay(activeDisplay)) || isMacSnugHost) {
        if (physical) {
          handleSelectDisplay(physical.id);
          return;
        }
      }
      handleConfigureVirtualDisplay("remove");
      return;
    }
    if (isMacSnugHost || hostPlatform === "macos") {
      const phys = measureVirtualDisplayPhysical(stageRef.current, measureOpts);
      const snugDisp = findMatchingSnugDisplay(session.displays, phys);
      if (snugDisp) {
        sawActiveVirtualRef.current = true;
        setAdaptiveVirtualDisplay(true);
        setVirtualDisplayRequested(true);
        setScaleMode("fit");
        lastVirtualSizeRef.current = phys;
        lastSentLandscapeRef.current = snugDisp.width > snugDisp.height;
        session.peer.selectDisplay(snugDisp.id);
        return;
      }
      handleConfigureVirtualDisplay(virtualDisplayPreset);
      return;
    }
    handleConfigureVirtualDisplay(virtualDisplayPreset);
  };

  const handleCycleDisplay = (delta: 1 | -1 = 1) => {
    if (session.displays.length > 1) {
      const curIdx = session.displays.findIndex((d) => d.id === (activeDisplay?.id ?? session.activeDisplayId));
      const base = curIdx >= 0 ? curIdx : 0;
      const nextIdx = (base + delta + session.displays.length) % session.displays.length;
      const target = session.displays[nextIdx];
      if (!target) return;
      handleSelectDisplay(target.id);
      triggerHaptic("medium");
      session.notify(
        "info",
        t("viewer.display.switched", { name: target.name, index: nextIdx + 1, total: session.displays.length }),
        undefined,
        "display_switched",
      );
      return;
    }
    if (canWakeVirtualDisplay) {
      triggerHaptic("medium");
      handleToggleVirtualDisplay();
    }
  };

  const handleTogglePrivacy = () => {
    if (!session.peer || !canControl || !canPrivacyCurtain) return;
    session.peer.setPrivacyCurtain(!session.privacyCurtain);
  };

  const handleCaptureScreenshot = useCallback(async () => {
    if (!session.peer || capturingScreenshot) return;
    setCapturingScreenshot(true);
    let sink: FileSink | null = null;
    try {
      const shot = await session.peer.captureScreenshot();
      const bytes = fromBase64(shot.dataB64);
      const stamp = new Date().toISOString().replace(/[:.]/g, "-");
      sink = await adapter.createDownloadSink(`iwRemote-screenshot-${stamp}.png`, bytes.byteLength);
      await sink.write(bytes);
      const savedPath = await sink.close();
      if (savedPath && adapter.revealDownload) {
        const reveal = adapter.revealDownload.bind(adapter);
        session.notify("info", t("viewer.screenshot.saved"), {
          label: t("viewer.files.reveal"),
          onClick: () => reveal(savedPath),
        });
      } else {
        session.notify("info", t("viewer.screenshot.saved"));
      }
    } catch (err) {
      await sink?.abort().catch(() => {});
      session.notify(
        "error",
        t("viewer.screenshot.failed", { error: err instanceof Error ? err.message : String(err) }),
      );
    } finally {
      setCapturingScreenshot(false);
    }
  }, [adapter, capturingScreenshot, session, t]);

  const handleToggleFullscreen = useCallback(async () => {
    const next = !fullscreen;
    const nav = navigator as NavigatorWithExtras;
    if (adapter.kind === "desktop" || (adapter.kind === "mobile" && adapter.platform === "ios")) {
      try {
        await adapter.setFullscreen(next);
      } catch {
        if (adapter.kind === "desktop") return;
      }
      setFullscreen(next);
      if (next) {
        await nav.keyboard?.lock?.()?.catch?.(() => {});
      } else {
        nav.keyboard?.unlock?.();
      }
      return;
    }
    await adapter.setFullscreen(next).catch(() => {});
    const actual = Boolean(document.fullscreenElement);
    setFullscreen(actual);
    if (actual) {
      await nav.keyboard?.lock?.()?.catch?.(() => {});
    } else {
      nav.keyboard?.unlock?.();
    }
  }, [adapter, fullscreen]);

  // Allow pressing F11 to toggle fullscreen ON and OFF in all modes without leaking F11 to remote.
  useEffect(() => {
    if (!isActiveForeground) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.key !== "F11" && e.code !== "F11") || e.isComposing) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (!e.repeat) {
        void handleToggleFullscreen();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [handleToggleFullscreen, isActiveForeground]);

  const handleToggleGameMode = () => {
    const stageEl = stageRef.current;
    if (gameMode || (stageEl && document.pointerLockElement === stageEl)) {
      document.exitPointerLock?.();
      setGameMode(false);
      return;
    }
    if (!stageEl || typeof stageEl.requestPointerLock !== "function") {
      setGameMode(false);
      session.notify("warn", t("viewer.toolbar.gameModeUnsupported"));
      return;
    }
    setGameMode(true);
    let settled = false;
    const onLockAttemptDone = () => {
      if (settled) return;
      settled = true;
      document.removeEventListener("pointerlockchange", onLockAttemptDone);
      document.removeEventListener("pointerlockerror", onLockAttemptDone);
    };
    document.addEventListener("pointerlockchange", onLockAttemptDone);
    document.addEventListener("pointerlockerror", onLockAttemptDone);

    Promise.resolve(stageEl.requestPointerLock())
      .then(() => {
        if (document.pointerLockElement === stageEl) {
          session.notify("info", t("viewer.toolbar.gameModeHint"));
          return;
        }
        window.setTimeout(() => {
          if (settled) return;
          if (document.pointerLockElement === stageEl) {
            onLockAttemptDone();
            session.notify("info", t("viewer.toolbar.gameModeHint"));
          } else {
            onLockAttemptDone();
            setGameMode(false);
            session.notify("warn", t("viewer.toolbar.gameModeUnsupported"));
          }
        }, 120);
      })
      .catch(() => {
        onLockAttemptDone();
        setGameMode(false);
        session.notify("warn", t("viewer.toolbar.gameModeUnsupported"));
      });
  };

  const handleToggleKeyboard = () => {
    if (!keyboardOpen) {
      setTerminalOpen(false);
    }
    autoKeyboard.toggleKeyboardFromUi();
  };

  const handleToggleFiles = () => {
    if (remoteLocked) {
      setLockMode("card");
      return;
    }
    setFilesOpen((prev) => {
      const next = !prev;
      if (next) setTerminalOpen(false);
      return next;
    });
  };

  const handleToggleTerminal = () => {
    if (remoteLocked) {
      setLockMode("card");
      return;
    }
    setTerminalOpen((prev) => {
      const next = !prev;
      if (next) {
        setFilesOpen(false);
        setWorkbenchOpen(false);
        if (keyboardOpen) {
          softInputRef.current?.blur();
          setKeyboardOpen(false);
        }
        closeToolbarMenuRef.current?.();
        setToolbarMenuOpen(false);
        closeMobileSheetRef.current?.();
        setMobileSheetOpen(false);
      }
      return next;
    });
  };

  const handleUploadFiles = useCallback(
    (files: FileList | readonly (File | QueuedUploadFile)[]) => {
      setDragOver(false);
      if (!session.peer || session.peerState !== "connected") return;
      if (!session.hostInfo?.permissions?.files) {
        session.notify("warn", t("viewer.files.disabled"));
        return;
      }
      const arr = normalizeUploadItems(files);
      if (arr.length === 0) return;
      for (const item of arr) {
        if (item.relativePath) {
          session.peer.upload(
            fileSourceFromBlob(item.file, item.relativePath),
            currentRemoteDir,
            { relativePath: item.relativePath },
          );
        } else {
          session.peer.upload(fileSourceFromBlob(item.file, item.file.name), currentRemoteDir);
        }
      }
      if (!effectiveFilesOpen) {
        session.notify("info", t("viewer.files.uploadingToast", { n: arr.length }));
      }
    },
    [currentRemoteDir, effectiveFilesOpen, session, t],
  );

  const effectiveStats = useMemo(
    () =>
      session.stats
        ? {
            ...session.stats,
            width: streamDimensions.width > 0 ? streamDimensions.width : session.stats.width,
            height: streamDimensions.height > 0 ? streamDimensions.height : session.stats.height,
          }
        : streamDimensions.width > 0 && streamDimensions.height > 0
          ? {
              rttMs: null,
              fps: null,
              bitrateKbps: null,
              width: streamDimensions.width,
              height: streamDimensions.height,
              codec: null,
              route: "direct" as const,
              packetLossPct: null,
              framesDropped: null,
              jitterBufferMs: null,
            }
          : null,
    [session.stats, streamDimensions],
  );

  const activeTransfersCount = session.transfers.filter(
    (tr) => tr.state === "pending" || tr.state === "active",
  ).length;

  const connectingTargetName = useMemo(() => {
    if (!session.params) return "";
    const matchedBook = findMatchingBookEntry(session.addressBook, {
      fingerprint: session.hostInfo?.fingerprint ?? session.params.expectedFingerprint,
      addr: session.params.addr,
      altAddrs: session.params.altAddrs,
    });
    return (
      matchedBook?.alias.trim() ||
      session.hostInfo?.name ||
      session.params.targetName ||
      session.params.addr
    );
  }, [session.addressBook, session.hostInfo?.fingerprint, session.hostInfo?.name, session.params]);

  const resolvedAuth = useMemo(() => {
    if (!session.auth) return null;
    const matchedBook = findMatchingBookEntry(session.addressBook, {
      fingerprint: session.auth.host.fingerprint,
      addr: session.params?.addr,
      altAddrs: session.params?.altAddrs,
    });
    const alias = matchedBook?.alias.trim();
    if (!alias || alias === session.auth.host.name) return session.auth;
    return {
      ...session.auth,
      host: {
        ...session.auth.host,
        name: alias,
      },
    };
  }, [session.addressBook, session.auth, session.params?.addr, session.params?.altAddrs]);

  const transferSummary = useMemo(
    () => summarizeSessionTransfers(session.transfers),
    [session.transfers],
  );

  const liveSnapshot = useMemo(
    () =>
      buildViewerLiveSnapshot({
        sessionId,
        params: session.params,
        hostInfo: session.hostInfo,
        connectedAddr: session.peer?.connectedAddr ?? null,
        title: connectingTargetName,
        peerState: session.peerState,
        closedReason:
          !session.loading && !session.params
            ? (session.closedReason ?? "missing_params")
            : session.closedReason,
        stats: effectiveStats,
        streamWidth: streamDimensions.width,
        streamHeight: streamDimensions.height,
        activeDisplay,
        virtualDisplayActive,
        thumbnailDataUrl:
          isStandaloneFileMode || isStandaloneTerminalMode ? null : thumbnailDataUrl,
        transfer: transferSummary,
      }),
    [
      activeDisplay,
      connectingTargetName,
      effectiveStats,
      isStandaloneFileMode,
      isStandaloneTerminalMode,
      session.closedReason,
      session.hostInfo,
      session.loading,
      session.params,
      session.peer?.connectedAddr,
      session.peerState,
      sessionId,
      streamDimensions.height,
      streamDimensions.width,
      thumbnailDataUrl,
      transferSummary,
      virtualDisplayActive,
    ],
  );

  const onLiveSnapshotChangeRef = useRef(onLiveSnapshotChange);
  onLiveSnapshotChangeRef.current = onLiveSnapshotChange;
  useEffect(() => {
    onLiveSnapshotChangeRef.current?.(liveSnapshot);
  }, [liveSnapshot]);

  const rootCls = isActiveForeground ? "iwr-viewer" : "iwr-viewer iwr-viewer--backgrounded";

  if (!session.loading && !session.params) {
    return (
      <div
        ref={viewerRootRef}
        className={rootCls}
        data-testid="viewer-root"
        aria-hidden={!isActiveForeground || undefined}
      >
        <MissingParamsScreen onClose={handleCloseViewer} />
      </div>
    );
  }

  const fallbackSize =
    streamDimensions.width > 0 && streamDimensions.height > 0
      ? streamDimensions
      : activeDisplay
        ? { width: activeDisplay.width, height: activeDisplay.height }
        : { width: 0, height: 0 };

  const safeVirtualStage = (isPhone || (isCoarseMobileWeb && !isIPadDevice())) && virtualDisplayActive;
  const snugBarPortraitReserved =
    safeVirtualStage &&
    canControl &&
    !isMacSnugHost &&
    !keyboardOpen &&
    !isLandscape;
  const snugStageBarVisible =
    snugConsoleEnabled &&
    !blockingOverlayOpen &&
    !keyboardOpen;
  const viewerSafeStyle: React.CSSProperties | undefined = safeVirtualStage
    ? ({
        "--iwr-snug-bar-h": snugBarPortraitReserved ? "36px" : "0px",
        ...(isLandscape
          ? {
              "--iwr-vd-safe-top":
                "calc(max(6px, env(safe-area-inset-top, 0px), var(--iwr-sim-safe-top, 0px)))",
              "--iwr-vd-safe-left":
                "calc(max(env(safe-area-inset-left, 0px), var(--iwr-sim-safe-left, 0px)) + 8px)",
              "--iwr-vd-safe-right":
                "calc(max(env(safe-area-inset-right, 0px), var(--iwr-sim-safe-right, 0px)) + 8px)",
              "--iwr-vd-safe-bottom": islandElevated
                ? "calc(max(10px, env(safe-area-inset-bottom, 0px), var(--iwr-sim-safe-bottom, 0px)))"
                : "calc(max(10px, env(safe-area-inset-bottom, 0px), var(--iwr-sim-safe-bottom, 0px)) + 62px)",
            }
          : {
              "--iwr-vd-safe-top":
                "calc(max(env(safe-area-inset-top, 0px), var(--iwr-sim-safe-top, 0px)) + 8px)",
              "--iwr-vd-safe-left":
                "max(env(safe-area-inset-left, 0px), var(--iwr-sim-safe-left, 0px))",
              "--iwr-vd-safe-right":
                "max(env(safe-area-inset-right, 0px), var(--iwr-sim-safe-right, 0px))",
              "--iwr-vd-safe-bottom":
                "calc(max(10px, env(safe-area-inset-bottom, 0px), var(--iwr-sim-safe-bottom, 0px)) + 60px + var(--iwr-snug-bar-h, 0px))",
            }),
      } as React.CSSProperties)
    : undefined;

  return (
    <div
      ref={viewerRootRef}
      className={rootCls}
      style={viewerSafeStyle}
      data-testid="viewer-root"
      aria-hidden={!isActiveForeground || undefined}
      data-stream-size={
        streamDimensions.width > 0 && streamDimensions.height > 0
          ? `${streamDimensions.width}x${streamDimensions.height}`
          : undefined
      }
      onDragEnter={(e) => {
        if (canDropFiles && e.dataTransfer?.types?.includes("Files")) {
          e.preventDefault();
          setDragOver(true);
        }
      }}
      onDragOver={(e) => {
        if (canDropFiles && e.dataTransfer?.types?.includes("Files")) {
          e.preventDefault();
        }
      }}
      onDragLeave={(e) => {
        if (!e.relatedTarget || !e.currentTarget.contains(e.relatedTarget as Node)) {
          setDragOver(false);
        }
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragOver(false);
        if (canDropFiles) {
          dispatchDroppedUploadItems(e.dataTransfer, handleUploadFiles);
        }
      }}
    >
      <input
        ref={keysinkRef}
        {...{ [KEYSINK_ATTR]: "true" }}
        className="iwr-keysink"
        type="text"
        inputMode={isTouchMobile ? "none" : "text"}
        readOnly={isTouchMobile}
        autoCapitalize="off"
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        tabIndex={-1}
        aria-hidden="true"
        onInput={(e) => {
          const native = e.nativeEvent as unknown as { isComposing?: boolean } | undefined;
          if (!native?.isComposing) {
            e.currentTarget.value = "";
          }
        }}
      />

      <VideoStage
        peer={session.peer}
        scaleMode={scaleMode}
        touchMode={touchMode}
        canControl={canControl && isActiveForeground}
        isMobile={adapter.kind === "mobile"}
        safeVirtual={safeVirtualStage}
        keyboardOpen={keyboardOpen}
        fallbackSize={fallbackSize}
        gameMode={gameMode}
        cursorShape={session.cursorShape}
        onGameModeChange={setGameMode}
        occludedBottom={keyboardOcclusionPx}
        focusCaretTarget={focusCaretTarget}
        onStageLiftedChange={setStageLifted}
        liftToggleRef={liftToggleRef}
        onZoomScaleChange={setZoomScale}
        resetZoomRef={resetZoomRef}
        onStreamDimensions={setStreamDimensions}
        onFirstFrame={() => setFirstFramePainted(true)}
        onRenderTelemetryChange={setClientTelemetry}
        active={isActiveForeground}
        onThumbnailCapture={
          isStandaloneFileMode || isStandaloneTerminalMode ? undefined : setThumbnailDataUrl
        }
        revealed={isConnected && stageReady}
        sendInput={sendInput}
        onHaptic={triggerHaptic}
        onThreeFingerSwipeUp={handleThreeFingerSwipeUp}
        onLocalTap={autoKeyboard.handleLocalTap}
        stageRef={stageRef}
        keysinkRef={keysinkRef}
      />

      {isConnected && !isClosed && (
        <>
          {!isStandaloneFileMode &&
            !isStandaloneTerminalMode &&
            (adapter.kind === "mobile" ? (
              <MobileViewerDock
                active={isActiveForeground}
                canControl={canControl}
                hostPlatform={hostPlatform}
                isIosPhone={isIosPhone}
                isLandscape={isLandscape}
                displays={session.displays}
                activeDisplayId={session.activeDisplayId}
                canCycleDisplay={canCycleDisplay}
                virtualDisplayActive={virtualDisplayActive}
                isMacSnugHost={isMacSnugHost}
                virtualDisplayPreset={virtualDisplayPreset}
                virtualDisplayClarity={virtualDisplayClarity}
                customVirtualSize={customVirtualSize}
                canPrivacyCurtain={canPrivacyCurtain}
                privacyCurtain={session.privacyCurtain}
                quality={quality}
                outputScalePermille={outputScalePermille}
                scaleMode={scaleMode}
                touchMode={touchMode}
                keyboardPopupMode={keyboardPopupMode}
                audioEnabled={audioEnabled}
                audioPermitted={audioPermitted}
                clipboardPermitted={clipboardPermitted}
                canPullClipboard={typeof session.peer?.pullClipboard === "function"}
                workbenchSupported={workbenchSupported}
                showStats={showStats}
                fullscreen={fullscreen}
                keyboardOpen={keyboardOpen}
                orphanKeyboardInset={!keyboardOpen && kbViewport.keyboardVisible ? kbViewport.bottomOffset : 0}
                filesOpen={effectiveFilesOpen}
                terminalOpen={effectiveTerminalOpen}
                showTerminal={showInSessionTerminal}
                workbenchOpen={workbenchOpen}
                capturingScreenshot={capturingScreenshot}
                activeTransfersCount={activeTransfersCount}
                stats={effectiveStats}
                swapCmdCtrl={swapCmdCtrl}
                onHaptic={triggerHaptic}
                onCycleDisplay={handleCycleDisplay}
                onToggleVirtualDisplay={handleToggleVirtualDisplay}
                onConfigureVirtualDisplay={handleConfigureVirtualDisplay}
                onIslandElevatedChange={setIslandElevated}
                onToggleSwapCmdCtrl={() => setSwapCmdCtrl((v) => !v)}
                onTogglePrivacy={handleTogglePrivacy}
                onChangeQuality={handleQualityChange}
                onChangeOutputScalePermille={handleOutputScalePermille}
                onChangeScaleMode={handleScaleMode}
                onChangeTouchMode={handleTouchMode}
                onChangeKeyboardPopupMode={handleKeyboardPopupMode}
                onToggleAudio={handleToggleAudio}
                onSyncClipboard={() => void syncNow()}
                onPullClipboard={() => void pullNow()}
                onSpecialAction={(action) => session.peer?.special(action)}
                onToggleKeyboard={handleToggleKeyboard}
                onToggleFiles={handleToggleFiles}
                onToggleTerminal={handleToggleTerminal}
                onToggleWorkbench={() => setWorkbenchOpen((v) => !v)}
                onCaptureScreenshot={() => void handleCaptureScreenshot()}
                onToggleStats={handleToggleStats}
                onToggleFullscreen={() => void handleToggleFullscreen()}
                onToggleOrientation={toggleOrientation}
                onSheetOpenChange={setMobileSheetOpen}
                onRadialOpenChange={setMobileRadialOpen}
                closeSheetRef={closeMobileSheetRef}
                remoteLocked={remoteLocked && lockMode !== "card"}
                onOpenUnlock={handleOpenUnlock}
                zoomScale={zoomScale}
                onResetZoom={() => resetZoomRef.current?.()}
                currentSessionId={sessionId}
                pooledSessions={pooledSessions}
                quickConnectDevices={quickConnectDevices}
                onCollapseToHome={onCollapseToHome}
                onSelectPooledSession={onSelectPooledSession}
                onQuickConnectDevice={onQuickConnectDevice}
                onStartNewConnection={onStartNewConnection}
                onDisconnect={handleDisconnect}
              />
            ) : (
              <ViewerToolbar
                adapterKind={adapter.kind}
                clientPlatform={adapter.platform}
                canControl={canControl}
                hostPlatform={hostPlatform}
                displays={session.displays}
                activeDisplayId={session.activeDisplayId}
                canCycleDisplay={canCycleDisplay}
                virtualDisplayActive={virtualDisplayActive}
                isMacSnugHost={isMacSnugHost}
                virtualDisplayPreset={virtualDisplayPreset}
                virtualDisplayClarity={virtualDisplayClarity}
                customVirtualSize={customVirtualSize}
                canPrivacyCurtain={canPrivacyCurtain}
                privacyCurtain={session.privacyCurtain}
                quality={quality}
                outputScalePermille={outputScalePermille}
                scaleMode={scaleMode}
                touchMode={touchMode}
                audioEnabled={audioEnabled}
                audioPermitted={audioPermitted}
                clipboardPermitted={clipboardPermitted}
                canPullClipboard={typeof session.peer?.pullClipboard === "function"}
                workbenchSupported={workbenchSupported}
                showStats={showStats}
                fullscreen={fullscreen}
                gameMode={gameMode}
                keyboardOpen={keyboardOpen}
                filesOpen={effectiveFilesOpen}
                terminalOpen={effectiveTerminalOpen}
                showTerminal={showInSessionTerminal}
                drawerOpen={effectiveFilesOpen}
                workbenchOpen={workbenchOpen}
                capturingScreenshot={capturingScreenshot}
                activeTransfersCount={activeTransfersCount}
                swapCmdCtrl={swapCmdCtrl}
                shortcutGrabState={shortcutGrabState}
                onToggleShortcutGrab={handleToggleShortcutGrab}
                onOpenShortcutGrabPermission={handleOpenShortcutGrabPermission}
                onCycleDisplay={handleCycleDisplay}
                onToggleVirtualDisplay={handleToggleVirtualDisplay}
                onConfigureVirtualDisplay={handleConfigureVirtualDisplay}
                onToggleSwapCmdCtrl={() => setSwapCmdCtrl((v) => !v)}
                onTogglePrivacy={handleTogglePrivacy}
                onChangeQuality={handleQualityChange}
                onChangeOutputScalePermille={handleOutputScalePermille}
                onChangeScaleMode={handleScaleMode}
                onChangeTouchMode={handleTouchMode}
                onToggleAudio={handleToggleAudio}
                onSyncClipboard={() => void syncNow()}
                onPullClipboard={() => void pullNow()}
                onSpecialAction={(action) => session.peer?.special(action)}
                onToggleKeyboard={handleToggleKeyboard}
                onToggleFiles={handleToggleFiles}
                onToggleTerminal={handleToggleTerminal}
                onToggleWorkbench={() => setWorkbenchOpen((v) => !v)}
                onCaptureScreenshot={() => void handleCaptureScreenshot()}
                onToggleStats={handleToggleStats}
                onToggleFullscreen={() => void handleToggleFullscreen()}
                onToggleGameMode={handleToggleGameMode}
                onMenuOpenChange={setToolbarMenuOpen}
                closeMenuRef={closeToolbarMenuRef}
                onReturnFocus={() => {
                  if (!isTouchMobile && canControl && !anyLocalOverlayOpen) {
                    keysinkRef.current?.focus({ preventScroll: true });
                  }
                }}
                remoteLocked={remoteLocked && lockMode !== "card"}
                onOpenUnlock={handleOpenUnlock}
                onDisconnect={handleDisconnect}
              />
            ))}

          {remoteLocked && session.screenLockState && (
            <RemoteLockOverlay
              active={isActiveForeground}
              peer={session.peer}
              screenLockState={session.screenLockState}
              sessionMode={session.params?.mode ?? "view"}
              hostFingerprint={session.hostInfo?.fingerprint}
              sessionScopeId={unlockAuthScopeId}
              mode={lockMode}
              allowDismiss={!isStandaloneFileMode && !isStandaloneTerminalMode}
              onModeChange={setLockMode}
              onWakeDisplay={handleWakeDisplay}
              onWakeAndDirectInput={handleWakeAndDirectInput}
              onDisconnect={handleDisconnect}
            />
          )}

          {showStats && (
            <ErrorBoundary
              resetKeys={[showStats]}
              onError={() => setShowStats(false)}
              fallback={() => null}
            >
              <StatsTelemetryHud
                stats={effectiveStats}
                clientTelemetry={clientTelemetry}
                quality={quality}
                scaleMode={scaleMode}
                zoomScale={zoomScale}
                activeDisplayLabel={activeDisplay?.name ?? null}
                connectedAddr={session.peer?.connectedAddr ?? null}
                audioEnabled={audioEnabled}
                virtualDisplayActive={virtualDisplayActive}
                isMobile={isTouchMobile}
                onClose={handleToggleStats}
              />
            </ErrorBoundary>
          )}

          <SoftKeyboardBar
            open={keyboardOpen}
            isMacHost={isMacHost}
            swapCmdCtrl={swapCmdCtrl}
            inputRef={softInputRef}
            sendInput={sendInput}
            onClose={autoKeyboard.dismissKeyboardManually}
            releaseStickyRef={releaseStickyRef}
            isComposingRef={softKeyboardComposingRef}
            needsManualFocusTap={autoKeyboard.needsManualFocusTap}
            onManualFocusTap={autoKeyboard.handleManualFocusTap}
            onOcclusionChange={setKeyboardOcclusionPx}
            stageLifted={stageLifted}
            onToggleStageLift={() => liftToggleRef.current?.()}
            onPaste={(fireChord, opts) => void pasteToRemote(fireChord, opts)}
            onPasteImageBlob={(blob, fireChord) => void pasteImageBlobToRemote(blob, fireChord)}
            onCopy={markRemoteCopy}
          />

          {autoKeyboard.promptPillVisible && !keyboardOpen && !blockingOverlayOpen && (
            <button
              type="button"
              data-testid="viewer-ime-prompt-pill"
              className="iwr-ime-pill"
              onClick={() => autoKeyboard.acceptPromptPill()}
            >
              <Keyboard size={14} aria-hidden="true" />
              <span>{t("viewer.keys.tapToType")}</span>
            </button>
          )}

          {audioPermitted && audioEnabled && audioBlocked && (
            <button
              type="button"
              data-testid="viewer-audio-unlock-pill"
              className="iwr-audio-pill"
              onClick={() => unlockAudio()}
            >
              <Volume2 size={15} aria-hidden="true" />
              <span>{t("viewer.audio.tapToEnable")}</span>
            </button>
          )}

          <SnugStageBar
            visible={snugStageBarVisible && !mobileRadialOpen}
            portraitMobile={isTouchMobile && !isLandscape}
            activeWindowLabel={snugConsole.activeWindowLabel}
            capturingScreenshot={capturingScreenshot}
            onTakeScreenshot={() => void handleCaptureScreenshot()}
            onOpenConsole={() => setWorkbenchOpen(true)}
            onCycleWindow={snugConsole.cycleWindow}
            onHaptic={triggerHaptic}
          />

          <VirtualWindowSummonCard
            active={
              isActiveForeground &&
              isConnected &&
              !isClosed &&
              canControl &&
              workbenchSupported &&
              virtualDisplayActive &&
              !snugConsoleEnabled
            }
            suppressed={
              remoteLocked ||
              workbenchOpen ||
              mobileSheetOpen ||
              mobileRadialOpen ||
              effectiveFilesOpen ||
              effectiveTerminalOpen ||
              keyboardOpen
            }
            peer={session.peer}
            activeDisplayId={virtualDisplayKey}
            dismissed={summonDismissedDisplayId === virtualDisplayKey}
            onSummoned={() => {
              triggerHaptic("light");
              setSummonDismissedDisplayId(virtualDisplayKey);
            }}
            onDismiss={() => setSummonDismissedDisplayId(virtualDisplayKey)}
            onOpenWorkbench={() => setWorkbenchOpen(true)}
          />

          <ErrorBoundary
            resetKeys={[workbenchOpen]}
            onError={() => setWorkbenchOpen(false)}
            fallback={() => null}
          >
            <WorkbenchSheet
              open={workbenchOpen}
              peer={session.peer}
              isVirtualDisplay={virtualDisplayActive}
              isEmptyVirtualDisplay={snugConsole.isEmptyVirtualDisplay}
              initialWindows={snugConsole.windows}
              activeDisplay={activeDisplay}
              virtualDisplayPreset={virtualDisplayPreset}
              virtualDisplayClarity={virtualDisplayClarity}
              customVirtualSize={customVirtualSize}
              onConfigureVirtualDisplay={handleConfigureVirtualDisplay}
              onDismissEmptyDesktop={snugConsole.dismissEmptyDesktop}
              onHaptic={triggerHaptic}
              onWindowSummoned={() => {
                setSummonDismissedDisplayId(virtualDisplayKey);
                snugConsole.markWindowSummoned();
              }}
              onActionExecuted={snugConsole.scheduleActionRefresh}
              onClose={() => setWorkbenchOpen(false)}
            />
          </ErrorBoundary>

          {!remoteLocked && (!isStandaloneFileMode || standaloneLockGateOpen) && (
            <ErrorBoundary
              resetKeys={[effectiveFilesOpen]}
              onError={() => {
                if (!isStandaloneFileMode) setFilesOpen(false);
              }}
              fallback={({ error, reset }) =>
                isStandaloneFileMode ? (
                  <ViewerCrashCard error={error} onRetry={reset} onClose={handleCloseViewer} />
                ) : null
              }
            >
              <FileDrawer
                open={effectiveFilesOpen}
                standalone={isStandaloneFileMode}
                permitted={filesPermitted}
                peer={session.peer}
                transfers={session.transfers}
                currentDir={currentRemoteDir}
                onCurrentDirChange={setCurrentRemoteDir}
                onUploadFiles={handleUploadFiles}
                onClose={() => {
                  if (isStandaloneFileMode) {
                    handleDisconnect();
                  } else {
                    setFilesOpen(false);
                  }
                }}
                onCollapse={isStandaloneFileMode ? onCollapseToHome : undefined}
                onDisconnect={handleDisconnect}
              />
            </ErrorBoundary>
          )}

          {!remoteLocked && (!isStandaloneTerminalMode || standaloneLockGateOpen) && (
            <ErrorBoundary
              resetKeys={[effectiveTerminalOpen]}
              onError={() => {
                if (!isStandaloneTerminalMode) setTerminalOpen(false);
              }}
              fallback={({ error, reset }) =>
                isStandaloneTerminalMode ? (
                  <ViewerCrashCard error={error} onRetry={reset} onClose={handleCloseViewer} />
                ) : null
              }
            >
              <TerminalDrawer
                open={effectiveTerminalOpen}
                active={isActiveForeground}
                standalone={isStandaloneTerminalMode}
                permitted={terminalPermitted}
                peer={session.peer}
                isLandscape={isLandscape}
                hostAuthDialog={hostAuthDialog}
                onHostAuthDialogAction={handleHostAuthDialogAction}
                onToggleOrientation={toggleOrientation}
                onClose={() => {
                  if (isStandaloneTerminalMode) {
                    handleDisconnect();
                  } else {
                    setTerminalOpen(false);
                  }
                }}
                onCollapse={isStandaloneTerminalMode ? onCollapseToHome : undefined}
                onDisconnect={handleDisconnect}
              />
            </ErrorBoundary>
          )}

        </>
      )}

      {!isClosed && session.params && (!isConnected || !overlayFadedOut) && (
        <ConnectingOverlay
          targetName={connectingTargetName}
          peerState={session.peerState}
          hideCancel={Boolean(resolvedAuth)}
          suppressed={Boolean(resolvedAuth)}
          settling={isConnected && !stageReady}
          leaving={isConnected && stageReady}
          onCancel={handleDisconnect}
        />
      )}

      {resolvedAuth && (
        <AuthDialog
          active={isActiveForeground}
          auth={resolvedAuth}
          remember={authRemember}
          onRememberChange={setAuthRemember}
          hasSavedPassword={hasSavedAuthPassword}
          unlockingSaved={unlockingSavedAuth}
          savedPasswordError={savedAuthError}
          onUseSavedPassword={handleUseSavedAuthPassword}
          onSubmitPassword={session.submitPassword}
          onRequestApproval={session.requestApproval}
          onCancel={handleDisconnect}
        />
      )}

      {isClosed && (
        <ClosedOverlay
          closedReason={session.closedReason}
          authFail={session.authFail}
          reconnectError={session.reconnectError}
          onRetry={() => void session.retry()}
          onReconnect={() => void session.reconnect()}
          onClose={handleCloseViewer}
        />
      )}

      {dragOver && canDropFiles && <div className="iwr-drop-overlay">{t("viewer.files.dropHere")}</div>}

      <div className="iwr-viewer-top-stack" data-testid="viewer-top-stack">
        {isConnected && !isClosed && session.peerState === "reconnecting" && (
          <div className="iwr-viewer-banner" data-testid="viewer-reconnecting-banner" role="status" aria-live="polite">
            <span className="iwr-viewer-banner__text">{t("viewer.reconnecting")}</span>
            <button
              type="button"
              className="iwr-viewer-banner__disconnect"
              data-testid="viewer-reconnecting-disconnect"
              aria-label={t("viewer.reconnecting.disconnect")}
              onClick={handleDisconnect}
            >
              {t("common.disconnect")}
            </button>
          </div>
        )}

        {isConnected &&
          !isClosed &&
          session.secureDesktopNotice &&
          !session.screenLockState?.locked &&
          !lockOverlayBlocking &&
          !secureBannerDismissed && (
            <div
              className="iwr-secure-banner"
              data-testid="viewer-secure-desktop-banner"
              role="status"
              aria-live="polite"
            >
              <ShieldAlert size={14} aria-hidden="true" />
              <span>{session.secureDesktopNotice}</span>
              <button
                type="button"
                className="iwr-v-iconbtn iwr-secure-banner__close"
                data-testid="viewer-secure-desktop-dismiss"
                aria-label={t("common.close")}
                onClick={() => setSecureBannerDismissed(true)}
              >
                <X size={13} aria-hidden="true" />
              </button>
            </div>
          )}

        {isConnected && !isClosed && session.macPermissionNotice && (
          <div
            className="iwr-secure-banner iwr-mac-perm-banner"
            data-testid="viewer-mac-perm-banner"
            role="status"
            aria-live="polite"
          >
            <ShieldAlert size={14} aria-hidden="true" />
            <span>{session.macPermissionNotice.text}</span>
            <button
              type="button"
              className="iwr-v-iconbtn"
              aria-label={t("common.close")}
              onClick={session.dismissMacPermissionNotice}
            >
              <X size={13} aria-hidden="true" />
            </button>
          </div>
        )}

        <ToastStack notices={session.notices} onDismiss={session.dismiss} />
      </div>
    </div>
  );
}
