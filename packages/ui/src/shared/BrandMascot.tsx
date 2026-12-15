import { useEffect, useRef, useState, useSyncExternalStore, type MouseEvent } from "react";
import { useBlinkyGaze } from "./useBlinkyGaze";

export type BlinkyMood =
  | "ready"
  | "connecting"
  | "active"
  | "privacy"
  | "paused"
  | "error"
  | "happy"
  | "shy"
  | "peek"
  | "dizzy";

export interface BlinkyMarkProps {
  size?: number;
  mood?: BlinkyMood;
  variant?: "squircle" | "glyph";
  className?: string;
  interactive?: boolean;
  trackPointer?: boolean;
  calm?: boolean;
  pokeLabel?: string;
  onPoke?: (combo: number) => void;
}

const ORB_COLOR: Record<BlinkyMood, string> = {
  ready: "#10B981",
  connecting: "#10B981",
  active: "#10B981",
  privacy: "#10B981",
  paused: "#A1A1AA",
  error: "#EF4444",
  happy: "#10B981",
  shy: "#10B981",
  peek: "#10B981",
  dizzy: "#F59E0B",
};

interface TransientEntry {
  mood: BlinkyMood;
  seq: number;
}

const reactionListeners = new Set<() => void>();
const transientMoods = new Map<string, TransientEntry>();
let activeReaction: TransientEntry | null = null;
let reactionTimer: ReturnType<typeof setTimeout> | null = null;
let moodSeq = 0;

function computeReactionSnapshot(): BlinkyMood | null {
  let best: TransientEntry | null = activeReaction;
  for (const entry of transientMoods.values()) {
    if (!best || entry.seq > best.seq) {
      best = entry;
    }
  }
  return best?.mood ?? null;
}

let cachedSnapshot: BlinkyMood | null = null;

function notifyReactionListeners(): void {
  const next = computeReactionSnapshot();
  if (next === cachedSnapshot) return;
  cachedSnapshot = next;
  for (const listener of reactionListeners) {
    listener();
  }
}

function subscribeBlinkyReactions(listener: () => void): () => void {
  reactionListeners.add(listener);
  return () => {
    reactionListeners.delete(listener);
  };
}

function getBlinkyReactionSnapshot(): BlinkyMood | null {
  return cachedSnapshot;
}

export function emitBlinkyReaction(mood: BlinkyMood, durationMs = 950): void {
  if (reactionTimer !== null) {
    clearTimeout(reactionTimer);
    reactionTimer = null;
  }
  moodSeq += 1;
  activeReaction = { mood, seq: moodSeq };
  notifyReactionListeners();
  reactionTimer = setTimeout(() => {
    reactionTimer = null;
    activeReaction = null;
    notifyReactionListeners();
  }, durationMs);
}

export function setBlinkyTransientMood(sourceId: string, mood: BlinkyMood | null): void {
  if (mood === null) {
    if (!transientMoods.has(sourceId)) return;
    transientMoods.delete(sourceId);
    notifyReactionListeners();
    return;
  }
  const existing = transientMoods.get(sourceId);
  if (existing && existing.mood === mood) return;
  moodSeq += 1;
  transientMoods.set(sourceId, { mood, seq: moodSeq });
  notifyReactionListeners();
}

export function useBlinkyReaction(): BlinkyMood | null {
  return useSyncExternalStore(
    subscribeBlinkyReactions,
    getBlinkyReactionSnapshot,
    () => null,
  );
}

export function resetBlinkyReactionsForTest(): void {
  if (reactionTimer !== null) {
    clearTimeout(reactionTimer);
    reactionTimer = null;
  }
  activeReaction = null;
  transientMoods.clear();
  moodSeq = 0;
  notifyReactionListeners();
}

/**
 * Blinky Pebble ("电波小石灵") brand emblem:
 * - `squircle`: warm ceramic rounded app-icon tile framing Blinky (Titlebar, TrayPopover, Approval, Share).
 * - `glyph`: frameless silhouette sprite for compact capsules & footers (ControlBar, Settings footer, Privacy pill).
 */
