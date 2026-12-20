import { useCallback, useState } from "react";
import {
  DEFAULT_DIRECT_PORT,
  isDesktopScreenMode,
  normalizeFingerprint,
  normalizeHostAddr,
  normalizeMacAddr,
  randomId,
  type ActiveHostSession,
  type AddressBookEntry,
  type LanPeer,
  type Platform,
  type RecentEntry,
  type SessionMode,
  type ViewerParams,
  type VirtualDisplayPreset,
} from "@iwr/protocol";
import { useAdapter } from "../shared/context";
import { findMatchingBookEntry } from "../shared/deviceIdentity";
import { primeRemoteAudioContext } from "../viewer/useRemoteAudio";
import { connectErrorKey } from "./format";
import {
  checkLoopGuardBlock,
  getInboundDesktopControllerFingerprints,
  loopGuardErrorKey,
} from "./loopGuard";
import {
  MAX_MOBILE_POOLED_SESSIONS,
  useMobileSessions,
  type MobileSessionContextValue,
} from "./mobileSessionTypes";

export interface ConnectRequest {
  sessionId?: string;
  addr: string;
  altAddrs?: string[];
  relay?: string;
  expectedFingerprint?: string;
  mac?: string;
  targetName?: string;
  targetPlatform?: Platform;
  mode: SessionMode;
  password?: string;
  /** true: save the password for this host; false: forget it; undefined: leave saved password untouched. */
  remember?: boolean | undefined;
  virtualDisplay?: VirtualDisplayPreset;
  privacy?: boolean;
  forceNew?: boolean;
  skipCapacityCheck?: boolean;
}

export async function runMobileGatedConnect(
  mobilePool: MobileSessionContextValue,
  isMobile: boolean,
  task: (skipCapacityCheck: boolean) => Promise<boolean>,
): Promise<boolean> {
  if (isMobile && mobilePool.enabled && mobilePool.sessions.length >= MAX_MOBILE_POOLED_SESSIONS) {
    return mobilePool.ensureCapacityBeforeConnect(() => task(true));
  }
  return task(false);
}

