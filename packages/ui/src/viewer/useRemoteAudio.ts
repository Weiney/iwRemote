import { useCallback, useEffect, useRef, useState } from "react";
import type { DecodedAudioFrame, IControllerPeer, PlatformAdapter } from "@iwr/protocol";

export interface UseRemoteAudioOptions {
  peer: IControllerPeer | null;
  connected: boolean;
  permitted: boolean;
  enabled: boolean;
  adapter?: Pick<PlatformAdapter, "playAudioFrame" | "stopAudioPlayback"> | null;
}

export interface UseRemoteAudioResult {
  audioBlocked: boolean;
  unlockAudio: () => void;
}

const TARGET_LEAD_SEC = 0.055;
const MIN_LEAD_SEC = 0.005;
const CATCHUP_THRESHOLD_SEC = 0.11;
const SNAP_THRESHOLD_SEC = 0.22;
const CATCHUP_RATE = 1.015;

type AudioContextCtor = {
  new (contextOptions?: AudioContextOptions): AudioContext;
};

let sharedCtor: AudioContextCtor | null = null;
let sharedCtx: AudioContext | null = null;
let activeWebAudioOwnerToken: symbol | null = null;
let silentTickPrimedForCtx: AudioContext | null = null;

let silentWavUrl: string | null = null;
let silentAudioCtor: typeof Audio | null = null;
let silentAudioEl: HTMLAudioElement | null = null;

function buildSilentWavDataUrl(): string {
  if (silentWavUrl) return silentWavUrl;
  const sampleRate = 8000;
  const numSamples = 640; // 80ms @ 8kHz mono 16-bit PCM silence
  const dataSize = numSamples * 2;
  const buf = new Uint8Array(44 + dataSize);
  const dv = new DataView(buf.buffer);
  buf[0] = 0x52; buf[1] = 0x49; buf[2] = 0x46; buf[3] = 0x46; // "RIFF"
  dv.setUint32(4, 36 + dataSize, true);
  buf[8] = 0x57; buf[9] = 0x41; buf[10] = 0x56; buf[11] = 0x45; // "WAVE"
  buf[12] = 0x66; buf[13] = 0x6d; buf[14] = 0x74; buf[15] = 0x20; // "fmt "
  dv.setUint32(16, 16, true);
  dv.setUint16(20, 1, true);
  dv.setUint16(22, 1, true);
  dv.setUint32(24, sampleRate, true);
  dv.setUint32(28, sampleRate * 2, true);
  dv.setUint16(32, 2, true);
  dv.setUint16(34, 16, true);
  buf[36] = 0x64; buf[37] = 0x61; buf[38] = 0x74; buf[39] = 0x61; // "data"
  dv.setUint32(40, dataSize, true);
  let bin = "";
  for (let i = 0; i < buf.length; i++) {
    bin += String.fromCharCode(buf[i]!);
  }
  silentWavUrl = `data:audio/wav;base64,${btoa(bin)}`;
  return silentWavUrl;
}

function getSilentAudioElement(): HTMLAudioElement | null {
  if (typeof Audio === "undefined") return null;
  if (!silentAudioEl || silentAudioCtor !== Audio) {
    try {
      const el = new Audio(buildSilentWavDataUrl());
      el.loop = true;
      el.preload = "auto";
      (el as HTMLAudioElement & { playsInline?: boolean }).playsInline = true;
      el.setAttribute?.("playsinline", "");
      el.setAttribute?.("webkit-playsinline", "");
      el.volume = 0.01;
      el.muted = false;
      silentAudioCtor = Audio;
      silentAudioEl = el;
    } catch {
      return null;
    }
  }
  return silentAudioEl;
}

function startSilentPlaybackKeepalive(): void {
  const el = getSilentAudioElement();
  if (!el || typeof el.play !== "function") return;
  try {
    const res = el.play();
    if (res && typeof res.catch === "function") {
      void res.catch(() => {});
    }
  } catch {
    // Ignore autoplay or jsdom unsupported media playback errors
  }
}

