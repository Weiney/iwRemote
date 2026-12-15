import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMockAdapter } from "../../src/dev/mock-adapter";
import {
  BlinkyMark,
  resetBlinkyReactionsForTest,
  type BlinkyMood,
} from "../../src/shared/BrandMascot";
import { LanguageContext } from "../../src/shared/i18n";
import { AuthDialog, ClosedOverlay, ConnectingOverlay } from "../../src/viewer/ViewerOverlays";
import { cleanupApp, renderApp } from "../app/helpers";

afterEach(() => {
  cleanup();
  cleanupApp();
  resetBlinkyReactionsForTest();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function mockMatchMedia(opts: { finePointer: boolean; reducedMotion: boolean }) {
  const orig = window.matchMedia;
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => ({
      matches:
        query === "(pointer: fine)"
          ? opts.finePointer
          : query === "(prefers-reduced-motion: reduce)"
            ? opts.reducedMotion
            : false,
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }),
  });
  return () => {
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: orig,
    });
  };
}

describe("BlinkyMark moods, pointer tracking & poke micro-interactions", () => {
  it("renders all 10 BlinkyMood states with expressive eyes, orb, and antenna states", () => {
    const moods: BlinkyMood[] = [
      "ready",
      "connecting",
      "active",
      "privacy",
      "paused",
      "error",
      "happy",
      "shy",
      "peek",
      "dizzy",
    ];
    const { rerender } = render(<BlinkyMark mood="ready" />);

    for (const mood of moods) {
      rerender(<BlinkyMark mood={mood} />);
      const svg = screen.getByTestId("blinky-mark");
      expect(svg).toHaveAttribute("data-blinky-mood", mood);
      expect(svg).toHaveClass(`iwr-blinky-mark--${mood}`);
    }

    // ready -> no infinite orb pulse; connecting & active -> orb pulses
    rerender(<BlinkyMark mood="ready" />);
    expect(screen.getByTestId("blinky-mark").querySelector(".iwr-blinky-orb--pulse")).toBeNull();
    rerender(<BlinkyMark mood="connecting" />);
    expect(screen.getByTestId("blinky-mark").querySelector(".iwr-blinky-orb--pulse")).not.toBeNull();
    rerender(<BlinkyMark mood="active" />);
    expect(screen.getByTestId("blinky-mark").querySelector(".iwr-blinky-orb--pulse")).not.toBeNull();

    // paused -> drooped antenna
    rerender(<BlinkyMark mood="paused" />);
    expect(screen.getByTestId("blinky-mark").querySelector(".iwr-blinky-antenna")).toHaveClass(
      "iwr-blinky-antenna--droop",
    );

    // happy -> ^ ^ crescent arcs + wave arcs
    rerender(<BlinkyMark mood="happy" />);
    const happySvg = screen.getByTestId("blinky-mark");
    expect(happySvg.querySelectorAll(".iwr-blinky-wave")).toHaveLength(2);
    expect(happySvg.querySelector('path[d="M21.5 40.5 Q25.3 33.5 29.1 40.5"]')).toBeInTheDocument();

    // shy -> gentle downward closed u u lids
    rerender(<BlinkyMark mood="shy" />);
    const shySvg = screen.getByTestId("blinky-mark");
    expect(shySvg.querySelector('path[d="M21.5 37.5 Q25.3 41.2 29.1 37.5"]')).toBeInTheDocument();
    expect(shySvg.querySelector('path[d="M34.9 37.5 Q38.7 41.2 42.5 37.5"]')).toBeInTheDocument();

    // peek -> left closed u lid + right open rect shifted right
    rerender(<BlinkyMark mood="peek" />);
    const peekSvg = screen.getByTestId("blinky-mark");
    expect(peekSvg.querySelector('path[d="M21.5 37.5 Q25.3 41.2 29.1 37.5"]')).toBeInTheDocument();
    expect(peekSvg.querySelector('rect[x="37.4"]')).toBeInTheDocument();

    // dizzy -> > < eyes + amber orb
    rerender(<BlinkyMark mood="dizzy" />);
    const dizzySvg = screen.getByTestId("blinky-mark");
    expect(dizzySvg.querySelector('path[d="M21.5 34.5 L26.8 38 L21.5 41.5"]')).toBeInTheDocument();
    expect(dizzySvg.querySelector('path[d="M42.5 34.5 L37.2 38 L42.5 41.5"]')).toBeInTheDocument();
    expect(dizzySvg.querySelector('circle[fill="#F59E0B"]')).toBeInTheDocument();
  });

  it("writes clamped pointer eye-tracking CSS variables via rAF and resets on blur or mouseout", () => {
    const restoreMedia = mockMatchMedia({ finePointer: true, reducedMotion: false });
    const rafQueue: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      rafQueue.push(cb);
      return rafQueue.length;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});

    try {
      render(<BlinkyMark trackPointer />);
      const svg = screen.getByTestId("blinky-mark") as unknown as SVGSVGElement;
      vi.spyOn(svg, "getBoundingClientRect").mockReturnValue({
        left: 100,
        top: 100,
        width: 24,
        height: 24,
        right: 124,
        bottom: 124,
        x: 100,
        y: 100,
        toJSON: () => ({}),
      });

      // Far bottom-right pointer -> clamped to max (+2.8px, +2.0px, +1.0px)
      fireEvent(window, new MouseEvent("pointermove", { clientX: 800, clientY: 800 }));
      expect(rafQueue).toHaveLength(1);
      rafQueue.shift()!(16);

      expect(svg.style.getPropertyValue("--blinky-eye-x")).toBe("2.80px");
      expect(svg.style.getPropertyValue("--blinky-eye-y")).toBe("2.00px");
      expect(svg.style.getPropertyValue("--blinky-body-x")).toBe("1.00px");

      // Far top-left pointer -> clamped to min (-2.8px, -2.0px, -1.0px)
      fireEvent(window, new MouseEvent("pointermove", { clientX: -600, clientY: -600 }));
      rafQueue.shift()!(32);
      expect(svg.style.getPropertyValue("--blinky-eye-x")).toBe("-2.80px");
      expect(svg.style.getPropertyValue("--blinky-eye-y")).toBe("-2.00px");
      expect(svg.style.getPropertyValue("--blinky-body-x")).toBe("-1.00px");

      // Window blur resets tracking vars to 0px
      fireEvent.blur(window);
      expect(svg.style.getPropertyValue("--blinky-eye-x")).toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-eye-y")).toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-body-x")).toBe("0px");

      // Move again, then mouseout leaving window (relatedTarget: null) resets to 0px
      fireEvent(window, new MouseEvent("pointermove", { clientX: 200, clientY: 160 }));
      rafQueue.shift()!(48);
      expect(svg.style.getPropertyValue("--blinky-eye-x")).not.toBe("0px");

      fireEvent(window, new MouseEvent("mouseout", { relatedTarget: null }));
      expect(svg.style.getPropertyValue("--blinky-eye-x")).toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-eye-y")).toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-body-x")).toBe("0px");
    } finally {
      restoreMedia();
    }
  });

  it("does not attach pointer tracking when prefers-reduced-motion or coarse pointer is active", () => {
    const restoreReduced = mockMatchMedia({ finePointer: true, reducedMotion: true });
    const addSpy = vi.spyOn(window, "addEventListener");
    try {
      render(<BlinkyMark trackPointer />);
      expect(addSpy.mock.calls.some(([type]) => type === "pointermove")).toBe(false);
    } finally {
      restoreReduced();
    }

    addSpy.mockClear();
    const restoreCoarse = mockMatchMedia({ finePointer: false, reducedMotion: false });
    try {
      render(<BlinkyMark trackPointer />);
      expect(addSpy.mock.calls.some(([type]) => type === "pointermove")).toBe(false);
    } finally {
      restoreCoarse();
    }
  });

  it("stops pointer tracking and resets CSS variables immediately when prefers-reduced-motion toggles ON at runtime", () => {
    const orig = window.matchMedia;
    let reduced = false;
    const reduceListeners = new Set<() => void>();
    const rafQueue: FrameRequestCallback[] = [];
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      rafQueue.push(cb);
      return rafQueue.length;
    });
    vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});

    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => {
        const isReduce = query === "(prefers-reduced-motion: reduce)";
        const isFine = query === "(pointer: fine)";
        return {
          get matches() {
            return isReduce ? reduced : isFine;
          },
          media: query,
          onchange: null,
          addListener: () => {},
          removeListener: () => {},
          addEventListener: (_: string, cb: () => void) => {
            if (isReduce) reduceListeners.add(cb);
          },
          removeEventListener: (_: string, cb: () => void) => {
            if (isReduce) reduceListeners.delete(cb);
          },
          dispatchEvent: () => false,
        };
      },
    });

    try {
      render(<BlinkyMark trackPointer />);
      const svg = screen.getByTestId("blinky-mark") as unknown as SVGSVGElement;

      fireEvent(window, new MouseEvent("pointermove", { clientX: 500, clientY: 500 }));
      rafQueue.shift()!(16);
      expect(svg.style.getPropertyValue("--blinky-eye-x")).not.toBe("0px");

    // Toggle prefers-reduced-motion ON at runtime
    reduced = true;
    for (const cb of reduceListeners) cb();

    expect(svg.style.getPropertyValue("--blinky-eye-x")).toBe("0px");
    expect(svg.style.getPropertyValue("--blinky-eye-y")).toBe("0px");
    expect(svg.style.getPropertyValue("--blinky-body-x")).toBe("0px");
  } finally {
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: orig,
    });
  }
});

  it("orients toward touch taps and runs autonomous idle micro-glances on coarse pointers, relaxing back to 0px", () => {
    vi.useFakeTimers();
    const restoreMedia = mockMatchMedia({ finePointer: false, reducedMotion: false });
    try {
      render(<BlinkyMark trackPointer />);
      const svg = screen.getByTestId("blinky-mark") as unknown as SVGSVGElement;
      vi.spyOn(svg, "getBoundingClientRect").mockReturnValue({
        left: 16,
        top: 12,
        width: 26,
        height: 26,
        right: 42,
        bottom: 38,
        x: 16,
        y: 12,
        toJSON: () => ({}),
      });

      // Touch tap bottom-right -> immediate gaze shift, then relaxes back to 0px after 1200ms
      fireEvent.pointerDown(window, { clientX: 300, clientY: 400, pointerType: "touch" });
      expect(svg.style.getPropertyValue("--blinky-eye-x")).not.toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-eye-y")).not.toBe("0px");

      act(() => {
        vi.advanceTimersByTime(1200);
      });
      expect(svg.style.getPropertyValue("--blinky-eye-x")).toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-eye-y")).toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-body-x")).toBe("0px");

      // Idle autonomous look-around fires after 5500ms and settles back after 900ms
      act(() => {
        vi.advanceTimersByTime(5500);
      });
      expect(svg.style.getPropertyValue("--blinky-eye-x")).not.toBe("0px");

      act(() => {
        vi.advanceTimersByTime(900);
      });
      expect(svg.style.getPropertyValue("--blinky-eye-x")).toBe("0px");
      expect(svg.style.getPropertyValue("--blinky-eye-y")).toBe("0px");
    } finally {
      restoreMedia();
    }
  });

  it("triggers happy bounce on poke 1-2 (alternating bounce/bounce-alt) and dizzy combo on 3x rapid pokes, then resets", () => {
    vi.useFakeTimers();
    const onPoke = vi.fn();
    render(<BlinkyMark interactive pokeLabel="Poke Blinky" onPoke={onPoke} />);

    const btn = screen.getByTestId("blinky-poke-btn");
    const mark = screen.getByTestId("blinky-mark");
    expect(btn).toHaveAttribute("aria-label", "Poke Blinky");
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");

    // 1st poke -> happy + bounce
    fireEvent.click(btn, { detail: 1 });
    expect(onPoke).toHaveBeenLastCalledWith(1);
    expect(mark).toHaveAttribute("data-blinky-mood", "happy");
    expect(mark).toHaveAttribute("data-blinky-poked", "bounce");

    // 2nd poke within 1800ms -> happy + bounce-alt so keyframe replays
    act(() => {
      vi.advanceTimersByTime(300);
    });
    fireEvent.click(btn, { detail: 1 });
    expect(onPoke).toHaveBeenLastCalledWith(2);
    expect(mark).toHaveAttribute("data-blinky-mood", "happy");
    expect(mark).toHaveAttribute("data-blinky-poked", "bounce-alt");

    // 3rd rapid poke -> dizzy + combo
    act(() => {
      vi.advanceTimersByTime(300);
    });
    fireEvent.click(btn, { detail: 1 });
    expect(onPoke).toHaveBeenLastCalledWith(3);
    expect(mark).toHaveAttribute("data-blinky-mood", "dizzy");
    expect(mark).toHaveAttribute("data-blinky-poked", "combo");

    // Combo clears after 1100ms
    act(() => {
      vi.advanceTimersByTime(1100);
    });
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");
    expect(mark).not.toHaveAttribute("data-blinky-poked");

    // 4th poke starts fresh streak at 1 (happy/bounce)
    fireEvent.click(btn, { detail: 1 });
    expect(onPoke).toHaveBeenLastCalledWith(1);
    expect(mark).toHaveAttribute("data-blinky-mood", "happy");
    expect(mark).toHaveAttribute("data-blinky-poked", "bounce");

    // Happy bounce clears after 950ms
    act(() => {
      vi.advanceTimersByTime(950);
    });
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");
  });

  it("preserves keyboard focus on blinky-poke-btn when activated via Enter", async () => {
    const user = userEvent.setup();
    render(<BlinkyMark interactive pokeLabel="Poke Blinky" />);

    const btn = screen.getByTestId("blinky-poke-btn");
    const mark = screen.getByTestId("blinky-mark");

    btn.focus();
    expect(document.activeElement).toBe(btn);

    await user.keyboard("{Enter}");
    expect(mark).toHaveAttribute("data-blinky-mood", "happy");
    expect(mark).toHaveAttribute("data-blinky-poked", "bounce");
    expect(document.activeElement).toBe(btn);
  });

  it("applies iwr-blinky-mark--calm only when calm is true", () => {
    const { rerender } = render(<BlinkyMark mood="active" />);
    const mark = screen.getByTestId("blinky-mark");
    expect(mark).not.toHaveClass("iwr-blinky-mark--calm");

    rerender(<BlinkyMark mood="active" calm />);
    expect(mark).toHaveClass("iwr-blinky-mark--calm");
    expect(mark).toHaveAttribute("data-blinky-mood", "active");
  });
});

