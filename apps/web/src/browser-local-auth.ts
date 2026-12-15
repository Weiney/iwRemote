import {
  fromBase64,
  toBase64,
  type LocalAuthErrorCode,
  type LocalAuthOptions,
  type LocalAuthResult,
} from "@iwr/protocol";
import type { KeyValueStorage } from "./storage";

export const WEBAUTHN_CRED_KEY = "iwr.webauthnCredId.v1";

const GRACE_MS = 60_000;
const NOT_CONFIGURED_MSG = "当前环境未配置系统生物识别或设备锁屏密码";

type TestAuthMode = "allow" | "canceled" | "failed" | "not_configured";

interface PublicKeyCredentialStaticLike {
  isUserVerifyingPlatformAuthenticatorAvailable?: () => Promise<boolean>;
}

interface CredentialWithRawId {
  rawId?: ArrayBuffer | ArrayBufferView;
}

export interface BrowserLocalAuthController {
  authenticate(options: LocalAuthOptions): Promise<LocalAuthResult>;
  clearSession(sessionScopeId?: string): void;
  dispose(): void;
}

function makeLeaseKey(sessionScopeId?: string, targetKey?: string): string | null {
  const sid = typeof sessionScopeId === "string" ? sessionScopeId.trim() : "";
  const tid = typeof targetKey === "string" ? targetKey.trim() : "";
  return sid && tid ? `${sid}|${tid}` : null;
}

function makeWildcardLeaseKey(sessionScopeId?: string): string | null {
  const sid = typeof sessionScopeId === "string" ? sessionScopeId.trim() : "";
  return sid ? `${sid}|*` : null;
}

function randomBytes(length: number): Uint8Array<ArrayBuffer> {
  const buf = new Uint8Array(new ArrayBuffer(length));
  if (typeof globalThis.crypto?.getRandomValues === "function") {
    globalThis.crypto.getRandomValues(buf);
  }
  return buf;
}

function readLocalTestHook(): TestAuthMode | null {
  if (typeof window === "undefined") return null;
  const loc = window.location;
  const host = loc?.hostname ?? "";
  const proto = loc?.protocol ?? "";
  const isLocalTestOrigin = host === "127.0.0.1" || host === "localhost" || proto === "about:";
  if (!isLocalTestOrigin) return null;
  const raw = (window as { __IWR_TEST_LOCAL_AUTH__?: unknown }).__IWR_TEST_LOCAL_AUTH__;
  if (raw === "allow" || raw === "canceled" || raw === "failed" || raw === "not_configured") {
    return raw;
  }
  return null;
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy.buffer;
}

function extractRawIdBytes(cred: unknown): Uint8Array | null {
  if (!cred || typeof cred !== "object") return null;
  const rawId = (cred as CredentialWithRawId).rawId;
  if (rawId instanceof ArrayBuffer) return new Uint8Array(rawId);
  if (ArrayBuffer.isView(rawId)) {
    return new Uint8Array(rawId.buffer, rawId.byteOffset, rawId.byteLength);
  }
  return null;
}

function mapWebAuthnError(err: unknown): LocalAuthResult {
  const name =
    err instanceof Error
      ? err.name
      : typeof err === "object" && err !== null && "name" in err
        ? String((err as { name: unknown }).name)
        : "";
  const message = err instanceof Error && err.message ? err.message : undefined;
  const error: LocalAuthErrorCode = name === "NotAllowedError" || name === "AbortError" ? "canceled" : "failed";
  return message ? { ok: false, error, message } : { ok: false, error };
}

