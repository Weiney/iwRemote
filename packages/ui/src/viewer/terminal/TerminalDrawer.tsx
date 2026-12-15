import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type {
  HostAuthDialogActionResultPayload,
  HostAuthDialogOp,
  HostAuthDialogStatePayload,
  IControllerPeer,
} from "@iwr/protocol";
import { useAdapter } from "../../shared/context";
import { useT } from "../../shared/i18n";
import { normalizeImeSpaces } from "../softKeyboardIme";
import { TerminalDrawerHeader } from "./TerminalDrawerHeader";
import { TerminalHostAuthBanner, TerminalHostAuthCard } from "./TerminalHostAuthCard";
import { TerminalQuickBar } from "./TerminalQuickBar";
import { TerminalTabBar } from "./TerminalTabBar";
import { TerminalViewport } from "./TerminalViewport";
import "./terminal-fonts.css";
import { MAX_TERMINAL_TABS, useTerminalTabs } from "./useTerminalTabs";
import { useKeyboardViewportState } from "./useVisualViewportOffset";

export { MAX_TERMINAL_TABS } from "./useTerminalTabs";

const AUTH_AUTO_EXPAND_COOLDOWN_MS = 120_000;

type IgnoredAuthState =
  | { readonly mode: "none" }
  | { readonly mode: "until_command"; readonly owner: string | null }
  | { readonly mode: "only_dialog_id"; readonly dialogId: number };

export interface TerminalDrawerProps {
  readonly open: boolean;
  readonly active?: boolean;
  readonly permitted: boolean;
  readonly peer: IControllerPeer | null;
  readonly standalone?: boolean;
  readonly isLandscape?: boolean;
  readonly hostAuthDialog?: HostAuthDialogStatePayload | null;
  readonly onHostAuthDialogAction?: (
    op: HostAuthDialogOp,
    dialogId?: number,
  ) => Promise<HostAuthDialogActionResultPayload>;
  readonly onToggleOrientation?: () => void;
  readonly onClose: () => void;
  readonly onCollapse?: () => void;
  readonly onDisconnect?: () => void;
}

