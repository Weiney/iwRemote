import { useCallback, useEffect, useRef, useState } from "react";
import type {
  IControllerPeer,
  InputEvent,
  MouseButton,
  RemoteCursorShape,
  ScaleMode,
  TouchMode,
} from "@iwr/protocol";
import {
  computeContentRect,
  createPenController,
  createTouchController,
  createUnitAccumulator,
  toNormalized,
  toNormalizedClamped,
  wheelToUnits,
  type PenController,
  type Rect,
  type TouchController,
  type TouchHapticKind,
  type TouchPoint,
  type ZoomState,
} from "./input";
import {
  computeAnchoredZoom,
  INDIRECT_SCROLL_DEDUP_MS,
  parseIndirectScrollDetail,
  readGestureEventProps,
  scrollOverlayAncestor,
  shouldSyncPointer,
  type NormalizedPoint,
} from "./input/stageGestures";
import {
  createVideoPipeline,
  invalidateCanvasContext2d,
  type ClientRenderTelemetry,
  type VideoPipeline,
} from "./videoPipeline";
import { isWebCodecsH264Available, probeH264DecoderSupport } from "./h264Decode";
import { resolveStageOccludedBottom, useStageKeyboardPan } from "./useStageKeyboardPan";

export type { ClientRenderTelemetry } from "./videoPipeline";

export interface VideoStageProps {
  peer: IControllerPeer | null;
  scaleMode: ScaleMode;
  touchMode: TouchMode;
  canControl: boolean;
  isMobile?: boolean;
  safeVirtual?: boolean;
  keyboardOpen?: boolean;
  fallbackSize: { width: number; height: number };
  gameMode: boolean;
  cursorShape?: RemoteCursorShape;
  occludedBottom?: number;
  focusCaretTarget?: { readonly x: number; readonly y: number; readonly seq: number } | null;
  onStageLiftedChange?(lifted: boolean): void;
  liftToggleRef?: React.MutableRefObject<(() => void) | null>;
  onZoomScaleChange?(scale: number): void;
  resetZoomRef?: React.MutableRefObject<(() => void) | null>;
  onGameModeChange(active: boolean): void;
  onStreamDimensions?(dims: { width: number; height: number }): void;
  onFirstFrame?(): void;
  onRenderTelemetryChange?(telemetry: ClientRenderTelemetry): void;
  active?: boolean;
  onThumbnailCapture?: (dataUrl: string) => void;
  revealed?: boolean;
  sendInput(evt: InputEvent): void;
  onHaptic?(kind: TouchHapticKind): void;
  onThreeFingerSwipeUp?(): void;
  onLocalTap?(normPt: { x: number; y: number } | null): void;
  stageRef: React.RefObject<HTMLDivElement | null>;
  keysinkRef: React.RefObject<HTMLInputElement | null>;
}

const IDENTITY_ZOOM: ZoomState = { scale: 1, tx: 0, ty: 0 };

function captureCanvasThumbnail(sourceCanvas: HTMLCanvasElement | null): string | null {
  try {
    if (!sourceCanvas || sourceCanvas.width <= 0 || sourceCanvas.height <= 0) {
      return null;
    }
    const thumbW = 160;
    const thumbH = 108;
    const thumbCanvas = document.createElement("canvas");
    thumbCanvas.width = thumbW;
    thumbCanvas.height = thumbH;
    const ctx = thumbCanvas.getContext("2d");
    if (!ctx) return null;
    ctx.fillStyle = "#141824";
    ctx.fillRect(0, 0, thumbW, thumbH);
    const scale = Math.max(thumbW / sourceCanvas.width, thumbH / sourceCanvas.height);
    const drawW = sourceCanvas.width * scale;
    const drawH = sourceCanvas.height * scale;
    const drawX = (thumbW - drawW) / 2;
    const drawY = (thumbH - drawH) / 2;
    ctx.drawImage(sourceCanvas, drawX, drawY, drawW, drawH);
    const dataUrl = thumbCanvas.toDataURL("image/jpeg", 0.68);
    return typeof dataUrl === "string" && dataUrl.startsWith("data:image/") ? dataUrl : null;
  } catch {
    return null;
  }
}

function isAuxOrNavButton(button: number): boolean {
  return button === 1 || button === 3 || button === 4;
}

function getDevicePixelRatio(): number {
  return typeof window !== "undefined" &&
    Number.isFinite(window.devicePixelRatio) &&
    window.devicePixelRatio > 0
    ? window.devicePixelRatio
    : 1;
}

function mapTouches(list: TouchList | undefined | null): TouchPoint[] {
  if (!list) return [];
  const out: TouchPoint[] = [];
  for (let i = 0; i < list.length; i++) {
    const item = list[i];
    if (!item || Reflect.get(item, "touchType") === "stylus") continue;
    out.push({ id: item.identifier, x: item.clientX, y: item.clientY });
  }
  return out;
}

