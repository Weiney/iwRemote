import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import type { DecodedAudioFrame } from "@iwr/protocol";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import { createFakePeer, createFakePeerFactory, type FakePeer } from "../../src/dev/mock-viewer";
import { AdapterContext, PeerFactoryContext } from "../../src/shared/context";
import { ViewerPage } from "../../src/viewer/ViewerPage";
import { AuthDialog, ClosedOverlay } from "../../src/viewer/ViewerOverlays";
import { primeRemoteAudioContext, useRemoteAudio } from "../../src/viewer/useRemoteAudio";
import { cleanupApp, renderApp } from "../app/helpers";

type AudioState = AudioContextState | "interrupted";

interface RecordedSource {
  channels: number;
  length: number;
  sampleRate: number;
  startedAt: number;
  playbackRate: number;
  bufferLeft: Float32Array;
  bufferRight: Float32Array;
}

function makeFakeAudioEnv(initialState: AudioState = "suspended") {
  const createdContexts: FakeAudioContext[] = [];

  class FakeAudioContext {
    state: AudioState = initialState;
    currentTime = 1.0;
    destination = {};
    gainValue = 1;
    sources: RecordedSource[] = [];
    resumeCalls = 0;
    autoResolveResume = false;
    constructorOptions?: AudioContextOptions;
    private listeners = new Map<string, Set<() => void>>();

    constructor(options?: AudioContextOptions) {
      this.constructorOptions = options;
      createdContexts.push(this);
    }

    addEventListener(type: string, cb: () => void) {
      if (!this.listeners.has(type)) this.listeners.set(type, new Set());
      this.listeners.get(type)!.add(cb);
    }

    removeEventListener(type: string, cb: () => void) {
      this.listeners.get(type)?.delete(cb);
    }

    emitStateChange(nextState: AudioState) {
      this.state = nextState;
      for (const cb of this.listeners.get("statechange") ?? []) {
        cb();
      }
    }

    async resume() {
      this.resumeCalls += 1;
      if (this.autoResolveResume) {
        this.state = "running";
      }
    }

    createGain() {
      const ctx = this;
      return {
        gain: {
          get value() {
            return ctx.gainValue;
          },
          set value(v: number) {
            ctx.gainValue = v;
          },
        },
        connect() {},
      };
    }

    createBuffer(channels: number, length: number, sampleRate: number) {
      const ch0 = new Float32Array(length);
      const ch1 = new Float32Array(length);
      return {
        channels,
        length,
        sampleRate,
        getChannelData: (ch: number) => (ch === 0 ? ch0 : ch1),
        _ch0: ch0,
        _ch1: ch1,
      };
    }

    createBufferSource() {
      const ctx = this;
      const node = {
        buffer: null as unknown as {
          channels: number;
          length: number;
          sampleRate: number;
          _ch0: Float32Array;
          _ch1: Float32Array;
        } | null,
        playbackRate: { value: 1 },
        connect() {},
        start(when = 0) {
          ctx.sources.push({
            channels: node.buffer!.channels,
            length: node.buffer!.length,
            sampleRate: node.buffer!.sampleRate,
            startedAt: when,
            playbackRate: node.playbackRate.value,
            bufferLeft: node.buffer!._ch0.slice(),
            bufferRight: node.buffer!._ch1.slice(),
          });
        },
      };
      return node;
    }
  }

  const origAudioContext = (globalThis as { AudioContext?: unknown }).AudioContext;
  (globalThis as { AudioContext?: unknown }).AudioContext = FakeAudioContext;

  return {
    FakeAudioContext,
    createdContexts,
    restore() {
      if (origAudioContext !== undefined) {
        (globalThis as { AudioContext?: unknown }).AudioContext = origAudioContext;
      } else {
        delete (globalThis as { AudioContext?: unknown }).AudioContext;
      }
    },
  };
}

function makeTestPeer(): FakePeer {
  const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
  return createFakePeer({
    target: { addr: "192.168.1.88:21120", expectedFingerprint: "f1e2d3c4b5a69788" },
    client: adapter.getClientIdentity(),
    mode: "control",
  });
}

function emitTestFrame(peer: FakePeer, seq = 1) {
  peer.emit("audio", {
    sampleRate: 48_000,
    channels: 2,
    frameCount: 960,
    seq,
    left: new Float32Array(960).fill(0.25),
    right: new Float32Array(960).fill(-0.25),
  });
}

