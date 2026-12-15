import {
  DEFAULT_DIRECT_PORT,
  normalizeHostAddr,
  type ConnectionStats,
  type DisplayInfo,
  type HostInfo,
  type PeerState,
  type Platform,
  type SessionMode,
  type TransferInfo,
  type ViewerParams,
} from "@iwr/protocol";

export interface ViewerSessionTransferBrief {
  readonly activeCount: number;
  readonly progressPct: number | null;
  readonly primaryFileName: string | null;
}

export interface ViewerPooledSessionItem {
  readonly sessionId: string;
  readonly targetKey: string;
  readonly title: string;
  readonly addr: string;
  readonly fingerprint?: string;
  readonly platform: Platform;
  readonly mode: SessionMode;
  readonly peerState: PeerState;
  readonly rttMs: number | null;
  readonly displayLabel: string | null;
  readonly resolutionLabel: string | null;
  readonly virtualDisplayActive: boolean;
  readonly thumbnailDataUrl: string | null;
  readonly transfer: ViewerSessionTransferBrief | null;
}

export interface ViewerSessionLiveSnapshot extends ViewerPooledSessionItem {
  readonly closedReason: string | null;
}

export function summarizeSessionTransfers(
  transfers: readonly TransferInfo[],
): ViewerSessionTransferBrief | null {
  const activeTransfers = transfers.filter(
    (tr) => tr.state === "pending" || tr.state === "active",
  );
  if (activeTransfers.length === 0) return null;

  let totalBytes = 0;
  let transferredBytes = 0;
  for (const tr of activeTransfers) {
    if (tr.size > 0) {
      totalBytes += tr.size;
      transferredBytes += Math.min(tr.size, Math.max(0, tr.transferred));
    }
  }
  const primary =
    activeTransfers.find((tr) => tr.state === "active") ?? activeTransfers[0] ?? null;

  return {
    activeCount: activeTransfers.length,
    progressPct:
      totalBytes > 0
        ? Math.min(100, Math.max(0, Math.round((transferredBytes / totalBytes) * 100)))
        : null,
    primaryFileName: primary?.name ?? null,
  };
}

export interface BuildViewerLiveSnapshotInput {
  readonly sessionId: string;
  readonly params: ViewerParams | null;
  readonly hostInfo: HostInfo | null;
  readonly connectedAddr: string | null;
  readonly title: string;
  readonly peerState: PeerState;
  readonly closedReason: string | null;
  readonly stats: ConnectionStats | null;
  readonly streamWidth: number;
  readonly streamHeight: number;
  readonly activeDisplay: DisplayInfo | null;
  readonly virtualDisplayActive: boolean;
  readonly thumbnailDataUrl: string | null;
  readonly transfer: ViewerSessionTransferBrief | null;
}

export function buildViewerLiveSnapshot(
  input: BuildViewerLiveSnapshotInput,
): ViewerSessionLiveSnapshot {
  const rawAddr = input.connectedAddr ?? input.params?.addr ?? "";
  const normalizedAddr = input.params?.addr
    ? normalizeHostAddr(input.params.addr, DEFAULT_DIRECT_PORT)
    : null;
  const fp = input.hostInfo?.fingerprint ?? input.params?.expectedFingerprint;
  const targetId = fp || normalizedAddr || input.params?.addr || input.sessionId;
  const mode: SessionMode = input.params?.mode ?? "control";
  const targetKey = `${targetId.toLowerCase()}::${mode}`;
  const platform: Platform = input.hostInfo?.platform ?? input.params?.targetPlatform ?? "windows";

  const resolutionLabel =
    input.streamWidth > 0 && input.streamHeight > 0
      ? `${input.streamWidth}×${input.streamHeight}`
      : input.activeDisplay
        ? `${input.activeDisplay.width}×${input.activeDisplay.height}`
        : null;

  return {
    sessionId: input.sessionId,
    targetKey,
    title: input.title || input.params?.addr || input.sessionId,
    addr: rawAddr,
    ...(fp ? { fingerprint: fp } : {}),
    platform,
    mode,
    peerState: input.peerState,
    rttMs: input.stats?.rttMs ?? null,
    displayLabel: input.activeDisplay?.name ?? null,
    resolutionLabel,
    virtualDisplayActive: input.virtualDisplayActive,
    thumbnailDataUrl: input.thumbnailDataUrl,
    transfer: input.transfer,
    closedReason: input.closedReason,
  };
}
