import { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowUp,
  ChevronDown,
  Download,
  ExternalLink,
  FileText,
  Folder,
  FolderPlus,
  PhoneOff,
  RefreshCw,
  Upload,
  X,
} from "lucide-react";
import {
  sanitizeFileName,
  type FileSink,
  type FsEntry,
  type FsListResult,
  type IControllerPeer,
  type TransferInfo,
} from "@iwr/protocol";
import { useAdapter } from "../../shared/context";
import { useT } from "../../shared/i18n";
import { formatBytes } from "../format";
import {
  dispatchDroppedUploadItems,
  normalizeUploadItems,
  type QueuedUploadFile,
} from "./folderUpload";
import { breadcrumbs, joinRemotePath } from "./paths";

export interface FileDrawerProps {
  open: boolean;
  permitted: boolean;
  peer: IControllerPeer | null;
  transfers: TransferInfo[];
  currentDir: string | null;
  standalone?: boolean;
  onCurrentDirChange(dir: string | null): void;
  onUploadFiles(files: FileList | readonly (File | QueuedUploadFile)[]): void;
  onClose(): void;
  onCollapse?(): void;
  onDisconnect?(): void;
}

export function FileDrawer({
  open,
  permitted,
  peer,
  transfers,
  currentDir,
  standalone = false,
  onCurrentDirChange,
  onUploadFiles,
  onClose,
  onCollapse,
  onDisconnect,
}: FileDrawerProps) {
  const adapter = useAdapter();
  const t = useT();
  const [listing, setListing] = useState<FsListResult | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [mkdirOpen, setMkdirOpen] = useState(false);
  const [mkdirName, setMkdirName] = useState("");
  const [mkdirError, setMkdirError] = useState<string | null>(null);
  const [creatingDir, setCreatingDir] = useState(false);
  const [rendered, setRendered] = useState(open);
  const [closing, setClosing] = useState(false);
  const sandboxRootRef = useRef<string | null>(null);
  const lastValidPathRef = useRef<string | null>(null);
  const attemptedPathRef = useRef<string | null | undefined>(undefined);
  const loadingRef = useRef(false);
  const reqSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const prevOpenRef = useRef(false);
  const listingRef = useRef<FsListResult | null>(null);
  listingRef.current = listing;
  const currentDirRef = useRef<string | null>(currentDir);
  currentDirRef.current = currentDir;
  const prevTransferStatesRef = useRef<Map<string, TransferInfo["state"]>>(new Map());
  const pendingRefreshRef = useRef(false);
  const folderInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadDir = useCallback(
    async (path: string | null) => {
      if (!peer || !permitted) return;
      const reqSeq = ++reqSeqRef.current;
      loadingRef.current = true;
      attemptedPathRef.current = path;
      setLoading(true);
      setError(null);
      try {
        const res = await peer.listFiles(path);
        if (!mountedRef.current || reqSeq !== reqSeqRef.current) return;
        if (res.parent === null && res.path !== "") {
          sandboxRootRef.current = res.path;
        }
        lastValidPathRef.current = res.path;
        setListing(res);
        if (res.path === "") {
          setMkdirOpen(false);
          setMkdirName("");
          setMkdirError(null);
        }
        onCurrentDirChange(res.path === "" ? null : res.path);
      } catch (e) {
        if (!mountedRef.current || reqSeq !== reqSeqRef.current) return;
        setError(e instanceof Error ? e.message : String(e));
      } finally {
        if (mountedRef.current && reqSeq === reqSeqRef.current) {
          loadingRef.current = false;
          setLoading(false);
        }
      }
    },
    [onCurrentDirChange, peer, permitted],
  );

  useEffect(() => {
    reqSeqRef.current += 1;
    setListing(null);
    setLoading(false);
    setError(null);
    setMkdirOpen(false);
    setMkdirName("");
    setMkdirError(null);
    setCreatingDir(false);
    sandboxRootRef.current = null;
    lastValidPathRef.current = null;
    attemptedPathRef.current = undefined;
    loadingRef.current = false;
    prevTransferStatesRef.current.clear();
    pendingRefreshRef.current = false;
  }, [peer]);

  useEffect(() => {
    const justOpened = open && !prevOpenRef.current;
    prevOpenRef.current = open;
    if (!open || !permitted || !peer || loading) return;
    if (justOpened && listing && error) {
      setError(null);
      return;
    }
    if (!listing && (!error || justOpened)) {
      const target =
        error && attemptedPathRef.current !== undefined
          ? attemptedPathRef.current
          : currentDirRef.current;
      void loadDir(target);
    }
  }, [open, permitted, peer, listing, loading, error, loadDir]);

  // Automatically refresh the active directory listing when an upload transfer completes.
  useEffect(() => {
    const prev = prevTransferStatesRef.current;
    let uploadCompleted = false;
    for (const tr of transfers) {
      const prior = prev.get(tr.id);
      if (tr.direction === "upload" && tr.state === "done" && prior !== "done") {
        uploadCompleted = true;
      }
      prev.set(tr.id, tr.state);
    }
    if (uploadCompleted) {
      if (open && permitted && peer) {
        pendingRefreshRef.current = false;
        void loadDir(listingRef.current ? listingRef.current.path : currentDirRef.current);
      } else {
        pendingRefreshRef.current = true;
      }
    } else if (pendingRefreshRef.current && open && permitted && peer) {
      pendingRefreshRef.current = false;
      if (listingRef.current) {
        void loadDir(listingRef.current.path);
      }
    }
  }, [transfers, open, permitted, peer, loadDir]);

  useEffect(() => {
    if (open) {
      setRendered(true);
      setClosing(false);
      return;
    }
    if (!rendered) return;
    const isJsdom = typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent);
    const reducedMotion =
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (isJsdom || reducedMotion) {
      setRendered(false);
      setClosing(false);
      return;
    }
    setClosing(true);
    const timer = window.setTimeout(() => {
      setRendered(false);
      setClosing(false);
    }, 180);
    return () => window.clearTimeout(timer);
  }, [open, rendered]);

  if (!rendered) return null;

  const handlePickFiles = async () => {
    if (!peer || !permitted) return;
    try {
      const sources = await adapter.pickFiles();
      for (const source of sources) {
        peer.upload(source, currentDir);
      }
    } catch {
      // User cancelled file picker.
    }
  };

  const handleDownload = async (entry: FsEntry) => {
    if (!peer || !listing) return;
    const fullPath = joinRemotePath(listing.path, entry.name, listing.sep);
    let sink: FileSink;
    try {
      sink = await adapter.createDownloadSink(entry.name, entry.size);
    } catch {
      // User cancelled browser save-file picker; abort cleanly.
      return;
    }
    peer.download(fullPath, sink);
  };

  const handleDownloadDirectoryZip = async (entry: FsEntry) => {
    if (!peer || !listing || listing.path === "") return;
    const fullPath = joinRemotePath(listing.path, entry.name, listing.sep);
    const zipName = `${sanitizeFileName(entry.name) || "archive"}.zip`;
    let sink: FileSink;
    try {
      sink = await adapter.createDownloadSink(zipName, 0);
    } catch {
      return;
    }
    peer.download(fullPath, sink);
  };

  const openDir = (entryName: string) => {
    if (!listing || loadingRef.current) return;
    void loadDir(joinRemotePath(listing.path, entryName, listing.sep));
  };

  const canCreateDir = Boolean(permitted && peer?.createDirectory && listing !== null && listing.path !== "");

  const handleCreateDir = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = mkdirName.trim();
    if (!trimmed || !peer?.createDirectory || !canCreateDir || creatingDir) return;
    setCreatingDir(true);
    setMkdirError(null);
    try {
      await peer.createDirectory(listing?.path ?? null, trimmed);
      setMkdirOpen(false);
      setMkdirName("");
      await loadDir(listing?.path ?? null);
    } catch (err) {
      setMkdirError(err instanceof Error ? err.message : String(err));
    } finally {
      setCreatingDir(false);
    }
  };

  const canGoUp = !loading && (error !== null || (listing !== null && listing.parent !== null));
  const handleGoUp = () => {
    if (loading) return;
    if (error !== null) {
      const target =
        attemptedPathRef.current !== lastValidPathRef.current
          ? lastValidPathRef.current
          : (listing?.parent ?? lastValidPathRef.current);
      void loadDir(target);
      return;
    }
    if (listing && listing.parent !== null) {
      void loadDir(listing.parent);
    }
  };

  const handleRefresh = () => {
    if (loading) return;
    const target =
      error !== null
        ? (attemptedPathRef.current !== undefined ? attemptedPathRef.current : currentDirRef.current)
        : listing
          ? listing.path
          : currentDirRef.current;
    void loadDir(target);
  };

  const sortedEntries = listing
    ? [...listing.entries].sort((a, b) => (a.dir === b.dir ? a.name.localeCompare(b.name) : a.dir ? -1 : 1))
    : [];
  const sandboxRoot = listing?.parent === null && listing.path !== "" ? listing.path : sandboxRootRef.current;
  const crumbs = listing ? breadcrumbs(listing.path, listing.sep, sandboxRoot) : [];
  const uploadTargetLabel = currentDir ?? t("viewer.files.defaultDir");

  const handleExit = onDisconnect ?? onClose;
  const drawerCls = [
    "iwr-drawer",
    standalone ? "iwr-drawer--standalone" : "",
    closing ? "iwr-drawer--closing" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <>
      {!standalone && (
        <div
          className={closing ? "iwr-drawer-backdrop iwr-drawer-backdrop--closing" : "iwr-drawer-backdrop"}
          data-testid="viewer-file-drawer-backdrop"
          aria-hidden="true"
          onClick={onClose}
        />
      )}
      <aside
        className={drawerCls}
        data-testid="viewer-file-drawer"
        aria-hidden={closing || undefined}
      >
        <header className="iwr-drawer__header">
          <div className="iwr-drawer__header-lead">
            {standalone && (
              onCollapse ? (
                <button
                  type="button"
                  className="iwr-v-btn iwr-v-btn--sm iwr-drawer__exit-btn"
                  data-testid="file-standalone-collapse-btn"
                  aria-label={t("viewer.session.collapse")}
                  onClick={onCollapse}
                >
                  <ChevronDown size={15} aria-hidden="true" />
                  <span>{t("viewer.session.collapse")}</span>
                </button>
              ) : (
                <button
                  type="button"
                  className="iwr-v-btn iwr-v-btn--sm iwr-drawer__exit-btn"
                  onClick={handleExit}
                >
                  <ArrowLeft size={15} aria-hidden="true" />
                  <span>{t("viewer.files.exit")}</span>
                </button>
              )
            )}
            <h3 className="iwr-drawer__title">{t("viewer.files.title")}</h3>
          </div>
          <div className="iwr-drawer__header-actions">
            {permitted && (
              <button
                type="button"
                className={`iwr-v-iconbtn ${mkdirOpen ? "iwr-v-iconbtn--active" : ""}`}
                aria-label={t("viewer.files.newFolder")}
                title={t("viewer.files.newFolder")}
                aria-expanded={mkdirOpen}
                disabled={!canCreateDir || loading || creatingDir}
                onClick={() => {
                  setMkdirOpen((v) => !v);
                  setMkdirError(null);
                }}
              >
                <FolderPlus size={15} />
              </button>
            )}
            {standalone && onCollapse ? (
              <button
                type="button"
                className="iwr-v-btn iwr-v-btn--sm iwr-v-btn--danger iwr-drawer__disconnect-btn"
                data-testid="file-standalone-disconnect-btn"
                aria-label={t("viewer.session.disconnect")}
                onClick={handleExit}
              >
                <PhoneOff size={14} aria-hidden="true" />
                <span>{t("viewer.session.disconnect")}</span>
              </button>
            ) : (
              <button
                type="button"
                className="iwr-v-iconbtn"
                aria-label={t("common.close")}
                title={t("common.close")}
                onClick={standalone ? handleExit : onClose}
              >
                <X size={16} />
              </button>
            )}
          </div>
        </header>

      {!permitted ? (
        <div className="iwr-drawer__disabled">{t("viewer.files.disabled")}</div>
      ) : (
        <div className="iwr-drawer__body">
          <div
            className="iwr-dropzone"
            onDragOver={(e) => e.preventDefault()}
            onDrop={(e) => {
              e.preventDefault();
              e.stopPropagation();
              dispatchDroppedUploadItems(e.dataTransfer, onUploadFiles);
            }}
          >
            <p className="iwr-dropzone__text">{t("viewer.files.drop")}</p>
            <p className="iwr-dropzone__sub">{t("viewer.files.uploadTo", { dir: uploadTargetLabel })}</p>
            <input
              ref={folderInputRef}
              type="file"
              multiple
              style={{ display: "none" }}
              data-testid="viewer-folder-input"
              {...({ webkitdirectory: "", directory: "" } as React.InputHTMLAttributes<HTMLInputElement>)}
              onChange={(e) => {
                const items = normalizeUploadItems(e.currentTarget.files);
                e.currentTarget.value = "";
                if (items.length > 0) {
                  onUploadFiles(items);
                }
              }}
            />
            <div className="iwr-dropzone__actions" style={{ display: "inline-flex", gap: "8px", flexWrap: "wrap", justifyContent: "center" }}>
              <button type="button" className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm" onClick={() => void handlePickFiles()}>
                <Upload size={14} />
                <span>{t("viewer.files.pick")}</span>
              </button>
              <button
                type="button"
                className="iwr-v-btn iwr-v-btn--sm"
                data-testid="viewer-pick-folder-btn"
                onClick={() => folderInputRef.current?.click()}
              >
                <Folder size={14} />
                <span>{t("viewer.files.pickFolder")}</span>
              </button>
            </div>
          </div>

          <section className="iwr-browser">
            <div className="iwr-browser__bar">
              <button
                type="button"
                className="iwr-v-iconbtn"
                aria-label={t("viewer.files.up")}
                title={t("viewer.files.up")}
                disabled={!canGoUp}
                onClick={handleGoUp}
              >
                <ArrowUp size={15} />
              </button>
              <button
                type="button"
                className="iwr-v-iconbtn"
                aria-label={t("viewer.files.refresh")}
                title={t("viewer.files.refresh")}
                disabled={loading}
                onClick={handleRefresh}
              >
                <RefreshCw size={15} className={loading ? "iwr-v-spin" : undefined} />
              </button>
              <nav className="iwr-crumbs" aria-label="Breadcrumbs">
                {crumbs.map((c, idx) => (
                  <button
                    key={`${c.path}-${idx}`}
                    type="button"
                    className="iwr-crumb"
                    onClick={() => void loadDir(c.path)}
                  >
                    {c.label === "" ? t("viewer.files.computer") : c.label}
                  </button>
                ))}
              </nav>
            </div>

            {mkdirOpen && canCreateDir && (
              <form className="iwr-mkdir-bar" onSubmit={(e) => void handleCreateDir(e)}>
                <input
                  type="text"
                  className="iwr-v-input iwr-mkdir-bar__input"
                  autoFocus
                  value={mkdirName}
                  placeholder={t("viewer.files.newFolderPlaceholder")}
                  aria-label={t("viewer.files.newFolderPlaceholder")}
                  disabled={creatingDir}
                  onChange={(e) => {
                    setMkdirName(e.target.value);
                    if (mkdirError) setMkdirError(null);
                  }}
                />
                <button
                  type="submit"
                  className="iwr-v-btn iwr-v-btn--primary iwr-v-btn--sm"
                  disabled={!mkdirName.trim() || creatingDir}
                >
                  {t("viewer.files.create")}
                </button>
                {mkdirError && (
                  <div className="iwr-mkdir-bar__error" role="alert">
                    {mkdirError}
                  </div>
                )}
              </form>
            )}

            <div className={loading && listing !== null ? "iwr-browser__list iwr-browser__list--loading" : "iwr-browser__list"}>
              {error ? (
                <div className="iwr-browser__msg iwr-browser__msg--error">
                  {t("viewer.files.loadFailed", { error })}
                </div>
              ) : loading && !listing ? (
                <div className="iwr-browser__skeleton" role="status" aria-busy="true">
                  <span className="iwr-sr-only">{t("common.loading")}</span>
                  {[0, 1, 2, 3].map((idx) => (
                    <div key={idx} className="iwr-skeleton-row" aria-hidden="true">
                      <span className="iwr-skeleton-block iwr-skeleton-block--icon" />
                      <span
                        className="iwr-skeleton-block iwr-skeleton-block--label"
                        style={{ width: `${62 - idx * 9}%` }}
                      />
                      <span className="iwr-skeleton-block iwr-skeleton-block--meta" />
                    </div>
                  ))}
                </div>
              ) : listing && sortedEntries.length === 0 ? (
                <div className="iwr-browser__msg">{t("viewer.files.empty")}</div>
              ) : (
                sortedEntries.map((entry) =>
                  entry.dir ? (
                    <div
                      key={entry.name}
                      role="button"
                      tabIndex={0}
                      className="iwr-entry iwr-entry--dir"
                      onClick={() => openDir(entry.name)}
                      onKeyDown={(e) => {
                        if (e.target !== e.currentTarget) return;
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          openDir(entry.name);
                        }
                      }}
                    >
                      <Folder size={15} className="iwr-entry__icon" />
                      <span className="iwr-entry__name">{entry.name}</span>
                      {listing && listing.path !== "" && (
                        <button
                          type="button"
                          className="iwr-v-btn iwr-v-btn--sm"
                          data-testid={`download-dir-zip-${entry.name}`}
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleDownloadDirectoryZip(entry);
                          }}
                        >
                          <Download size={13} />
                          <span>{t("viewer.files.downloadZip")}</span>
                        </button>
                      )}
                    </div>
                  ) : (
                    <div key={entry.name} className="iwr-entry">
                      <FileText size={15} className="iwr-entry__icon" />
                      <span className="iwr-entry__name">{entry.name}</span>
                      <span className="iwr-entry__size">{formatBytes(entry.size)}</span>
                      <button
                        type="button"
                        className="iwr-v-btn iwr-v-btn--sm"
                        onClick={() => void handleDownload(entry)}
                      >
                        <Download size={13} />
                        <span>{t("viewer.files.download")}</span>
                      </button>
                    </div>
                  ),
                )
              )}
            </div>
          </section>

          <section className="iwr-transfers">
            <h4 className="iwr-transfers__title">{t("viewer.files.transfers")}</h4>
            {transfers.length === 0 ? (
              <div className="iwr-browser__msg">{t("viewer.files.noTransfers")}</div>
            ) : (
              <div className="iwr-transfers__list">
                {transfers.map((tr) => {
                  const pct =
                    tr.state === "done"
                      ? 100
                      : tr.size > 0
                        ? Math.min(100, Math.round((tr.transferred / tr.size) * 100))
                        : 0;
                  const canCancel = tr.state === "pending" || tr.state === "active";
                  const canReveal =
                    tr.state === "done" && tr.direction === "download" && Boolean(tr.path && adapter.revealDownload);
                  return (
                    <div key={tr.id} className="iwr-transfer">
                      <div className="iwr-transfer__row">
                        <span className="iwr-transfer__name">
                          {tr.direction === "upload" ? "↑" : "↓"} {tr.name}
                        </span>
                        {canCancel && (
                          <button
                            type="button"
                            className="iwr-v-btn iwr-v-btn--sm"
                            onClick={() => peer?.cancelTransfer(tr.id)}
                          >
                            {t("viewer.files.cancel")}
                          </button>
                        )}
                        {canReveal && (
                          <button
                            type="button"
                            className="iwr-v-btn iwr-v-btn--sm"
                            onClick={() => tr.path && adapter.revealDownload?.(tr.path)}
                          >
                            <ExternalLink size={12} />
                            <span>{t("viewer.files.reveal")}</span>
                          </button>
                        )}
                      </div>
                      <div className="iwr-progress">
                        <div className="iwr-progress__fill" style={{ width: `${pct}%` }} />
                      </div>
                      <div className="iwr-transfer__meta">
                        <span>
                          {formatBytes(tr.transferred)} / {formatBytes(tr.size)}
                        </span>
                        <span>
                          {tr.state === "active"
                            ? typeof tr.bytesPerSec === "number" &&
                              Number.isFinite(tr.bytesPerSec) &&
                              tr.bytesPerSec > 0
                              ? `${formatBytes(tr.bytesPerSec)}/s`
                              : t("viewer.files.state.active")
                            : t(`viewer.files.state.${tr.state}`)}
                        </span>
                      </div>
                      {(tr.state === "error" || tr.state === "cancelled") && tr.error && (
                        <div className="iwr-transfer__error" role="alert">
                          {tr.error}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        </div>
      )}
      </aside>
    </>
  );
}
