import { useCallback, useEffect, useRef, useState } from "react";
import {
  DEFAULT_DIRECT_PORT,
  deriveWolBroadcastAddr,
  normalizeHostAddr,
  normalizeMacAddr,
  type AddressBookEntry,
  type LanPeer,
} from "@iwr/protocol";
import { emitBlinkyReaction } from "../shared/BrandMascot";
import { useAdapter } from "../shared/context";
import { useT } from "../shared/i18n";

function normalizePeerAddr(raw: string | undefined): string | undefined {
  const trimmed = raw?.trim();
  if (!trimmed) return undefined;
  return normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT) ?? trimmed.toLowerCase();
}

/**
 * Returns true when `entry` matches at least one currently advertised `lanPeers` record
 * (matching by fingerprint first, or by normalized endpoint when fingerprints do not conflict).
 */
export function isBookEntryOnlineOnLan(
  entry: AddressBookEntry,
  lanPeers: readonly LanPeer[],
): boolean {
  const entryFp = entry.fingerprint?.trim().toLowerCase() || undefined;
  if (entryFp) {
    for (const peer of lanPeers) {
      if (peer.fingerprint.trim().toLowerCase() === entryFp) {
        return true;
      }
    }
  }

  const entryAddrs = new Set<string>();
  const primary = normalizePeerAddr(entry.addr);
  if (primary) entryAddrs.add(primary);
  for (const alt of entry.altAddrs ?? []) {
    const normAlt = normalizePeerAddr(alt);
    if (normAlt) entryAddrs.add(normAlt);
  }
  if (entryAddrs.size === 0) return false;

  for (const peer of lanPeers) {
    const peerFp = peer.fingerprint.trim().toLowerCase();
    if (entryFp && peerFp && entryFp !== peerFp) {
      continue;
    }
    for (const addr of peer.addrs) {
      const norm = normalizePeerAddr(addr);
      if (norm && entryAddrs.has(norm)) {
        return true;
      }
    }
  }
  return false;
}

/**
 * Auto-learns `LanPeer.mac` into saved `AddressBookEntry` records whose `fingerprint` matches.
 * Idempotent: skips entries whose normalized `mac` already matches.
 */
export function useAutoLearnLanMacs(
  lanPeers: readonly LanPeer[],
  book: readonly AddressBookEntry[],
  reloadBook: () => Promise<void>,
): void {
  const adapter = useAdapter();
  const inflightKeyRef = useRef<string | null>(null);

  useEffect(() => {
    const macByFp = new Map<string, string>();
    for (const peer of lanPeers) {
      const fp = peer.fingerprint.trim().toLowerCase();
      const mac = normalizeMacAddr(peer.mac);
      if (fp && mac) {
        macByFp.set(fp, mac);
      }
    }
    if (macByFp.size === 0 || book.length === 0) return;

    const updates: AddressBookEntry[] = [];
    for (const entry of book) {
      const fp = entry.fingerprint?.trim().toLowerCase();
      if (!fp) continue;
      const learned = macByFp.get(fp);
      if (!learned || normalizeMacAddr(entry.mac) === learned) continue;
      updates.push({ ...entry, mac: learned });
    }
    if (updates.length === 0) return;

    const batchKey = updates.map((u) => `${u.id}:${u.mac ?? ""}`).join("|");
    if (inflightKeyRef.current === batchKey) return;
    inflightKeyRef.current = batchKey;

    let alive = true;
    void (async () => {
      try {
        for (const updated of updates) {
          await adapter.upsertAddressBook(updated);
        }
        if (alive) {
          await reloadBook();
        }
      } catch {
        // Ignore transient persistence errors; next peer tick retries cleanly
      } finally {
        if (inflightKeyRef.current === batchKey) {
          inflightKeyRef.current = null;
        }
      }
    })();

    return () => {
      alive = false;
    };
  }, [adapter, book, lanPeers, reloadBook]);
}

export function useWakeOnLan(onToast: (message: string) => void): {
  readonly canWake: boolean;
  readonly wakingId: string | null;
  readonly wakeDevice: (entry: AddressBookEntry) => Promise<void>;
} {
  const adapter = useAdapter();
  const t = useT();
  const [wakingId, setWakingId] = useState<string | null>(null);
  const busyRef = useRef<string | null>(null);

  const wakeDevice = useCallback(
    async (entry: AddressBookEntry) => {
      const validMac = normalizeMacAddr(entry.mac);
      if (!validMac || !adapter.wakeOnLan || busyRef.current !== null) return;
      busyRef.current = entry.id;
      setWakingId(entry.id);
      try {
        const broadcastAddr = deriveWolBroadcastAddr(entry.addr);
        const res = await adapter.wakeOnLan({
          mac: validMac,
          ...(broadcastAddr ? { broadcastAddr } : {}),
        });
        if (res.ok) {
          if (adapter.kind === "mobile") emitBlinkyReaction("happy", 850);
          onToast(t("app.devices.wakeSent"));
        } else {
          onToast(res.error ? `${t("app.devices.wakeFailed")}: ${res.error}` : t("app.devices.wakeFailed"));
        }
      } catch (err) {
        const msg = err instanceof Error && err.message ? err.message : undefined;
        onToast(msg ? `${t("app.devices.wakeFailed")}: ${msg}` : t("app.devices.wakeFailed"));
      } finally {
        busyRef.current = null;
        setWakingId(null);
      }
    },
    [adapter, onToast, t],
  );

  return {
    canWake: typeof adapter.wakeOnLan === "function",
    wakingId,
    wakeDevice,
  };
}
