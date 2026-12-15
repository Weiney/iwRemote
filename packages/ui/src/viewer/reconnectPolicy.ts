import { CloseReasons } from "@iwr/protocol";

export const RECONNECT_INITIAL_DELAY_MS = 500;
export const RECONNECT_MAX_DELAY_MS = 8_000;
export const RECONNECT_MAX_TOTAL_MS = 60_000;

const RECONNECTABLE_REASONS: ReadonlySet<string> = new Set([
  CloseReasons.peerGone,
  CloseReasons.timeout,
  CloseReasons.unreachable,
  CloseReasons.error,
]);

export function isReconnectableCloseReason(reason: string | null | undefined): boolean {
  return typeof reason === "string" && RECONNECTABLE_REASONS.has(reason);
}

export function computeReconnectBackoffMs(
  attemptIndex: number,
  initialDelayMs = RECONNECT_INITIAL_DELAY_MS,
  maxDelayMs = RECONNECT_MAX_DELAY_MS,
): number {
  const safeIdx = Math.max(0, Math.trunc(attemptIndex));
  return Math.min(maxDelayMs, initialDelayMs * 2 ** safeIdx);
}

export type ReconnectPhase =
  | "idle"
  | "waiting-backoff"
  | "attempting"
  | "given-up"
  | "cancelled";

export type DisconnectOutcome = "reconnecting" | "give-up" | "terminal";

export interface ReconnectControllerCallbacks {
  readonly onAttempt: (attemptNumber: number) => void;
  readonly onReconnecting: (reason: string) => void;
  readonly onGiveUp: (reason: string) => void;
}

export interface ReconnectControllerOptions {
  readonly initialDelayMs?: number;
  readonly maxDelayMs?: number;
  readonly maxTotalMs?: number;
  readonly now?: () => number;
}

export interface TriggerNowOptions {
  readonly forceAbortAttempt?: boolean;
  readonly grantForegroundAttempt?: boolean;
}

export interface ReconnectController {
  readonly phase: ReconnectPhase;
  readonly hasConnected: boolean;
  readonly attemptCount: number;
  markConnected(): void;
  pauseDeadline(): void;
  handleDisconnect(reason: string, opts?: { readonly immediate?: boolean }): DisconnectOutcome;
  triggerNow(opts?: TriggerNowOptions): boolean;
  cancel(): void;
}

