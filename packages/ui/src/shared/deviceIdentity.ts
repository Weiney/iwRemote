import { DEFAULT_DIRECT_PORT, normalizeHostAddr, type AddressBookEntry } from "@iwr/protocol";

export interface PeerIdentityTarget {
  readonly fingerprint?: string;
  readonly addr?: string;
  readonly altAddrs?: readonly string[];
  readonly addrs?: readonly string[];
  readonly fallbackName?: string;
}

export interface PeerDisplayResolution {
  readonly displayName: string;
  readonly matchedBook: AddressBookEntry | undefined;
}

function normalizeIdentityFingerprint(raw: string | undefined): string | undefined {
  const clean = raw?.trim().toLowerCase();
  return clean ? clean : undefined;
}

function normalizeIdentityAddr(raw: string | undefined): string | undefined {
  const trimmed = raw?.trim();
  if (!trimmed) return undefined;
  return normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT) ?? trimmed.toLowerCase();
}

function collectTargetAddrs(target: PeerIdentityTarget): Set<string> {
  const addrs = new Set<string>();
  const rawList = [target.addr, ...(target.altAddrs ?? []), ...(target.addrs ?? [])];
  for (const raw of rawList) {
    const norm = normalizeIdentityAddr(raw);
    if (norm) addrs.add(norm);
  }
  return addrs;
}

/**
 * Finds the Address Book entry matching a peer target.
 *
 * Priority:
 * 1. Exact normalized `fingerprint` match across all book entries first.
 * 2. Normalized address fallback (`addr` / `altAddrs` / `addrs`), skipping any
 *    entry whose non-empty `fingerprint` conflicts with the target's `fingerprint`.
 */
export function findMatchingBookEntry(
  book: readonly AddressBookEntry[],
  target: PeerIdentityTarget,
): AddressBookEntry | undefined {
  const targetFp = normalizeIdentityFingerprint(target.fingerprint);
  if (targetFp) {
    for (const entry of book) {
      if (normalizeIdentityFingerprint(entry.fingerprint) === targetFp) {
        return entry;
      }
    }
  }

  const targetAddrs = collectTargetAddrs(target);
  if (targetAddrs.size === 0) return undefined;

  for (const entry of book) {
    const entryFp = normalizeIdentityFingerprint(entry.fingerprint);
    if (targetFp && entryFp && targetFp !== entryFp) {
      continue;
    }
    const primary = normalizeIdentityAddr(entry.addr);
    if (primary && targetAddrs.has(primary)) {
      return entry;
    }
    for (const alt of entry.altAddrs ?? []) {
      const normAlt = normalizeIdentityAddr(alt);
      if (normAlt && targetAddrs.has(normAlt)) {
        return entry;
      }
    }
  }
  return undefined;
}

/**
 * Resolves the unified display name for a peer target, preferring the matched
 * Address Book `alias` before falling back to host/broadcast name or address.
 */
export function resolvePeerDisplayName(
  book: readonly AddressBookEntry[],
  target: PeerIdentityTarget,
): PeerDisplayResolution {
  const matchedBook = findMatchingBookEntry(book, target);
  const alias = matchedBook?.alias.trim();
  const displayName =
    alias || target.fallbackName?.trim() || target.addr?.trim() || target.addrs?.[0]?.trim() || "";
  return { displayName, matchedBook };
}
