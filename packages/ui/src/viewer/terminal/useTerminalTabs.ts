import { useCallback, useEffect, useRef, useState } from "react";
import { randomId, type IControllerPeer } from "@iwr/protocol";
import type { TFunction } from "../../shared/i18n";
import { normalizeImeSpaces } from "../softKeyboardIme";
import { applyTerminalLatches, type TerminalModifierLatches } from "./quickKeys";
import { stripAnsiForFallback } from "./TerminalFallbackView";
import type { TerminalViewportHandle } from "./TerminalViewport";

export const MAX_TERMINAL_TABS = 4;
const MAX_STORED_CHUNKS = 256;

export interface TerminalTabState {
  readonly tabId: string;
  readonly index: number;
  readonly ptyId: string;
  readonly shell: string | null;
  readonly status: "opening" | "ready" | "exited" | "error";
  readonly exitCode: number | null;
  readonly cols: number;
  readonly rows: number;
}

export interface TabBufferRecord {
  chunks: Uint8Array[];
  fallbackText: string;
  decoder: TextDecoder;
}

export interface UseTerminalTabsOptions {
  readonly open: boolean;
  readonly permitted: boolean;
  readonly peer: IControllerPeer | null;
  readonly standalone: boolean;
  readonly isMobile: boolean;
  readonly t: TFunction;
  readonly onClose: () => void;
  readonly shouldAutoFocus?: () => boolean;
}