export function TerminalDrawer({
  open,
  active = true,
  permitted,
  peer,
  standalone = false,
  isLandscape = false,
  hostAuthDialog = null,
  onHostAuthDialogAction,
  onToggleOrientation,
  onClose,
  onCollapse,
  onDisconnect,
}: TerminalDrawerProps) {
  const adapter = useAdapter();
  const t = useT();
  const isMobileApp = adapter.kind === "mobile";
  const isTouchMobile =
    isMobileApp ||
    (adapter.kind === "web" &&
      typeof window !== "undefined" &&
      Boolean(window.matchMedia?.("(pointer: coarse)")?.matches));

  const [rendered, setRendered] = useState(open);
  const [closing, setClosing] = useState(false);
  const [keyboardDismissed, setKeyboardDismissed] = useState(false);
  const [hasSelection, setHasSelection] = useState(false);
  const [copiedFeedback, setCopiedFeedback] = useState(false);
  const [selectCopySnapshot, setSelectCopySnapshot] = useState<string | null>(null);
  const [overlaySelectedText, setOverlaySelectedText] = useState("");
  const [authCardExpanded, setAuthCardExpanded] = useState(Boolean(open && hostAuthDialog?.active));
  const [ignoredAuth, setIgnoredAuth] = useState<IgnoredAuthState>({ mode: "none" });

  const drawerRef = useRef<HTMLElement | null>(null);
  const selectPreRef = useRef<HTMLPreElement | null>(null);
  const copyTimerRef = useRef<number | null>(null);
  const prevOpenRef = useRef(open);
  const prevPeerRef = useRef<IControllerPeer | null>(peer);
  const suppressedAutoExpandRef = useRef<{ owner: string | null; untilMs: number } | null>(null);
  const hostAuthOwnerRef = useRef<string | null>(hostAuthDialog?.owner ?? null);
  hostAuthOwnerRef.current = hostAuthDialog?.owner ?? null;
  const prevAuthRef = useRef<{ active: boolean; dialogId: number | undefined; open: boolean }>({
    active: Boolean(hostAuthDialog?.active),
    dialogId: hostAuthDialog?.dialogId,
    open,
  });
  const { bottomOffset: kbOffset, keyboardVisible } = useKeyboardViewportState(open && permitted && active, drawerRef);
  const prevKeyboardVisibleRef = useRef(keyboardVisible);

  const isAuthDialogIgnored = Boolean(
    hostAuthDialog?.active &&
      (ignoredAuth.mode === "until_command"
        ? ignoredAuth.owner === null ||
          !hostAuthDialog.owner ||
          ignoredAuth.owner === hostAuthDialog.owner
        : ignoredAuth.mode === "only_dialog_id"
          ? hostAuthDialog.dialogId === ignoredAuth.dialogId
          : false),
  );
  const effectiveHostAuthDialog = isAuthDialogIgnored ? null : hostAuthDialog;

  const suppressAutoExpandForCurrentOwner = useCallback(() => {
    suppressedAutoExpandRef.current = {
      owner: hostAuthOwnerRef.current,
      untilMs: Date.now() + AUTH_AUTO_EXPAND_COOLDOWN_MS,
    };
  }, []);

  const activeRef = useRef(active);
  activeRef.current = active;
  const authCardActiveExpanded = Boolean(effectiveHostAuthDialog?.active && authCardExpanded);
  const shouldAutoFocusRef = useRef(true);
  shouldAutoFocusRef.current = active && !keyboardDismissed && selectCopySnapshot === null && !authCardActiveExpanded;

  const {
    tabs,
    activeTab,
    activeTabIdRef,
    latches,
    setLatches,
    setActiveTabId,
    handlesRef,
    ensureBuffer,
    openNewTab,
    closeTab,
    reconnectActive,
    clearActive,
    sendToTab,
    updateTabGrid,
  } = useTerminalTabs({
    open,
    permitted,
    peer,
    standalone,
    isMobile: isMobileApp,
    t,
    onClose,
    shouldAutoFocus: () => shouldAutoFocusRef.current,
  });

  useEffect(() => {
    const wasOpen = prevOpenRef.current;
    prevOpenRef.current = open;
    if (open && !wasOpen) {
      setKeyboardDismissed(false);
      setSelectCopySnapshot(null);
      setOverlaySelectedText("");
      setHasSelection(false);
      setCopiedFeedback(false);
    } else if (!open) {
      setSelectCopySnapshot(null);
      setOverlaySelectedText("");
    }
  }, [open]);

  useEffect(() => {
    if (prevPeerRef.current === peer) return;
    prevPeerRef.current = peer;
    suppressedAutoExpandRef.current = null;
    setIgnoredAuth({ mode: "none" });
  }, [peer]);

  useEffect(() => {
    if (
      ignoredAuth.mode === "only_dialog_id" &&
      (!hostAuthDialog?.active || hostAuthDialog.dialogId !== ignoredAuth.dialogId)
    ) {
      setIgnoredAuth({ mode: "none" });
    }
  }, [hostAuthDialog?.active, hostAuthDialog?.dialogId, ignoredAuth]);

  useEffect(() => {
    const active = Boolean(effectiveHostAuthDialog?.active);
    const dialogId = effectiveHostAuthDialog?.dialogId;
    const owner = effectiveHostAuthDialog?.owner ?? null;
    const prev = prevAuthRef.current;
    prevAuthRef.current = { active, dialogId, open };
    if (!active) {
      setAuthCardExpanded(false);
      return;
    }
    const openedDrawer = open && !prev.open;
    const becameActive = !prev.active;
    const newDialogId = dialogId !== undefined && dialogId !== prev.dialogId;
    if (openedDrawer || becameActive || newDialogId) {
      const sup = suppressedAutoExpandRef.current;
      const isSuppressed = Boolean(
        sup &&
          Date.now() < sup.untilMs &&
          (sup.owner === null || !owner || sup.owner === owner),
      );
      setAuthCardExpanded(!isSuppressed);
    }
  }, [
    effectiveHostAuthDialog?.active,
    effectiveHostAuthDialog?.dialogId,
    effectiveHostAuthDialog?.owner,
    open,
  ]);

  useEffect(() => {
    if (!authCardActiveExpanded) return;
    drawerRef.current?.querySelector("textarea")?.blur();
  }, [authCardActiveExpanded]);

  useEffect(() => {
    const wasVisible = prevKeyboardVisibleRef.current;
    prevKeyboardVisibleRef.current = keyboardVisible;
    if (!active) return;
    if (open && isTouchMobile && wasVisible && !keyboardVisible) {
      setKeyboardDismissed(true);
      const curId = activeTabIdRef.current;
      if (curId) {
        handlesRef.current.get(curId)?.setKeyboardSuppressed(true);
      }
    }
  }, [active, activeTabIdRef, handlesRef, isTouchMobile, keyboardVisible, open]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    if (!activeTab) {
      setHasSelection(false);
      return;
    }
    const sel = handlesRef.current.get(activeTab.tabId)?.getSelectedText() ?? "";
    setHasSelection(sel.length > 0);
  }, [activeTab, handlesRef]);

  const getOverlaySelection = (): string => {
    if (typeof window === "undefined") return "";
    const preEl = selectPreRef.current;
    const sel = window.getSelection();
    if (!preEl || !sel || sel.rangeCount === 0 || sel.isCollapsed) return "";
    const anchor = sel.anchorNode;
    if (anchor && preEl.contains(anchor)) {
      return sel.toString();
    }
    return "";
  };

  useLayoutEffect(() => {
    if (selectCopySnapshot === null) return;
    const pre = selectPreRef.current;
    if (pre) {
      pre.scrollTop = pre.scrollHeight;
    }
  }, [selectCopySnapshot]);

  useEffect(() => {
    if (selectCopySnapshot === null || typeof document === "undefined") {
      setOverlaySelectedText("");
      return;
    }
    const syncSelection = () => {
      setOverlaySelectedText(getOverlaySelection());
    };
    document.addEventListener("selectionchange", syncSelection);
    return () => {
      document.removeEventListener("selectionchange", syncSelection);
    };
  }, [selectCopySnapshot]);

  useEffect(() => {
    if (open) {
      setRendered(true);
      setClosing(false);
      return;
    }
    if (!rendered) return;
    const isJsdom = typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent);
    const reducedMotion =
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (isJsdom || reducedMotion) {
      setRendered(false);
      setClosing(false);
      return;
    }
    setClosing(true);
    const timer = window.setTimeout(() => {
      setRendered(false);
      setClosing(false);
    }, 180);
    return () => window.clearTimeout(timer);
  }, [open, rendered]);

  // Forward window-level Escape to the active PTY when focus is outside textarea/input so vim/htop/less always receive \x1b
  useEffect(() => {
    if (!open || !permitted || !active) return;
    const onWinKeyDown = (e: KeyboardEvent) => {
      if ((e.key !== "Escape" && e.code !== "Escape") || e.isComposing) return;
      if (effectiveHostAuthDialog?.active && authCardExpanded) {
        e.preventDefault();
        e.stopPropagation();
        suppressAutoExpandForCurrentOwner();
        setAuthCardExpanded(false);
        return;
      }
      if (e.target instanceof HTMLTextAreaElement || e.target instanceof HTMLInputElement) return;
      if (selectCopySnapshot !== null) {
        setSelectCopySnapshot(null);
        setOverlaySelectedText("");
        return;
      }
      const curId = activeTabIdRef.current;
      if (curId) sendToTab(curId, "\x1b");
    };
    window.addEventListener("keydown", onWinKeyDown, true);
    return () => window.removeEventListener("keydown", onWinKeyDown, true);
  }, [
    active,
    activeTabIdRef,
    authCardExpanded,
    effectiveHostAuthDialog?.active,
    open,
    permitted,
    selectCopySnapshot,
    sendToTab,
    suppressAutoExpandForCurrentOwner,
  ]);

  if (!rendered) return null;

  const canAutoFocus = !keyboardDismissed && selectCopySnapshot === null && !authCardActiveExpanded;

  const handleHostAuthAction = async (
    op: HostAuthDialogOp,
    dialogId?: number,
  ): Promise<HostAuthDialogActionResultPayload> => {
    if (op.kind === "key" && op.key === "escape") {
      suppressAutoExpandForCurrentOwner();
    }
    if (onHostAuthDialogAction) {
      return onHostAuthDialogAction(op, dialogId);
    }
    if (peer?.performHostAuthDialogAction) {
      return peer.performHostAuthDialogAction(op, dialogId);
    }
    return { reqId: "", ok: false, active: Boolean(hostAuthDialog?.active), error: "unsupported" };
  };

  const handleToggleHostAuthExpanded = () => {
    if (authCardExpanded) {
      suppressAutoExpandForCurrentOwner();
      setAuthCardExpanded(false);
    } else {
      suppressedAutoExpandRef.current = null;
      setAuthCardExpanded(true);
    }
  };

  const handleIgnoreHostAuth = () => {
    suppressAutoExpandForCurrentOwner();
    setAuthCardExpanded(false);
    setIgnoredAuth({ mode: "until_command", owner: hostAuthDialog?.owner ?? null });
    if (hostAuthDialog?.canInteract) {
      void handleHostAuthAction({ kind: "key", key: "escape" }, hostAuthDialog.dialogId).catch(
        () => undefined,
      );
    }
  };

  const noteTerminalCommandSubmitted = () => {
    suppressedAutoExpandRef.current = null;
    if (ignoredAuth.mode === "until_command") {
      const curDialogId =
        hostAuthDialog?.active &&
        hostAuthDialog.dialogId !== undefined &&
        (ignoredAuth.owner === null ||
          !hostAuthDialog.owner ||
          ignoredAuth.owner === hostAuthDialog.owner)
          ? hostAuthDialog.dialogId
          : null;
      setIgnoredAuth(
        curDialogId !== null
          ? { mode: "only_dialog_id", dialogId: curDialogId }
          : { mode: "none" },
      );
    }
  };

  const sendTerminalData = (tabId: string, data: string) => {
    if (data.includes("\r") || data.includes("\n")) {
      noteTerminalCommandSubmitted();
    }
    sendToTab(tabId, data);
  };

  const dismissKeyboard = () => {
    setKeyboardDismissed(true);
    const activeId = activeTab?.tabId ?? activeTabIdRef.current;
    const handle = activeId ? handlesRef.current.get(activeId) : undefined;
    handle?.setKeyboardSuppressed(true);
    handle?.blur();
    if (typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
      const activeEl = document.activeElement;
      if (drawerRef.current?.contains(activeEl)) {
        activeEl.blur();
      }
    }
  };

  const showKeyboard = () => {
    setSelectCopySnapshot(null);
    setOverlaySelectedText("");
    setKeyboardDismissed(false);
    const activeId = activeTab?.tabId ?? activeTabIdRef.current;
    const handle = activeId ? handlesRef.current.get(activeId) : undefined;
    handle?.setKeyboardSuppressed(false);
    handle?.focus();
  };

  const writeToClipboardWithFeedback = async (text: string) => {
    if (!text) return;
    try {
      await adapter.writeClipboard(text);
      adapter.triggerHaptic?.("light");
      setCopiedFeedback(true);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        copyTimerRef.current = null;
        setCopiedFeedback(false);
      }, 1500);
    } catch {
      // Clipboard write denied or unavailable
    }
  };

  const closeSelectOverlay = () => {
    setSelectCopySnapshot(null);
    setOverlaySelectedText("");
  };

  const handleCopyAction = async () => {
    if (selectCopySnapshot !== null) {
      const selectedInView = getOverlaySelection() || overlaySelectedText;
      if (selectedInView.length > 0) {
        await writeToClipboardWithFeedback(selectedInView);
        closeSelectOverlay();
      } else if (selectCopySnapshot.length > 0) {
        await writeToClipboardWithFeedback(selectCopySnapshot);
        closeSelectOverlay();
      }
      return;
    }

    const activeId = activeTab?.tabId ?? activeTabIdRef.current;
    const activeHandle = activeId ? handlesRef.current.get(activeId) : undefined;
    const selected = activeHandle?.getSelectedText() ?? "";
    if (selected.length > 0) {
      await writeToClipboardWithFeedback(selected);
      return;
    }

    dismissKeyboard();
    const bufText = activeHandle?.getBufferText() ?? "";
    setOverlaySelectedText("");
    setSelectCopySnapshot(bufText);
  };

  const handleCopySelectedFromOverlay = async () => {
    const selected = getOverlaySelection() || overlaySelectedText;
    if (!selected) return;
    await writeToClipboardWithFeedback(selected);
    closeSelectOverlay();
  };

  const handleCopyAllFromOverlay = async () => {
    if (!selectCopySnapshot) return;
    await writeToClipboardWithFeedback(selectCopySnapshot);
    closeSelectOverlay();
  };

  const handlePaste = async () => {
    if (!activeTab || !peer || !permitted) return;
    try {
      const rawText = await adapter.readClipboard();
      const text = rawText ? normalizeImeSpaces(rawText) : "";
      if (text) {
        if (text.includes("\r") || text.includes("\n")) {
          noteTerminalCommandSubmitted();
        }
        peer.writeTerminal(activeTab.ptyId, text);
      }
    } catch {
      // Clipboard read denied or unavailable
    }
    if (canAutoFocus) {
      handlesRef.current.get(activeTab.tabId)?.focus();
    }
  };

  const drawerCls = [
    "iwr-drawer",
    "iwr-term-drawer",
    standalone ? "iwr-drawer--standalone" : "",
    keyboardVisible ? "iwr-term-drawer--kb-open" : "",
    closing ? "iwr-drawer--closing" : "",
  ]
    .filter(Boolean)
    .join(" ");

  const drawerStyle =
    kbOffset > 0 ? ({ "--iwr-term-kb-offset": `${kbOffset}px` } as React.CSSProperties) : undefined;

  return (
    <>
      {!standalone && (
        <div
          className={
            closing ? "iwr-drawer-backdrop iwr-drawer-backdrop--closing" : "iwr-drawer-backdrop"
          }
          data-testid="viewer-terminal-drawer-backdrop"
          aria-hidden="true"
          onClick={onClose}
        />
      )}
      <aside
        ref={drawerRef}
        className={drawerCls}
        style={drawerStyle}
        data-testid="viewer-terminal-drawer"
        aria-hidden={closing || undefined}
      >
        <TerminalDrawerHeader
          standalone={standalone}
          permitted={permitted}
          isMobile={isMobileApp}
          isLandscape={isLandscape}
          activeTab={activeTab}
          copied={copiedFeedback}
          hasSelection={hasSelection || overlaySelectedText.length > 0}
          onExit={onDisconnect ?? onClose}
          onCollapse={onCollapse}
          onClose={onClose}
          onToggleOrientation={onToggleOrientation}
          onReconnect={() => {
            closeSelectOverlay();
            reconnectActive();
          }}
          onCopy={() => void handleCopyAction()}
          onClear={() => {
            closeSelectOverlay();
            clearActive();
          }}
        />

        {!permitted ? (
          <div className="iwr-drawer__disabled">{t("viewer.terminal.disabled")}</div>
        ) : (
          <div className="iwr-term-drawer__workspace">
            <TerminalTabBar
              tabs={tabs}
              activeTabId={activeTab?.tabId}
              maxTabs={MAX_TERMINAL_TABS}
              onSelectTab={(tabId) => {
                closeSelectOverlay();
                setActiveTabId(tabId);
                if (!keyboardDismissed) {
                  queueMicrotask(() => handlesRef.current.get(tabId)?.focus());
                }
              }}
              onCloseTab={(tab) => {
                closeSelectOverlay();
                closeTab(tab);
              }}
              onAddTab={() => {
                closeSelectOverlay();
                openNewTab();
              }}
            />

            <TerminalHostAuthBanner
              dialog={effectiveHostAuthDialog}
              expanded={authCardExpanded}
              onToggleExpanded={handleToggleHostAuthExpanded}
              onAction={handleHostAuthAction}
              onIgnore={handleIgnoreHostAuth}
            />

            <div className="iwr-term-stage">
              {tabs.map((tab) => {
                const isActive = tab.tabId === activeTab?.tabId;
                const buf = ensureBuffer(tab.tabId);
                return (
                  <TerminalViewport
                    key={`${tab.tabId}:${tab.ptyId}`}
                    ref={(h) => {
                      if (h) handlesRef.current.set(tab.tabId, h);
                      else handlesRef.current.delete(tab.tabId);
                    }}
                    tabId={tab.tabId}
                    active={isActive && active}
                    isMobile={isTouchMobile}
                    kbOffset={kbOffset}
                    inputLabel={t("viewer.terminal.inputLabel")}
                    initialChunks={buf.chunks}
                    initialFallbackText={buf.fallbackText}
                    keyboardDismissed={keyboardDismissed || selectCopySnapshot !== null || authCardActiveExpanded}
                    onInput={(data) => sendTerminalData(tab.tabId, data)}
                    onResize={(cols, rows) => {
                      if (activeRef.current) {
                        updateTabGrid(tab, cols, rows);
                      }
                    }}
                    onRequestKeyboard={showKeyboard}
                    onCopyText={(text) => void writeToClipboardWithFeedback(text)}
                    onPasteRequest={() => void handlePaste()}
                    onSelectionChange={(sel) => {
                      if (isActive) setHasSelection(sel);
                    }}
                  />
                );
              })}

              {selectCopySnapshot !== null ? (
                <div
                  className="iwr-term-select-view"
                  data-testid="terminal-select-copy-view"
                  role="region"
                  aria-label={t("viewer.terminal.selectCopy")}
                >
                  <div className="iwr-term-select-view__bar">
                    <span className="iwr-term-select-view__hint">
                      {t("viewer.terminal.selectHint")}
                    </span>
                    <div className="iwr-term-select-view__actions">
                      <button
                        type="button"
                        className="iwr-v-btn iwr-v-btn--sm iwr-v-btn--primary"
                        data-testid="terminal-copy-selection-btn"
                        disabled={overlaySelectedText.length === 0}
                        onMouseDown={(e) => e.preventDefault()}
                        onClick={() => void handleCopySelectedFromOverlay()}
                      >
                        {t("viewer.terminal.copySelected")}
                      </button>
                      <button
                        type="button"
                        className="iwr-v-btn iwr-v-btn--sm"
                        data-testid="terminal-copy-all-btn"
                        disabled={selectCopySnapshot.length === 0}
                        onMouseDown={(e) => e.preventDefault()}
                        onClick={() => void handleCopyAllFromOverlay()}
                      >
                        {t("viewer.terminal.copyAll")}
                      </button>
                      <button
                        type="button"
                        className="iwr-v-btn iwr-v-btn--sm"
                        data-testid="terminal-copy-done-btn"
                        onClick={closeSelectOverlay}
                      >
                        {t("viewer.terminal.doneSelect")}
                      </button>
                    </div>
                  </div>
                  <div className="iwr-term-select-view__body">
                    {selectCopySnapshot.length === 0 ? (
                      <div className="iwr-term-select-view__empty">
                        {t("viewer.terminal.copyEmpty")}
                      </div>
                    ) : (
                      <pre
                        ref={selectPreRef}
                        className="iwr-term-select-view__pre"
                        data-testid="terminal-selectable-output"
                      >
                        {selectCopySnapshot}
                      </pre>
                    )}
                  </div>
                </div>
              ) : null}

              <TerminalHostAuthCard
                dialog={effectiveHostAuthDialog}
                expanded={authCardExpanded}
                onToggleExpanded={handleToggleHostAuthExpanded}
                onAction={handleHostAuthAction}
              />
            </div>

            <TerminalQuickBar
              latches={latches}
              ariaLabel={t("viewer.terminal.quickKeys")}
              disabled={!activeTab || activeTab.status === "exited" || activeTab.status === "error"}
              copyDisabled={!activeTab}
              hasSelection={hasSelection || overlaySelectedText.length > 0}
              copied={copiedFeedback}
              showKeyboardToggle={isTouchMobile}
              keyboardDismissed={keyboardDismissed}
              onToggleLatch={(mod) => {
                setLatches((prev) =>
                  mod === "ctrl" ? { ...prev, ctrl: !prev.ctrl } : { ...prev, alt: !prev.alt },
                );
                if (activeTab && canAutoFocus) {
                  handlesRef.current.get(activeTab.tabId)?.focus();
                }
              }}
              onSendSequence={(seq) => {
                if (!activeTab) return;
                sendTerminalData(activeTab.tabId, seq);
                if (canAutoFocus) {
                  handlesRef.current.get(activeTab.tabId)?.focus();
                }
              }}
              onPasteClipboard={() => void handlePaste()}
              onCopyAction={() => void handleCopyAction()}
              onDismissKeyboard={dismissKeyboard}
              onShowKeyboard={showKeyboard}
            />
          </div>
        )}
      </aside>
    </>
  );
}
