import { coalesceDevices, deviceAddresses, findDevice, type DeviceIdentity, type AddressBookEntry, type LanPeer, type RecentEntry } from "@iwr/protocol";

export interface PeerIdentityTarget extends DeviceIdentity {
  readonly fallbackName?: string;
}

export interface PeerDisplayResolution {
  readonly displayName: string;
  readonly matchedBook: AddressBookEntry | undefined;
}

export function findMatchingBookEntry(book: readonly AddressBookEntry[], target: PeerIdentityTarget) {
  return findDevice(book, target);
}

export function deviceSections(peers: readonly LanPeer[], saved: readonly AddressBookEntry[], history: readonly RecentEntry[], all: boolean) {
  const book = coalesceDevices(saved);
  const recents = coalesceDevices(history);
  const lan: LanPeer[] = [];
  for (const peer of peers) {
    const existing = findDevice(lan, peer);
    if (existing) {
      existing.addrs = deviceAddresses(existing, peer);
      existing.mac ??= peer.mac;
    } else {
      lan.push({ ...peer });
    }
  }
  if (!all) return { lan, book, recents };
  for (const peer of lan) {
    const bookmark = findDevice(book, peer);
    if (bookmark) {
      peer.addrs = deviceAddresses(peer, bookmark);
      peer.mac ??= bookmark.mac;
    }
    const recent = findDevice(recents, peer);
    if (recent) {
      peer.addrs = deviceAddresses(peer, recent);
      peer.mac ??= recent.mac;
    }
  }
  const offline = book.filter((entry) => !findDevice(lan, entry));
  return {
    lan,
    book: offline,
    recents: recents.filter((entry) => !findDevice(lan, entry) && !findDevice(offline, entry)),
  };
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
