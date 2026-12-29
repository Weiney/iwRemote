import { normalizeHostAddr } from "./links.js";
import type { AddressBookEntry, RecentEntry } from "./platform.js";

export interface DeviceIdentity {
  readonly fingerprint?: string;
  readonly addr?: string;
  readonly altAddrs?: readonly string[];
  readonly addrs?: readonly string[];
}

export function deviceAddresses(...devices: DeviceIdentity[]): string[] {
  const result = new Set<string>();
  for (const device of devices) {
    for (const raw of [device.addr, ...(device.altAddrs ?? []), ...(device.addrs ?? [])]) {
      const addr = raw && normalizeHostAddr(raw);
      if (addr) result.add(addr);
    }
  }
  return [...result];
}

const fingerprint = (device: DeviceIdentity) => device.fingerprint?.trim().toLowerCase();

export function findDevice<T extends DeviceIdentity>(rows: readonly T[], target: DeviceIdentity): T | undefined {
  const fp = fingerprint(target);
  if (fp) {
    const exact = rows.find((row) => fingerprint(row) === fp);
    if (exact) return exact;
  }
  if (!rows.length) return undefined;
  const addresses = new Set(deviceAddresses(target));
  return rows.find((row) => (!fp || !fingerprint(row)) && deviceAddresses(row).some((a) => addresses.has(a)));
}

type SavedRow = RecentEntry | AddressBookEntry;

/** First row owns primary address and user metadata. Grow one identity at a time
 * so an unpinned legacy row cannot join two distinct fingerprints. */
export function coalesceDevices<T extends SavedRow>(rows: readonly T[]): T[] {
  const pending = [...rows];
  const result: T[] = [];
  while (pending.length) {
    const first = pending.shift()!;
    let row = first;
    for (let match; (match = findDevice(pending, row));) {
      pending.splice(pending.indexOf(match), 1);
      const altAddrs = deviceAddresses(row, match).slice(1);
      const mergedFp = row.fingerprint || match.fingerprint;
      const mergedMac = row.mac || match.mac;
      const mergedPlatform = row.platform ?? match.platform;
      const next: SavedRow = { ...row };
      if (altAddrs.length) next.altAddrs = altAddrs;
      else delete next.altAddrs;
      if (mergedFp) next.fingerprint = mergedFp;
      else delete next.fingerprint;
      if (mergedMac) next.mac = mergedMac;
      else delete next.mac;
      if (mergedPlatform !== undefined) next.platform = mergedPlatform;
      if ("alias" in next && "alias" in match) {
        next.alias = next.alias || match.alias;
        const mergedNote = next.note ?? match.note;
        if (mergedNote !== undefined) next.note = mergedNote;
        else delete next.note;
      }
      row = next as T;
    }
    result.push(row);
  }
  return result;
}
