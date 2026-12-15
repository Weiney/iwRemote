/**
 * Serverless Direct P2P link parser, normalizer, and builder (`iwr://` & web origin routes).
 * Mirrors `crates/iwr-protocol/src/links.rs` 100% across IPv4, IPv6, hostnames,
 * deep links, web hash routes, and Chinese/English invite text snippets.
 */
import { DEFAULT_DIRECT_PORT } from "./constants.js";
import type { SessionMode } from "./core-api.js";
import {
  extractWsEndpointFingerprint,
  hasWsScheme,
  isValidWsHostname,
  normalizeFp16,
  normalizeWsEndpoint,
  parseStrictIpv4,
  parseStrictIpv6,
  parseWsPort,
} from "./ws-url.js";

export type VirtualDisplayPreset = "auto" | "phone" | "tablet" | "desktop" | "custom";

export interface ConnectLinkData {
  addr: string;
  altAddrs?: string[];
  relay?: string;
  fingerprint?: string;
  password?: string;
  mode?: SessionMode;
  virtualDisplay?: VirtualDisplayPreset;
  privacy?: boolean;
}

const MAX_RAW_LINK_LENGTH = 2048;
const MAX_PASSWORD_LENGTH = 128;

const MODES: readonly SessionMode[] = ["control", "view", "file", "terminal"];
const VDISPLAY_PRESETS: readonly VirtualDisplayPreset[] = [
  "auto",
  "phone",
  "tablet",
  "desktop",
  "custom",
];

const oneOf = <T extends string>(v: string, list: readonly T[]): v is T =>
  (list as readonly string[]).includes(v);

function hasDangerousScheme(s: string): boolean {
  const lower = s.slice(0, 16).toLowerCase();
  return (
    lower.startsWith("javascript:") ||
    lower.startsWith("data:") ||
    lower.startsWith("file:") ||
    lower.startsWith("vbscript:") ||
    lower.startsWith("blob:") ||
    lower.startsWith("about:")
  );
}

