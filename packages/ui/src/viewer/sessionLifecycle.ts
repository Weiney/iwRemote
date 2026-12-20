import type {
  ControllerPeerOptions,
  DisplayInfo,
  PlatformAdapter,
  QualitySettings,
  ScaleMode,
  SessionMode,
  Settings,
  ViewerParams,
} from "@iwr/protocol";
import { isSnugDisplay, type ViewportSnapshot } from "./virtualDisplay";

const AUTO_SCALE_MIN_HOST_PIXELS = 2_100_000; // Leave <= 1080p hosts at 1000‰
const AUTO_SCALE_MIN_PERMILLE = 500;
const AUTO_SCALE_MAX_PERMILLE = 1000;
const AUTO_SCALE_STEP_PERMILLE = 50;
const AUTO_SCALE_NOOP_RATIO = 0.92;

export interface ViewportAutoScaleInput {
  readonly hostDisplay: DisplayInfo | null;
  readonly viewport: ViewportSnapshot | null;
  readonly scaleMode?: ScaleMode;
  readonly isVirtualDisplay?: boolean;
}

/**
 * Computes a viewport-matched default `outputScalePermille` (500..=1000, quantized to 50‰)
 * when the user has not explicitly pinned a manual resolution scale.
 *
 * Returns `null` when dimensions are unavailable, `1000` for <= 1080p hosts, `original` 1:1
 * scale mode, virtual/Snug displays (which already size to the controller viewport), or when
 * the controller viewport can display >= 92% of the host's physical pixels.
 */
export function computeViewportAutoOutputScalePermille(
  input: ViewportAutoScaleInput,
): number | null {
  const { hostDisplay, viewport, scaleMode = "fit", isVirtualDisplay = false } = input;
  if (!hostDisplay || !viewport) return null;
  if (
    hostDisplay.width <= 0 ||
    hostDisplay.height <= 0 ||
    viewport.width <= 0 ||
    viewport.height <= 0
  ) {
    return null;
  }
  if (
    scaleMode === "original" ||
    isVirtualDisplay ||
    hostDisplay.virtual === true ||
    isSnugDisplay(hostDisplay)
  ) {
    return AUTO_SCALE_MAX_PERMILLE;
  }
  const hostPixels = hostDisplay.width * hostDisplay.height;
  if (hostPixels <= AUTO_SCALE_MIN_HOST_PIXELS) {
    return AUTO_SCALE_MAX_PERMILLE;
  }

  const effectiveDpr = Math.min(2, Math.max(1, Number.isFinite(viewport.scaleFactor) ? viewport.scaleFactor : 1));
  const vpPhysW = viewport.width * effectiveDpr;
  const vpPhysH = viewport.height * effectiveDpr;
  const ratio = Math.min(vpPhysW / hostDisplay.width, vpPhysH / hostDisplay.height);
  if (!Number.isFinite(ratio) || ratio >= AUTO_SCALE_NOOP_RATIO) {
    return AUTO_SCALE_MAX_PERMILLE;
  }

  const rawPermille = Math.ceil((ratio * 1000) / AUTO_SCALE_STEP_PERMILLE) * AUTO_SCALE_STEP_PERMILLE;
  return Math.min(AUTO_SCALE_MAX_PERMILLE, Math.max(AUTO_SCALE_MIN_PERMILLE, rawPermille));
}

export interface ResumeTokenRecord {
  readonly token: string;
  readonly fingerprint: string;
  readonly clientId: string;
  readonly mode: SessionMode;
}

export interface BuildAttemptPeerInput {
  readonly sessionId: string;
  readonly params: ViewerParams;
  readonly adapter: PlatformAdapter;
  readonly settings: Settings | null;
  readonly password: string | undefined;
  readonly pinnedFingerprint: string | undefined;
  readonly resumeToken: ResumeTokenRecord | null;
  readonly initialViewport?: ViewportSnapshot;
  readonly isInboundDesktopController?: (remoteFingerprint: string) => boolean;
}