export function VideoStage({
  peer,
  scaleMode,
  touchMode,
  canControl,
  isMobile = false,
  safeVirtual = false,
  keyboardOpen = false,
  fallbackSize,
  gameMode,
  cursorShape = "default",
  occludedBottom = 0,
  focusCaretTarget = null,
  onStageLiftedChange,
  liftToggleRef,
  onZoomScaleChange,
  resetZoomRef,
  onGameModeChange,
  onStreamDimensions,
  onFirstFrame,
  onRenderTelemetryChange,
  active = true,
  onThumbnailCapture,
  revealed = false,
  sendInput,
  onHaptic,
  onThreeFingerSwipeUp,
  onLocalTap,
  stageRef,
  keysinkRef,
}: VideoStageProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [intrinsic, setIntrinsic] = useState<{ width: number; height: number }>({ width: 0, height: 0 });
  const [firstFramePainted, setFirstFramePainted] = useState(false);
  const [zoom, setZoom] = useState<ZoomState>(IDENTITY_ZOOM);

  const zoomRef = useRef<ZoomState>(IDENTITY_ZOOM);
  zoomRef.current = zoom;
  const canControlRef = useRef(canControl);
  canControlRef.current = canControl;
  const isMobileRef = useRef(isMobile);
  isMobileRef.current = isMobile;
  const keyboardOpenRef = useRef(keyboardOpen);
  keyboardOpenRef.current = keyboardOpen;
  const gameModeRef = useRef(gameMode);
  gameModeRef.current = gameMode;
  const sendRef = useRef(sendInput);
  sendRef.current = sendInput;
  const hapticRef = useRef(onHaptic);
  hapticRef.current = onHaptic;
  const swipeUpRef = useRef(onThreeFingerSwipeUp);
  swipeUpRef.current = onThreeFingerSwipeUp;
  const localTapRef = useRef(onLocalTap);
  localTapRef.current = onLocalTap;
  const streamDimsRef = useRef(onStreamDimensions);
  streamDimsRef.current = onStreamDimensions;
  const firstFrameRef = useRef(onFirstFrame);
  firstFrameRef.current = onFirstFrame;
  const renderTelemetryRef = useRef(onRenderTelemetryChange);
  renderTelemetryRef.current = onRenderTelemetryChange;
  const zoomScaleChangeRef = useRef(onZoomScaleChange);
  zoomScaleChangeRef.current = onZoomScaleChange;
  const lastReportedZoomScaleRef = useRef(1);
  const activeRef = useRef(active);
  activeRef.current = active;
  const onThumbnailCaptureRef = useRef(onThumbnailCapture);
  onThumbnailCaptureRef.current = onThumbnailCapture;
  const deferredAckSeqRef = useRef(0);
  const hasRenderedFrameRef = useRef(false);
  const prevActiveRef = useRef(active);
  const scaleModeRef = useRef(scaleMode);
  scaleModeRef.current = scaleMode;
  const occludedBottomRef = useRef(occludedBottom);
  occludedBottomRef.current = occludedBottom;

  const videoW = intrinsic.width || fallbackSize.width;
  const videoH = intrinsic.height || fallbackSize.height;
  const sizeRef = useRef({ videoW, videoH });
  sizeRef.current = { videoW, videoH };
  const touchCtlRef = useRef<TouchController | null>(null);
  const penCtlRef = useRef<PenController | null>(null);
  const pipelineRef = useRef<VideoPipeline | null>(null);
  const resetTouchGestureStateRef = useRef<(() => void) | null>(null);

  const applyZoom = useCallback((nextZoom: ZoomState) => {
    if (touchCtlRef.current) {
      touchCtlRef.current.setZoom(nextZoom);
    } else {
      zoomRef.current = nextZoom;
      setZoom(nextZoom);
    }
  }, []);

  const keyboardPan = useStageKeyboardPan({
    stageRef,
    zoom,
    zoomRef,
    applyZoom,
    scaleMode,
    contentSize: { width: videoW, height: videoH },
    occludedBottom,
    focusCaretTarget,
    onStageLiftedChange,
    liftToggleRef,
  });
  const keyboardPanRef = useRef(keyboardPan);
  keyboardPanRef.current = keyboardPan;

  useEffect(() => {
    const rounded = Math.round(zoom.scale * 100) / 100;
    if (rounded !== lastReportedZoomScaleRef.current) {
      lastReportedZoomScaleRef.current = rounded;
      zoomScaleChangeRef.current?.(rounded);
    }
  }, [zoom.scale]);

  useEffect(() => {
    if (!resetZoomRef) return;
    resetZoomRef.current = () => {
      touchCtlRef.current?.resetZoom();
    };
    return () => {
      resetZoomRef.current = null;
    };
  }, [resetZoomRef]);

  useEffect(() => {
    deferredAckSeqRef.current = 0;
    hasRenderedFrameRef.current = false;
    setIntrinsic({ width: 0, height: 0 });
    setFirstFramePainted(false);
    renderTelemetryRef.current?.({
      decodeMs: null,
      droppedFrames: 0,
      frameBytes: null,
      paintedFrames: 0,
      paintedFps: null,
    });
    if (!peer) return;

    let cancelled = false;
    let h264FallbackActive = false;
    let h264FallbackReason: string | null = null;
    let h264RecoveryAttempts = 0;
    let h264RecoveryTimer: ReturnType<typeof setTimeout> | null = null;
    let lastDimsKey = "";
    const MAX_H264_RECOVERY_ATTEMPTS = 2;
    const H264_RECOVERY_COOLDOWN_MS = 15_000;

    const clearH264RecoveryTimer = () => {
      if (h264RecoveryTimer !== null) {
        clearTimeout(h264RecoveryTimer);
        h264RecoveryTimer = null;
      }
    };

    const attemptH264Recovery = () => {
      clearH264RecoveryTimer();
      if (
        cancelled ||
        !h264FallbackActive ||
        h264RecoveryAttempts >= MAX_H264_RECOVERY_ATTEMPTS ||
        !isWebCodecsH264Available() ||
        typeof peer.setH264CodecEnabled !== "function"
      ) {
        return;
      }
      h264RecoveryAttempts += 1;
      void probeH264DecoderSupport().then((supported) => {
        if (cancelled || !h264FallbackActive || !supported) return;
        h264FallbackActive = false;
        h264FallbackReason = null;
        pipelineRef.current?.resetH264Decoder();
        peer.setH264CodecEnabled?.(true);
      });
    };

    if (isWebCodecsH264Available() && typeof peer.setH264CodecEnabled === "function") {
      void probeH264DecoderSupport().then((supported) => {
        if (!cancelled && !h264FallbackActive) {
          peer.setH264CodecEnabled?.(supported);
        }
      });
    }

    const pipeline = createVideoPipeline({
      getCanvas: () => canvasRef.current,
      isMobile: isMobileRef.current,
      ackFrame: (seq) => {
        if (!activeRef.current) {
          deferredAckSeqRef.current = Math.max(deferredAckSeqRef.current, seq);
          return;
        }
        peer.ackFrame(seq);
      },
      onDimensions: ({ width, height }) => {
        const nextDimsKey = `${width}x${height}`;
        const dimsChanged = lastDimsKey.length > 0 && lastDimsKey !== nextDimsKey;
        lastDimsKey = nextDimsKey;
        sizeRef.current = { videoW: width, videoH: height };
        setIntrinsic((prev) =>
          prev.width === width && prev.height === height ? prev : { width, height },
        );
        streamDimsRef.current?.({ width, height });
        // On display switch / resolution change, allow bounded H.264 re-probe even after earlier fallback.
        if (dimsChanged && h264FallbackActive) {
          attemptH264Recovery();
        }
      },
      onFirstFrame: () => {
        hasRenderedFrameRef.current = true;
        setFirstFramePainted(true);
        firstFrameRef.current?.();
        const thumb = captureCanvasThumbnail(canvasRef.current);
        if (thumb) onThumbnailCaptureRef.current?.(thumb);
      },
      onTelemetry: (telemetry) => {
        renderTelemetryRef.current?.(telemetry);
      },
      onH264Fallback: (reason) => {
        if (!cancelled && !h264FallbackActive) {
          h264FallbackActive = true;
          h264FallbackReason = reason;
          peer.setH264CodecEnabled?.(false);
          if (
            (reason === "decode-stall" || reason === "decode-error") &&
            h264RecoveryAttempts < MAX_H264_RECOVERY_ATTEMPTS
          ) {
            clearH264RecoveryTimer();
            h264RecoveryTimer = setTimeout(() => {
              if (h264FallbackReason === "decode-stall" || h264FallbackReason === "decode-error") {
                attemptH264Recovery();
              }
            }, H264_RECOVERY_COOLDOWN_MS);
          }
        }
      },
    });
    pipelineRef.current = pipeline;

    if (peer.lastFrame) {
      pipeline.enqueue(peer.lastFrame, true);
    }

    const off = peer.on("frame", (frame) => {
      pipeline.enqueue(frame, true);
    });

    return () => {
      cancelled = true;
      clearH264RecoveryTimer();
      off();
      if (pipelineRef.current === pipeline) {
        pipelineRef.current = null;
      }
      pipeline.dispose();
    };
  }, [peer]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onContextLost = (e: Event) => {
      e.preventDefault();
      invalidateCanvasContext2d(canvas);
    };
    const onContextRestored = () => {
      invalidateCanvasContext2d(canvas);
      if (peer?.lastFrame) {
        pipelineRef.current?.enqueue(peer.lastFrame, false);
      }
    };
    canvas.addEventListener("contextlost", onContextLost);
    canvas.addEventListener("contextrestored", onContextRestored);
    return () => {
      canvas.removeEventListener("contextlost", onContextLost);
      canvas.removeEventListener("contextrestored", onContextRestored);
    };
  }, [peer]);

  // Desktop pointer state (rAF-coalesced mm / mr)
  const rafRef = useRef<number | null>(null);
  const pendingMoveRef = useRef<NormalizedPoint | null>(null);
  const pendingRelRef = useRef<{ dx: number; dy: number } | null>(null);
  const relAccRef = useRef(createUnitAccumulator());
  const heldMaskRef = useRef(0);
  const lastRightPointerDownAtRef = useRef(0);
  const lastSentNormRef = useRef<NormalizedPoint | null>(null);

  const releaseHeldMouseButtons = useCallback(() => {
    const mask = heldMaskRef.current;
    if (mask === 0) return;
    heldMaskRef.current = 0;
    for (let b = 0; b < 5; b++) {
      if ((mask & (1 << b)) !== 0) {
        sendRef.current({ t: "mu", b: b as MouseButton });
      }
    }
  }, []);

  const interruptStageInput = useCallback(() => {
    releaseHeldMouseButtons();
    penCtlRef.current?.cancel();
    pendingMoveRef.current = null;
    pendingRelRef.current = null;
    if (rafRef.current !== null) {
      window.cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    resetTouchGestureStateRef.current?.();
    touchCtlRef.current?.cancel();
  }, [releaseHeldMouseButtons]);

  useEffect(() => {
    const wasActive = prevActiveRef.current;
    prevActiveRef.current = active;
    if (wasActive && !active) {
      interruptStageInput();
      if (hasRenderedFrameRef.current) {
        const thumb = captureCanvasThumbnail(canvasRef.current);
        if (thumb) onThumbnailCaptureRef.current?.(thumb);
      }
      return;
    }
    if (active && peer && deferredAckSeqRef.current > 0) {
      const seq = deferredAckSeqRef.current;
      deferredAckSeqRef.current = 0;
      peer.ackFrame(seq);
    }
  }, [active, interruptStageInput, peer]);

  const computeStageBaseRect = useCallback((stageEl: HTMLDivElement, sr: DOMRect): Rect => {
    const mode = scaleModeRef.current;
    const cw = mode === "original" ? stageEl.clientWidth || sr.width : sr.width;
    const ch = mode === "original" ? stageEl.clientHeight || sr.height : sr.height;
    const curDpr = getDevicePixelRatio();
    const contentW =
      mode === "original" && curDpr > 1 ? sizeRef.current.videoW / curDpr : sizeRef.current.videoW;
    const contentH =
      mode === "original" && curDpr > 1 ? sizeRef.current.videoH / curDpr : sizeRef.current.videoH;
    return computeContentRect(cw, ch, contentW, contentH, mode);
  }, []);

  const getStageViewportRect = useCallback(
    (stageEl: HTMLDivElement, sr: DOMRect) => {
      const base = computeStageBaseRect(stageEl, sr);
      return {
        left: sr.left,
        top: sr.top,
        width: sr.width,
        height: sr.height,
        occludedBottom: resolveStageOccludedBottom(occludedBottomRef.current, sr),
        contentBottom: base.height > 0 ? base.y + base.height : sr.height,
      };
    },
    [computeStageBaseRect],
  );

  const getClientContentRect = useCallback((): Rect => {
    const stageEl = stageRef.current;
    if (!stageEl) return { x: 0, y: 0, width: 0, height: 0 };
    const sr = stageEl.getBoundingClientRect();
    const mode = scaleModeRef.current;
    const base = computeStageBaseRect(stageEl, sr);
    if (base.width <= 0 || base.height <= 0) return base;
    const z = zoomRef.current;
    const scrollX = mode === "original" ? stageEl.scrollLeft : 0;
    const scrollY = mode === "original" ? stageEl.scrollTop : 0;
    return {
      x: sr.left - scrollX + z.tx + base.x * z.scale,
      y: sr.top - scrollY + z.ty + base.y * z.scale,
      width: base.width * z.scale,
      height: base.height * z.scale,
    };
  }, [computeStageBaseRect, stageRef]);

  useEffect(() => {
    lastSentNormRef.current = null;
    keyboardPanRef.current.resetTrackedNorm();
  }, [peer]);

  useEffect(() => {
    if (!canControl) {
      interruptStageInput();
      lastSentNormRef.current = null;
      keyboardPanRef.current.resetTrackedNorm();
    }
  }, [canControl, interruptStageInput]);

  useEffect(() => {
    const onBlur = () => {
      interruptStageInput();
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") interruptStageInput();
    };
    const onOrientationChange = () => {
      interruptStageInput();
      touchCtlRef.current?.setZoom(zoomRef.current);
    };
    const onResize = () => {
      touchCtlRef.current?.setZoom(zoomRef.current);
    };
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("orientationchange", onOrientationChange);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("orientationchange", onOrientationChange);
      window.removeEventListener("resize", onResize);
      if (rafRef.current !== null) window.cancelAnimationFrame(rafRef.current);
    };
  }, [interruptStageInput]);

  const isPointerLocked = useCallback(
    () => gameModeRef.current || Boolean(stageRef.current && document.pointerLockElement === stageRef.current),
    [stageRef],
  );

  const emitTrackedInput = useCallback((evt: InputEvent) => {
    if (evt.t === "mm" || evt.t === "pen") lastSentNormRef.current = { x: evt.x, y: evt.y };
    keyboardPanRef.current.trackPointerEvent(evt);
    sendRef.current(evt);
  }, []);

  const drainPendingPointer = useCallback(() => {
    if (pendingRelRef.current) {
      const r = pendingRelRef.current;
      pendingRelRef.current = null;
      emitTrackedInput({ t: "mr", dx: r.dx, dy: r.dy });
    }
    if (pendingMoveRef.current) {
      const p = pendingMoveRef.current;
      pendingMoveRef.current = null;
      emitTrackedInput({ t: "mm", x: p.x, y: p.y });
    }
  }, [emitTrackedInput]);

  const flushPendingPointer = useCallback(() => {
    if (rafRef.current !== null) {
      window.cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    drainPendingPointer();
  }, [drainPendingPointer]);

  const scheduleFlush = () => {
    if (rafRef.current !== null) return;
    rafRef.current = window.requestAnimationFrame(() => {
      rafRef.current = null;
      drainPendingPointer();
    });
  };

  const syncPointerBeforeWheel = useCallback(
    (clientX: number, clientY: number) => {
      if (!canControlRef.current || isPointerLocked()) return;
      const norm = toNormalized(clientX, clientY, getClientContentRect());
      if (!norm) {
        flushPendingPointer();
        return;
      }
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      pendingMoveRef.current = null;
      if (pendingRelRef.current) {
        const r = pendingRelRef.current;
        pendingRelRef.current = null;
        emitTrackedInput({ t: "mr", dx: r.dx, dy: r.dy });
      }
      if (shouldSyncPointer(lastSentNormRef.current, norm)) {
        emitTrackedInput({ t: "mm", x: norm.x, y: norm.y });
      }
    },
    [emitTrackedInput, flushPendingPointer, getClientContentRect, isPointerLocked],
  );

  // Stylus / Apple Pencil controller
  useEffect(() => {
    const ctl = createPenController({
      send: (evt) => {
        if (!canControlRef.current && evt.t === "pen" && evt.phase !== "up" && evt.phase !== "cancel") {
          return;
        }
        emitTrackedInput(evt);
      },
      toNormalized: (cx, cy) => toNormalized(cx, cy, getClientContentRect()),
      toNormalizedClamped: (cx, cy) => toNormalizedClamped(cx, cy, getClientContentRect()),
    });
    penCtlRef.current = ctl;
    return () => {
      ctl.dispose();
      penCtlRef.current = null;
    };
  }, [emitTrackedInput, getClientContentRect]);

  // Touch gesture controller
  useEffect(() => {
    const ctl = createTouchController({
      mode: touchMode,
      send: (evt) => {
        if (!canControlRef.current) return;
        emitTrackedInput(evt);
      },
      toNormalized: (cx, cy) => toNormalized(cx, cy, getClientContentRect()),
      toNormalizedClamped: (cx, cy) => toNormalizedClamped(cx, cy, getClientContentRect()),
      viewport: () => {
        const stageEl = stageRef.current;
        const sr = stageEl?.getBoundingClientRect();
        if (!stageEl || !sr) {
          return { x: 0, y: 0, width: 0, height: 0, occludedBottom: occludedBottomRef.current };
        }
        const vp = getStageViewportRect(stageEl, sr);
        return {
          x: vp.left,
          y: vp.top,
          width: vp.width,
          height: vp.height,
          occludedBottom: vp.occludedBottom,
          contentBottom: vp.contentBottom,
        };
      },
      onZoom: (z) => {
        zoomRef.current = z;
        setZoom(z);
      },
      onHaptic: (kind) => hapticRef.current?.(kind),
      onThreeFingerSwipeUp: () => {
        if (canControlRef.current) swipeUpRef.current?.();
      },
      onLocalTap: (normPt) => {
        if (canControlRef.current) localTapRef.current?.(normPt);
      },
    });
    touchCtlRef.current = ctl;
    return () => {
      ctl.dispose();
      touchCtlRef.current = null;
    };
    // Mode updates are handled via setMode below so zoom survives mode toggles.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [emitTrackedInput, getClientContentRect, getStageViewportRect, stageRef]);

  useEffect(() => {
    touchCtlRef.current?.setMode(touchMode);
  }, [touchMode]);

  useEffect(() => {
    touchCtlRef.current?.resetZoom();
  }, [scaleMode, fallbackSize.width, fallbackSize.height, intrinsic.width, intrinsic.height]);

  // Non-passive touch, wheel, WebKit gesture pinch & iPadOS indirect scroll listeners on the stage
  useEffect(() => {
    const stageEl = stageRef.current;
    if (!stageEl) return;
    const wheelAcc = createUnitAccumulator();
    let lastDomWheelAt = -Infinity;
    let lastIndirectScrollAt = -Infinity;
    let gestureBaseZoom: ZoomState | null = null;
    let gestureAnchor = { x: 0, y: 0 };
    let gestureZoomCommitted = false;
    let webkitGestureBlocked = false;
    let activeTouchCount = 0;
    let lastTouchEventAt = -Infinity;
    resetTouchGestureStateRef.current = () => {
      activeTouchCount = 0;
      gestureBaseZoom = null;
      gestureZoomCommitted = false;
      webkitGestureBlocked = false;
    };

    const shouldIgnoreWebkitGesture = () =>
      Boolean(penCtlRef.current?.isActive()) ||
      (gameModeRef.current && !isMobileRef.current) ||
      activeTouchCount > 0 ||
      Date.now() - lastTouchEventAt < 180;

    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey && (!gameModeRef.current || isMobileRef.current)) {
        e.preventDefault();
        const sr = stageEl.getBoundingClientRect();
        const cur = zoomRef.current;
        const targetScale = cur.scale * Math.exp(-e.deltaY * 0.01);
        applyZoom(
          computeAnchoredZoom(
            cur,
            getStageViewportRect(stageEl, sr),
            e.clientX,
            e.clientY,
            targetScale,
          ),
        );
        return;
      }
      e.preventDefault();
      if (!canControlRef.current) return;
      const now = Date.now();
      if (now - lastIndirectScrollAt < INDIRECT_SCROLL_DEDUP_MS) return;
      lastDomWheelAt = now;
      flushPendingPointer();
      const u = wheelToUnits(e);
      const out = wheelAcc.push(u.dx, u.dy);
      if (out) sendRef.current({ t: "wh", dx: out.dx, dy: out.dy });
    };

    const onIndirectScroll = (ev: Event) => {
      if (!activeRef.current) return;
      const detail = parseIndirectScrollDetail(ev);
      if (!detail) return;
      const hit =
        typeof document.elementFromPoint === "function"
          ? document.elementFromPoint(detail.clientX, detail.clientY)
          : null;
      if (hit && !stageEl.contains(hit)) {
        scrollOverlayAncestor(hit, detail.deltaX, detail.deltaY);
        return;
      }
      if (!canControlRef.current) return;
      const now = Date.now();
      if (now - lastDomWheelAt < INDIRECT_SCROLL_DEDUP_MS) return;
      lastIndirectScrollAt = now;
      if (detail.clientX > 0 || detail.clientY > 0) {
        syncPointerBeforeWheel(detail.clientX, detail.clientY);
      } else {
        flushPendingPointer();
      }
      const u = wheelToUnits({ deltaX: detail.deltaX, deltaY: detail.deltaY, deltaMode: 0 });
      const out = wheelAcc.push(u.dx, u.dy);
      if (out) sendRef.current({ t: "wh", dx: out.dx, dy: out.dy });
    };

    const onGestureStart = (ev: Event) => {
      ev.preventDefault();
      gestureZoomCommitted = false;
      if (shouldIgnoreWebkitGesture()) {
        gestureBaseZoom = null;
        webkitGestureBlocked = true;
        return;
      }
      webkitGestureBlocked = false;
      const props = readGestureEventProps(ev);
      gestureBaseZoom = { ...zoomRef.current };
      gestureAnchor = { x: props.clientX ?? 0, y: props.clientY ?? 0 };
    };

    const onGestureChange = (ev: Event) => {
      ev.preventDefault();
      if (shouldIgnoreWebkitGesture() || webkitGestureBlocked || !gestureBaseZoom) {
        gestureBaseZoom = null;
        gestureZoomCommitted = false;
        return;
      }
      const props = readGestureEventProps(ev);
      if (!gestureZoomCommitted && Math.abs(props.scale - 1) < 0.04) {
        return;
      }
      gestureZoomCommitted = true;
      const base = gestureBaseZoom;
      const sr = stageEl.getBoundingClientRect();
      applyZoom(
        computeAnchoredZoom(
          base,
          getStageViewportRect(stageEl, sr),
          gestureAnchor.x,
          gestureAnchor.y,
          base.scale * props.scale,
        ),
      );
    };

    const onGestureEnd = (ev: Event) => {
      ev.preventDefault();
      gestureBaseZoom = null;
      gestureZoomCommitted = false;
      webkitGestureBlocked = false;
    };

    const onTouchStart = (e: TouchEvent) => {
      e.preventDefault();
      if (!keyboardOpenRef.current && typeof document !== "undefined") {
        const active = document.activeElement;
        if (
          active instanceof HTMLElement &&
          (active.tagName === "INPUT" || active.tagName === "TEXTAREA" || active.isContentEditable)
        ) {
          active.blur();
        }
      }
      if (penCtlRef.current?.isActive()) {
        activeTouchCount = 0;
        gestureBaseZoom = null;
        gestureZoomCommitted = false;
        webkitGestureBlocked = true;
        return;
      }
      const changed = mapTouches(e.changedTouches);
      if (changed.length === 0) return;
      const active = e.touches ? mapTouches(e.touches) : undefined;
      activeTouchCount = active?.length ?? 0;
      lastTouchEventAt = Date.now();
      gestureBaseZoom = null;
      gestureZoomCommitted = false;
      webkitGestureBlocked = true;
      touchCtlRef.current?.start(changed, active);
    };
    const onTouchMove = (e: TouchEvent) => {
      e.preventDefault();
      if (penCtlRef.current?.isActive()) {
        activeTouchCount = 0;
        return;
      }
      const changed = mapTouches(e.changedTouches);
      if (changed.length === 0) return;
      if (e.touches) activeTouchCount = mapTouches(e.touches).length;
      lastTouchEventAt = Date.now();
      touchCtlRef.current?.move(changed);
    };
    const onTouchEnd = (e: TouchEvent) => {
      e.preventDefault();
      if (penCtlRef.current?.isActive()) {
        activeTouchCount = 0;
        return;
      }
      const changed = mapTouches(e.changedTouches);
      if (changed.length === 0) return;
      const active = e.touches ? mapTouches(e.touches) : undefined;
      activeTouchCount = active?.length ?? 0;
      lastTouchEventAt = Date.now();
      touchCtlRef.current?.end(changed, active);
    };
    const onTouchCancel = (e: TouchEvent) => {
      if (penCtlRef.current?.isActive()) {
        activeTouchCount = 0;
        return;
      }
      const changed = mapTouches(e.changedTouches);
      if (changed.length === 0) return;
      const active = e.touches ? mapTouches(e.touches) : undefined;
      activeTouchCount = active?.length ?? 0;
      lastTouchEventAt = Date.now();
      touchCtlRef.current?.end(changed, active);
    };
    const onNativeAuxClick = (e: MouseEvent) => {
      if (isAuxOrNavButton(e.button)) e.preventDefault();
    };

    const viewerEl = stageEl.closest(".iwr-viewer");
    const preventViewerNativeZoom = (ev: Event) => {
      ev.preventDefault();
    };

    window.addEventListener("iwr:indirect-scroll", onIndirectScroll);
    stageEl.addEventListener("wheel", onWheel, { passive: false });
    stageEl.addEventListener("gesturestart", onGestureStart, { passive: false });
    stageEl.addEventListener("gesturechange", onGestureChange, { passive: false });
    stageEl.addEventListener("gestureend", onGestureEnd, { passive: false });
    if (viewerEl && viewerEl !== stageEl) {
      viewerEl.addEventListener("gesturestart", preventViewerNativeZoom, { passive: false });
      viewerEl.addEventListener("gesturechange", preventViewerNativeZoom, { passive: false });
      viewerEl.addEventListener("gestureend", preventViewerNativeZoom, { passive: false });
    }
    stageEl.addEventListener("touchstart", onTouchStart, { passive: false });
    stageEl.addEventListener("touchmove", onTouchMove, { passive: false });
    stageEl.addEventListener("touchend", onTouchEnd, { passive: false });
    stageEl.addEventListener("touchcancel", onTouchCancel);
    stageEl.addEventListener("auxclick", onNativeAuxClick);
    return () => {
      resetTouchGestureStateRef.current = null;
      window.removeEventListener("iwr:indirect-scroll", onIndirectScroll);
      stageEl.removeEventListener("wheel", onWheel);
      stageEl.removeEventListener("gesturestart", onGestureStart);
      stageEl.removeEventListener("gesturechange", onGestureChange);
      stageEl.removeEventListener("gestureend", onGestureEnd);
      if (viewerEl && viewerEl !== stageEl) {
        viewerEl.removeEventListener("gesturestart", preventViewerNativeZoom);
        viewerEl.removeEventListener("gesturechange", preventViewerNativeZoom);
        viewerEl.removeEventListener("gestureend", preventViewerNativeZoom);
      }
      stageEl.removeEventListener("touchstart", onTouchStart);
      stageEl.removeEventListener("touchmove", onTouchMove);
      stageEl.removeEventListener("touchend", onTouchEnd);
      stageEl.removeEventListener("touchcancel", onTouchCancel);
      stageEl.removeEventListener("auxclick", onNativeAuxClick);
    };
  }, [applyZoom, flushPendingPointer, getClientContentRect, getStageViewportRect, stageRef, syncPointerBeforeWheel]);

  // Pointer lock (game mode) synchronization
  useEffect(() => {
    const onLockChange = () => {
      const locked = Boolean(stageRef.current && document.pointerLockElement === stageRef.current);
      onGameModeChange(locked);
    };
    const onLockError = () => {
      onGameModeChange(false);
    };
    document.addEventListener("pointerlockchange", onLockChange);
    document.addEventListener("pointerlockerror", onLockError);
    return () => {
      document.removeEventListener("pointerlockchange", onLockChange);
      document.removeEventListener("pointerlockerror", onLockError);
    };
  }, [onGameModeChange, stageRef]);

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.pointerType === "pen") {
      if (!canControl) return;
      penCtlRef.current?.move(e);
      return;
    }
    if (e.pointerType !== "mouse" || !canControl) return;
    if (isPointerLocked()) {
      const d = relAccRef.current.push(e.movementX || 0, e.movementY || 0);
      if (!d) return;
      pendingRelRef.current = pendingRelRef.current
        ? { dx: pendingRelRef.current.dx + d.dx, dy: pendingRelRef.current.dy + d.dy }
        : d;
      scheduleFlush();
      return;
    }
    const rect = getClientContentRect();
    const norm = heldMaskRef.current !== 0 ? toNormalizedClamped(e.clientX, e.clientY, rect) : toNormalized(e.clientX, e.clientY, rect);
    if (!norm) return;
    pendingMoveRef.current = norm;
    scheduleFlush();
  };

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (isAuxOrNavButton(e.button)) e.preventDefault();
    if (e.pointerType === "pen") {
      if (!canControl) return;
      if (!keyboardOpenRef.current && typeof document !== "undefined") {
        const activeEl = document.activeElement;
        if (
          activeEl instanceof HTMLElement &&
          (activeEl.tagName === "INPUT" || activeEl.tagName === "TEXTAREA" || activeEl.isContentEditable)
        ) {
          activeEl.blur();
        }
      }
      resetTouchGestureStateRef.current?.();
      touchCtlRef.current?.cancel();
      if (penCtlRef.current?.down(e)) {
        if (e.button === 2 || (e.buttons & 2) !== 0) {
          lastRightPointerDownAtRef.current = Date.now();
        }
        try {
          e.currentTarget.setPointerCapture?.(e.pointerId);
        } catch {
          // Synthetic events in tests may not have an active pointerId.
        }
      }
      return;
    }
    if (e.pointerType !== "mouse" || !canControl) return;
    if (e.button < 0 || e.button > 4) return;
    if (e.button === 2) {
      lastRightPointerDownAtRef.current = Date.now();
    }
    if (!isPointerLocked()) {
      const norm = toNormalized(e.clientX, e.clientY, getClientContentRect());
      if (!norm) return;
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      pendingMoveRef.current = null;
      emitTrackedInput({ t: "mm", x: norm.x, y: norm.y });
    } else {
      flushPendingPointer();
    }
    heldMaskRef.current |= 1 << e.button;
    sendInput({ t: "md", b: e.button as MouseButton });
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId);
    } catch {
      // Synthetic events in tests may not have an active pointerId.
    }
    if (!isMobileRef.current) {
      keysinkRef.current?.focus({ preventScroll: true });
    }
  };

  const onPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (isAuxOrNavButton(e.button)) e.preventDefault();
    if (e.pointerType === "pen") {
      if (e.button === 2 || (e.buttons & 2) !== 0) {
        lastRightPointerDownAtRef.current = Date.now();
      }
      if (penCtlRef.current?.up(e)) {
        try {
          e.currentTarget.releasePointerCapture?.(e.pointerId);
        } catch {
          // Ignore if pointer capture was not active.
        }
      }
      return;
    }
    if (e.pointerType !== "mouse" || !canControl) return;
    if (e.button < 0 || e.button > 4) return;
    if (e.button === 2) {
      lastRightPointerDownAtRef.current = Date.now();
    }
    if ((heldMaskRef.current & (1 << e.button)) === 0) return;
    flushPendingPointer();
    heldMaskRef.current &= ~(1 << e.button);
    sendInput({ t: "mu", b: e.button as MouseButton });
    if (heldMaskRef.current === 0) {
      try {
        e.currentTarget.releasePointerCapture?.(e.pointerId);
      } catch {
        // Ignore if pointer capture was not active.
      }
    }
  };

  const onMouseGuard = (e: React.MouseEvent<HTMLDivElement>) => {
    if (isAuxOrNavButton(e.button)) e.preventDefault();
  };

  const onPointerCancel = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.pointerType === "pen") {
      if (penCtlRef.current?.cancel(e)) {
        try {
          e.currentTarget.releasePointerCapture?.(e.pointerId);
        } catch {
          // Ignore if pointer capture was not active.
        }
      }
      return;
    }
    if (e.pointerType !== "mouse") return;
    if (heldMaskRef.current !== 0) {
      const mask = heldMaskRef.current;
      heldMaskRef.current = 0;
      for (let b = 0; b < 5; b++) {
        if ((mask & (1 << b)) !== 0) {
          sendInput({ t: "mu", b: b as MouseButton });
        }
      }
    }
  };

  const zoomStyle: React.CSSProperties | undefined =
    zoom.scale !== 1 || zoom.tx !== 0 || zoom.ty !== 0
      ? { transform: `translate(${zoom.tx}px, ${zoom.ty}px) scale(${zoom.scale})`, transformOrigin: "0 0" }
      : undefined;

  const dpr = getDevicePixelRatio();
  const originalCssW = dpr > 1 ? videoW / dpr : videoW;
  const originalCssH = dpr > 1 ? videoH / dpr : videoH;

  const videoStyle: React.CSSProperties =
    scaleMode === "original" && videoW > 0 && videoH > 0
      ? { width: `${originalCssW}px`, height: `${originalCssH}px` }
      : { width: "100%", height: "100%", objectFit: scaleMode === "stretch" ? "fill" : "contain" };

  return (
    <div
      ref={stageRef}
      data-testid="viewer-stage"
      className={`iwr-stage iwr-stage--${scaleMode}${safeVirtual ? " iwr-stage--safe-virtual" : ""}`}
      style={canControl && !gameMode ? { cursor: cursorShape } : undefined}
      onPointerMove={onPointerMove}
      onPointerDown={onPointerDown}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onMouseDown={onMouseGuard}
      onMouseUp={onMouseGuard}
      onAuxClick={onMouseGuard}
      onContextMenu={(e) => {
        e.preventDefault();
        if (!canControl) return;
        const now = Date.now();
        if (now - lastRightPointerDownAtRef.current <= 350 || (heldMaskRef.current & (1 << 2)) !== 0) {
          return;
        }
        const ne = e.nativeEvent as MouseEvent & { pointerType?: string };
        const isMouseContext = ne.pointerType ? ne.pointerType === "mouse" : !isMobileRef.current;
        if (!isMouseContext) return;
        if (e.ctrlKey) return;
        if (!isPointerLocked()) {
          const norm = toNormalized(e.clientX, e.clientY, getClientContentRect());
          if (!norm) return;
          emitTrackedInput({ t: "mm", x: norm.x, y: norm.y });
        } else {
          flushPendingPointer();
        }
        sendInput({ t: "md", b: 2 });
        sendInput({ t: "mu", b: 2 });
      }}
    >
      <div className="iwr-stage__canvas" style={zoomStyle}>
        <canvas
          ref={canvasRef}
          data-testid="remote-canvas"
          className={firstFramePainted || revealed ? "iwr-video iwr-video--ready" : "iwr-video"}
          style={videoStyle}
        />
      </div>
    </div>
  );
}