function stopSilentPlaybackKeepalive(): void {
  if (!silentAudioEl || typeof silentAudioEl.pause !== "function") return;
  try {
    silentAudioEl.pause();
  } catch {
    // Ignore teardown or jsdom errors
  }
}

function isContextNotRunning(state: string): boolean {
  return state !== "running" && state !== "closed";
}

function playSilentUnlockTick(ctx: AudioContext): void {
  if (silentTickPrimedForCtx === ctx && (ctx.state as string) === "running") {
    return;
  }
  try {
    const buf = ctx.createBuffer(1, 1, 22050);
    const src = ctx.createBufferSource();
    src.buffer = buf;
    src.connect(ctx.destination);
    src.start(0);
    if ((ctx.state as string) === "running") {
      silentTickPrimedForCtx = ctx;
    }
  } catch {
    // Ignore failures if context is closed or blocked outside a valid gesture
  }
}

function getAudioContextCtor(): AudioContextCtor | null {
  if (typeof window === "undefined") return null;
  const g = globalThis as unknown as {
    AudioContext?: AudioContextCtor;
    webkitAudioContext?: AudioContextCtor;
  };
  return g.AudioContext ?? g.webkitAudioContext ?? null;
}

function ensurePlaybackAudioSession(): void {
  if (typeof navigator === "undefined") return;
  try {
    const nav = navigator as { audioSession?: { type?: string } };
    if (nav.audioSession && nav.audioSession.type !== "playback") {
      nav.audioSession.type = "playback";
    }
  } catch {
    // Ignore unsupported or read-only audioSession implementations
  }
}

function ensureAudioContext(): AudioContext | null {
  const Ctor = getAudioContextCtor();
  if (!Ctor) return null;

  if (!sharedCtx || sharedCtor !== Ctor || (sharedCtx.state as string) === "closed") {
    silentTickPrimedForCtx = null;
    try {
      const ctx = new Ctor({ latencyHint: "interactive" });
      sharedCtor = Ctor;
      sharedCtx = ctx;
    } catch { // no-excuse-ok: catch
      try {
        const ctx = new Ctor();
        sharedCtor = Ctor;
        sharedCtx = ctx;
      } catch { // no-excuse-ok: catch
        return null;
      }
    }
  }

  return sharedCtx;
}

const BLOCKED_DETECT_DELAY_MS = 750;
const MOVE_GESTURE_EVENTS = ["touchmove", "pointermove"] as const;
const BASE_GESTURE_EVENTS = [
  "touchstart",
  "touchend",
  "pointerdown",
  "pointerup",
  "mousedown",
  "keydown",
  "click",
] as const;

function primeRemoteAudioContextInternal(): { ctx: AudioContext; resumePromise: Promise<void> | null } | null {
  ensurePlaybackAudioSession();
  startSilentPlaybackKeepalive();
  const ctx = ensureAudioContext();
  if (!ctx) return null;
  playSilentUnlockTick(ctx);
  let resumePromise: Promise<void> | null = null;
  if (isContextNotRunning(ctx.state as string) && typeof ctx.resume === "function") {
    resumePromise = Promise.resolve(ctx.resume())
      .then(() => {
        if ((ctx.state as string) === "running") {
          silentTickPrimedForCtx = ctx;
        }
      })
      .catch(() => {});
  }
  return { ctx, resumePromise };
}

/**
 * Pre-warms and unlocks the shared WebAudio AudioContext synchronously inside a user
 * click/tap gesture (e.g. Connect button or Unmute toggle) for iOS WKWebView / Safari.
 */
export function primeRemoteAudioContext(): void {
  primeRemoteAudioContextInternal();
}

