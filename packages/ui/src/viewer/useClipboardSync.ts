import { useCallback, useEffect, useRef } from "react";
import {
  MAX_CLIPBOARD_IMAGE_BYTES, MAX_CLIPBOARD_TEXT,
  type ClipboardContent, type ClipboardImageMime, type ClipboardImagePayload, type ClipboardMeta, type IControllerPeer, type PlatformAdapter,
} from "@iwr/protocol";
import { useAdapter } from "../shared/context";
import { useT } from "../shared/i18n";
import type { Notice } from "./useViewerSession";

function isDirectClipboardImageMime(type: string): boolean {
  const lower = type.toLowerCase();
  return lower === "image/png" || lower === "image/jpeg" || lower === "image/jpg";
}

async function transcodeBlobToPng(blob: Blob): Promise<Uint8Array | null> {
  if (typeof createImageBitmap !== "function" || typeof document === "undefined") {
    return null;
  }
  let bitmap: ImageBitmap | null = null;
  try {
    bitmap = await createImageBitmap(blob);
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const ctx = canvas.getContext("2d");
    if (!ctx) return null;
    ctx.drawImage(bitmap, 0, 0);
    const pngBlob = await new Promise<Blob | null>((resolve) => {
      canvas.toBlob(resolve, "image/png");
    });
    if (!pngBlob) return null;
    return new Uint8Array(await pngBlob.arrayBuffer());
  } catch {
    return null;
  } finally {
    bitmap?.close?.();
  }
}

export function computeImageKey(mime: string, bytes: Uint8Array): string {
  let hash = 0x811c9dc5;
  for (let i = 0; i < bytes.byteLength; i++) {
    hash ^= bytes[i]!;
    hash = Math.imul(hash, 0x01000193);
  }
  return `image:${mime}:${bytes.byteLength}:${(hash >>> 0).toString(16)}`;
}

function getContentKey(content: ClipboardContent): string {
  return content.kind === "image"
    ? computeImageKey(content.mime, content.bytes)
    : `text:${content.text}`;
}

export function extractClipboardImageFile(data: DataTransfer | null | undefined): File | null {
  if (!data) return null;
  let fallback: File | null = null;
  if (data.items) {
    for (const item of Array.from(data.items)) {
      if (item.kind === "file" && item.type.toLowerCase().startsWith("image/")) {
        const file = item.getAsFile();
        if (!file) continue;
        if (isDirectClipboardImageMime(file.type || item.type)) return file;
        if (!fallback) fallback = file;
      }
    }
  }
  if (data.files) {
    for (const file of Array.from(data.files)) {
      if (file.type.toLowerCase().startsWith("image/")) {
        if (isDirectClipboardImageMime(file.type)) return file;
        if (!fallback) fallback = file;
      }
    }
  }
  return fallback;
}

function assertNever(value: never): never {
  throw new Error(`Unexpected clipboard content: ${String(value)}`);
}

async function readClipboardMeta(adapter: PlatformAdapter): Promise<ClipboardMeta | null> {
  if (typeof adapter.peekClipboardMeta !== "function") return null;
  try {
    return await adapter.peekClipboardMeta();
  } catch {
    return null;
  }
}

async function readLocalClipboardContent(adapter: PlatformAdapter): Promise<ClipboardContent | null> {
  if (typeof adapter.readClipboardContent === "function") return await adapter.readClipboardContent();
  const text = await adapter.readClipboard();
  return text ? { kind: "text", text } : null;
}

export interface ClipboardSyncOptions {
  active?: boolean;
  connected: boolean;
  autoSync: boolean;
  permitted: boolean;
  peer: IControllerPeer | null;
  onRemoteClipboard(cb: ((text: string) => void) | null): void;
  onRemoteClipboardImage?(cb: ((image: ClipboardImagePayload) => void) | null): void;
  notify(level: Notice["level"], text: string): void;
}