export function createReconnectController(
  callbacks: ReconnectControllerCallbacks,
  options: ReconnectControllerOptions = {},
): ReconnectController {
  const initialDelayMs = options.initialDelayMs ?? RECONNECT_INITIAL_DELAY_MS;
  const maxDelayMs = options.maxDelayMs ?? RECONNECT_MAX_DELAY_MS;
  const maxTotalMs = options.maxTotalMs ?? RECONNECT_MAX_TOTAL_MS;
  const now = options.now ?? (() => Date.now());

  let phase: ReconnectPhase = "idle";
  let hasConnected = false;
  let startedAt: number | null = null;
  let segmentStartedAt: number | null = null;
  let remainingBudgetMs = maxTotalMs;
  let paused = false;
  let attemptCount = 0;
  let lastReason: string | null = null;
  let backoffTimer: ReturnType<typeof setTimeout> | null = null;
  let deadlineTimer: ReturnType<typeof setTimeout> | null = null;

  const clearBackoffTimer = () => {
    if (backoffTimer !== null) {
      clearTimeout(backoffTimer);
      backoffTimer = null;
    }
  };

  const clearDeadlineTimer = () => {
    if (deadlineTimer !== null) {
      clearTimeout(deadlineTimer);
      deadlineTimer = null;
    }
  };

  const clearAllTimers = () => {
    clearBackoffTimer();
    clearDeadlineTimer();
  };

  const giveUp = (reason: string) => {
    clearAllTimers();
    paused = false;
    segmentStartedAt = null;
    phase = "given-up";
    callbacks.onGiveUp(reason);
  };

  const armDeadline = (delayMs: number) => {
    clearDeadlineTimer();
    deadlineTimer = setTimeout(() => {
      deadlineTimer = null;
      if (paused) return;
      if (phase === "waiting-backoff" || phase === "attempting") {
        giveUp(lastReason ?? CloseReasons.timeout);
      }
    }, Math.max(0, delayMs));
  };

  const launchAttempt = () => {
    if (phase === "cancelled" || phase === "given-up") return;
    clearBackoffTimer();
    attemptCount += 1;
    phase = "attempting";
    callbacks.onAttempt(attemptCount);
  };

  const scheduleBackoff = () => {
    clearBackoffTimer();
    const delayMs = computeReconnectBackoffMs(attemptCount, initialDelayMs, maxDelayMs);
    phase = "waiting-backoff";
    backoffTimer = setTimeout(() => {
      backoffTimer = null;
      if (phase !== "waiting-backoff") return;
      launchAttempt();
    }, delayMs);
  };

  return {
    get phase() {
      return phase;
    },
    get hasConnected() {
      return hasConnected;
    },
    get attemptCount() {
      return attemptCount;
    },
    markConnected() {
      hasConnected = true;
      clearAllTimers();
      phase = "idle";
      startedAt = null;
      segmentStartedAt = null;
      remainingBudgetMs = maxTotalMs;
      paused = false;
      attemptCount = 0;
      lastReason = null;
    },
    pauseDeadline() {
      if (paused || phase === "idle" || phase === "given-up" || phase === "cancelled") return;
      clearDeadlineTimer();
      if (segmentStartedAt !== null) {
        remainingBudgetMs = Math.max(0, remainingBudgetMs - Math.max(0, now() - segmentStartedAt));
        segmentStartedAt = null;
      }
      paused = true;
    },
    handleDisconnect(reason, opts) {
      if (
        phase === "cancelled" ||
        phase === "given-up" ||
        !hasConnected ||
        !isReconnectableCloseReason(reason)
      ) {
        return "terminal";
      }
      lastReason = reason;
      const curNow = now();
      if (startedAt === null) {
        startedAt = curNow;
        segmentStartedAt = curNow;
        remainingBudgetMs = maxTotalMs;
        paused = false;
        attemptCount = 0;
        armDeadline(remainingBudgetMs);
        callbacks.onReconnecting(reason);
      } else if (paused) {
        paused = false;
        segmentStartedAt = curNow;
        if (remainingBudgetMs <= 0) {
          giveUp(reason);
          return "give-up";
        }
        armDeadline(remainingBudgetMs);
      } else {
        const elapsed = segmentStartedAt !== null ? Math.max(0, curNow - segmentStartedAt) : 0;
        if (remainingBudgetMs - elapsed <= 0) {
          giveUp(reason);
          return "give-up";
        }
      }

      if (opts?.immediate) {
        launchAttempt();
      } else {
        scheduleBackoff();
      }
      return "reconnecting";
    },
    triggerNow(opts) {
      if (phase === "cancelled") return false;
      const ensureForegroundBudget = () => {
        if (!opts?.grantForegroundAttempt) return;
        const curNow = now();
        if (paused) {
          paused = false;
          segmentStartedAt = curNow;
        }
        const elapsed = segmentStartedAt !== null ? Math.max(0, curNow - segmentStartedAt) : 0;
        if (remainingBudgetMs - elapsed <= 5_000) {
          remainingBudgetMs = maxTotalMs;
          segmentStartedAt = curNow;
          armDeadline(remainingBudgetMs);
        }
      };
      if (phase === "waiting-backoff") {
        ensureForegroundBudget();
        launchAttempt();
        return true;
      }
      if (phase === "attempting") {
        if (!opts?.forceAbortAttempt || paused) return false;
        ensureForegroundBudget();
        launchAttempt();
        return true;
      }
      if (phase === "given-up" && hasConnected && lastReason && isReconnectableCloseReason(lastReason)) {
        const curNow = now();
        startedAt = curNow;
        segmentStartedAt = curNow;
        remainingBudgetMs = maxTotalMs;
        paused = false;
        attemptCount = 0;
        clearAllTimers();
        armDeadline(remainingBudgetMs);
        callbacks.onReconnecting(lastReason);
        launchAttempt();
        return true;
      }
      return false;
    },
    cancel() {
      phase = "cancelled";
      paused = false;
      segmentStartedAt = null;
      clearAllTimers();
    },
  };
}