export function useRemoteAudio({
  peer,
  connected,
  permitted,
  enabled,
  adapter,
}: UseRemoteAudioOptions): UseRemoteAudioResult {
  const nextPlayTimeRef = useRef(0);
  const activeCtxRef = useRef<AudioContext | null>(null);
  const syncMoveListenersRef = useRef<(() => void) | null>(null);
  const wasActiveWebAudioRef = useRef(false);
  const ownsWebAudioGainRef = useRef(false);
  const ownerTokenRef = useRef<symbol>(Symbol("iwr-remote-audio"));
  const nativeDeclinedRef = useRef(false);
  const [audioBlocked, setAudioBlocked] = useState(false);

  const active = Boolean(peer && connected && permitted && enabled);
  const hasNativePlayback = typeof adapter?.playAudioFrame === "function";

  const unlockAudio = useCallback(() => {
    if (hasNativePlayback && !nativeDeclinedRef.current) {
      setAudioBlocked(false);
      return;
    }
    const res = primeRemoteAudioContextInternal();
    const ctx = res?.ctx ?? activeCtxRef.current ?? sharedCtx;
    if (!ctx) return;
    if ((ctx.state as string) === "running") {
      silentTickPrimedForCtx = ctx;
      syncMoveListenersRef.current?.();
      setAudioBlocked(false);
      return;
    }
    if (res?.resumePromise) {
      void res.resumePromise.then(() => {
        if ((ctx.state as string) === "running") {
          silentTickPrimedForCtx = ctx;
          syncMoveListenersRef.current?.();
          setAudioBlocked(false);
        }
      });
    }
  }, [hasNativePlayback]);

  useEffect(() => {
    nativeDeclinedRef.current = false;

    if (!active) {
      activeCtxRef.current = null;
      syncMoveListenersRef.current = null;
      if (ownsWebAudioGainRef.current) {
        ownsWebAudioGainRef.current = false;
        if (activeWebAudioOwnerToken === ownerTokenRef.current) {
          activeWebAudioOwnerToken = null;
        }
      }
      nextPlayTimeRef.current = 0;
      if (wasActiveWebAudioRef.current) {
        wasActiveWebAudioRef.current = false;
        stopSilentPlaybackKeepalive();
      }
      setAudioBlocked(false);
      return;
    }

    const startWebAudio = (): {
      onAudioFrame: (frame: DecodedAudioFrame) => void;
      cleanup: () => void;
    } | null => {
      wasActiveWebAudioRef.current = true;
      ensurePlaybackAudioSession();
      startSilentPlaybackKeepalive();
      const ctx = ensureAudioContext();
      if (!ctx) {
        activeCtxRef.current = null;
        syncMoveListenersRef.current = null;
        setAudioBlocked(false);
        return null;
      }

      const gainNode = ctx.createGain();
      gainNode.gain.value = 1;
      gainNode.connect(ctx.destination);
      activeCtxRef.current = ctx;
      ownsWebAudioGainRef.current = true;
      activeWebAudioOwnerToken = ownerTokenRef.current;
      nextPlayTimeRef.current = 0;

      let disposed = false;
      let moveListenersAttached = false;
      let sawAudioWhileSuspended = false;
      let blockedTimer: ReturnType<typeof setTimeout> | null = null;
      const pendingTimers = new Set<ReturnType<typeof setTimeout>>();

      const clearBlockedTimer = () => {
        if (blockedTimer !== null) {
          clearTimeout(blockedTimer);
          blockedTimer = null;
        }
      };

      const scheduleBlockedTimer = () => {
        if (blockedTimer !== null || disposed) return;
        if (!isContextNotRunning(ctx.state as string)) return;
        blockedTimer = setTimeout(() => {
          blockedTimer = null;
          if (!disposed && isContextNotRunning(ctx.state as string)) {
            setAudioBlocked(true);
          }
        }, BLOCKED_DETECT_DELAY_MS);
      };

      const onUserGesture = () => {
        startSilentPlaybackKeepalive();
        if ((ctx.state as string) === "running") {
          syncMoveListeners();
          return;
        }
        ensurePlaybackAudioSession();
        playSilentUnlockTick(ctx);
        tryResume();
      };

      const syncMoveListeners = () => {
        if (typeof window === "undefined") return;
        const shouldAttach = !disposed && isContextNotRunning(ctx.state as string);
        if (shouldAttach && !moveListenersAttached) {
          moveListenersAttached = true;
          for (const evtName of MOVE_GESTURE_EVENTS) {
            window.addEventListener(evtName, onUserGesture, { capture: true, passive: true });
          }
        } else if (!shouldAttach && moveListenersAttached) {
          moveListenersAttached = false;
          for (const evtName of MOVE_GESTURE_EVENTS) {
            window.removeEventListener(evtName, onUserGesture, true);
          }
        }
      };
      syncMoveListenersRef.current = syncMoveListeners;

      const markRunning = () => {
        silentTickPrimedForCtx = ctx;
        sawAudioWhileSuspended = false;
        clearBlockedTimer();
        syncMoveListeners();
        setAudioBlocked(false);
      };

      const tryResume = () => {
        ensurePlaybackAudioSession();
        if (isContextNotRunning(ctx.state as string) && typeof ctx.resume === "function") {
          void Promise.resolve(ctx.resume())
            .then(() => {
              if (disposed) return;
              syncMoveListeners();
              if ((ctx.state as string) === "running") {
                markRunning();
              }
            })
            .catch(() => {});
          if ((ctx.state as string) === "running") {
            markRunning();
          }
        } else if ((ctx.state as string) === "running") {
          markRunning();
        }
      };

      const scheduleTryResume = (delayMs: number) => {
        const id = setTimeout(() => {
          pendingTimers.delete(id);
          tryResume();
        }, delayMs);
        pendingTimers.add(id);
      };

      if ((ctx.state as string) === "running") {
        setAudioBlocked(false);
      } else {
        syncMoveListeners();
        scheduleBlockedTimer();
      }
      tryResume();

      const onVisibilityChange = () => {
        if (typeof document !== "undefined" && document.visibilityState === "visible") {
          startSilentPlaybackKeepalive();
          if (ctx.state === "interrupted" || ctx.state === "suspended") {
            tryResume();
            scheduleTryResume(120);
          }
        }
      };

      const onFocus = () => {
        if (ctx.state === "interrupted" || ctx.state === "suspended") {
          tryResume();
          scheduleTryResume(120);
        }
      };

      const onDidBecomeActive = () => {
        startSilentPlaybackKeepalive();
        tryResume();
        scheduleTryResume(120);
      };

      const onAudioSessionActive = () => {
        ensurePlaybackAudioSession();
        startSilentPlaybackKeepalive();
        playSilentUnlockTick(ctx);
        tryResume();
        scheduleTryResume(120);
      };

      const onStateChange = () => {
        const state = ctx.state as string;
        syncMoveListeners();
        if (state === "running") {
          nextPlayTimeRef.current = 0;
          markRunning();
          return;
        }
        if (isContextNotRunning(state)) {
          if (sawAudioWhileSuspended) {
            setAudioBlocked(true);
          } else {
            scheduleBlockedTimer();
          }
          if (typeof document === "undefined" || document.visibilityState === "visible") {
            scheduleTryResume(80);
          }
        }
      };

      if (typeof window !== "undefined") {
        for (const evtName of BASE_GESTURE_EVENTS) {
          window.addEventListener(evtName, onUserGesture, { capture: true, passive: true });
        }
        window.addEventListener("focus", onFocus);
        window.addEventListener("iwr:app-did-become-active", onDidBecomeActive);
        window.addEventListener("iwr:audio-session-active", onAudioSessionActive);
      }
      if (typeof document !== "undefined") {
        document.addEventListener("visibilitychange", onVisibilityChange);
      }
      ctx.addEventListener?.("statechange", onStateChange);

      const onAudioFrame = (frame: DecodedAudioFrame) => {
        if (frame.frameCount <= 0 || frame.sampleRate <= 0) return;
        const state = ctx.state as string;
        if (state === "closed") return;
        if (isContextNotRunning(state)) {
          sawAudioWhileSuspended = true;
          clearBlockedTimer();
          setAudioBlocked(true);
          nextPlayTimeRef.current = 0;
          tryResume();
          return;
        }

        const buf = ctx.createBuffer(2, frame.frameCount, frame.sampleRate);
        if (typeof buf.getChannelData === "function") {
          buf.getChannelData(0).set(frame.left);
          buf.getChannelData(1).set(frame.right);
        } else if (typeof buf.copyToChannel === "function") {
          buf.copyToChannel(frame.left as Float32Array<ArrayBuffer>, 0);
          buf.copyToChannel(frame.right as Float32Array<ArrayBuffer>, 1);
        }

        const src = ctx.createBufferSource();
        src.buffer = buf;
        src.connect(gainNode);

        const now = ctx.currentTime;
        let nextPlayTime = nextPlayTimeRef.current;
        if (nextPlayTime < now + MIN_LEAD_SEC || nextPlayTime - now > SNAP_THRESHOLD_SEC) {
          nextPlayTime = now + TARGET_LEAD_SEC;
        }

        let rate = 1;
        if (nextPlayTime - now > CATCHUP_THRESHOLD_SEC) {
          rate = CATCHUP_RATE;
          if (src.playbackRate) {
            src.playbackRate.value = rate;
          }
        }

        src.start(nextPlayTime);
        nextPlayTimeRef.current = nextPlayTime + frame.frameCount / (frame.sampleRate * rate);
      };

      const cleanup = () => {
        disposed = true;
        activeCtxRef.current = null;
        syncMoveListenersRef.current = null;
        if (ownsWebAudioGainRef.current) {
          ownsWebAudioGainRef.current = false;
          if (activeWebAudioOwnerToken === ownerTokenRef.current) {
            activeWebAudioOwnerToken = null;
            stopSilentPlaybackKeepalive();
          }
        }
        wasActiveWebAudioRef.current = false;
        gainNode.gain.value = 0;
        if (typeof gainNode.disconnect === "function") {
          try {
            gainNode.disconnect();
          } catch { // no-excuse-ok: catch
            // Ignore already-disconnected GainNode.
          }
        }
        nextPlayTimeRef.current = 0;
        clearBlockedTimer();
        for (const id of pendingTimers) {
          clearTimeout(id);
        }
        pendingTimers.clear();
        ctx.removeEventListener?.("statechange", onStateChange);
        if (typeof window !== "undefined") {
          for (const evtName of BASE_GESTURE_EVENTS) {
            window.removeEventListener(evtName, onUserGesture, true);
          }
          if (moveListenersAttached) {
            moveListenersAttached = false;
            for (const evtName of MOVE_GESTURE_EVENTS) {
              window.removeEventListener(evtName, onUserGesture, true);
            }
          }
          window.removeEventListener("focus", onFocus);
          window.removeEventListener("iwr:app-did-become-active", onDidBecomeActive);
          window.removeEventListener("iwr:audio-session-active", onAudioSessionActive);
        }
        if (typeof document !== "undefined") {
          document.removeEventListener("visibilitychange", onVisibilityChange);
        }
      };

      return { onAudioFrame, cleanup };
    };

    if (hasNativePlayback) {
      setAudioBlocked(false);
      stopSilentPlaybackKeepalive();
      let webAudioFallback: {
        onAudioFrame: (frame: DecodedAudioFrame) => void;
        cleanup: () => void;
      } | null = null;
      let fallbackInitialized = false;

      const offAudio = peer?.on?.("audio", (frame) => {
        if (frame.frameCount <= 0 || frame.sampleRate <= 0) return;
        if (!fallbackInitialized && adapter?.playAudioFrame?.(frame)) {
          return;
        }
        if (!fallbackInitialized) {
          fallbackInitialized = true;
          nativeDeclinedRef.current = true;
          webAudioFallback = startWebAudio();
        }
        webAudioFallback?.onAudioFrame(frame);
      });

      return () => {
        offAudio?.();
        webAudioFallback?.cleanup();
        adapter?.stopAudioPlayback?.();
      };
    }

    const webAudio = startWebAudio();
    if (!webAudio) {
      return;
    }
    const offAudio = peer?.on?.("audio", webAudio.onAudioFrame);

    return () => {
      offAudio?.();
      webAudio.cleanup();
    };
  }, [active, adapter, hasNativePlayback, peer]);

  return {
    audioBlocked: active && audioBlocked,
    unlockAudio,
  };
}
