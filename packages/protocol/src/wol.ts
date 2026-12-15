/**
 * Wake-on-LAN MAC normalization, Magic Packet construction, and IPv4 directed broadcast helpers.
 * Mirrors `crates/iwr-lan/src/wol.rs`.
 */

export const MAGIC_PACKET_BYTES = 102;
export const DEFAULT_WOL_PORT = 9;
export const FALLBACK_WOL_PORT = 7;

const HEX_PAIR_RE = /^[0-9a-fA-F]{2}$/;
const COMPACT_MAC_RE = /^[0-9a-fA-F]{12}$/;

export function parseMacBytes(raw: unknown): Uint8Array | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  const bytes = new Uint8Array(6);

  if (trimmed.length === 17) {
    const sep = trimmed[2];
    if (sep !== ":" && sep !== "-") return null;
    const parts = trimmed.split(sep);
    if (parts.length !== 6) return null;
    for (let i = 0; i < 6; i++) {
      const part = parts[i];
      if (!part || !HEX_PAIR_RE.test(part)) return null;
      bytes[i] = parseInt(part, 16);
    }
  } else if (trimmed.length === 12) {
    if (!COMPACT_MAC_RE.test(trimmed)) return null;
    for (let i = 0; i < 6; i++) {
      bytes[i] = parseInt(trimmed.slice(i * 2, i * 2 + 2), 16);
    }
  } else {
    return null;
  }

  let allZero = true;
  let allOnes = true;
  for (let i = 0; i < 6; i++) {
    if (bytes[i] !== 0x00) allZero = false;
    if (bytes[i] !== 0xff) allOnes = false;
  }
  if (allZero || allOnes) return null;
  return bytes;
}

export function formatMacBytes(bytes: Uint8Array): string | undefined {
  if (bytes.length !== 6) return undefined;
  let allZero = true;
  let allOnes = true;
  const hexParts: string[] = [];
  for (let i = 0; i < 6; i++) {
    const b = bytes[i] ?? 0;
    if (b !== 0x00) allZero = false;
    if (b !== 0xff) allOnes = false;
    hexParts.push(b.toString(16).toUpperCase().padStart(2, "0"));
  }
  if (allZero || allOnes) return undefined;
  return hexParts.join(":");
}

export function normalizeMacAddr(raw: unknown): string | undefined {
  const bytes = parseMacBytes(raw);
  return bytes ? formatMacBytes(bytes) : undefined;
}

export function isValidMacAddr(raw: unknown): raw is string {
  return normalizeMacAddr(raw) !== undefined;
}

export function buildMagicPacket(macBytes: Uint8Array): Uint8Array {
  const packet = new Uint8Array(MAGIC_PACKET_BYTES);
  packet.fill(0xff, 0, 6);
  for (let copy = 0; copy < 16; copy++) {
    packet.set(macBytes.subarray(0, 6), 6 + copy * 6);
  }
  return packet;
}

export function deriveWolBroadcastAddr(rawAddr: string | undefined): string | undefined {
  if (typeof rawAddr !== "string") return undefined;
  const trimmed = rawAddr.trim();
  if (!trimmed || trimmed.startsWith("[")) return undefined;

  let host = trimmed;
  const firstColon = trimmed.indexOf(":");
  const lastColon = trimmed.lastIndexOf(":");
  if (firstColon > 0 && firstColon === lastColon) {
    const portPart = trimmed.slice(lastColon + 1);
    if (!/^\d{1,5}$/.test(portPart)) return undefined;
    host = trimmed.slice(0, lastColon);
  }

  const parts = host.split(".");
  if (parts.length !== 4) return undefined;
  const octets: number[] = [];
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part) || (part.length > 1 && part.startsWith("0"))) return undefined;
    const n = Number(part);
    if (n < 0 || n > 255) return undefined;
    octets.push(n);
  }

  const [b0 = 0, b1 = 0, b2 = 0, b3 = 0] = octets;
  if (b0 === 0 && b1 === 0 && b2 === 0 && b3 === 0) return undefined;
  if (b0 >= 224 && b0 <= 239) return undefined;
  if (b0 === 127 || (b0 === 255 && b1 === 255 && b2 === 255 && b3 === 255) || b3 === 255) {
    return `${b0}.${b1}.${b2}.${b3}`;
  }
  const isRfc1918 =
    (b0 === 192 && b1 === 168) || b0 === 10 || (b0 === 172 && b1 >= 16 && b1 <= 31);
  if (isRfc1918) {
    return `${b0}.${b1}.${b2}.255`;
  }
  return `${b0}.${b1}.${b2}.${b3}`;
}
