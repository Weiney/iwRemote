import type {
  ControllerPeerOptions,
  PlatformAdapter,
  QualitySettings,
  SessionMode,
  Settings,
  ViewerParams,
} from "@iwr/protocol";
import type { ViewportSnapshot } from "./virtualDisplay";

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
