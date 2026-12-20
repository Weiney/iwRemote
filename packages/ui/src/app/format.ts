import { FINGERPRINT_REGEX, type ActiveHostSession } from "@iwr/protocol";

/** Only sessions in active connected state (or legacy rows omitting state) count as live remote control. */
export function isActiveConnectedSession(s: ActiveHostSession): boolean {
  return !s.state || s.state === "connected";
}

/** Formats a 16-hex fingerprint as `a1b2…0718`. */
export function shortFingerprint(fp?: string | null): string {
  if (!fp) return "";
  const clean = fp.trim().toLowerCase();
  if (clean.length <= 10) return clean;
  return `${clean.slice(0, 4)}…${clean.slice(-4)}`;
}

export function isValidFingerprint(fp: string): boolean {
  return FINGERPRINT_REGEX.test(fp.trim().toLowerCase());
}

export function isValidListenPort(port: number): boolean {
  return Number.isInteger(port) && port >= 1024 && port <= 65535;
}

/** ms → "hh:mm:ss" */
export function formatDuration(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(Math.floor(total / 3600))}:${pad(Math.floor((total % 3600) / 60))}:${pad(total % 60)}`;
}

/**
 * Strips an ephemeral TCP source port from `IPv4:port` / `[IPv6]:port` / `host:port`
 * while preserving bare IPv6 addresses and fallback peer IDs.
 */
export function formatPeerHost(raw?: string | null, fallback = ""): string {
  const trimmed = raw?.trim();
  if (!trimmed) return fallback;
  const bracketMatch = /^\[([^\]]+)\](?::\d+)?$/.exec(trimmed);
  if (bracketMatch?.[1]) return bracketMatch[1];
  const firstColon = trimmed.indexOf(":");
  const lastColon = trimmed.lastIndexOf(":");
  if (firstColon > 0 && firstColon === lastColon && /^\d+$/.test(trimmed.slice(lastColon + 1))) {
    return trimmed.slice(0, lastColon);
  }
  return trimmed;
}

/** i18n key for a failed direct connect attempt. */
export function connectErrorKey(e: unknown): string {
  const code =
    typeof e === "object" && e !== null && "code" in e && typeof (e as { code: unknown }).code === "string"
      ? (e as { code: string }).code
      : e instanceof Error
        ? e.message
        : null;
  switch (code) {
    case "unreachable":
    case "fingerprint_mismatch":
    case "reciprocal_control":
    case "self_connection":
    case "timeout":
      return `app.err.${code}`;
    case "invalid_addr":
      return "app.err.invalidAddr";
    default:
      return "app.err.unknown";
  }
}
