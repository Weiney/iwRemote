import { randomId, type PlatformAdapter, type Settings } from "@iwr/protocol";

export type SavedPasswordResolution =
  | { status: "ok"; password: string; sessionId: string }
  | { status: "none" }
  | { status: "canceled" }
  | { status: "error"; message: string };

function normalizeLookupKeys(keys: ReadonlyArray<string | null | undefined>): string[] {
  const out: string[] = [];
  for (const raw of keys) {
    if (typeof raw !== "string") continue;
    const trimmed = raw.trim();
    if (!trimmed) continue;
    if (!out.includes(trimmed)) out.push(trimmed);
    const lower = trimmed.toLowerCase();
    if (lower !== trimmed && !out.includes(lower)) out.push(lower);
  }
  return out;
}

export async function hasSavedConnectionPassword(
  adapter: PlatformAdapter,
  keys: ReadonlyArray<string | null | undefined>,
): Promise<boolean> {
  const cleanKeys = normalizeLookupKeys(keys);
  for (const key of cleanKeys) {
    if (adapter.hasSavedPassword) {
      if (await adapter.hasSavedPassword(key).catch(() => false)) {
        return true;
      }
    } else {
      const pw = await adapter.getSavedPassword(key).catch(() => null);
      if (pw) return true;
    }
  }
  return false;
}

export async function resolveSavedConnectionPassword(
  adapter: PlatformAdapter,
  settings: Settings | null | undefined,
  keys: ReadonlyArray<string | null | undefined>,
  reason: string,
  opts?: { sessionScopeId?: string },
): Promise<SavedPasswordResolution> {
  const cleanKeys = normalizeLookupKeys(keys);
  if (cleanKeys.length === 0) return { status: "none" };

  const hasSaved = await hasSavedConnectionPassword(adapter, cleanKeys);
  if (!hasSaved) return { status: "none" };

  const sessionId = opts?.sessionScopeId?.trim() || randomId(16);
  const fpKey = cleanKeys.find((k) => /^[0-9a-f]{16,64}$/.test(k));
  let didAuth = false;

  if (settings?.requireAuthForSavedPassword && adapter.authenticateLocalOwner) {
    try {
      const auth = await adapter.authenticateLocalOwner({
        reason,
        sessionScopeId: sessionId,
        targetKey: fpKey ?? "*",
      });
      if (!auth.ok) {
        if (auth.error === "canceled") return { status: "canceled" };
        return { status: "error", message: auth.message ?? "" };
      }
      didAuth = true;
    } catch (err) {
      return {
        status: "error",
        message: err instanceof Error && err.message ? err.message : "",
      };
    }
  }

  for (const key of cleanKeys) {
    const pw = await adapter.getSavedPassword(key).catch(() => null);
    if (pw) return { status: "ok", password: pw, sessionId };
  }
  if (didAuth) {
    void adapter.clearLocalAuthSession?.(sessionId)?.catch(() => {});
  }
  return { status: "none" };
}
