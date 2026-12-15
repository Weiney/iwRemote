import { useEffect, useRef, useState } from "react";
import type {
  AuthenticatedUnlockSecretResult,
  IControllerPeer,
  LocalAuthOptions,
  LocalAuthResult,
  OsUnlockCredentialMeta,
  ScreenLockStatePayload,
} from "@iwr/protocol";
import { useAdapter } from "../shared/context";
import { useT, type TFunction } from "../shared/i18n";

const FINGERPRINT_RE = /^[0-9a-f]{16,64}$/;
const EMPTY_META: OsUnlockCredentialMeta = { hasSaved: false, autoUnlock: false };

export function formatUnlockError(rawError: string | undefined, t: TFunction): string {
  const msg = rawError?.trim();
  if (!msg) return t("viewer.lock.unlockFailed");
  if (/iwRemoteService/i.test(msg)) return t("viewer.lock.errServiceNotRunning");
  if (/锁屏桌面助手|winlogon worker/i.test(msg)) return t("viewer.lock.errWorkerUnavailable");
  if (/Windows PIN|PIN 码|Incorrect password or screen remained locked/i.test(msg)) {
    return t("viewer.lock.errCredentialOrLocked");
  }
  if (/Too many failed attempts/i.test(msg)) return t("viewer.lock.errTooManyAttempts");
  if (/Remote unlock is unavailable/i.test(msg)) return t("viewer.lock.errUnavailable");
  return msg;
}

export function normalizeUnlockFingerprint(fp?: string | null): string | null {
  if (typeof fp !== "string") return null;
  const clean = fp.trim().toLowerCase();
  return FINGERPRINT_RE.test(clean) ? clean : null;
}