/** Validates direct host addr → opens viewer → persists password & recent entry. */
export function useConnect() {
  const adapter = useAdapter();
  const mobilePool = useMobileSessions();
  const [busy, setBusy] = useState(false);
  const [errorKey, setErrorKey] = useState<string | null>(null);

  const connect = useCallback(
    async ({
      sessionId: reqSessionId,
      addr,
      altAddrs,
      relay,
      expectedFingerprint,
      mac: reqMac,
      targetName,
      targetPlatform,
      mode,
      password,
      remember,
      virtualDisplay,
      privacy,
      forceNew,
      skipCapacityCheck,
    }: ConnectRequest): Promise<boolean> => {
      primeRemoteAudioContext();
      const providedSessionId = reqSessionId?.trim() || undefined;
      const resolvedSessionId = providedSessionId || randomId(16);
      const normalized = normalizeHostAddr(addr, DEFAULT_DIRECT_PORT);
      if (!normalized) {
        if (providedSessionId) {
          void adapter.clearLocalAuthSession?.(resolvedSessionId)?.catch(() => {});
        }
        setErrorKey("app.err.invalidAddr");
        return false;
      }

      const cleanAlts: string[] = [];
      if (altAddrs) {
        for (const rawAlt of altAddrs) {
          const normAlt = normalizeHostAddr(rawAlt, DEFAULT_DIRECT_PORT);
          if (normAlt && normAlt !== normalized && !cleanAlts.includes(normAlt)) {
            cleanAlts.push(normAlt);
          }
        }
      }

      const cleanRelay = relay ? normalizeHostAddr(relay, DEFAULT_DIRECT_PORT) ?? undefined : undefined;
      const fp = expectedFingerprint?.trim().toLowerCase() || undefined;
      const runActualConnect = async (): Promise<boolean> => {
        setBusy(true);
        setErrorKey(null);
        try {
          const [bookEntries, existingRecents, lanPeers] = await Promise.all([
            adapter.listAddressBook().catch(() => [] as AddressBookEntry[]),
            adapter.listRecents().catch(() => [] as RecentEntry[]),
            adapter.listLanPeers ? adapter.listLanPeers().catch(() => [] as LanPeer[]) : Promise.resolve([] as LanPeer[]),
          ]);
          const matchedLanPeer =
            (fp ? lanPeers.find((p) => p.fingerprint.trim().toLowerCase() === fp) : undefined) ??
            lanPeers.find((p) => {
              const pFp = p.fingerprint.trim().toLowerCase();
              if (fp && pFp && pFp !== fp) return false;
              return p.addrs.some((a) => (normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a) === normalized);
            });
          const existingRecent =
            (fp ? existingRecents.find((r) => r.fingerprint?.trim().toLowerCase() === fp) : undefined) ??
            existingRecents.find((r) => {
              const rFp = r.fingerprint?.trim().toLowerCase();
              if (fp && rFp && rFp !== fp) return false;
              return (normalizeHostAddr(r.addr, DEFAULT_DIRECT_PORT) ?? r.addr) === normalized;
            });
          const matchedBook = findMatchingBookEntry(bookEntries, {
            fingerprint: fp,
            addr: normalized,
            altAddrs: cleanAlts,
          });
          const resolvedTargetFp =
            normalizeFingerprint(fp) ??
            normalizeFingerprint(matchedLanPeer?.fingerprint) ??
            normalizeFingerprint(matchedBook?.fingerprint) ??
            normalizeFingerprint(existingRecent?.fingerprint);
          if (isDesktopScreenMode(mode) && resolvedTargetFp) {
            const [listenStatus, hostSessions] = await Promise.all([
              adapter.getHostListenStatus ? adapter.getHostListenStatus().catch(() => null) : Promise.resolve(null),
              adapter.host ? adapter.host.listSessions().catch(() => [] as ActiveHostSession[]) : Promise.resolve([] as ActiveHostSession[]),
            ]);
            const localHostFp =
              normalizeFingerprint(listenStatus?.fingerprint) ??
              normalizeFingerprint(adapter.getClientIdentity().hostFingerprint);
            const inboundControllers = getInboundDesktopControllerFingerprints(hostSessions);
            const blockReason = checkLoopGuardBlock({
              targetFingerprint: resolvedTargetFp,
              mode,
              localHostFingerprint: localHostFp,
              inboundDesktopControllers: inboundControllers,
            });
            if (blockReason) {
              if (providedSessionId) {
                void adapter.clearLocalAuthSession?.(resolvedSessionId)?.catch(() => {});
              }
              setErrorKey(loopGuardErrorKey(blockReason));
              return false;
            }
          }
          const resolvedTargetName = matchedBook?.alias.trim() || targetName || existingRecent?.name;
          const resolvedTargetPlatform = targetPlatform ?? matchedBook?.platform ?? existingRecent?.platform;
          const viewerParams: ViewerParams = {
            sessionId: resolvedSessionId,
            addr: normalized,
            ...(cleanAlts.length > 0 ? { altAddrs: cleanAlts } : {}),
            ...(cleanRelay ? { relay: cleanRelay } : {}),
            ...(fp ? { expectedFingerprint: fp } : {}),
            ...(resolvedTargetName ? { targetName: resolvedTargetName } : {}),
            ...(resolvedTargetPlatform ? { targetPlatform: resolvedTargetPlatform } : {}),
            mode,
            ...(password ? { password } : {}),
            ...(remember === true && password ? { rememberPassword: true } : {}),
            ...(virtualDisplay !== undefined ? { virtualDisplay } : {}),
            ...(privacy !== undefined ? { privacy } : {}),
          };
          await adapter.openViewer(viewerParams);
          // Password persistence for `remember === true` is deferred to Viewer post-auth
          // (`useViewerSession`) so unverified/mistyped passwords are never stored.
          // Explicit `remember === false` clears previously stored credentials immediately.
          if (remember === false) {
            const keysToClear = new Set<string>([normalized, ...cleanAlts]);
            if (fp) keysToClear.add(fp);
            for (const r of existingRecents) {
              const normR = normalizeHostAddr(r.addr, DEFAULT_DIRECT_PORT) ?? r.addr;
              if (normR === normalized || (fp && r.fingerprint?.toLowerCase() === fp)) {
                keysToClear.add(normR);
                if (r.fingerprint) keysToClear.add(r.fingerprint.toLowerCase());
                for (const a of r.altAddrs ?? []) {
                  keysToClear.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
                }
              }
            }
            for (const p of lanPeers) {
              const matchesAddr = p.addrs.some(
                (a) => (normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a) === normalized,
              );
              if (matchesAddr || (fp && p.fingerprint.toLowerCase() === fp)) {
                if (p.fingerprint) keysToClear.add(p.fingerprint.toLowerCase());
                for (const a of p.addrs) {
                  keysToClear.add(normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
                }
              }
            }
            for (const b of bookEntries) {
              const bNorm = normalizeHostAddr(b.addr, DEFAULT_DIRECT_PORT) ?? b.addr;
              const bAlts = (b.altAddrs ?? []).map((a) => normalizeHostAddr(a, DEFAULT_DIRECT_PORT) ?? a);
              const bFp = b.fingerprint?.toLowerCase();
              if (
                keysToClear.has(bNorm) ||
                bAlts.some((a) => keysToClear.has(a)) ||
                (bFp && keysToClear.has(bFp))
              ) {
                keysToClear.add(bNorm);
                for (const a of bAlts) keysToClear.add(a);
                if (bFp) keysToClear.add(bFp);
              }
            }
            for (const key of keysToClear) {
              await adapter.setSavedPassword(key, null);
            }
          }
          const mergedAlts = cleanAlts.length > 0 ? cleanAlts : existingRecent?.altAddrs;
          const mergedFp = fp ?? matchedLanPeer?.fingerprint.toLowerCase() ?? existingRecent?.fingerprint;
          const resolvedMac =
            normalizeMacAddr(reqMac) ??
            normalizeMacAddr(matchedLanPeer?.mac) ??
            normalizeMacAddr(matchedBook?.mac) ??
            normalizeMacAddr(existingRecent?.mac);
          if (matchedBook && resolvedMac && normalizeMacAddr(matchedBook.mac) !== resolvedMac) {
            await adapter
              .upsertAddressBook({
                ...matchedBook,
                ...(mergedFp && !matchedBook.fingerprint ? { fingerprint: mergedFp } : {}),
                mac: resolvedMac,
              })
              .catch(() => {});
          }
          await adapter.addRecent({
            addr: normalized,
            ...(mergedAlts && mergedAlts.length > 0 ? { altAddrs: mergedAlts } : {}),
            ...(mergedFp ? { fingerprint: mergedFp } : {}),
            ...(resolvedMac ? { mac: resolvedMac } : {}),
            name: resolvedTargetName || normalized,
            platform: resolvedTargetPlatform ?? "windows",
            lastConnected: Date.now(),
          });
          return true;
        } catch (e) {
          if (providedSessionId) {
            void adapter.clearLocalAuthSession?.(resolvedSessionId)?.catch(() => {});
          }
          setErrorKey(connectErrorKey(e));
          return false;
        } finally {
          setBusy(false);
        }
      };

      if (mobilePool.enabled) {
        const existing = mobilePool.findMatchingSession({
          addr: normalized,
          altAddrs: cleanAlts,
          expectedFingerprint: fp,
          mode,
        });
        if (existing && !forceNew) {
          if (providedSessionId) {
            void adapter.clearLocalAuthSession?.(providedSessionId)?.catch(() => {});
          }
          setErrorKey(null);
          mobilePool.activateSession(existing.sessionId);
          return true;
        }
        if (!skipCapacityCheck && mobilePool.sessions.length >= MAX_MOBILE_POOLED_SESSIONS) {
          const accepted = await mobilePool.ensureCapacityBeforeConnect(runActualConnect);
          if (!accepted && providedSessionId) {
            void adapter.clearLocalAuthSession?.(providedSessionId)?.catch(() => {});
          }
          return accepted;
        }
      }
      return runActualConnect();
    },
    [adapter, mobilePool],
  );

  return { connect, busy, errorKey, clearError: () => setErrorKey(null) };
}