export function BlinkyMark({
  size = 24,
  mood = "ready",
  variant = "squircle",
  className,
  interactive = false,
  trackPointer = false,
  calm = false,
  pokeLabel,
  onPoke,
}: BlinkyMarkProps) {
  const svgRef = useRef<SVGSVGElement | null>(null);
  const [pokeState, setPokeState] = useState<{ mood: "happy" | "dizzy"; kind: "bounce" | "combo"; seq: number } | null>(null);
  const streakRef = useRef(0);
  const pokeSeqRef = useRef(0);
  const streakTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pokeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (streakTimerRef.current !== null) clearTimeout(streakTimerRef.current);
      if (pokeTimerRef.current !== null) clearTimeout(pokeTimerRef.current);
    };
  }, []);

  useBlinkyGaze(svgRef, trackPointer);

  const effectiveMood: BlinkyMood = pokeState?.mood ?? mood;
  const orb = ORB_COLOR[effectiveMood];
  const isSquircle = variant === "squircle";
  const animatedOrb = effectiveMood === "connecting" || effectiveMood === "active";

  const cls = [
    "iwr-blinky-mark",
    isSquircle ? "iwr-blinky-mark--squircle" : "iwr-blinky-mark--glyph",
    `iwr-blinky-mark--${effectiveMood}`,
    calm ? "iwr-blinky-mark--calm" : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  const renderEyes = () => {
    if (effectiveMood === "paused") {
      return (
        <>
          <rect x="21.5" y="37" width="7.2" height="3.2" rx="1.6" fill="#A1A1AA" />
          <rect x="35.3" y="37" width="7.2" height="3.2" rx="1.6" fill="#A1A1AA" />
        </>
      );
    }
    if (effectiveMood === "privacy") {
      return (
        <>
          <rect x="22.5" y="32" width="5.6" height="12" rx="2.8" fill="#FAFAF9" />
          <path
            d="M34.8 39.2Q39 34 43.2 39.2"
            stroke="#10B981"
            strokeWidth="3.4"
            strokeLinecap="round"
          />
        </>
      );
    }
    if (effectiveMood === "error") {
      return (
        <>
          <circle cx="25.2" cy="38" r="3.6" fill="#FAFAF9" />
          <circle cx="38.8" cy="38" r="3.6" fill="#FAFAF9" />
        </>
      );
    }
    if (effectiveMood === "connecting") {
      return (
        <>
          <rect x="25.2" y="32" width="5.6" height="11.5" rx="2.8" fill="#FAFAF9" />
          <rect x="38.2" y="32" width="5.6" height="11.5" rx="2.8" fill="#FAFAF9" />
        </>
      );
    }
    if (effectiveMood === "happy") {
      return (
        <>
          <path
            d="M21.5 40.5 Q25.3 33.5 29.1 40.5"
            stroke="#FAFAF9"
            strokeWidth="2.8"
            strokeLinecap="round"
            fill="none"
          />
          <path
            d="M34.9 40.5 Q38.7 33.5 42.5 40.5"
            stroke="#FAFAF9"
            strokeWidth="2.8"
            strokeLinecap="round"
            fill="none"
          />
        </>
      );
    }
    if (effectiveMood === "shy") {
      return (
        <>
          <path
            d="M21.5 37.5 Q25.3 41.2 29.1 37.5"
            stroke="#FAFAF9"
            strokeWidth="2.6"
            strokeLinecap="round"
            fill="none"
          />
          <path
            d="M34.9 37.5 Q38.7 41.2 42.5 37.5"
            stroke="#FAFAF9"
            strokeWidth="2.6"
            strokeLinecap="round"
            fill="none"
          />
        </>
      );
    }
    if (effectiveMood === "peek") {
      return (
        <>
          <path
            d="M21.5 37.5 Q25.3 41.2 29.1 37.5"
            stroke="#FAFAF9"
            strokeWidth="2.6"
            strokeLinecap="round"
            fill="none"
          />
          <rect x="37.4" y="32" width="5.6" height="12" rx="2.8" fill="#FAFAF9" />
        </>
      );
    }
    if (effectiveMood === "dizzy") {
      return (
        <>
          <path
            d="M21.5 34.5 L26.8 38 L21.5 41.5"
            stroke="#FAFAF9"
            strokeWidth="2.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            fill="none"
          />
          <path
            d="M42.5 34.5 L37.2 38 L42.5 41.5"
            stroke="#FAFAF9"
            strokeWidth="2.6"
            strokeLinecap="round"
            strokeLinejoin="round"
            fill="none"
          />
        </>
      );
    }
    return (
      <>
        <rect x="22.5" y="32" width="5.6" height="12" rx="2.8" fill="#FAFAF9" className="iwr-blinky-eye--blink" />
        <rect x="35.9" y="32" width="5.6" height="12" rx="2.8" fill="#FAFAF9" className="iwr-blinky-eye--blink" />
      </>
    );
  };

  const handlePoke = (e: MouseEvent<HTMLButtonElement>) => {
    if (e.detail > 0) e.currentTarget.blur();
    if (streakTimerRef.current !== null) clearTimeout(streakTimerRef.current);
    if (pokeTimerRef.current !== null) clearTimeout(pokeTimerRef.current);

    const nextStreak = streakRef.current + 1;
    const nextSeq = pokeSeqRef.current + 1;
    pokeSeqRef.current = nextSeq;
    onPoke?.(nextStreak);

    if (nextStreak >= 3) {
      streakRef.current = 0;
      pokeSeqRef.current = 0;
      setPokeState({ mood: "dizzy", kind: "combo", seq: nextSeq });
      pokeTimerRef.current = setTimeout(() => {
        pokeTimerRef.current = null;
        setPokeState(null);
      }, 1100);
    } else {
      streakRef.current = nextStreak;
      setPokeState({ mood: "happy", kind: "bounce", seq: nextSeq });
      streakTimerRef.current = setTimeout(() => {
        streakTimerRef.current = null;
        streakRef.current = 0;
      }, 1800);
      pokeTimerRef.current = setTimeout(() => {
        pokeTimerRef.current = null;
        pokeSeqRef.current = 0;
        setPokeState(null);
      }, 950);
    }
  };

  const pokedAttr = pokeState
    ? pokeState.kind === "combo"
      ? "combo"
      : pokeState.seq % 2 === 1
        ? "bounce"
        : "bounce-alt"
    : undefined;

  const svgNode = (
    <svg
      ref={svgRef}
      width={size}
      height={size}
      viewBox="0 0 64 64"
      fill="none"
      aria-hidden="true"
      data-testid="blinky-mark"
      data-blinky-mood={effectiveMood}
      data-blinky-poked={pokedAttr}
      className={cls}
    >
      {isSquircle ? (
        <rect
          x="2"
          y="2"
          width="60"
          height="60"
          rx="15"
          className="iwr-blinky-tile"
          strokeWidth="2"
        />
      ) : null}

      <g className="iwr-blinky-body">
        <g className="iwr-blinky-parallax">
          {effectiveMood === "active" || effectiveMood === "happy" ? (
            <>
              <path
                d="M22.5 14.5C20 11.5 20 7.5 22.5 4.8"
                stroke="#10B981"
                strokeWidth="2.4"
                strokeLinecap="round"
                className="iwr-blinky-wave"
              />
              <path
                d="M41.5 14.5C44 11.5 44 7.5 41.5 4.8"
                stroke="#10B981"
                strokeWidth="2.4"
                strokeLinecap="round"
                className="iwr-blinky-wave"
              />
            </>
          ) : null}
          <g className={effectiveMood === "paused" ? "iwr-blinky-antenna iwr-blinky-antenna--droop" : "iwr-blinky-antenna"}>
            <line
              x1="32"
              y1="24"
              x2="32"
              y2="14.8"
              stroke={isSquircle ? "#18181B" : "currentColor"}
              strokeWidth="3.2"
              strokeLinecap="round"
            />
            <circle
              cx="32"
              cy="11.8"
              r="4.6"
              fill={orb}
              className={animatedOrb ? "iwr-blinky-orb iwr-blinky-orb--pulse" : "iwr-blinky-orb"}
            />
          </g>
          <path
            d="M12 40C12 26.5 20.5 22 32 22C43.5 22 52 26.5 52 40C52 48.5 45.5 52.5 32 52.5C18.5 52.5 12 48.5 12 40Z"
            className="iwr-blinky-pebble"
            fill="#18181B"
            stroke={isSquircle ? "none" : "rgba(255,255,255,0.28)"}
            strokeWidth={isSquircle ? 0 : 2.4}
          />
          <g className="iwr-blinky-eyes">{renderEyes()}</g>
        </g>
      </g>
    </svg>
  );

  if (!interactive) {
    return svgNode;
  }

  return (
    <button
      type="button"
      className="iwr-blinky-btn"
      data-no-drag
      data-testid="blinky-poke-btn"
      aria-label={pokeLabel ?? "Blinky"}
      title={pokeLabel ?? "Blinky"}
      onClick={handlePoke}
    >
      {svgNode}
    </button>
  );
}