describe("useRemoteAudio iOS WKWebView unlock & interrupted-state recovery", () => {
  afterEach(() => {
    cleanup();
    cleanupApp();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("plays a 1-frame silent unlock tick and resumes interrupted AudioContext in primeRemoteAudioContext()", async () => {
    const env = makeFakeAudioEnv("interrupted");
    try {
      primeRemoteAudioContext();
      expect(env.createdContexts).toHaveLength(1);
      const ctx = env.createdContexts[0]!;
      expect(ctx.resumeCalls).toBe(1);
      expect(ctx.sources).toHaveLength(1);
      expect(ctx.sources[0]).toMatchObject({
        channels: 1,
        length: 1,
        sampleRate: 22050,
        startedAt: 0,
      });

      // Once running & primed, repeat primeRemoteAudioContext() skips redundant silent tick & resume
      ctx.state = "running";
      primeRemoteAudioContext();
      expect(ctx.sources).toHaveLength(2);
      expect(ctx.resumeCalls).toBe(1);

      primeRemoteAudioContext();
      expect(ctx.sources).toHaveLength(2);
      expect(ctx.resumeCalls).toBe(1);
    } finally {
      env.restore();
    }
  });

  it("resumes interrupted AudioContext via iwr:app-did-become-active (and 120ms follow-up) and user gestures", () => {
    vi.useFakeTimers();
    const env = makeFakeAudioEnv("interrupted");
    const peer = makeTestPeer();
    try {
      const { unmount } = renderHook(() =>
        useRemoteAudio({
          peer,
          connected: true,
          permitted: true,
          enabled: true,
        }),
      );

      expect(env.createdContexts).toHaveLength(1);
      const ctx = env.createdContexts[0]!;
      // Mount tryResume() called once; no silent tick played outside user gesture
      expect(ctx.resumeCalls).toBe(1);
      expect(ctx.sources).toHaveLength(0);

      // Native iOS Face ID dismissal fires iwr:app-did-become-active -> immediate + 120ms retry
      act(() => {
        window.dispatchEvent(new Event("iwr:app-did-become-active"));
      });
      expect(ctx.resumeCalls).toBe(2);

      act(() => {
        vi.advanceTimersByTime(120);
      });
      expect(ctx.resumeCalls).toBe(3);

      // Synchronous user gesture plays silent unlock tick and calls resume()
      act(() => {
        window.dispatchEvent(new Event("touchstart"));
      });
      expect(ctx.resumeCalls).toBe(4);
      expect(ctx.sources).toHaveLength(1);
      expect(ctx.sources[0]).toMatchObject({ channels: 1, length: 1, sampleRate: 22050, startedAt: 0 });

      // State transition to interrupted while visible schedules 80ms retry
      act(() => {
        ctx.emitStateChange("interrupted");
      });
      act(() => {
        vi.advanceTimersByTime(80);
      });
      expect(ctx.resumeCalls).toBe(5);

      unmount();
    } finally {
      env.restore();
    }
  });

  it("drops/does not queue AudioBufferSourceNode while suspended or interrupted, then schedules cleanly at currentTime + 0.055 once running", () => {
    const env = makeFakeAudioEnv("suspended");
    const peer = makeTestPeer();
    try {
      renderHook(() =>
        useRemoteAudio({
          peer,
          connected: true,
          permitted: true,
          enabled: true,
        }),
      );

      const ctx = env.createdContexts[0]!;
      expect(ctx.resumeCalls).toBe(1);

      // While suspended: onAudioFrame calls tryResume() and NEVER queues src.start()
      act(() => {
        emitTestFrame(peer, 1);
      });
      expect(ctx.resumeCalls).toBe(2);
      expect(ctx.sources).toHaveLength(0);

      // While interrupted (e.g. Face ID sheet): onAudioFrame calls tryResume() and NEVER queues src.start()
      ctx.state = "interrupted";
      act(() => {
        emitTestFrame(peer, 2);
        emitTestFrame(peer, 3);
      });
      expect(ctx.resumeCalls).toBe(4);
      expect(ctx.sources).toHaveLength(0);

      // Transition to running (e.g. iwr:app-did-become-active -> resume succeeds)
      ctx.currentTime = 2.5;
      act(() => {
        ctx.emitStateChange("running");
      });

      act(() => {
        emitTestFrame(peer, 4);
      });
      expect(ctx.sources).toHaveLength(1);
      expect(ctx.sources[0]!.startedAt).toBeCloseTo(2.5 + 0.055, 6);
      expect(ctx.sources[0]!.length).toBe(960);

      // Subsequent frame schedules seamlessly after the previous frame
      act(() => {
        emitTestFrame(peer, 5);
      });
      expect(ctx.sources).toHaveLength(2);
      expect(ctx.sources[1]!.startedAt).toBeCloseTo(2.5 + 0.055 + 960 / 48_000, 6);
    } finally {
      env.restore();
    }
  });

  it("primes AudioContext synchronously on ConnectCard LAN peer click before async Face ID (authenticateLocalOwner) resolves", async () => {
    const env = makeFakeAudioEnv("suspended");
    try {
      const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      await adapter.updateSettings({ requireAuthForSavedPassword: true });
      await adapter.setSavedPassword("192.168.1.88:21120", "secret");

      let resolveAuth!: (res: { ok: boolean }) => void;
      const authGate = new Promise<{ ok: boolean }>((resolve) => {
        resolveAuth = resolve;
      });
      const authSpy = vi.fn(async () => authGate);
      adapter.authenticateLocalOwner = authSpy;
      const openViewerSpy = vi.spyOn(adapter, "openViewer");

      await renderApp(adapter);
      const peerBtn = await screen.findByRole("button", { name: /Office-PC/ });

      fireEvent.click(peerBtn);

      // AudioContext must ALREADY be created, unlocked with silent tick, and resumed synchronously BEFORE Face ID completes
      expect(env.createdContexts).toHaveLength(1);
      const ctx = env.createdContexts[0]!;
      expect(ctx.sources).toHaveLength(1);
      expect(ctx.sources[0]).toMatchObject({ channels: 1, length: 1, sampleRate: 22050, startedAt: 0 });
      expect(ctx.resumeCalls).toBe(1);
      expect(openViewerSpy).not.toHaveBeenCalled();

      await waitFor(() => expect(authSpy).toHaveBeenCalledTimes(1));

      await act(async () => {
        resolveAuth({ ok: true });
        await authGate;
      });
      await waitFor(() => expect(openViewerSpy).toHaveBeenCalledTimes(1));
    } finally {
      env.restore();
    }
  });

  it("tracks audioBlocked when suspended (via incoming audio frame or 750ms timer) and clears via unlockAudio() or statechange", async () => {
    vi.useFakeTimers();
    const env = makeFakeAudioEnv("suspended");
    const peer = makeTestPeer();
    try {
      const { result, rerender, unmount } = renderHook(
        ({ active }: { active: boolean }) =>
          useRemoteAudio({
            peer,
            connected: active,
            permitted: true,
            enabled: active,
          }),
        { initialProps: { active: true } },
      );

      const ctx = env.createdContexts[0]!;
      expect(result.current.audioBlocked).toBe(false);

      // An incoming audio frame while suspended marks audioBlocked = true immediately
      act(() => {
        emitTestFrame(peer, 1);
      });
      expect(result.current.audioBlocked).toBe(true);

      // unlockAudio() primes silent tick + resume(), and clears audioBlocked once running
      ctx.autoResolveResume = true;
      await act(async () => {
        result.current.unlockAudio();
        await Promise.resolve();
      });
      expect(ctx.state).toBe("running");
      expect(ctx.sources).toHaveLength(1);
      expect(result.current.audioBlocked).toBe(false);

      // Re-interrupting without audio frames triggers audioBlocked after 750ms
      ctx.autoResolveResume = false;
      act(() => {
        ctx.emitStateChange("interrupted");
      });
      expect(result.current.audioBlocked).toBe(false);

      act(() => {
        vi.advanceTimersByTime(749);
      });
      expect(result.current.audioBlocked).toBe(false);

      act(() => {
        vi.advanceTimersByTime(1);
      });
      expect(result.current.audioBlocked).toBe(true);

      // Turning active off clears audioBlocked immediately
      rerender({ active: false });
      expect(result.current.audioBlocked).toBe(false);

      unmount();
    } finally {
      env.restore();
    }
  });

  it("recovers via iwr:audio-session-active and attaches touchmove/pointermove only while not running", () => {
    vi.useFakeTimers();
    const env = makeFakeAudioEnv("interrupted");
    const peer = makeTestPeer();
    const nav = navigator as { audioSession?: { type?: string } };
    const origAudioSession = Object.getOwnPropertyDescriptor(nav, "audioSession");
    const mockAudioSession = { type: "ambient" };
    Object.defineProperty(nav, "audioSession", {
      configurable: true,
      value: mockAudioSession,
    });

    try {
      const { unmount } = renderHook(() =>
        useRemoteAudio({
          peer,
          connected: true,
          permitted: true,
          enabled: true,
        }),
      );

      const ctx = env.createdContexts[0]!;
      expect(mockAudioSession.type).toBe("playback");
      expect(ctx.resumeCalls).toBe(1);

      // While interrupted: touchmove & pointermove trigger silent unlock tick + resume()
      act(() => {
        window.dispatchEvent(new Event("touchmove"));
      });
      expect(ctx.resumeCalls).toBe(2);
      expect(ctx.sources).toHaveLength(1);

      // iwr:audio-session-active sets audioSession.type="playback", plays silent tick, resumes now and at 120ms
      mockAudioSession.type = "ambient";
      act(() => {
        window.dispatchEvent(new CustomEvent("iwr:audio-session-active"));
      });
      expect(mockAudioSession.type).toBe("playback");
      expect(ctx.resumeCalls).toBe(3);
      expect(ctx.sources).toHaveLength(2);

      act(() => {
        vi.advanceTimersByTime(120);
      });
      expect(ctx.resumeCalls).toBe(4);

      // Once running, touchmove/pointermove are detached and cost zero
      act(() => {
        ctx.emitStateChange("running");
      });
      const resumesBeforeMove = ctx.resumeCalls;
      const sourcesBeforeMove = ctx.sources.length;
      act(() => {
        window.dispatchEvent(new Event("touchmove"));
        window.dispatchEvent(new Event("pointermove"));
      });
      expect(ctx.resumeCalls).toBe(resumesBeforeMove);
      expect(ctx.sources).toHaveLength(sourcesBeforeMove);

      unmount();
    } finally {
      if (origAudioSession) {
        Object.defineProperty(nav, "audioSession", origAudioSession);
      } else {
        delete nav.audioSession;
      }
      env.restore();
    }
  });

  it("primes AudioContext synchronously on ClosedOverlay reconnect and AuthDialog submit / saved-password clicks", () => {
    const env = makeFakeAudioEnv("suspended");
    const adapter = createMockAdapter();
    try {
      const onReconnect = vi.fn();
      const { rerender } = render(
        <AdapterContext.Provider value={adapter}>
          <ClosedOverlay
            closedReason="peer_gone"
            authFail={null}
            reconnectError={null}
            onReconnect={onReconnect}
            onClose={() => {}}
          />
        </AdapterContext.Provider>,
      );

      fireEvent.click(screen.getByRole("button", { name: "重新连接" }));
      expect(onReconnect).toHaveBeenCalledTimes(1);
      expect(env.createdContexts).toHaveLength(1);
      const ctx = env.createdContexts[0]!;
      expect(ctx.sources).toHaveLength(1);
      expect(ctx.resumeCalls).toBe(1);

      const onSubmitPassword = vi.fn();
      const onUseSavedPassword = vi.fn();
      rerender(
        <AdapterContext.Provider value={adapter}>
          <AuthDialog
            auth={{
              reason: "initial",
              methods: ["password"],
              host: { fingerprint: "f1e2d3c4b5a69788", name: "Office-PC", platform: "windows" },
            }}
            hasSavedPassword
            onUseSavedPassword={onUseSavedPassword}
            onSubmitPassword={onSubmitPassword}
            onRequestApproval={() => {}}
            onCancel={() => {}}
          />
        </AdapterContext.Provider>,
      );

      fireEvent.click(screen.getByTestId("auth-use-saved-password"));
      expect(onUseSavedPassword).toHaveBeenCalledTimes(1);
      expect(ctx.sources).toHaveLength(2);
      expect(ctx.resumeCalls).toBe(2);

      fireEvent.change(screen.getByLabelText("密码"), { target: { value: "pw123" } });
      fireEvent.click(screen.getByRole("button", { name: "连接" }));
      expect(onSubmitPassword).toHaveBeenCalledWith("pw123", false);
      expect(ctx.sources).toHaveLength(3);
      expect(ctx.resumeCalls).toBe(3);
    } finally {
      env.restore();
    }
  });

  it("ViewerPage renders 1-tap audio unlock pill when blocked, dismisses on tap, and preserves explicit mute across AuthResume", async () => {
    const env = makeFakeAudioEnv("suspended");
    try {
      const adapter = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const { factory, peers } = createFakePeerFactory();
      await adapter.openViewer({
        sessionId: "s-audio",
        addr: "192.168.1.88:21120",
        expectedFingerprint: "f1e2d3c4b5a69788",
        targetName: "Office-PC",
        targetPlatform: "windows",
        mode: "control",
      });

      render(
        <AdapterContext.Provider value={adapter}>
          <PeerFactoryContext.Provider value={factory}>
            <ViewerPage sessionId="s-audio" />
          </PeerFactoryContext.Provider>
        </AdapterContext.Provider>,
      );

      await waitFor(() => expect(peers).toHaveLength(1));
      const peer1 = peers[0]!;
      act(() => {
        peer1.connect({
          audio: true,
          permissions: { control: true, clipboard: true, files: true, audio: true, terminal: true },
        });
      });

      const ctx = env.createdContexts[0]!;
      expect(screen.queryByTestId("viewer-audio-unlock-pill")).toBeNull();

      // Audio frame arrives while AudioContext is suspended -> unlock pill appears
      act(() => {
        emitTestFrame(peer1, 1);
      });
      const pill = await screen.findByTestId("viewer-audio-unlock-pill");
      expect(pill).toHaveTextContent("点击开启远端声音");

      // Tapping the pill unlocks AudioContext and immediately dismisses the pill
      ctx.autoResolveResume = true;
      await act(async () => {
        fireEvent.click(pill);
        await Promise.resolve();
      });
      await waitFor(() => expect(screen.queryByTestId("viewer-audio-unlock-pill")).toBeNull());
      expect(ctx.state).toBe("running");

      // User explicitly mutes via Control Center
      fireEvent.click(screen.getByRole("button", { name: "控制中心" }));
      const muteBtn = await screen.findByTestId("cc-audio-mute");
      fireEvent.click(muteBtn);
      expect(peer1.audio).toEqual([false]);
      expect(muteBtn).toHaveTextContent("已静音");

      // Simulate transient drop + AuthResume reconnect where host-info arrives with audio: true
      act(() => {
        peer1.emit("closed", "peer_gone");
      });
      await waitFor(() => expect(peers).toHaveLength(2));
      const peer2 = peers[1]!;
      act(() => {
        peer2.connect({
          audio: true,
          permissions: { control: true, clipboard: true, files: true, audio: true, terminal: true },
        });
      });

      // ViewerPage must preserve user's explicit mute and push setAudio(false) to the resumed peer
      await waitFor(() => expect(peer2.audio).toContain(false));
      expect(screen.getByTestId("cc-audio-mute")).toHaveTextContent("已静音");
      expect(screen.queryByTestId("viewer-audio-unlock-pill")).toBeNull();
    } finally {
      env.restore();
    }
  });

  it("bypasses AudioContext and audioBlocked when adapter.playAudioFrame handles frames natively, and calls stopAudioPlayback() on mute/disconnect", () => {
    const env = makeFakeAudioEnv("suspended");
    const peer = makeTestPeer();
    const nativeAdapter = {
      playAudioFrame: vi.fn((_frame: DecodedAudioFrame) => true),
      stopAudioPlayback: vi.fn(),
    };
    try {
      const { result, rerender, unmount } = renderHook(
        ({ connected, enabled }: { connected: boolean; enabled: boolean }) =>
          useRemoteAudio({
            peer,
            connected,
            permitted: true,
            enabled,
            adapter: nativeAdapter,
          }),
        { initialProps: { connected: true, enabled: true } },
      );

      expect(env.createdContexts).toHaveLength(0);
      expect(result.current.audioBlocked).toBe(false);

      act(() => {
        emitTestFrame(peer, 1);
      });
      expect(nativeAdapter.playAudioFrame).toHaveBeenCalledTimes(1);
      expect(nativeAdapter.playAudioFrame.mock.calls[0]?.[0]).toMatchObject({
        sampleRate: 48_000,
        frameCount: 960,
        seq: 1,
      });
      expect(env.createdContexts).toHaveLength(0);
      expect(result.current.audioBlocked).toBe(false);

      act(() => {
        result.current.unlockAudio();
      });
      expect(env.createdContexts).toHaveLength(0);
      expect(result.current.audioBlocked).toBe(false);

      // Mute stops native playback
      rerender({ connected: true, enabled: false });
      expect(nativeAdapter.stopAudioPlayback).toHaveBeenCalledTimes(1);

      // Re-enable then disconnect stops native playback
      rerender({ connected: true, enabled: true });
      rerender({ connected: false, enabled: true });
      expect(nativeAdapter.stopAudioPlayback).toHaveBeenCalledTimes(2);

      unmount();
    } finally {
      env.restore();
    }
  });

  it("falls back to WebAudio when adapter.playAudioFrame returns false (e.g. Android)", () => {
    const env = makeFakeAudioEnv("running");
    const peer = makeTestPeer();
    const decliningAdapter = {
      playAudioFrame: vi.fn((_frame: DecodedAudioFrame) => false),
      stopAudioPlayback: vi.fn(),
    };
    try {
      const { unmount } = renderHook(() =>
        useRemoteAudio({
          peer,
          connected: true,
          permitted: true,
          enabled: true,
          adapter: decliningAdapter,
        }),
      );

      expect(env.createdContexts).toHaveLength(0);
      act(() => {
        emitTestFrame(peer, 1);
      });
      expect(decliningAdapter.playAudioFrame).toHaveBeenCalledTimes(1);
      expect(env.createdContexts).toHaveLength(1);
      expect(env.createdContexts[0]!.sources).toHaveLength(1);

      unmount();
      expect(decliningAdapter.stopAudioPlayback).toHaveBeenCalledTimes(1);
    } finally {
      env.restore();
    }
  });

  it("creates WebAudio AudioContext without forcing sampleRate: 48000 and manages silent <audio> media-session keepalive", () => {
    const env = makeFakeAudioEnv("running");
    const peer = makeTestPeer();
    const createdAudios: FakeAudioElement[] = [];

    class FakeAudioElement {
      src: string;
      loop = false;
      preload = "";
      playsInline = false;
      volume = 1;
      muted = false;
      playCalls = 0;
      pauseCalls = 0;
      attrs = new Map<string, string>();
      constructor(src = "") {
        this.src = src;
        createdAudios.push(this);
      }
      setAttribute(k: string, v: string) {
        this.attrs.set(k, v);
      }
      play() {
        this.playCalls += 1;
        return Promise.resolve();
      }
      pause() {
        this.pauseCalls += 1;
      }
    }

    const origAudio = (globalThis as { Audio?: unknown }).Audio;
    (globalThis as { Audio?: unknown }).Audio = FakeAudioElement;

    try {
      const { rerender, unmount } = renderHook(
        ({ enabled }: { enabled: boolean }) =>
          useRemoteAudio({
            peer,
            connected: true,
            permitted: true,
            enabled,
          }),
        { initialProps: { enabled: true } },
      );

      expect(env.createdContexts).toHaveLength(1);
      const ctx = env.createdContexts[0]!;
      expect(ctx.constructorOptions).toEqual({ latencyHint: "interactive" });
      expect(ctx.constructorOptions?.sampleRate).toBeUndefined();

      expect(createdAudios).toHaveLength(1);
      const keepalive = createdAudios[0]!;
      expect(keepalive.src.startsWith("data:audio/wav;base64,")).toBe(true);
      expect(keepalive.loop).toBe(true);
      expect(keepalive.preload).toBe("auto");
      expect(keepalive.playsInline).toBe(true);
      expect(keepalive.volume).toBe(0.01);
      expect(keepalive.muted).toBe(false);
      expect(keepalive.playCalls).toBe(1);

      act(() => {
        peer.emit("audio", {
          sampleRate: 44_100,
          channels: 2,
          frameCount: 512,
          seq: 2,
          left: new Float32Array(512).fill(0.1),
          right: new Float32Array(512).fill(-0.1),
        });
      });
      expect(ctx.sources).toHaveLength(1);
      expect(ctx.sources[0]!.sampleRate).toBe(44_100);

      rerender({ enabled: false });
      expect(keepalive.pauseCalls).toBe(1);

      unmount();
    } finally {
      if (origAudio !== undefined) {
        (globalThis as { Audio?: unknown }).Audio = origAudio;
      } else {
        delete (globalThis as { Audio?: unknown }).Audio;
      }
      env.restore();
    }
  });
});