export function useRemoteUnlock(opts: {
  active?: boolean;
  peer: IControllerPeer | null;
  canAttemptUnlock: boolean;
  screenLockState: ScreenLockStatePayload;
  hostFingerprint?: string | null;
  sessionScopeId?: string;
}) {
  const { active = true, peer, canAttemptUnlock, screenLockState, hostFingerprint, sessionScopeId } = opts;
  const activeRef = useRef(active);
  activeRef.current = active;
  const adapter = useAdapter();
  const t = useT();
  const validFp = normalizeUnlockFingerprint(hostFingerprint);

  const [metaLoaded, setMetaLoaded] = useState(false);
  const [savedMeta, setSavedMeta] = useState<OsUnlockCredentialMeta>(EMPTY_META);
  const [editingPassword, setEditingPassword] = useState(false);
  const [password, setPassword] = useState("");
  const [saveChecked, setSaveChecked] = useState(false);
  const [autoUnlockChecked, setAutoUnlockChecked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [authenticating, setAuthenticating] = useState(false);
  const [autoUnlocking, setAutoUnlocking] = useState(false);
  const [autoUnlockHalted, setAutoUnlockHalted] = useState(false);
  const [autoUnlockPausedByCancel, setAutoUnlockPausedByCancel] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [authHint, setAuthHint] = useState<string | null>(null);
  const [remainingAttempts, setRemainingAttempts] = useState<number | undefined>(
    screenLockState.remainingAttempts,
  );
  const busyRef = useRef(false);
  const mountedRef = useRef(true);
  const remainingAttemptsRef = useRef<number | undefined>(remainingAttempts);
  remainingAttemptsRef.current = remainingAttempts;
  const hasAutoAttemptedRef = useRef(false);
  const prevLockedRef = useRef(screenLockState.locked);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    setRemainingAttempts(screenLockState.remainingAttempts);
  }, [screenLockState.remainingAttempts]);

  useEffect(() => {
    const prevLocked = prevLockedRef.current;
    prevLockedRef.current = screenLockState.locked;
    if (screenLockState.locked && !prevLocked) {
      hasAutoAttemptedRef.current = false;
      setAutoUnlockPausedByCancel(false);
      setAutoUnlockHalted(false);
    }
  }, [screenLockState.locked]);

  useEffect(() => {
    hasAutoAttemptedRef.current = false;
    setAutoUnlockPausedByCancel(false);
    setAutoUnlockHalted(false);
  }, [peer]);

  useEffect(() => {
    let alive = true;
    setMetaLoaded(false);
    setSavedMeta(EMPTY_META);
    setAutoUnlockPausedByCancel(false);
    setAutoUnlockHalted(false);
    hasAutoAttemptedRef.current = false;
    if (!validFp || !canAttemptUnlock) {
      setMetaLoaded(true);
      return;
    }

    const loadMeta = async (): Promise<OsUnlockCredentialMeta> => {
      if (adapter.getSavedUnlockMeta) {
        return await adapter.getSavedUnlockMeta(validFp);
      }
      if (adapter.getSavedUnlockCredential) {
        const cred = await adapter.getSavedUnlockCredential(validFp);
        return { hasSaved: Boolean(cred), autoUnlock: Boolean(cred?.autoUnlock) };
      }
      return EMPTY_META;
    };

    void loadMeta()
      .then((meta) => {
        if (!alive) return;
        setSavedMeta({ hasSaved: Boolean(meta.hasSaved), autoUnlock: Boolean(meta.autoUnlock) });
        setMetaLoaded(true);
      })
      .catch(() => {
        if (!alive) return;
        setSavedMeta(EMPTY_META);
        setMetaLoaded(true);
      });
    return () => {
      alive = false;
    };
  }, [adapter, validFp, canAttemptUnlock]);

  const makeAuthOptions = (reason: string): LocalAuthOptions => ({
    reason,
    ...(sessionScopeId ? { sessionScopeId } : {}),
    ...(validFp ? { targetKey: validFp } : {}),
  });

  const readSavedSecretAuthenticated = async (): Promise<AuthenticatedUnlockSecretResult> => {
    if (!validFp) return { ok: false, error: "not_found" };
    const authOpts = makeAuthOptions(t("viewer.lock.authReasonUnlock"));
    if (adapter.readSavedUnlockCredentialAuthenticated) {
      return await adapter.readSavedUnlockCredentialAuthenticated(validFp, authOpts);
    }
    if (adapter.authenticateLocalOwner) {
      const auth = await adapter.authenticateLocalOwner(authOpts);
      if (!auth.ok) {
        return {
          ok: false,
          error: auth.error ?? "failed",
          ...(auth.message ? { message: auth.message } : {}),
        };
      }
    }
    if (adapter.getSavedUnlockCredential) {
      const cred = await adapter.getSavedUnlockCredential(validFp);
      if (!cred) return { ok: false, error: "not_found" };
      return { ok: true, password: cred.password, autoUnlock: cred.autoUnlock };
    }
    return { ok: false, error: "not_found" };
  };

  const runUnlock = async (
    pw: string,
    persist?: { save: boolean; autoUnlock: boolean },
    isAuto = false,
  ) => {
    if (!peer?.unlockOs || busyRef.current || remainingAttemptsRef.current === 0) return;
    busyRef.current = true;
    setBusy(true);
    if (isAuto) setAutoUnlocking(true);
    setError(null);
    setAuthHint(null);
    try {
      const res = await peer.unlockOs(pw);
      if (!mountedRef.current) return;
      setRemainingAttempts(res.remainingAttempts);
      if (res.ok) {
        if (persist?.save && validFp && adapter.setSavedUnlockCredential) {
          await adapter
            .setSavedUnlockCredential(validFp, { password: pw, autoUnlock: persist.autoUnlock })
            .catch(() => {});
          if (!mountedRef.current) return;
          setSavedMeta({ hasSaved: true, autoUnlock: persist.autoUnlock });
        }
        setPassword("");
        setEditingPassword(false);
        return;
      }
      if (isAuto) {
        setAutoUnlockHalted(true);
        setEditingPassword(true);
        setSaveChecked(Boolean(validFp));
        setAutoUnlockChecked(savedMeta.autoUnlock);
      }
      setError(formatUnlockError(res.error, t));
    } catch (err) {
      if (!mountedRef.current) return;
      if (isAuto) {
        setAutoUnlockHalted(true);
        setEditingPassword(true);
      }
      setError(err instanceof Error && err.message ? err.message : t("viewer.lock.unlockFailed"));
    } finally {
      busyRef.current = false;
      if (mountedRef.current) {
        setBusy(false);
        setAutoUnlocking(false);
      }
    }
  };

  const unlockWithSaved = async (isAuto = false) => {
    if (!peer?.unlockOs || busy || authenticating || remainingAttempts === 0 || !savedMeta.hasSaved) {
      return;
    }
    setError(null);
    setAuthHint(null);
    setAuthenticating(true);
    if (isAuto) setAutoUnlocking(true);
    try {
      let authRes: AuthenticatedUnlockSecretResult;
      try {
        authRes = await readSavedSecretAuthenticated();
      } catch (err) {
        authRes = {
          ok: false,
          error: "failed",
          message: err instanceof Error && err.message ? err.message : undefined,
        };
      } finally {
        if (mountedRef.current) setAuthenticating(false);
      }

      if (!mountedRef.current) return;
      if (!authRes.ok || !authRes.password) {
        if (authRes.error === "canceled") {
          if (isAuto) setAutoUnlockPausedByCancel(true);
          setAuthHint(t("viewer.lock.authCanceled"));
          return;
        }
        if (authRes.error === "not_configured") {
          if (isAuto) setAutoUnlockPausedByCancel(true);
          setEditingPassword(true);
          setSaveChecked(Boolean(validFp));
          setAutoUnlockChecked(savedMeta.autoUnlock);
          setError(authRes.message || t("viewer.lock.authNotConfigured"));
          return;
        }
        if (authRes.error === "unavailable") {
          if (isAuto) setAutoUnlockPausedByCancel(true);
          setError(authRes.message || t("viewer.lock.authUnavailable"));
          return;
        }
        if (authRes.error === "not_found") {
          setSavedMeta(EMPTY_META);
          setEditingPassword(true);
          return;
        }
        if (isAuto) setAutoUnlockPausedByCancel(true);
        setError(authRes.message || t("viewer.lock.authFailed"));
        return;
      }

      await runUnlock(authRes.password, undefined, isAuto);
    } finally {
      if (isAuto && mountedRef.current) setAutoUnlocking(false);
    }
  };

  const unlockWithSavedRef = useRef(unlockWithSaved);
  unlockWithSavedRef.current = unlockWithSaved;

  useEffect(() => {
    if (!active || !canAttemptUnlock || !metaLoaded || hasAutoAttemptedRef.current) {
      return;
    }
    if (!savedMeta.hasSaved || !savedMeta.autoUnlock) {
      hasAutoAttemptedRef.current = true;
      return;
    }
    if (
      autoUnlockHalted ||
      autoUnlockPausedByCancel ||
      remainingAttempts === 0 ||
      !peer?.unlockOs
    ) {
      return;
    }
    if (typeof document !== "undefined" && document.visibilityState === "hidden") {
      const onVisibility = () => {
        if (!activeRef.current || document.visibilityState !== "visible" || hasAutoAttemptedRef.current) return;
        document.removeEventListener("visibilitychange", onVisibility);
        hasAutoAttemptedRef.current = true;
        void unlockWithSavedRef.current(true);
      };
      document.addEventListener("visibilitychange", onVisibility);
      return () => document.removeEventListener("visibilitychange", onVisibility);
    }
    hasAutoAttemptedRef.current = true;
    void unlockWithSavedRef.current(true);
  }, [
    active,
    canAttemptUnlock,
    metaLoaded,
    savedMeta.hasSaved,
    savedMeta.autoUnlock,
    autoUnlockHalted,
    autoUnlockPausedByCancel,
    remainingAttempts,
    peer,
    screenLockState.locked,
  ]);

  const applyAuthFailure = (res: LocalAuthResult) => {
    if (res.error === "canceled") {
      setAuthHint(t("viewer.lock.authCanceled"));
    } else if (res.error === "not_configured") {
      setError(res.message || t("viewer.lock.authNotConfigured"));
    } else if (res.error === "unavailable") {
      setError(res.message || t("viewer.lock.authUnavailable"));
    } else {
      setError(res.message || t("viewer.lock.authFailed"));
    }
  };

  const toggleSavedAutoUnlock = async () => {
    if (!savedMeta.hasSaved || !validFp || authenticating || busy) return;
    const nextAuto = !savedMeta.autoUnlock;
    setError(null);
    setAuthHint(null);
    const authOpts = makeAuthOptions(t("viewer.lock.authReasonPolicy"));
    let res: LocalAuthResult;
    if (adapter.updateSavedUnlockAuto) {
      if (nextAuto) setAuthenticating(true);
      try {
        res = await adapter.updateSavedUnlockAuto(validFp, nextAuto, authOpts);
      } catch (err) {
        res = { ok: false, error: "failed", message: err instanceof Error ? err.message : undefined };
      } finally {
        if (nextAuto && mountedRef.current) setAuthenticating(false);
      }
    } else if (adapter.getSavedUnlockCredential && adapter.setSavedUnlockCredential) {
      if (nextAuto && adapter.authenticateLocalOwner) {
        setAuthenticating(true);
        try {
          const auth = await adapter.authenticateLocalOwner(authOpts);
          if (!auth.ok) {
            res = auth;
          } else {
            const existing = await adapter.getSavedUnlockCredential(validFp);
            if (!existing) {
              res = { ok: false, error: "failed" };
            } else {
              await adapter.setSavedUnlockCredential(validFp, { ...existing, autoUnlock: nextAuto });
              res = { ok: true };
            }
          }
        } catch (err) {
          res = { ok: false, error: "failed", message: err instanceof Error ? err.message : undefined };
        } finally {
          if (mountedRef.current) setAuthenticating(false);
        }
      } else {
        try {
          const existing = await adapter.getSavedUnlockCredential(validFp);
          if (!existing) {
            res = { ok: false, error: "failed" };
          } else {
            await adapter.setSavedUnlockCredential(validFp, { ...existing, autoUnlock: nextAuto });
            res = { ok: true };
          }
        } catch {
          res = { ok: false, error: "failed" };
        }
      }
    } else {
      res = { ok: false, error: "unavailable" };
    }

    if (!mountedRef.current) return;
    if (res.ok) {
      setSavedMeta((prev) => ({ ...prev, autoUnlock: nextAuto }));
    } else {
      applyAuthFailure(res);
    }
  };

  const clearSaved = async () => {
    if (!validFp || authenticating || busy) return;
    setError(null);
    setAuthHint(null);
    const authOpts = makeAuthOptions(t("viewer.lock.authReasonClear"));
    let res: LocalAuthResult;
    if (adapter.removeSavedUnlockCredential) {
      setAuthenticating(true);
      try {
        res = await adapter.removeSavedUnlockCredential(validFp, authOpts);
      } catch (err) {
        res = { ok: false, error: "failed", message: err instanceof Error ? err.message : undefined };
      } finally {
        if (mountedRef.current) setAuthenticating(false);
      }
    } else if (adapter.setSavedUnlockCredential) {
      try {
        await adapter.setSavedUnlockCredential(validFp, null);
        res = { ok: true };
      } catch {
        res = { ok: false, error: "failed" };
      }
    } else {
      res = { ok: false, error: "unavailable" };
    }

    if (!mountedRef.current) return;
    if (res.ok) {
      setSavedMeta(EMPTY_META);
      setEditingPassword(false);
    } else {
      applyAuthFailure(res);
    }
  };

  return {
    validFp,
    savedMeta,
    editingPassword,
    setEditingPassword,
    password,
    setPassword,
    saveChecked,
    setSaveChecked,
    autoUnlockChecked,
    setAutoUnlockChecked,
    busy,
    authenticating,
    autoUnlocking,
    autoUnlockHalted,
    autoUnlockPausedByCancel,
    error,
    authHint,
    remainingAttempts,
    unlockWithSaved,
    toggleSavedAutoUnlock,
    clearSaved,
    startEditing() {
      setError(null);
      setAuthHint(null);
      setEditingPassword(true);
      setSaveChecked(Boolean(validFp));
      setAutoUnlockChecked(savedMeta.autoUnlock);
    },
    submitManual(e: { preventDefault(): void }) {
      e.preventDefault();
      if (!password || busy || remainingAttempts === 0) return;
      void runUnlock(password, { save: Boolean(validFp && saveChecked), autoUnlock: autoUnlockChecked });
    },
  };
}