export function isCoarseTouchWebDevice(): boolean {
  if (typeof window === "undefined") return false;
  if (typeof window.matchMedia === "function" && window.matchMedia("(pointer: coarse)").matches) {
    return true;
  }
  return false;
}

export function buildControllerPeerOptions(input: BuildAttemptPeerInput): ControllerPeerOptions {
  const {
    sessionId,
    params,
    adapter,
    settings,
    password,
    pinnedFingerprint,
    resumeToken,
    initialViewport,
    isInboundDesktopController,
  } = input;
  const clientIdentity = adapter.getClientIdentity();
  const initialTouchMode = settings?.viewer.touchMode ?? "inertial";
  const outputScalePermille = settings?.viewer.outputScalePermille;
  const quality: QualitySettings | undefined = settings?.quality;
  const normPinnedFp = pinnedFingerprint?.trim().toLowerCase();
  const canUseResume =
    resumeToken !== null &&
    normPinnedFp !== undefined &&
    resumeToken.fingerprint === normPinnedFp &&
    resumeToken.clientId === clientIdentity.id &&
    resumeToken.mode === params.mode;

  const isMobileOrCoarseWeb =
    adapter.kind === "mobile" || (adapter.kind === "web" && isCoarseTouchWebDevice());
  const preferVirtualDisplay =
    params.mode === "control" && params.virtualDisplay !== undefined;
  const opts: ControllerPeerOptions & { initialViewport?: ViewportSnapshot } = {
    sessionId,
    target: {
      addr: params.addr,
      ...(params.altAddrs ? { altAddrs: params.altAddrs } : {}),
      ...(params.relay ? { relay: params.relay } : {}),
      ...(pinnedFingerprint ? { expectedFingerprint: pinnedFingerprint } : {}),
      ...(params.targetName ? { name: params.targetName } : {}),
      ...(params.targetPlatform ? { platform: params.targetPlatform } : {}),
    },
    client: clientIdentity,
    mode: params.mode,
    password,
    ...(canUseResume ? { resumeToken: resumeToken.token } : {}),
    quality,
    manualVideoAck: true,
    enableCursorShape: adapter.kind !== "mobile" ? true : initialTouchMode !== "touchpad",
    ...(params.mode === "control" && isMobileOrCoarseWeb ? { enableTextFocus: true } : {}),
    ...(outputScalePermille !== undefined && outputScalePermille !== 1000 ? { outputScalePermille } : {}),
    ...(initialViewport ? { initialViewport } : {}),
    preferVirtualDisplay,
    ...(isInboundDesktopController ? { isInboundDesktopController } : {}),
  };
  return opts;
}

export const LIFECYCLE_RESUME_COALESCE_MS = 800;

export interface SubscribeSessionLifecycleOptions {
  readonly coalesceMs?: number;
  readonly now?: () => number;
}

export function subscribeSessionLifecycle(
  adapter: PlatformAdapter,
  onResumeOrOnline: () => void,
  options: SubscribeSessionLifecycleOptions = {},
): () => void {
  const coalesceMs = options.coalesceMs ?? LIFECYCLE_RESUME_COALESCE_MS;
  const now = options.now ?? (() => Date.now());
  let lastTriggerAt: number | null = null;

  const trigger = () => {
    const curNow = now();
    if (
      coalesceMs > 0 &&
      lastTriggerAt !== null &&
      curNow >= lastTriggerAt &&
      curNow - lastTriggerAt < coalesceMs
    ) {
      return;
    }
    lastTriggerAt = curNow;
    onResumeOrOnline();
  };

  const onVisibility = () => {
    if (document.visibilityState === "visible") {
      trigger();
    }
  };
  const onOnline = () => {
    trigger();
  };

  document.addEventListener("visibilitychange", onVisibility);
  window.addEventListener("online", onOnline);
  const offAppResume = adapter.onAppResume?.(trigger);

  return () => {
    document.removeEventListener("visibilitychange", onVisibility);
    window.removeEventListener("online", onOnline);
    offAppResume?.();
  };
}
