import { FINGERPRINT_REGEX } from "./constants.js";

export function parseWsPort(s: string): number | null {
  if (s.length === 0 || s.length > 5 || !/^\d+$/.test(s)) return null;
  const p = Number(s);
  return Number.isInteger(p) && p >= 1 && p <= 65535 ? p : null;
}

export function parseStrictIpv4(s: string): string | null {
  const parts = s.split(".");
  if (parts.length !== 4) return null;
  const nums: number[] = [];
  for (const part of parts) {
    if (part.length === 0 || part.length > 3 || !/^\d+$/.test(part)) return null;
    if (part.length > 1 && part.startsWith("0")) return null;
    const n = Number(part);
    if (n < 0 || n > 255) return null;
    nums.push(n);
  }
  return `${nums[0]}.${nums[1]}.${nums[2]}.${nums[3]}`;
}

export function parseStrictIpv6(raw: string): string | null {
  if (!raw || raw.includes("%")) return null;
  const dblIdx = raw.indexOf("::");
  if (dblIdx !== -1 && raw.indexOf("::", dblIdx + 2) !== -1) return null;

  const parseGroups = (seg: string, allowTrailingV4: boolean): number[] | null => {
    if (seg === "") return [];
    const tokens = seg.split(":");
    const out: number[] = [];
    for (let i = 0; i < tokens.length; i++) {
      const tok = tokens[i];
      if (tok === undefined) return null;
      if (allowTrailingV4 && i === tokens.length - 1 && tok.includes(".")) {
        const v4 = parseStrictIpv4(tok);
        if (!v4) return null;
        const octs = v4.split(".").map(Number);
        out.push(((octs[0] ?? 0) << 8) | (octs[1] ?? 0), ((octs[2] ?? 0) << 8) | (octs[3] ?? 0));
      } else {
        if (tok.length === 0 || tok.length > 4 || !/^[0-9a-fA-F]+$/.test(tok)) return null;
        out.push(Number.parseInt(tok, 16));
      }
    }
    return out;
  };

  let groups: number[];
  if (dblIdx !== -1) {
    const left = parseGroups(raw.slice(0, dblIdx), false);
    const right = parseGroups(raw.slice(dblIdx + 2), true);
    if (!left || !right) return null;
    const missing = 8 - (left.length + right.length);
    if (missing < 1) return null;
    groups = [...left, ...new Array<number>(missing).fill(0), ...right];
  } else {
    const parsed = parseGroups(raw, true);
    if (!parsed || parsed.length !== 8) return null;
    groups = parsed;
  }

  let bestStart = -1;
  let bestLen = 0;
  let curStart = -1;
  let curLen = 0;
  for (let i = 0; i < 8; i++) {
    if (groups[i] === 0) {
      curStart = curStart === -1 ? i : curStart;
      curLen += 1;
      if (curLen >= 2 && curLen > bestLen) {
        bestStart = curStart;
        bestLen = curLen;
      }
    } else {
      curStart = -1;
      curLen = 0;
    }
  }
  if (bestStart === -1) return groups.map((g) => g.toString(16)).join(":");
  const head = groups.slice(0, bestStart).map((g) => g.toString(16)).join(":");
  const tail = groups.slice(bestStart + bestLen).map((g) => g.toString(16)).join(":");
  return `${head}::${tail}`;
}

export function isValidWsHostname(host: string, hasExplicitPort: boolean): boolean {
  if (host.length === 0 || host.length > 253) return false;
  const labels = host.split(".");
  for (const label of labels) {
    if (label.length === 0 || label.length > 63) return false;
    if (label.startsWith("-") || label.endsWith("-") || !/^[A-Za-z0-9-]+$/.test(label)) return false;
  }
  const last = labels[labels.length - 1];
  if (!last || /^\d+$/.test(last)) return false;
  return !(labels.length === 1 && !hasExplicitPort && host.toLowerCase() !== "localhost");
}

export function normalizeFp16(raw: string): string | null {
  const lower = raw.toLowerCase();
  return FINGERPRINT_REGEX.test(lower) ? lower : null;
}

export function hasWsScheme(raw: string): boolean {
  return /^wss?:\/\//i.test(raw.trim());
}