export function createBrowserLocalAuth(storage: KeyValueStorage): BrowserLocalAuthController {
  const graceLeases = new Map<string, number>();

  const onVisibilityChange = () => {
    if (typeof document !== "undefined" && document.visibilityState === "hidden") {
      graceLeases.clear();
    }
  };
  if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
    document.addEventListener("visibilitychange", onVisibilityChange);
  }

  const pruneAndCheckLease = (leaseKey: string | null): boolean => {
    const now = Date.now();
    for (const [k, exp] of graceLeases.entries()) {
      if (now >= exp) graceLeases.delete(k);
    }
    if (!leaseKey) return false;
    const expiry = graceLeases.get(leaseKey);
    return typeof expiry === "number" && expiry > now;
  };

  const recordLease = (leaseKey: string | null): void => {
    if (leaseKey) graceLeases.set(leaseKey, Date.now() + GRACE_MS);
  };

  const authenticate = async (options: LocalAuthOptions): Promise<LocalAuthResult> => {
    const leaseKey = makeLeaseKey(options.sessionScopeId, options.targetKey);
    const wildcardKey = makeWildcardLeaseKey(options.sessionScopeId);
    if (pruneAndCheckLease(leaseKey) || pruneAndCheckLease(wildcardKey)) {
      return { ok: true };
    }

    const hook = readLocalTestHook();
    if (hook !== null) {
      if (hook === "allow") {
        recordLease(leaseKey);
        return { ok: true };
      }
      if (hook === "not_configured") {
        return { ok: false, error: "not_configured", message: NOT_CONFIGURED_MSG };
      }
      return { ok: false, error: hook };
    }

    const pkc = (globalThis as { PublicKeyCredential?: PublicKeyCredentialStaticLike }).PublicKeyCredential;
    const available =
      typeof pkc?.isUserVerifyingPlatformAuthenticatorAvailable === "function"
        ? await pkc.isUserVerifyingPlatformAuthenticatorAvailable().catch(() => false)
        : false;
    if (
      !available ||
      typeof navigator === "undefined" ||
      !navigator.credentials ||
      typeof navigator.credentials.create !== "function" ||
      typeof navigator.credentials.get !== "function"
    ) {
      return { ok: false, error: "not_configured", message: NOT_CONFIGURED_MSG };
    }

    try {
      const savedCredId = await storage.get(WEBAUTHN_CRED_KEY).catch(() => null);
      if (typeof savedCredId === "string" && savedCredId.length > 0) {
        const credBytes = fromBase64(savedCredId);
        const assertion = await navigator.credentials.get({
          publicKey: {
            challenge: randomBytes(32),
            allowCredentials: [
              {
                type: "public-key",
                id: toArrayBuffer(credBytes),
                transports: ["internal"],
              },
            ],
            userVerification: "required",
            timeout: 60_000,
          },
        });
        if (!assertion) return { ok: false, error: "failed" };
      } else {
        const created = await navigator.credentials.create({
          publicKey: {
            challenge: randomBytes(32),
            rp: { name: "iwRemote" },
            user: {
              id: randomBytes(16),
              name: "iwremote-local-owner",
              displayName: "iwRemote Local Owner",
            },
            pubKeyCredParams: [
              { type: "public-key", alg: -7 },
              { type: "public-key", alg: -257 },
            ],
            authenticatorSelection: {
              authenticatorAttachment: "platform",
              userVerification: "required",
              residentKey: "preferred",
            },
            timeout: 60_000,
          },
        });
        if (!created) return { ok: false, error: "failed" };
        const rawIdBytes = extractRawIdBytes(created);
        if (rawIdBytes && rawIdBytes.byteLength > 0) {
          await storage.set(WEBAUTHN_CRED_KEY, toBase64(rawIdBytes)).catch(() => {});
        }
      }
      recordLease(leaseKey);
      return { ok: true };
    } catch (err) {
      return mapWebAuthnError(err);
    }
  };

  return {
    authenticate,
    clearSession(sessionScopeId?: string) {
      const sid = typeof sessionScopeId === "string" ? sessionScopeId.trim() : "";
      if (!sid) {
        graceLeases.clear();
        return;
      }
      const prefix = `${sid}|`;
      for (const k of [...graceLeases.keys()]) {
        if (k.startsWith(prefix)) graceLeases.delete(k);
      }
    },
    dispose() {
      graceLeases.clear();
      if (typeof document !== "undefined" && typeof document.removeEventListener === "function") {
        document.removeEventListener("visibilitychange", onVisibilityChange);
      }
    },
  };
}