export function normalizeHostAddr(raw: string, defaultPort: number = DEFAULT_DIRECT_PORT): string | null {
  if (typeof raw !== "string" || !Number.isInteger(defaultPort) || defaultPort < 1 || defaultPort > 65535) {
    return null;
  }
  const s = raw.trim();
  if (hasWsScheme(s)) {
    return normalizeWsEndpoint(s);
  }
  if (
    s.length === 0 ||
    s.length > 320 ||
    /\s/.test(s) ||
    /[%/?#@\\]/.test(s) ||
    s.includes("://") ||
    hasDangerousScheme(s)
  ) {
    return null;
  }

  if (s.startsWith("[")) {
    const close = s.indexOf("]");
    if (close === -1) return null;
    const ipv6 = parseStrictIpv6(s.slice(1, close));
    if (!ipv6) return null;
    const after = s.slice(close + 1);
    let port = defaultPort;
    if (after.length > 0) {
      if (!after.startsWith(":")) return null;
      const p = parseWsPort(after.slice(1));
      if (p === null) return null;
      port = p;
    }
    return `[${ipv6}]:${port}`;
  }

  const colonCount = (s.match(/:/g) ?? []).length;
  if (colonCount >= 2) {
    const ipv6 = parseStrictIpv6(s);
    if (!ipv6) return null;
    return `[${ipv6}]:${defaultPort}`;
  }

  let hostPart = s;
  let port = defaultPort;
  let hasExplicitPort = false;
  const colonIdx = s.indexOf(":");
  if (colonIdx !== -1) {
    hostPart = s.slice(0, colonIdx);
    const p = parseWsPort(s.slice(colonIdx + 1));
    if (p === null) return null;
    port = p;
    hasExplicitPort = true;
  }

  if (hostPart.length === 0) return null;

  if (/^[0-9.]+$/.test(hostPart)) {
    const ipv4 = parseStrictIpv4(hostPart);
    if (!ipv4) return null;
    return `${ipv4}:${port}`;
  }

  if (!isValidWsHostname(hostPart, hasExplicitPort)) return null;
  return `${hostPart.toLowerCase()}:${port}`;
}

function normalizeFingerprint(raw: string): string | null {
  return normalizeFp16(raw);
}

function parseBoolParam(v: string): boolean | null {
  if (v === "1" || v === "true") return true;
  if (v === "0" || v === "false") return false;
  return null;
}

function parseConnectParams(params: URLSearchParams): ConnectLinkData | null {
  let primary: string | null = null;
  const rawAlts: string[] = [];
  let relay: string | undefined;
  let fingerprint: string | undefined;
  let password: string | undefined;
  let mode: SessionMode | undefined;
  let virtualDisplay: VirtualDisplayPreset | undefined;
  let privacy: boolean | undefined;

  for (const [k, v] of params.entries()) {
    switch (k) {
      case "addr":
      case "host": {
        const norm = normalizeHostAddr(v, DEFAULT_DIRECT_PORT);
        if (!norm) return null;
        primary = norm;
        break;
      }
      case "alt": {
        for (const item of v.split(",")) {
          const trimmed = item.trim();
          if (trimmed.length > 0) {
            const norm = normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT);
            if (!norm) return null;
            rawAlts.push(norm);
          }
        }
        break;
      }
      case "relay": {
        const trimmed = v.trim();
        if (trimmed.length > 0) {
          if (!hasWsScheme(trimmed)) return null;
          const normRelay = normalizeWsEndpoint(trimmed);
          if (!normRelay) return null;
          relay = normRelay;
        }
        break;
      }
      case "fp":
      case "fingerprint": {
        const fp = normalizeFingerprint(v);
        if (!fp) return null;
        fingerprint = fp;
        break;
      }
      case "pwd":
      case "password": {
        if (v.length > 0) {
          if ([...v].length > MAX_PASSWORD_LENGTH || v.length > MAX_PASSWORD_LENGTH * 4) return null;
          password = v;
        }
        break;
      }
      case "mode": {
        if (!oneOf(v, MODES)) return null;
        mode = v;
        break;
      }
      case "vd":
      case "vdisplay":
      case "virtualDisplay": {
        if (!oneOf(v, VDISPLAY_PRESETS)) return null;
        virtualDisplay = v;
        break;
      }
      case "privacy": {
        const b = parseBoolParam(v);
        if (b === null) return null;
        privacy = b;
        break;
      }
      default:
        break;
    }
  }

  if (!primary) return null;
  const altAddrs: string[] = [];
  for (const alt of rawAlts) {
    if (alt !== primary && !altAddrs.includes(alt)) {
      altAddrs.push(alt);
    }
  }

  const out: ConnectLinkData = { addr: primary };
  if (altAddrs.length > 0) out.altAddrs = altAddrs;
  if (relay !== undefined) out.relay = relay;
  if (fingerprint !== undefined) out.fingerprint = fingerprint;
  if (password !== undefined) out.password = password;
  if (mode !== undefined) out.mode = mode;
  if (virtualDisplay !== undefined) out.virtualDisplay = virtualDisplay;
  if (privacy !== undefined) out.privacy = privacy;
  return out;
}

function parseHashConnectRoute(hash: string): ConnectLinkData | null {
  const m = /^#\/?connect\?(.+)$/i.exec(hash);
  if (!m || !m[1]) return null;
  return parseConnectParams(new URLSearchParams(m[1]));
}