export type BlinkySceneKind =
  | "lan-empty"
  | "probing"
  | "recents-empty"
  | "book-empty"
  | "no-match"
  | "connecting"
  | "privacy";

export interface BlinkySceneProps {
  kind: BlinkySceneKind;
  size?: "xs" | "sm" | "md";
  className?: string;
}

const SCENE_DIMS: Record<NonNullable<BlinkySceneProps["size"]>, { width: number; height: number }> = {
  xs: { width: 38, height: 28 },
  sm: { width: 54, height: 40 },
  md: { width: 84, height: 62 },
};

/**
 * Blinky Pebble reactive UI spot illustrations for empty lists, LAN radar scan, connecting state, and Privacy Curtain.
 */
export function BlinkyScene({ kind, size = "sm", className }: BlinkySceneProps) {
  const { width, height } = SCENE_DIMS[size];
  const cls = ["iwr-blinky-scene", `iwr-blinky-scene--${kind}`, className ?? ""].filter(Boolean).join(" ");

  if (kind === "connecting") {
    return (
      <svg
        width={width}
        height={height}
        viewBox="0 0 120 88"
        fill="none"
        aria-hidden="true"
        data-testid="blinky-scene"
        data-blinky-scene={kind}
        className={cls}
      >
        {/* Motion speed lines */}
        <line x1="16" y1="42" x2="34" y2="42" stroke="currentColor" strokeOpacity="0.45" strokeWidth="3.5" strokeLinecap="round" className="iwr-blinky-dash" />
        <line x1="10" y1="51" x2="32" y2="51" stroke="currentColor" strokeOpacity="0.72" strokeWidth="3.5" strokeLinecap="round" className="iwr-blinky-dash iwr-blinky-dash--d2" />
        <line x1="20" y1="60" x2="35" y2="60" stroke="currentColor" strokeOpacity="0.38" strokeWidth="3.5" strokeLinecap="round" className="iwr-blinky-dash iwr-blinky-dash--d3" />

        <g className="iwr-blinky-float">
          <line x1="74" y1="30" x2="74" y2="19" stroke="currentColor" strokeWidth="3.8" strokeLinecap="round" />
          <circle cx="74" cy="15.5" r="5.4" fill="#10B981" className="iwr-blinky-orb--pulse" />
          <path
            d="M42 54C42 35 53 29 74 29C95 29 104 35 104 54C104 65 95 70 74 70C53 70 42 65 42 54Z"
            fill="#18181B"
            stroke="rgba(255,255,255,0.22)"
            strokeWidth="2"
          />
          <rect x="68" y="42.5" width="7" height="15" rx="3.5" fill="#FAFAF9" />
          <rect x="84.5" y="42.5" width="7" height="15" rx="3.5" fill="#FAFAF9" />
        </g>
      </svg>
    );
  }

  if (kind === "privacy") {
    return (
      <svg
        width={width}
        height={height}
        viewBox="0 0 120 88"
        fill="none"
        aria-hidden="true"
        data-testid="blinky-scene"
        data-blinky-scene={kind}
        className={cls}
      >
        <g>
          <line x1="48" y1="31" x2="48" y2="20" stroke="currentColor" strokeWidth="3.6" strokeLinecap="round" />
          <circle cx="48" cy="16.5" r="5" fill="#10B981" className="iwr-blinky-orb--pulse" />
          <path
            d="M18 55C18 37 28 31 48 31C68 31 78 37 78 55C78 66 69 71 48 71C27 71 18 66 18 55Z"
            fill="#18181B"
            stroke="rgba(255,255,255,0.22)"
            strokeWidth="2"
          />
          <rect x="34" y="44" width="6.5" height="14" rx="3.25" fill="#FAFAF9" />
          <path d="M51 52.5Q56 46.5 61 52.5" stroke="#10B981" strokeWidth="3.8" strokeLinecap="round" />
          <path
            d="M88 30L106 37V52C106 63.5 98 71 88 75C78 71 70 63.5 70 52V37L88 30Z"
            fill="#FFFFFF"
            stroke="#18181B"
            strokeWidth="3.2"
            strokeLinejoin="round"
          />
          <path
            d="M88 36L100.5 40.8V51.8C100.5 60 94.8 65.5 88 68.5C81.2 65.5 75.5 60 75.5 51.8V40.8L88 36Z"
            fill="#10B981"
            fillOpacity="0.14"
            stroke="#10B981"
            strokeWidth="2.4"
            strokeLinejoin="round"
          />
        </g>
      </svg>
    );
  }

  if (kind === "probing") {
    return (
      <svg
        width={width}
        height={height}
        viewBox="0 0 120 88"
        fill="none"
        aria-hidden="true"
        data-testid="blinky-scene"
        data-blinky-scene={kind}
        className={cls}
      >
        {/* Animated twin emerald signal arcs */}
        <path d="M44 26C38.5 21 38.5 12.5 44 7.5" stroke="#10B981" strokeWidth="3" strokeLinecap="round" className="iwr-blinky-wave" />
        <path d="M36 30C28 22.5 28 11 36 3.5" stroke="#10B981" strokeOpacity="0.55" strokeWidth="2.8" strokeLinecap="round" className="iwr-blinky-wave iwr-blinky-wave--d2" />
        <path d="M76 26C81.5 21 81.5 12.5 76 7.5" stroke="#10B981" strokeWidth="3" strokeLinecap="round" className="iwr-blinky-wave" />
        <path d="M84 30C92 22.5 92 11 84 3.5" stroke="#10B981" strokeOpacity="0.55" strokeWidth="2.8" strokeLinecap="round" className="iwr-blinky-wave iwr-blinky-wave--d2" />

        <g className="iwr-blinky-float">
          <line x1="60" y1="33" x2="60" y2="21" stroke="currentColor" strokeWidth="3.8" strokeLinecap="round" />
          <circle cx="60" cy="17.5" r="5.2" fill="#10B981" className="iwr-blinky-orb--pulse" />
          <path
            d="M28 57C28 38 39 32 60 32C81 32 92 38 92 57C92 68 82 73 60 73C38 73 28 68 28 57Z"
            fill="#18181B"
            stroke="rgba(255,255,255,0.22)"
            strokeWidth="2"
          />
          <rect x="44" y="45" width="7" height="15" rx="3.5" fill="#FAFAF9" />
          <rect x="69" y="45" width="7" height="15" rx="3.5" fill="#FAFAF9" />
        </g>
      </svg>
    );
  }

  // Peaceful idle / empty / no-match Blinky resting on concentric hairline ripples
  const glancing = kind === "no-match";
  return (
    <svg
      width={width}
      height={height}
      viewBox="0 0 120 88"
      fill="none"
      aria-hidden="true"
      data-testid="blinky-scene"
      data-blinky-scene={kind}
      className={cls}
    >
      <ellipse cx="60" cy="69" rx="46" ry="11" stroke="currentColor" strokeOpacity="0.18" strokeWidth="2.2" />
      <ellipse cx="60" cy="69" rx="33" ry="7.5" stroke="currentColor" strokeOpacity="0.28" strokeWidth="2" />
      <g className="iwr-blinky-float">
        <line x1="60" y1="29" x2="60" y2="18.5" stroke="currentColor" strokeOpacity="0.8" strokeWidth="3.6" strokeLinecap="round" />
        <circle cx="60" cy="15.5" r="4.8" fill="#10B981" fillOpacity={glancing ? 0.95 : 0.72} className="iwr-blinky-orb--pulse" />
        <path
          d="M29 53C29 35 40 29 60 29C80 29 91 35 91 53C91 64 81 69 60 69C39 69 29 64 29 53Z"
          fill="#18181B"
          stroke="rgba(255,255,255,0.2)"
          strokeWidth="2"
        />
        {glancing ? (
          <>
            <rect x="52" y="42" width="6.5" height="13" rx="3.25" fill="#FAFAF9" className="iwr-blinky-eye--blink" />
            <rect x="70" y="42" width="6.5" height="13" rx="3.25" fill="#FAFAF9" className="iwr-blinky-eye--blink" />
          </>
        ) : (
          <>
            <rect x="42" y="47.5" width="12" height="3.6" rx="1.8" fill="#10B981" className="iwr-blinky-eye--blink" />
            <rect x="66" y="47.5" width="12" height="3.6" rx="1.8" fill="#10B981" className="iwr-blinky-eye--blink" />
          </>
        )}
      </g>
    </svg>
  );
}
