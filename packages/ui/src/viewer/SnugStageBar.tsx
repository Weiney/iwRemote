import { useCallback, useEffect, useRef } from "react";
import { Camera, ChevronUp, Loader2 } from "lucide-react";
import type { HapticFeedbackKind } from "@iwr/protocol";
import { useT } from "../shared/i18n";
import { tryCapturePointer, tryReleasePointer } from "./capsuleSwipeMath";

export interface SnugStageBarProps {
  readonly visible: boolean;
  readonly portraitMobile: boolean;
  readonly activeWindowLabel: string | null;
  readonly capturingScreenshot?: boolean;
  readonly onTakeScreenshot: () => void;
  readonly onOpenConsole: () => void;
  readonly onCycleWindow: (dir: 1 | -1) => void;
  readonly onHaptic?: (kind: HapticFeedbackKind) => void;
}

const SWIPE_HORIZONTAL_PX = 32;
const SWIPE_UP_PX = 16;
const EDGE_SWIPE_RIGHT_PX = 18;

export function SnugStageBar({
  visible,
  portraitMobile,
  activeWindowLabel,
  capturingScreenshot = false,
  onTakeScreenshot,
  onOpenConsole,
  onCycleWindow,
  onHaptic,
}: SnugStageBarProps) {
  const t = useT();
  const gestureRef = useRef<{ startX: number; startY: number; pointerId: number } | null>(null);
  const targetElRef = useRef<HTMLButtonElement | null>(null);
  const suppressClickRef = useRef(false);
  const suppressClickTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const clearSuppressTimer = useCallback(() => {
    if (suppressClickTimerRef.current !== null) {
      clearTimeout(suppressClickTimerRef.current);
      suppressClickTimerRef.current = null;
    }
  }, []);

  const armSuppressClick = useCallback(() => {
    suppressClickRef.current = true;
    clearSuppressTimer();
    suppressClickTimerRef.current = setTimeout(() => {
      suppressClickTimerRef.current = null;
      suppressClickRef.current = false;
    }, 0);
  }, [clearSuppressTimer]);

  const cancelGesture = useCallback(() => {
    const g = gestureRef.current;
    gestureRef.current = null;
    if (g) {
      tryReleasePointer(targetElRef.current, g.pointerId);
    }
    clearSuppressTimer();
    suppressClickRef.current = false;
  }, [clearSuppressTimer]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    window.addEventListener("blur", cancelGesture);
    return () => {
      window.removeEventListener("blur", cancelGesture);
      cancelGesture();
    };
  }, [cancelGesture]);

  if (!visible) return null;

  if (!portraitMobile) {
    return (
      <button
        type="button"
        data-testid="snug-edge-handle"
        className="iwr-snug-edge-handle"
        aria-label={t("viewer.snugBar.edgeHandle")}
        title={t("viewer.snugBar.edgeHandle")}
        onPointerDown={(e) => {
          clearSuppressTimer();
          suppressClickRef.current = false;
          targetElRef.current = e.currentTarget;
          gestureRef.current = { startX: e.clientX, startY: e.clientY, pointerId: e.pointerId };
          tryCapturePointer(e.currentTarget, e.pointerId);
        }}
        onPointerUp={(e) => {
          const g = gestureRef.current;
          if (!g || g.pointerId !== e.pointerId) return;
          gestureRef.current = null;
          tryReleasePointer(e.currentTarget, e.pointerId);
          const dx = e.clientX - g.startX;
          const dy = e.clientY - g.startY;
          if (dx >= EDGE_SWIPE_RIGHT_PX && Math.abs(dx) > Math.abs(dy)) {
            armSuppressClick();
            onHaptic?.("medium");
            onOpenConsole();
          }
        }}
        onPointerCancel={(e) => {
          if (gestureRef.current?.pointerId === e.pointerId) cancelGesture();
        }}
        onLostPointerCapture={(e) => {
          if (e.target === e.currentTarget && gestureRef.current?.pointerId === e.pointerId) cancelGesture();
        }}
        onClick={() => {
          if (suppressClickRef.current) {
            clearSuppressTimer();
            suppressClickRef.current = false;
            return;
          }
          onHaptic?.("medium");
          onOpenConsole();
        }}
      >
        <span className="iwr-snug-edge-handle__pill" aria-hidden="true" />
      </button>
    );
  }

  return (
    <div className="iwr-snug-stage-bar" data-testid="snug-stage-bar">
      <button
        type="button"
        data-testid="snug-bar-screenshot"
        className="iwr-snug-stage-bar__shot"
        aria-label={t("viewer.snugBar.screenshot")}
        title={t("viewer.snugBar.screenshot")}
        disabled={capturingScreenshot}
        onClick={(e) => {
          e.currentTarget.blur();
          onHaptic?.("light");
          onTakeScreenshot();
        }}
      >
        {capturingScreenshot ? (
          <Loader2 size={14} className="iwr-v-spin" aria-hidden="true" />
        ) : (
          <Camera size={14} aria-hidden="true" />
        )}
      </button>

      <button
        type="button"
        data-testid="snug-bar-handle"
        className="iwr-snug-stage-bar__handle"
        aria-label={t("viewer.snugBar.openConsole")}
        title={t("viewer.snugBar.openConsole")}
        onPointerDown={(e) => {
          clearSuppressTimer();
          suppressClickRef.current = false;
          targetElRef.current = e.currentTarget;
          gestureRef.current = { startX: e.clientX, startY: e.clientY, pointerId: e.pointerId };
          tryCapturePointer(e.currentTarget, e.pointerId);
        }}
        onPointerUp={(e) => {
          const g = gestureRef.current;
          if (!g || g.pointerId !== e.pointerId) return;
          gestureRef.current = null;
          tryReleasePointer(e.currentTarget, e.pointerId);
          const dx = e.clientX - g.startX;
          const dy = e.clientY - g.startY;
          if (Math.abs(dx) >= SWIPE_HORIZONTAL_PX && Math.abs(dx) > Math.abs(dy) * 1.35) {
            armSuppressClick();
            onHaptic?.("rigid");
            onCycleWindow(dx < 0 ? 1 : -1);
            return;
          }
          if (dy <= -SWIPE_UP_PX && Math.abs(dy) >= Math.abs(dx)) {
            armSuppressClick();
            onHaptic?.("medium");
            onOpenConsole();
          }
        }}
        onPointerCancel={(e) => {
          if (gestureRef.current?.pointerId === e.pointerId) cancelGesture();
        }}
        onLostPointerCapture={(e) => {
          if (e.target === e.currentTarget && gestureRef.current?.pointerId === e.pointerId) cancelGesture();
        }}
        onClick={(e) => {
          e.currentTarget.blur();
          if (suppressClickRef.current) {
            clearSuppressTimer();
            suppressClickRef.current = false;
            return;
          }
          onHaptic?.("medium");
          onOpenConsole();
        }}
      >
        <span className="iwr-snug-stage-bar__pill" aria-hidden="true" />
        <ChevronUp size={12} className="iwr-snug-stage-bar__chevron" aria-hidden="true" />
        <span className="iwr-snug-stage-bar__label">{activeWindowLabel ?? t("viewer.snugBar.emptyHint")}</span>
      </button>
    </div>
  );
}