function parseUriConnectLink(uri: string): ConnectLinkData | null {
  if (hasWsScheme(uri)) {
    const norm = normalizeWsEndpoint(uri);
    if (!norm) return null;
    const fp = extractWsEndpointFingerprint(norm);
    return fp ? { addr: norm, fingerprint: fp } : { addr: norm };
  }
  const customScheme = /^iwr:\/\/([^/?#]*)(?:\/([^?#]*))?(?:\?([^#]*))?(?:#.*)?$/i.exec(uri);
  if (customScheme) {
    const host = customScheme[1] ?? "";
    const path = (customScheme[2] ?? "").replace(/^\/+|\/+$/g, "");
    const target = (host || path).toLowerCase();
    if (target !== "" && target !== "connect") return null;
    const query = customScheme[3];
    if (!query) return null;
    return parseConnectParams(new URLSearchParams(query));
  }

  let u: URL;
  try {
    u = new URL(uri);
  } catch {
    return null;
  }
  const proto = u.protocol.toLowerCase();
  if (proto === "http:" || proto === "https:") {
    if (u.hash) {
      return parseHashConnectRoute(u.hash);
    }
    if (u.pathname.replace(/\/+$/, "").endsWith("/connect") && u.search) {
      return parseConnectParams(u.searchParams);
    }
  }
  return null;
}

export function buildConnectLink(
  data: ConnectLinkData,
  scheme: "iwr" | { webOrigin: string } = "iwr",
): string {
  const primary = normalizeHostAddr(data.addr, DEFAULT_DIRECT_PORT);
  if (!primary) {
    throw new RangeError(`Invalid direct host addr: ${data.addr}`);
  }

  const params = new URLSearchParams();
  params.set("addr", primary);

  const seen = new Set<string>([primary]);
  if (data.altAddrs) {
    for (const alt of data.altAddrs) {
      const normAlt = normalizeHostAddr(alt, DEFAULT_DIRECT_PORT);
      if (!normAlt) {
        throw new RangeError(`Invalid alt host addr: ${alt}`);
      }
      if (!seen.has(normAlt)) {
        params.append("alt", normAlt);
        seen.add(normAlt);
      }
    }
  }

  if (data.relay !== undefined && data.relay.trim().length > 0) {
    if (!hasWsScheme(data.relay)) {
      throw new RangeError(`Invalid relay URL (must use ws:// or wss://): ${data.relay}`);
    }
    const normRelay = normalizeWsEndpoint(data.relay);
    if (!normRelay) {
      throw new RangeError(`Invalid relay URL: ${data.relay}`);
    }
    params.set("relay", normRelay);
  }

  if (data.fingerprint !== undefined) {
    const fp = normalizeFingerprint(data.fingerprint);
    if (!fp) {
      throw new RangeError(`Invalid 16-hex fingerprint: ${data.fingerprint}`);
    }
    params.set("fp", fp);
  }

  if (data.password !== undefined && data.password.length > 0) {
    if ([...data.password].length > MAX_PASSWORD_LENGTH || data.password.length > MAX_PASSWORD_LENGTH * 4) {
      throw new RangeError("Password exceeds maximum length of 128 characters");
    }
    params.set("pwd", data.password);
  }

  if (data.mode !== undefined) {
    if (!oneOf(data.mode, MODES)) {
      throw new RangeError(`Invalid session mode: ${data.mode}`);
    }
    params.set("mode", data.mode);
  }

  if (data.virtualDisplay !== undefined) {
    if (!oneOf(data.virtualDisplay, VDISPLAY_PRESETS)) {
      throw new RangeError(`Invalid virtualDisplay preset: ${data.virtualDisplay}`);
    }
    params.set("vd", data.virtualDisplay);
  }

  if (data.privacy !== undefined) {
    params.set("privacy", data.privacy ? "1" : "0");
  }

  const qs = params.toString();
  if (scheme === "iwr") return `iwr://connect?${qs}`;

  const rawOrigin = scheme.webOrigin.trim().replace(/\/+$/, "");
  let parsedOrigin: URL;
  try {
    parsedOrigin = new URL(rawOrigin);
  } catch {
    throw new RangeError(`Invalid webOrigin: ${scheme.webOrigin}`);
  }
  if (parsedOrigin.protocol !== "http:" && parsedOrigin.protocol !== "https:") {
    throw new RangeError(`webOrigin must use http or https: ${scheme.webOrigin}`);
  }
  return `${rawOrigin}/#/connect?${qs}`;
}

function extractUriToken(haystack: string, prefixLower: string): string | null {
  const idx = haystack.toLowerCase().indexOf(prefixLower);
  if (idx === -1) return null;
  const rest = haystack.slice(idx);
  const stopMatch = /[\s"'<>。，；）】」]/.exec(rest);
  return stopMatch ? rest.slice(0, stopMatch.index) : rest;
}

function hasUnsupportedUriScheme(s: string): boolean {
  let searchFrom = 0;
  while (true) {
    const idx = s.indexOf("://", searchFrom);
    if (idx === -1) return false;
    let start = idx;
    while (start > 0 && /[a-zA-Z0-9+.-]/.test(s.charAt(start - 1))) {
      start--;
    }
    const scheme = s.slice(start, idx).toLowerCase();
    if (scheme !== "ws" && scheme !== "wss") {
      return true;
    }
    searchFrom = idx + 3;
  }
}

type InviteField = "addr" | "alt" | "relay" | "fingerprint" | "password";

function classifyInviteLabel(label: string): InviteField | null {
  const clean = label.trim().replace(/^[-*•\s]+/, "").trim().toLowerCase();
  switch (clean) {
    case "addr":
    case "address":
    case "host":
    case "endpoint":
    case "ip":
    case "地址":
    case "直连地址":
    case "目标地址":
    case "主机":
      return "addr";
    case "alt":
    case "备用地址":
      return "alt";
    case "relay":
    case "中继":
    case "中继地址":
      return "relay";
    case "fp":
    case "fingerprint":
    case "指纹":
    case "设备指纹":
      return "fingerprint";
    case "pwd":
    case "pass":
    case "password":
    case "密码":
    case "口令":
    case "临时密码":
      return "password";
    default:
      return null;
  }
}

function splitLabeledLine(line: string): { field: InviteField; value: string } | null {
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (ch === ":" || ch === "：") {
      const field = classifyInviteLabel(line.slice(0, i));
      if (field) {
        return { field, value: line.slice(i + 1).trim() };
      }
    }
  }
  return null;
}

export function parseConnectLink(raw: string): ConnectLinkData | null {
  if (typeof raw !== "string" || raw.length === 0 || raw.length > MAX_RAW_LINK_LENGTH) {
    return null;
  }
  const trimmed = raw.trim();
  if (!trimmed || hasDangerousScheme(trimmed)) return null;

  if (trimmed.startsWith("#")) {
    return parseHashConnectRoute(trimmed);
  }

  if (!/\s/.test(trimmed)) {
    if (/^[a-z][a-z0-9+.-]*:\/\//i.test(trimmed)) {
      return parseUriConnectLink(trimmed);
    }
    if (!trimmed.includes("://")) {
      const addr = normalizeHostAddr(trimmed, DEFAULT_DIRECT_PORT);
      return addr ? { addr } : null;
    }
  }

  for (const scheme of ["iwr://", "https://", "http://"]) {
    const tok = extractUriToken(trimmed, scheme);
    if (tok) {
      return parseUriConnectLink(tok);
    }
  }

  if (hasUnsupportedUriScheme(trimmed)) return null;

  let addr: string | undefined;
  const rawAlts: string[] = [];
  let relay: string | undefined;
  let fingerprint: string | undefined;
  let password: string | undefined;

  for (const rawLine of trimmed.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const labeled = splitLabeledLine(line);
    if (labeled) {
      const firstToken = labeled.value.split(/\s+/)[0];
      if (!firstToken) return null;
      switch (labeled.field) {
        case "addr": {
          const norm = normalizeHostAddr(firstToken, DEFAULT_DIRECT_PORT);
          if (!norm) return null;
          addr = norm;
          break;
        }
        case "alt": {
          for (const part of firstToken.split(",")) {
            const p = part.trim();
            if (p.length > 0) {
              const norm = normalizeHostAddr(p, DEFAULT_DIRECT_PORT);
              if (!norm) return null;
              rawAlts.push(norm);
            }
          }
          break;
        }
        case "relay": {
          if (!hasWsScheme(firstToken)) return null;
          const normRelay = normalizeWsEndpoint(firstToken);
          if (!normRelay) return null;
          relay = normRelay;
          break;
        }
        case "fingerprint": {
          const fp = normalizeFingerprint(firstToken);
          if (!fp) return null;
          fingerprint = fp;
          break;
        }
        case "password": {
          if ([...firstToken].length > MAX_PASSWORD_LENGTH) return null;
          password = firstToken;
          break;
        }
      }
    }
  }

  if (!addr) {
    for (const tok of trimmed.split(/\s+/)) {
      const cleaned = tok.replace(/^[,;，；。]+|[,;，；。]+$/g, "");
      const norm = normalizeHostAddr(cleaned, DEFAULT_DIRECT_PORT);
      if (norm) {
        addr = norm;
        break;
      }
    }
  }
  if (!addr) {
    const wsTok = extractUriToken(trimmed, "wss://") ?? extractUriToken(trimmed, "ws://");
    if (wsTok) return parseUriConnectLink(wsTok);
  }
  if (addr && fingerprint === undefined && hasWsScheme(addr)) {
    fingerprint = extractWsEndpointFingerprint(addr) ?? undefined;
  }

  if (!addr) return null;
  const altAddrs = rawAlts.filter((a, idx) => a !== addr && rawAlts.indexOf(a) === idx);
  const out: ConnectLinkData = { addr };
  if (altAddrs.length > 0) out.altAddrs = altAddrs;
  if (relay !== undefined) out.relay = relay;
  if (fingerprint !== undefined) out.fingerprint = fingerprint;
  if (password !== undefined) out.password = password;
  return out;
}