function normalizeWsAuthority(authority: string): string | null {
  if (!authority || /[%/?#@\\\s]/.test(authority)) return null;
  if (authority.startsWith("[")) {
    const close = authority.indexOf("]");
    if (close === -1) return null;
    const ipv6 = parseStrictIpv6(authority.slice(1, close));
    if (!ipv6) return null;
    const after = authority.slice(close + 1);
    if (after.length === 0) return `[${ipv6}]`;
    if (!after.startsWith(":")) return null;
    const port = parseWsPort(after.slice(1));
    return port === null ? null : `[${ipv6}]:${port}`;
  }
  if ((authority.match(/:/g) ?? []).length >= 2) return null;
  let hostPart = authority;
  let optPort: number | null = null;
  const colonIdx = authority.indexOf(":");
  if (colonIdx !== -1) {
    hostPart = authority.slice(0, colonIdx);
    optPort = parseWsPort(authority.slice(colonIdx + 1));
    if (optPort === null) return null;
  }
  if (!hostPart) return null;
  if (/^[0-9.]+$/.test(hostPart)) {
    const ipv4 = parseStrictIpv4(hostPart);
    return ipv4 ? (optPort !== null ? `${ipv4}:${optPort}` : ipv4) : null;
  }
  if (!isValidWsHostname(hostPart, optPort !== null)) return null;
  const normHost = hostPart.toLowerCase();
  return optPort !== null ? `${normHost}:${optPort}` : normHost;
}

function normalizeWsPath(rawPath: string): string | null {
  if (rawPath === "" || rawPath === "/") return "";
  if (!rawPath.startsWith("/")) return null;
  const trimmed = rawPath.slice(1).replace(/\/+$/, "");
  if (trimmed === "") return "";
  const segs = trimmed.split("/");
  for (const seg of segs) {
    if (!seg || seg === "." || seg === ".." || !/^[A-Za-z0-9._~-]+$/.test(seg)) return null;
  }
  return `/${segs.join("/")}`;
}

function normalizeWsQuery(rawQuery: string): string | null {
  if (rawQuery === "") return "";
  if (!/^[A-Za-z0-9._~%&=\-+]+$/.test(rawQuery)) return null;
  const out = new URLSearchParams();
  let count = 0;
  for (const [k, v] of new URLSearchParams(rawQuery).entries()) {
    if (!k) return null;
    if (k === "fp" || k === "fingerprint") {
      const fp = normalizeFp16(v);
      if (!fp) return null;
      out.append("fp", fp);
    } else {
      out.append(k, v);
    }
    count += 1;
  }
  return count > 0 ? out.toString() : null;
}

export function normalizeWsEndpoint(raw: string): string | null {
  if (typeof raw !== "string") return null;
  const s = raw.trim();
  if (s.length === 0 || s.length > 320 || /\s/.test(s) || /[#@\\]/.test(s)) return null;
  let scheme: "ws" | "wss";
  let rest: string;
  if (/^ws:\/\//i.test(s)) [scheme, rest] = ["ws", s.slice(5)];
  else if (/^wss:\/\//i.test(s)) [scheme, rest] = ["wss", s.slice(6)];
  else return null;
  const splitMatch = /[/?]/.exec(rest);
  const authority = splitMatch ? rest.slice(0, splitMatch.index) : rest;
  const tail = splitMatch ? rest.slice(splitMatch.index) : "";
  if (authority.toLowerCase().includes("%40")) return null;
  const normAuth = normalizeWsAuthority(authority);
  if (!normAuth) return null;
  const qIdx = tail.indexOf("?");
  const rawPath = qIdx === -1 ? tail : tail.slice(0, qIdx);
  const rawQuery = qIdx === -1 ? null : tail.slice(qIdx + 1);
  const normPath = normalizeWsPath(rawPath);
  if (normPath === null) return null;
  const normQuery = rawQuery === null ? "" : normalizeWsQuery(rawQuery);
  if (normQuery === null) return null;
  if (normQuery === "") return `${scheme}://${normAuth}${normPath}`;
  const effectivePath = normPath === "" ? "/" : normPath;
  return `${scheme}://${normAuth}${effectivePath}?${normQuery}`;
}

export function normalizeRelayBaseUrl(raw: string): string | null {
  const norm = normalizeWsEndpoint(raw);
  if (!norm) return null;
  const withoutQuery = (norm.split("?")[0] ?? norm).replace(/\/+$/, "");
  for (const suffix of ["/iwr-relay/connect", "/iwr-relay/host", "/iwr-relay/pair", "/iwr-direct"]) {
    if (withoutQuery.endsWith(suffix)) {
      const stripped = withoutQuery.slice(0, -suffix.length);
      return stripped.length > 0 ? stripped : null;
    }
  }
  return norm.includes("?") ? null : withoutQuery;
}

export function buildRelayConnectEndpoint(relayBase: string, fingerprint: string): string | null {
  const base = normalizeRelayBaseUrl(relayBase);
  const fp = typeof fingerprint === "string" ? normalizeFp16(fingerprint.trim()) : null;
  return base && fp ? `${base}/iwr-relay/connect?fp=${fp}` : null;
}

export function extractWsEndpointFingerprint(endpoint: string): string | null {
  const norm = normalizeWsEndpoint(endpoint);
  if (!norm) return null;
  const qIdx = norm.indexOf("?");
  if (qIdx === -1) return null;
  for (const [k, v] of new URLSearchParams(norm.slice(qIdx + 1)).entries()) {
    if (k === "fp" || k === "fingerprint") return normalizeFp16(v);
  }
  return null;
}

export function isRelayWsCandidate(endpoint: string): boolean {
  const norm = normalizeWsEndpoint(endpoint);
  if (!norm) return false;
  const withoutScheme = norm.replace(/^wss?:\/\/[^/?]+/, "");
  return withoutScheme.startsWith("/iwr-relay/") || extractWsEndpointFingerprint(norm) !== null;
}