export function useClipboardSync({
  active = true,
  connected,
  autoSync,
  permitted,
  peer,
  onRemoteClipboard,
  onRemoteClipboardImage,
  notify,
}: ClipboardSyncOptions) {
  const adapter = useAdapter();
  const t = useT();
  const activeRef = useRef(active);
  activeRef.current = active;
  const autoSyncLastTextRef = useRef<string | null>(null);
  const lastRemoteRef = useRef<string | null>(null);
  const lastSyncedKeyRef = useRef<string | null>(null);
  const lastSyncedChangeCountRef = useRef<number | null>(null);
  const supersededKeyRef = useRef<string | null>(null);
  const supersededChangeCountRef = useRef<number | null>(null);
  const copyEpochRef = useRef(0);
  const pendingCopySnapshotRef = useRef<Promise<void> | null>(null);
  const pullingImageRef = useRef<{ received: boolean; writePromise: Promise<boolean> | null } | null>(null);
  const pastingRef = useRef(false);

  useEffect(() => {
    autoSyncLastTextRef.current = null;
    lastRemoteRef.current = null;
    lastSyncedKeyRef.current = null;
    lastSyncedChangeCountRef.current = null;
    supersededKeyRef.current = null;
    supersededChangeCountRef.current = null;
    pendingCopySnapshotRef.current = null;
  }, [peer]);

  const markRemoteCopy = useCallback(() => {
    lastSyncedKeyRef.current = null;
    lastSyncedChangeCountRef.current = null;
    const epoch = ++copyEpochRef.current;
    if (typeof adapter.peekClipboardMeta === "function") {
      const snap = readClipboardMeta(adapter).then((m) => {
        if (copyEpochRef.current === epoch && typeof m?.changeCount === "number") {
          supersededChangeCountRef.current = m.changeCount;
        }
      });
      pendingCopySnapshotRef.current = snap;
      void snap.finally(() => {
        if (pendingCopySnapshotRef.current === snap) pendingCopySnapshotRef.current = null;
      });
    } else if (adapter.kind !== "mobile") {
      const snap = readLocalClipboardContent(adapter)
        .then((c) => {
          if (copyEpochRef.current === epoch && c) {
            supersededKeyRef.current = getContentKey(c);
          }
        })
        .catch(() => {});
      pendingCopySnapshotRef.current = snap;
      void snap.finally(() => {
        if (pendingCopySnapshotRef.current === snap) pendingCopySnapshotRef.current = null;
      });
    }
  }, [adapter]);

  // Silently seed autoSyncLastTextRef when connected on desktop/web; skip on mobile to avoid iOS paste banners.
  useEffect(() => {
    if (!active || !connected || !permitted || !peer || adapter.kind === "mobile") return;
    let cancelled = false;
    void adapter.readClipboard().then((text) => {
      if (!cancelled && typeof text === "string" && autoSyncLastTextRef.current === null) {
        autoSyncLastTextRef.current = text;
      }
    }).catch(() => {});
    return () => { cancelled = true; };
  }, [active, adapter, connected, permitted, peer]);

  useEffect(() => {
    onRemoteClipboard((text: string) => {
      if (!activeRef.current) return;
      lastRemoteRef.current = text;
      autoSyncLastTextRef.current = text;
      if (autoSync && permitted) {
        const epoch = ++copyEpochRef.current;
        lastSyncedKeyRef.current = `text:${text}`;
        lastSyncedChangeCountRef.current = null;
        supersededKeyRef.current = null;
        supersededChangeCountRef.current = null;
        void adapter
          .writeClipboard(text)
          .then(() => {
            if (copyEpochRef.current !== epoch) return;
            if (typeof adapter.peekClipboardMeta === "function") {
              void readClipboardMeta(adapter).then((m) => {
                if (copyEpochRef.current === epoch && typeof m?.changeCount === "number") {
                  lastSyncedChangeCountRef.current = m.changeCount;
                }
              });
            }
          })
          .catch(() => {});
      } else {
        markRemoteCopy();
      }
    });
    return () => onRemoteClipboard(null);
  }, [adapter, autoSync, markRemoteCopy, permitted, onRemoteClipboard]);

  useEffect(() => {
    const handleRemoteImage = (image: ClipboardImagePayload) => {
      if (!activeRef.current) return;
      if (image.bytes.byteLength < 1 || image.bytes.byteLength > MAX_CLIPBOARD_IMAGE_BYTES) {
        return;
      }
      const pullSlot = pullingImageRef.current;
      if ((autoSync && permitted) || (pullSlot !== null && permitted)) {
        const epoch = ++copyEpochRef.current;
        const imgKey = computeImageKey(image.mime, image.bytes);
        lastSyncedKeyRef.current = imgKey;
        lastSyncedChangeCountRef.current = null;
        supersededKeyRef.current = null;
        supersededChangeCountRef.current = null;
        if (typeof adapter.writeClipboardImage === "function") {
          const writeOp = adapter
            .writeClipboardImage(image.bytes)
            .then(async (ok) => {
              if (ok && copyEpochRef.current === epoch && typeof adapter.peekClipboardMeta === "function") {
                const m = await readClipboardMeta(adapter);
                if (copyEpochRef.current === epoch && typeof m?.changeCount === "number") {
                  lastSyncedChangeCountRef.current = m.changeCount;
                }
              }
              return Boolean(ok);
            })
            .catch(() => false);
          if (pullSlot !== null) {
            pullSlot.received = true;
            pullSlot.writePromise = writeOp;
          }
        } else if (pullSlot !== null) {
          pullSlot.received = true;
          pullSlot.writePromise = Promise.resolve(false);
        }
      } else {
        markRemoteCopy();
      }
    };

    if (typeof onRemoteClipboardImage === "function") {
      onRemoteClipboardImage(handleRemoteImage);
      return () => onRemoteClipboardImage(null);
    }
    if (peer) {
      return peer.on("clipboardImage", handleRemoteImage);
    }
    return undefined;
  }, [adapter, autoSync, markRemoteCopy, onRemoteClipboardImage, peer, permitted]);

  useEffect(() => {
    if (!active || !connected || !autoSync || !permitted || !peer || adapter.kind === "mobile") return;
    const pushIfChanged = (text: string) => {
      if (!text || text === autoSyncLastTextRef.current || text === lastRemoteRef.current) return;
      if (text.length > MAX_CLIPBOARD_TEXT) {
        autoSyncLastTextRef.current = text;
        notify("warn", t("viewer.toolbar.clipboardTooLarge"));
        return;
      }
      autoSyncLastTextRef.current = text;
      lastSyncedKeyRef.current = `text:${text}`;
      supersededKeyRef.current = null;
      supersededChangeCountRef.current = null;
      copyEpochRef.current++;
      peer.sendClipboard(text);
    };
    const syncFromLocal = () => void adapter.readClipboard().then(pushIfChanged).catch(() => {});
    const onVisibility = () => { if (document.visibilityState === "visible") syncFromLocal(); };
    window.addEventListener("focus", syncFromLocal);
    document.addEventListener("visibilitychange", onVisibility);
    const offChange = adapter.onClipboardChange?.(pushIfChanged);
    return () => {
      window.removeEventListener("focus", syncFromLocal);
      document.removeEventListener("visibilitychange", onVisibility);
      offChange?.();
    };
  }, [active, adapter, connected, autoSync, permitted, peer, notify, t]);

  const pushContentToPeer = useCallback(
    async (
      activePeer: IControllerPeer,
      silent: boolean,
      explicitLocal: boolean,
      preReadMeta?: ClipboardMeta | null,
    ): Promise<boolean> => {
      const meta = preReadMeta !== undefined ? preReadMeta : await readClipboardMeta(adapter);
      if (
        supersededChangeCountRef.current !== null &&
        typeof meta?.changeCount === "number" &&
        meta.changeCount !== supersededChangeCountRef.current
      ) {
        supersededKeyRef.current = null;
        supersededChangeCountRef.current = null;
      }

      const content = await readLocalClipboardContent(adapter);
      if (!content) {
        if (!silent) notify("info", t("viewer.toolbar.clipboardEmpty"));
        return false;
      }

      switch (content.kind) {
        case "image": {
          const contentKey = getContentKey(content);
          if (silent && !explicitLocal && supersededKeyRef.current !== null && contentKey === supersededKeyRef.current) {
            return false;
          }
          if (
            silent &&
            supersededKeyRef.current === null &&
            supersededChangeCountRef.current === null &&
            lastSyncedKeyRef.current === contentKey
          ) {
            return false;
          }
          if (content.bytes.byteLength > MAX_CLIPBOARD_IMAGE_BYTES) {
            notify("warn", t("viewer.toolbar.clipboardImageTooLarge"));
            return false;
          }
          if (typeof activePeer.sendClipboardImage !== "function") {
            notify("warn", t("viewer.toolbar.clipboardImageUnsupported"));
            return false;
          }
          await activePeer.sendClipboardImage({ mime: content.mime, bytes: content.bytes });
          copyEpochRef.current++;
          lastSyncedKeyRef.current = contentKey;
          lastSyncedChangeCountRef.current = typeof meta?.changeCount === "number" ? meta.changeCount : null;
          supersededKeyRef.current = null;
          supersededChangeCountRef.current = null;
          if (!silent) notify("info", t("viewer.toolbar.clipboardSyncedImage"));
          return true;
        }
        case "text": {
          if (!content.text) {
            if (!silent) notify("info", t("viewer.toolbar.clipboardEmpty"));
            return false;
          }
          const contentKey = getContentKey(content);
          if (silent && !explicitLocal && supersededKeyRef.current !== null && contentKey === supersededKeyRef.current) {
            return false;
          }
          if (
            silent &&
            supersededKeyRef.current === null &&
            supersededChangeCountRef.current === null &&
            lastSyncedKeyRef.current === contentKey
          ) {
            return false;
          }
          if (content.text.length > MAX_CLIPBOARD_TEXT) {
            notify("warn", t("viewer.toolbar.clipboardTooLarge"));
            return false;
          }
          copyEpochRef.current++;
          autoSyncLastTextRef.current = content.text;
          lastSyncedKeyRef.current = contentKey;
          lastSyncedChangeCountRef.current = typeof meta?.changeCount === "number" ? meta.changeCount : null;
          supersededKeyRef.current = null;
          supersededChangeCountRef.current = null;
          activePeer.sendClipboard(content.text);
          if (silent) await new Promise((resolve) => setTimeout(resolve, 25));
          else notify("info", t("viewer.toolbar.clipboardSent"));
          return true;
        }
        default:
          return assertNever(content);
      }
    },
    [adapter, notify, t],
  );

  const syncNow = useCallback(async (): Promise<boolean> => {
    if (!activeRef.current || !peer || !permitted) return false;
    try {
      return await pushContentToPeer(peer, false, true);
    } catch { // no-excuse-ok: catch
      return false;
    }
  }, [peer, permitted, pushContentToPeer]);

  const pasteToRemote = useCallback(
    async (triggerPasteChord: () => void, options?: { explicitLocal?: boolean }): Promise<void> => {
      if (pastingRef.current) return;
      pastingRef.current = true;
      const explicitLocal = options?.explicitLocal ?? false;
      try {
        if (connected && permitted && peer) {
          try {
            if (!explicitLocal && pendingCopySnapshotRef.current) {
              await pendingCopySnapshotRef.current.catch(() => {});
            }
            const meta = await readClipboardMeta(adapter);
            const hasChangeCount = typeof meta?.changeCount === "number";
            if (hasChangeCount) {
              if (
                !explicitLocal &&
                supersededChangeCountRef.current !== null &&
                meta!.changeCount === supersededChangeCountRef.current
              ) {
                triggerPasteChord();
                return;
              }
              if (
                lastSyncedChangeCountRef.current !== null &&
                meta!.changeCount === lastSyncedChangeCountRef.current &&
                (explicitLocal || (supersededKeyRef.current === null && supersededChangeCountRef.current === null))
              ) {
                triggerPasteChord();
                return;
              }
            }
            await pushContentToPeer(peer, true, explicitLocal, meta);
          } catch { // no-excuse-ok: catch
            // Non-Error or DOMException clipboard failures must not break local paste chord.
          }
        }
        triggerPasteChord();
      } finally {
        pastingRef.current = false;
      }
    },
    [adapter, connected, peer, permitted, pushContentToPeer],
  );

  const pasteImageBlobToRemote = useCallback(
    async (blob: Blob, triggerPasteChord: () => void): Promise<void> => {
      if (pastingRef.current) return;
      pastingRef.current = true;
      try {
        if (connected && permitted && peer) {
          try {
            if (typeof peer.sendClipboardImage !== "function") {
              notify("warn", t("viewer.toolbar.clipboardImageUnsupported"));
            } else if (blob.size > MAX_CLIPBOARD_IMAGE_BYTES) {
              notify("warn", t("viewer.toolbar.clipboardImageTooLarge"));
            } else {
              const rawType = blob.type.toLowerCase();
              let resolved: { mime: ClipboardImageMime; bytes: Uint8Array } | null = null;
              if (rawType === "" || rawType === "image/png" || rawType === "image/jpeg" || rawType === "image/jpg") {
                const mime: ClipboardImageMime =
                  rawType === "image/jpeg" || rawType === "image/jpg" ? "image/jpeg" : "image/png";
                resolved = { mime, bytes: new Uint8Array(await blob.arrayBuffer()) };
              } else {
                const transcoded = await transcodeBlobToPng(blob);
                if (!transcoded) {
                  notify("warn", t("viewer.toolbar.clipboardImageUnsupported"));
                } else {
                  resolved = { mime: "image/png", bytes: transcoded };
                }
              }
              if (resolved) {
                if (resolved.bytes.byteLength > MAX_CLIPBOARD_IMAGE_BYTES) {
                  notify("warn", t("viewer.toolbar.clipboardImageTooLarge"));
                } else if (resolved.bytes.byteLength > 0) {
                  const imgKey = computeImageKey(resolved.mime, resolved.bytes);
                  const alreadySynced =
                    supersededKeyRef.current === null &&
                    supersededChangeCountRef.current === null &&
                    lastSyncedKeyRef.current === imgKey;
                  if (!alreadySynced) {
                    await peer.sendClipboardImage(resolved);
                    copyEpochRef.current++;
                    lastSyncedKeyRef.current = imgKey;
                    const meta = await readClipboardMeta(adapter);
                    lastSyncedChangeCountRef.current = typeof meta?.changeCount === "number" ? meta.changeCount : null;
                    supersededKeyRef.current = null;
                    supersededChangeCountRef.current = null;
                  }
                }
              }
            }
          } catch { // no-excuse-ok: catch
            // Non-Error or DOMException clipboard failures must not break local paste chord.
          }
        }
        triggerPasteChord();
      } finally {
        pastingRef.current = false;
      }
    },
    [adapter, connected, notify, peer, permitted, t],
  );

  const pullNow = useCallback(async () => {
    if (!activeRef.current || !peer || !permitted || typeof peer.pullClipboard !== "function") return;
    const pullState: { received: boolean; writePromise: Promise<boolean> | null } = {
      received: false,
      writePromise: null,
    };
    pullingImageRef.current = pullState;
    try {
      const text = await peer.pullClipboard();
      if (pullState.received) {
        const wroteImg = pullState.writePromise ? await pullState.writePromise : false;
        if (wroteImg) {
          notify("info", t("viewer.toolbar.clipboardPulled"));
          return;
        }
        if (!text) {
          notify("warn", t("viewer.toolbar.clipboardImageUnsupported"));
          return;
        }
      }
      if (!text) { notify("info", t("viewer.toolbar.remoteClipboardEmpty")); return; }
      const epoch = ++copyEpochRef.current;
      lastRemoteRef.current = text;
      autoSyncLastTextRef.current = text;
      lastSyncedKeyRef.current = `text:${text}`;
      lastSyncedChangeCountRef.current = null;
      supersededKeyRef.current = null;
      supersededChangeCountRef.current = null;
      await adapter.writeClipboard(text);
      const meta = await readClipboardMeta(adapter);
      if (copyEpochRef.current === epoch && typeof meta?.changeCount === "number") {
        lastSyncedChangeCountRef.current = meta.changeCount;
      }
      notify("info", t("viewer.toolbar.clipboardPulled"));
    } catch (err) { // no-excuse-ok: catch
      const msg =
        err instanceof Error
          ? err.message
          : typeof err === "object" && err !== null && "message" in err && typeof err.message === "string"
            ? err.message
            : String(err);
      notify("error", t("viewer.toolbar.clipboardPullFailed", { error: msg }));
    } finally {
      if (pullingImageRef.current === pullState) {
        pullingImageRef.current = null;
      }
    }
  }, [adapter, notify, peer, permitted, t]);

  return { syncNow, pullNow, pasteToRemote, pasteImageBlobToRemote, markRemoteCopy };
}