export function useTerminalTabs(opts: UseTerminalTabsOptions) {
  const { open, permitted, peer, standalone, isMobile, t, onClose } = opts;
  const shouldAutoFocusRef = useRef(opts.shouldAutoFocus);
  shouldAutoFocusRef.current = opts.shouldAutoFocus;
  const [tabs, setTabs] = useState<TerminalTabState[]>([]);
  const [activeTabId, setActiveTabId] = useState<string | null>(null);
  const [latches, setLatches] = useState<TerminalModifierLatches>({ ctrl: false, alt: false });

  const tabSeqRef = useRef(0);
  const tabsRef = useRef<TerminalTabState[]>(tabs);
  tabsRef.current = tabs;
  const peerRef = useRef<IControllerPeer | null>(peer);
  peerRef.current = peer;
  const activeTabIdRef = useRef<string | null>(activeTabId);
  const latchesRef = useRef<TerminalModifierLatches>(latches);
  latchesRef.current = latches;
  const handlesRef = useRef<Map<string, TerminalViewportHandle>>(new Map());
  const buffersRef = useRef<Map<string, TabBufferRecord>>(new Map());
  const encRef = useRef<TextEncoder>(new TextEncoder());
  const closingDrawerRef = useRef(false);
  const prevPeerRef = useRef<IControllerPeer | null>(peer);
  const mountedRef = useRef(true);
  const unmountCleanupTokenRef = useRef(0);

  const commitTabs = useCallback(
    (updater: TerminalTabState[] | ((prev: TerminalTabState[]) => TerminalTabState[])) => {
      const next = typeof updater === "function" ? updater(tabsRef.current) : updater;
      tabsRef.current = next;
      setTabs(next);
    },
    [],
  );

  const selectTab = useCallback((id: string | null) => {
    activeTabIdRef.current = id;
    setActiveTabId(id);
  }, []);

  const ensureBuffer = useCallback((tabId: string): TabBufferRecord => {
    let rec = buffersRef.current.get(tabId);
    if (!rec) {
      rec = { chunks: [], fallbackText: "", decoder: new TextDecoder("utf-8", { fatal: false }) };
      buffersRef.current.set(tabId, rec);
    }
    return rec;
  }, []);

  const appendToTab = useCallback(
    (tabId: string, payload: Uint8Array | string) => {
      const rec = ensureBuffer(tabId);
      const bytes = typeof payload === "string" ? encRef.current.encode(payload) : payload.slice();
      rec.chunks.push(bytes);
      if (rec.chunks.length > MAX_STORED_CHUNKS) rec.chunks.shift();
      const decoded =
        typeof payload === "string" ? payload : rec.decoder.decode(bytes, { stream: true });
      const clean = stripAnsiForFallback(decoded);
      if (clean.includes("\u000c")) {
        const parts = clean.split("\u000c");
        rec.fallbackText = parts[parts.length - 1] ?? "";
      } else {
        rec.fallbackText = (rec.fallbackText + clean).slice(-65_536);
      }
      handlesRef.current.get(tabId)?.write(payload);
    },
    [ensureBuffer],
  );

  const launchPtyForTab = useCallback(
    (tabId: string, ptyId: string, cols: number, rows: number) => {
      if (!peer || !permitted) return;
      peer.openTerminal({ id: ptyId, cols, rows }).then(
        (res) => {
          if (!mountedRef.current || peerRef.current !== peer) return;
          commitTabs((prev) =>
            prev.map((item) =>
              item.tabId === tabId && item.ptyId === ptyId
                ? { ...item, ptyId: res.id, shell: res.shell || item.shell, status: "ready" }
                : item,
            ),
          );
          const curDims = handlesRef.current.get(tabId)?.getDimensions();
          if (curDims && (curDims.cols !== cols || curDims.rows !== rows)) {
            peer.resizeTerminal(res.id, curDims.cols, curDims.rows);
          }
        },
        (err: unknown) => {
          if (!mountedRef.current || peerRef.current !== peer) return;
          const msg = err instanceof Error ? err.message : String(err);
          appendToTab(
            tabId,
            `\r\n\x1b[31m[${t("viewer.terminal.openFailed", { error: msg })}]\x1b[0m\r\n`,
          );
          commitTabs((prev) =>
            prev.map((item) =>
              item.tabId === tabId && item.ptyId === ptyId ? { ...item, status: "error" } : item,
            ),
          );
        },
      );
    },
    [appendToTab, commitTabs, peer, permitted, t],
  );

  const openNewTab = useCallback(() => {
    if (!peer || !permitted || tabsRef.current.length >= MAX_TERMINAL_TABS) return;
    const index = ++tabSeqRef.current;
    const tabId = `tab-${index}`;
    const ptyId = `pty-${randomId(6)}`;
    const cols = isMobile ? 64 : 80;
    const rows = 24;
    ensureBuffer(tabId);
    commitTabs((prev) => [
      ...prev,
      { tabId, index, ptyId, shell: null, status: "opening", exitCode: null, cols, rows },
    ]);
    selectTab(tabId);
    launchPtyForTab(tabId, ptyId, cols, rows);
  }, [commitTabs, ensureBuffer, isMobile, launchPtyForTab, peer, permitted, selectTab]);

  useEffect(() => {
    mountedRef.current = true;
    const token = ++unmountCleanupTokenRef.current;
    return () => {
      mountedRef.current = false;
      const tabsToClose = tabsRef.current.filter(
        (tab) => tab.status === "opening" || tab.status === "ready",
      );
      queueMicrotask(() => {
        if (unmountCleanupTokenRef.current !== token) return;
        const activePeer = peerRef.current;
        if (activePeer && activePeer.state === "connected") {
          for (const tab of tabsToClose) {
            activePeer.closeTerminal(tab.ptyId);
          }
        }
        handlesRef.current.clear();
        buffersRef.current.clear();
      });
    };
  }, []);

  useEffect(() => {
    if (prevPeerRef.current === peer) return;
    prevPeerRef.current = peer;
    commitTabs([]);
    selectTab(null);
    setLatches({ ctrl: false, alt: false });
    tabSeqRef.current = 0;
    handlesRef.current.clear();
    buffersRef.current.clear();
    closingDrawerRef.current = false;
  }, [commitTabs, peer, selectTab]);

  useEffect(() => {
    if (!peer) return;
    const offData = peer.on("terminal-data", (ptyId, bytes) => {
      const target = tabsRef.current.find((item) => item.ptyId === ptyId);
      if (target) appendToTab(target.tabId, bytes);
    });
    const offExit = peer.on("terminal-exit", (ptyId, exitCode, reason) => {
      const target = tabsRef.current.find((item) => item.ptyId === ptyId);
      if (!target) return;
      const codeText = exitCode !== null ? String(exitCode) : reason || "0";
      appendToTab(
        target.tabId,
        `\r\n\x1b[90m[${t("viewer.terminal.exited", { code: codeText })}]\x1b[0m\r\n`,
      );
      commitTabs((prev) =>
        prev.map((item) =>
          item.tabId === target.tabId ? { ...item, status: "exited", exitCode } : item,
        ),
      );
    });
    return () => {
      offData();
      offExit();
    };
  }, [appendToTab, commitTabs, peer, t]);

  useEffect(() => {
    if (!open) {
      closingDrawerRef.current = false;
      return;
    }
    if (
      permitted &&
      peer &&
      tabs.length === 0 &&
      tabsRef.current.length === 0 &&
      !closingDrawerRef.current
    ) {
      openNewTab();
    }
  }, [open, openNewTab, peer, permitted, tabs.length]);

  const sendToTab = useCallback(
    (tabId: string, rawData: string) => {
      if (!peer || !permitted) return;
      const tab = tabsRef.current.find((item) => item.tabId === tabId);
      if (!tab || tab.status === "exited" || tab.status === "error") return;
      const normalized = normalizeImeSpaces(rawData);
      const { out, consumed } = applyTerminalLatches(normalized, latchesRef.current);
      if (consumed) setLatches({ ctrl: false, alt: false });
      if (out) peer.writeTerminal(tab.ptyId, out);
    },
    [peer, permitted],
  );

  const activeTab = tabs.find((item) => item.tabId === activeTabId) ?? tabs[0] ?? null;

  const closeTab = (tab: TerminalTabState) => {
    if (!tabsRef.current.some((item) => item.tabId === tab.tabId)) return;
    if (peer && (tab.status === "opening" || tab.status === "ready")) peer.closeTerminal(tab.ptyId);
    handlesRef.current.delete(tab.tabId);
    buffersRef.current.delete(tab.tabId);
    const remaining = tabsRef.current.filter((item) => item.tabId !== tab.tabId);
    if (remaining.length === 0) {
      commitTabs([]);
      selectTab(null);
      if (!standalone) {
        closingDrawerRef.current = true;
        onClose();
      }
      return;
    }
    commitTabs(remaining);
    const nextTab = remaining[remaining.length - 1];
    if ((activeTabIdRef.current === tab.tabId || activeTab?.tabId === tab.tabId) && nextTab) {
      selectTab(nextTab.tabId);
    }
  };

  const reconnectActive = () => {
    if (!activeTab || !peer || !permitted) return;
    if (activeTab.status === "opening" || activeTab.status === "ready") {
      peer.closeTerminal(activeTab.ptyId);
    }
    const freshPtyId = `pty-${randomId(6)}`;
    const dims = handlesRef.current.get(activeTab.tabId)?.getDimensions() ?? {
      cols: activeTab.cols,
      rows: activeTab.rows,
    };
    commitTabs((prev) =>
      prev.map((item) =>
        item.tabId === activeTab.tabId
          ? { ...item, ptyId: freshPtyId, status: "opening", exitCode: null }
          : item,
      ),
    );
    launchPtyForTab(activeTab.tabId, freshPtyId, dims.cols, dims.rows);
    if (shouldAutoFocusRef.current?.() ?? true) {
      handlesRef.current.get(activeTab.tabId)?.focus();
    }
  };

  const clearActive = () => {
    if (!activeTab) return;
    const rec = buffersRef.current.get(activeTab.tabId);
    if (rec) {
      rec.chunks = [];
      rec.fallbackText = "";
    }
    handlesRef.current.get(activeTab.tabId)?.clear();
    if (shouldAutoFocusRef.current?.() ?? true) {
      handlesRef.current.get(activeTab.tabId)?.focus();
    }
  };

  const updateTabGrid = (tab: TerminalTabState, cols: number, rows: number) => {
    commitTabs((prev) =>
      prev.map((item) =>
        item.tabId === tab.tabId && (item.cols !== cols || item.rows !== rows)
          ? { ...item, cols, rows }
          : item,
      ),
    );
    if (peer && tab.status === "ready") peer.resizeTerminal(tab.ptyId, cols, rows);
  };

  return {
    tabs,
    activeTab,
    activeTabIdRef,
    latches,
    setLatches,
    setActiveTabId: selectTab,
    handlesRef,
    ensureBuffer,
    openNewTab,
    closeTab,
    reconnectActive,
    clearActive,
    sendToTab,
    updateTabGrid,
  };
}
