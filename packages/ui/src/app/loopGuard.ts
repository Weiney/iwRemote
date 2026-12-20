import {
  isDesktopScreenMode,
  normalizeFingerprint,
  type ActiveHostSession,
  type SessionMode,
} from "@iwr/protocol";
import { isActiveConnectedSession } from "./format";

export type LoopGuardBlockReason = "self_connection" | "reciprocal_control";

/**
 * Extracts normalized lowercase 16-hex host fingerprints of remote peers that
 * currently hold an active connected desktop-screen (`control` or `view`) inbound
 * session on this device.
 */
export function getInboundDesktopControllerFingerprints(
  sessions: readonly ActiveHostSession[],
): Set<string> {
  const fps = new Set<string>();
  for (const s of sessions) {
    if (!isActiveConnectedSession(s)) continue;
    if (!isDesktopScreenMode(s.mode)) continue;
    const fp = normalizeFingerprint(s.controller?.hostFingerprint);
    if (fp) fps.add(fp);
  }
  return fps;
}

export interface LoopGuardCheckInput {
  readonly targetFingerprint?: string | null;
  readonly mode: SessionMode;
  readonly localHostFingerprint?: string | null;
  readonly inboundDesktopControllers: ReadonlySet<string>;
}

/**
 * Checks whether launching an outbound session to `targetFingerprint` in `mode`
 * should be blocked by the self-connection or reciprocal-control loop guard.
 *
 * Non-desktop modes (`file`, `terminal`) are always allowed.
 */
export function checkLoopGuardBlock(input: LoopGuardCheckInput): LoopGuardBlockReason | null {
  if (!isDesktopScreenMode(input.mode)) return null;
  const targetFp = normalizeFingerprint(input.targetFingerprint);
  if (!targetFp) return null;
  const localFp = normalizeFingerprint(input.localHostFingerprint);
  if (localFp && targetFp === localFp) {
    return "self_connection";
  }
  if (input.inboundDesktopControllers.has(targetFp)) {
    return "reciprocal_control";
  }
  return null;
}

/**
 * Returns the desktop-screen guard status for a peer (used for UI badges and
 * disabling desktop `control`/`view` launch buttons while keeping `file`/`terminal` enabled).
 */
export function getPeerLoopGuardStatus(input: {
  readonly targetFingerprint?: string | null;
  readonly localHostFingerprint?: string | null;
  readonly inboundDesktopControllers: ReadonlySet<string>;
}): LoopGuardBlockReason | null {
  return checkLoopGuardBlock({
    ...input,
    mode: "control",
  });
}

export function loopGuardErrorKey(reason: LoopGuardBlockReason): string {
  return reason === "self_connection" ? "app.err.self_connection" : "app.err.reciprocal_control";
}