describe("App-wide Blinky state sync & natural micro-reactions", () => {
  it("syncs Shell topbar Blinky with host.onSessions (active), privacyCurtain (privacy), and idle pulse off", async () => {
    const a = createMockAdapter();
    await renderApp(a, "#/");

    const titlebar = await screen.findByTestId("desktop-titlebar");
    const mark = within(titlebar).getByTestId("blinky-mark");
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");
    expect(within(titlebar).getByTestId("blinky-poke-btn")).toHaveAttribute("aria-label", "戳一戳 Blinky");
    // Idle listening should not pulse the StatusPill dot
    expect(titlebar.querySelector(".iwr-pill__dot--pulse")).toBeNull();

    // Active connected session -> active mood & pulsing StatusPill dot
    await act(async () => {
      a.mock.setSessions([
        {
          sessionId: "sess-1",
          controller: { id: "ctl-1", name: "Studio-Mac", platform: "macos" },
          mode: "control",
          startedAt: Date.now(),
          state: "connected",
        },
      ]);
    });

    await waitFor(() => expect(mark).toHaveAttribute("data-blinky-mood", "active"));
    expect(titlebar.querySelector(".iwr-pill__dot--pulse")).not.toBeNull();

    // Privacy curtain ON -> privacy mood
    await act(async () => {
      a.mock.setVirtualDisplayState({
        ...a.mock.getVirtualDisplayState(),
        privacyCurtain: true,
      });
    });

    await waitFor(() => expect(mark).toHaveAttribute("data-blinky-mood", "privacy"));
  });

  it("syncs ConnectCard password focus -> shy and pasting iwr:// link -> happy", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/");

    const titlebar = await screen.findByTestId("desktop-titlebar");
    const mark = within(titlebar).getByTestId("blinky-mark");

    const pwInput = screen.getByLabelText("连接密码");
    await user.click(pwInput);
    expect(mark).toHaveAttribute("data-blinky-mood", "shy");

    await user.tab();
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");

    const addrInput = screen.getByLabelText("目标地址");
    await user.click(addrInput);
    await user.paste("iwr://connect?addr=192.168.1.50:21120&pwd=123456");
    expect(mark).toHaveAttribute("data-blinky-mood", "happy");
  });

  it("syncs HostCard copy -> happy, show password -> peek, and Privacy Curtain smooth BlinkyMark toggle", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/");

    const titlebar = await screen.findByTestId("desktop-titlebar");
    const mark = within(titlebar).getByTestId("blinky-mark");

    // Show password -> peek
    const showPwBtn = screen.getByRole("button", { name: "显示密码" });
    await user.click(showPwBtn);
    expect(mark).toHaveAttribute("data-blinky-mood", "peek");

    // Hide password -> ready
    await user.click(screen.getByRole("button", { name: "隐藏密码" }));
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");

    // Copy password -> happy
    await user.click(screen.getByRole("button", { name: "复制密码" }));
    await waitFor(() => expect(mark).toHaveAttribute("data-blinky-mood", "happy"));

    // Privacy Curtain keeps BlinkyMark mounted: arming while idle stays "ready" until a control session connects
    const privacyLabel = screen.getByText("隐私防窥屏").closest("label")!;
    const privacyMark = within(privacyLabel).getByTestId("blinky-mark");
    expect(privacyMark).toHaveAttribute("data-blinky-mood", "ready");

    const privacyGroup = screen.getByRole("group", { name: "隐私防窥屏" });
    const alwaysBtn = within(privacyGroup).getByRole("button", { name: "常开" });
    await user.click(alwaysBtn);
    await waitFor(() => expect(alwaysBtn).toHaveAttribute("aria-pressed", "true"));
    expect(privacyMark).toHaveAttribute("data-blinky-mood", "ready");

    await act(async () => {
      a.mock.setSessions([
        {
          sessionId: "sess-privacy-1",
          controller: { id: "ctl-1", name: "iPhone", platform: "ios" },
          mode: "control",
          startedAt: Date.now(),
          state: "connected",
        },
      ]);
    });
    await waitFor(() => expect(privacyMark).toHaveAttribute("data-blinky-mood", "privacy"));

    await act(async () => {
      a.mock.setSessions([]);
    });
    await waitFor(() => expect(privacyMark).toHaveAttribute("data-blinky-mood", "ready"));
    expect(alwaysBtn).toHaveAttribute("aria-pressed", "true");
  });

  it("syncs TrayPopover interactive Blinky and happy reaction on copy", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/tray");

    const tray = await screen.findByTestId("tray-popover");
    const mark = within(tray).getByTestId("blinky-mark");
    expect(mark).toHaveAttribute("data-blinky-mood", "ready");
    expect(within(tray).getByTestId("blinky-poke-btn")).toBeInTheDocument();

    await user.click(within(tray).getByRole("button", { name: "复制密码" }));
    await waitFor(() => expect(mark).toHaveAttribute("data-blinky-mood", "happy"));
  });

  it("updates CloseConfirmModal inline Blinky between ready (minimize), paused (quit), and error (quit with active sessions)", async () => {
    const user = userEvent.setup();
    const a = createMockAdapter();
    await renderApp(a, "#/");

    await act(async () => {
      a.mock.triggerCloseRequested();
    });

    const dialog = await screen.findByRole("dialog", { name: "关闭主窗口" });
    const modalMark = within(dialog).getByTestId("blinky-mark");
    expect(modalMark).toHaveAttribute("data-blinky-mood", "ready");

    await user.click(within(dialog).getByRole("radio", { name: /直接退出程序/ }));
    expect(modalMark).toHaveAttribute("data-blinky-mood", "paused");

    // Active session while "quit" is selected -> error mood
    await act(async () => {
      a.mock.setSessions([
        {
          sessionId: "s-live",
          controller: { id: "c-live", name: "Phone", platform: "ios" },
          mode: "control",
          startedAt: Date.now(),
          state: "connected",
        },
      ]);
    });
    await waitFor(() => expect(modalMark).toHaveAttribute("data-blinky-mood", "error"));

    // Switch back to minimize -> ready
    await user.click(within(dialog).getByRole("radio", { name: /最小化到托盘/ }));
    expect(modalMark).toHaveAttribute("data-blinky-mood", "ready");
  });

  it("syncs ViewerOverlays pre/post-stream Blinky states cleanly", async () => {
    const user = userEvent.setup();
    const { rerender } = render(
      <LanguageContext.Provider value="zh-CN">
        <ConnectingOverlay targetName="Desk" peerState="authenticating" onCancel={() => {}} />
      </LanguageContext.Provider>,
    );
    expect(screen.getByTestId("blinky-scene")).toHaveAttribute("data-blinky-scene", "connecting");

    rerender(
      <LanguageContext.Provider value="zh-CN">
        <ConnectingOverlay targetName="Desk" peerState="awaiting-approval" onCancel={() => {}} />
      </LanguageContext.Provider>,
    );
    expect(screen.getByTestId("blinky-scene")).toHaveAttribute("data-blinky-scene", "probing");

    // AuthDialog: bad_password shows error even with autoFocus until user types -> shy -> connecting on submit
    rerender(
      <LanguageContext.Provider value="zh-CN">
        <AuthDialog
          auth={{
            methods: ["password"],
            reason: "bad_password",
            host: { name: "Desk", platform: "windows", fingerprint: "a1b2c3d4e5f60718" },
          }}
          onSubmitPassword={() => {}}
          onRequestApproval={() => {}}
          onCancel={() => {}}
        />
      </LanguageContext.Provider>,
    );
    const authMark = screen.getByTestId("blinky-mark");
    // Even though autoFocus focuses password input, unedited failed-auth prompt prioritizes error mood
    expect(document.activeElement).toBe(screen.getByLabelText("密码"));
    expect(authMark).toHaveAttribute("data-blinky-mood", "error");

    // As soon as the user types again, Blinky politely switches to shy
    await user.type(screen.getByLabelText("密码"), "secret");
    expect(authMark).toHaveAttribute("data-blinky-mood", "shy");

    await user.click(screen.getByRole("button", { name: "连接" }));
    expect(authMark).toHaveAttribute("data-blinky-mood", "connecting");

    // ClosedOverlay: paused on user_hangup/session_preempted, dizzy on peer_gone/timeout, error on bad_password/fingerprint_mismatch
    rerender(
      <LanguageContext.Provider value="zh-CN">
        <ClosedOverlay closedReason="user_hangup" authFail={null} reconnectError={null} onClose={() => {}} />
      </LanguageContext.Provider>,
    );
    expect(screen.getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "paused");

    for (const reason of ["peer_gone", "timeout", "unreachable", "busy", "locked"] as const) {
      rerender(
        <LanguageContext.Provider value="zh-CN">
          <ClosedOverlay closedReason={reason} authFail={null} reconnectError={null} onClose={() => {}} />
        </LanguageContext.Provider>,
      );
      expect(screen.getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "dizzy");
    }

    rerender(
      <LanguageContext.Provider value="zh-CN">
        <ClosedOverlay closedReason="bad_password" authFail={null} reconnectError={null} onClose={() => {}} />
      </LanguageContext.Provider>,
    );
    expect(screen.getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "error");

    rerender(
      <LanguageContext.Provider value="zh-CN">
        <ClosedOverlay
          closedReason="fingerprint_mismatch"
          authFail={null}
          reconnectError={null}
          onClose={() => {}}
        />
      </LanguageContext.Provider>,
    );
    expect(screen.getByTestId("blinky-mark")).toHaveAttribute("data-blinky-mood", "error");
  });

  it("triggers light/medium haptics when poking mobile header BlinkyMark", async () => {
    const restoreMedia = mockMatchMedia({ finePointer: false, reducedMotion: false });
    try {
      const a = createMockAdapter({ kind: "mobile", platform: "ios", canHost: false });
      const hapticSpy = vi.fn();
      a.triggerHaptic = hapticSpy;
      await renderApp(a, "#/");

      const header = document.querySelector(".iwr-mobile-header") as HTMLElement;
      const pokeBtn = within(header).getByTestId("blinky-poke-btn");
      fireEvent.click(pokeBtn, { detail: 1 });
      fireEvent.click(pokeBtn, { detail: 1 });
      fireEvent.click(pokeBtn, { detail: 1 });
      expect(hapticSpy.mock.calls.map((c) => c[0])).toEqual(["light", "light", "medium"]);
    } finally {
      restoreMedia();
    }
  });

  it("enables touch gaze on mobile header BlinkyMark and reacts to mobile tab switches and theme toggles", async () => {
    const restoreMedia = mockMatchMedia({ finePointer: false, reducedMotion: false });
    try {
      const a = createMockAdapter({ kind: "mobile", canHost: false });
      await renderApp(a, "#/");

      const header = document.querySelector(".iwr-mobile-header") as HTMLElement;
      expect(header).not.toBeNull();
      const mark = within(header).getByTestId("blinky-mark") as unknown as SVGSVGElement;
      vi.spyOn(mark, "getBoundingClientRect").mockReturnValue({
        left: 16,
        top: 12,
        width: 26,
        height: 26,
        right: 42,
        bottom: 38,
        x: 16,
        y: 12,
        toJSON: () => ({}),
      });

      // Mobile header Blinky tracks touch taps (trackPointer is enabled)
      fireEvent.pointerDown(window, { clientX: 280, clientY: 360, pointerType: "touch" });
      expect(mark.style.getPropertyValue("--blinky-eye-x")).not.toBe("0px");

      // Switching tabs emits brief "peek" reaction and settles back to "ready"
      vi.useFakeTimers();
      await act(async () => {
        window.location.hash = "#/devices";
        window.dispatchEvent(new HashChangeEvent("hashchange"));
      });
      expect(mark).toHaveAttribute("data-blinky-mood", "peek");
      await act(async () => {
        vi.advanceTimersByTime(520);
      });
      expect(mark).toHaveAttribute("data-blinky-mood", "ready");

      // Toggling theme emits "happy" reaction and settles back to "ready"
      fireEvent.click(within(header).getByRole("button", { name: "切换主题" }));
      expect(mark).toHaveAttribute("data-blinky-mood", "happy");
      await act(async () => {
        vi.advanceTimersByTime(800);
      });
      expect(mark).toHaveAttribute("data-blinky-mood", "ready");
    } finally {
      restoreMedia();
    }
  });
});
