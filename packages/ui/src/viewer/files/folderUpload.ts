import { sanitizeFileName, sanitizeRelativeUploadPath } from "@iwr/protocol";

export interface QueuedUploadFile {
  readonly file: File;
  readonly relativePath?: string;
}

const MAX_FOLDER_DEPTH = 32;
const MAX_FOLDER_FILES = 4096;

interface WebkitEntryBase {
  readonly isFile: boolean;
  readonly isDirectory: boolean;
  readonly name: string;
}

interface WebkitFileEntry extends WebkitEntryBase {
  readonly isFile: true;
  readonly isDirectory: false;
  file(success: (file: File) => void, error?: (err: unknown) => void): void;
}

interface WebkitDirectoryReader {
  readEntries(
    success: (entries: readonly WebkitEntry[]) => void,
    error?: (err: unknown) => void,
  ): void;
}

interface WebkitDirectoryEntry extends WebkitEntryBase {
  readonly isFile: false;
  readonly isDirectory: true;
  createReader(): WebkitDirectoryReader;
}

type WebkitEntry = WebkitFileEntry | WebkitDirectoryEntry;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function asWebkitEntry(raw: unknown): WebkitEntry | null {
  if (!isRecord(raw) || typeof raw.name !== "string") return null;
  if (raw.isDirectory === true && typeof raw.createReader === "function") {
    return raw as unknown as WebkitDirectoryEntry;
  }
  if (raw.isFile === true && typeof raw.file === "function") {
    return raw as unknown as WebkitFileEntry;
  }
  return null;
}

function isQueuedUploadFile(item: File | QueuedUploadFile): item is QueuedUploadFile {
  return !(item instanceof File) && isRecord(item) && item.file instanceof File;
}

function extractWebkitRelativePath(file: File): string | undefined {
  const rel = (file as File & { readonly webkitRelativePath?: unknown }).webkitRelativePath;
  if (typeof rel !== "string" || (!rel.includes("/") && !rel.includes("\\"))) {
    return undefined;
  }
  return sanitizeRelativeUploadPath(rel)?.relativePath;
}

export function normalizeUploadItems(
  files: FileList | readonly (File | QueuedUploadFile)[] | null | undefined,
): QueuedUploadFile[] {
  if (!files) return [];
  const list: readonly (File | QueuedUploadFile)[] = Array.isArray(files) ? files : Array.from(files);
  const out: QueuedUploadFile[] = [];
  for (const item of list) {
    if (out.length >= MAX_FOLDER_FILES) break;
    if (isQueuedUploadFile(item)) {
      const cleanRel = item.relativePath
        ? sanitizeRelativeUploadPath(item.relativePath)?.relativePath
        : extractWebkitRelativePath(item.file);
      out.push(cleanRel ? { file: item.file, relativePath: cleanRel } : { file: item.file });
    } else if (item instanceof File) {
      const cleanRel = extractWebkitRelativePath(item);
      out.push(cleanRel ? { file: item, relativePath: cleanRel } : { file: item });
    }
  }
  return out;
}

function readEntryFile(entry: WebkitFileEntry): Promise<File | null> {
  return new Promise((resolve) => {
    try {
      entry.file(
        (f) => resolve(f),
        () => resolve(null),
      );
    } catch {
      resolve(null);
    }
  });
}

function readDirectoryBatch(reader: WebkitDirectoryReader): Promise<readonly WebkitEntry[]> {
  return new Promise((resolve) => {
    try {
      reader.readEntries(
        (batch) => resolve(Array.isArray(batch) ? batch : []),
        () => resolve([]),
      );
    } catch {
      resolve([]);
    }
  });
}

async function readAllDirectoryEntries(dir: WebkitDirectoryEntry): Promise<WebkitEntry[]> {
  const reader = dir.createReader();
  const all: WebkitEntry[] = [];
  while (all.length < MAX_FOLDER_FILES) {
    const batch = await readDirectoryBatch(reader);
    if (batch.length === 0) break;
    for (const raw of batch) {
      const parsed = asWebkitEntry(raw);
      if (parsed) all.push(parsed);
      if (all.length >= MAX_FOLDER_FILES) break;
    }
  }
  return all;
}

async function collectEntryRecursive(
  entry: WebkitEntry,
  prefix: string,
  depth: number,
  out: QueuedUploadFile[],
): Promise<void> {
  if (depth > MAX_FOLDER_DEPTH || out.length >= MAX_FOLDER_FILES) return;
  if (entry.isDirectory) {
    const cleanDir = sanitizeFileName(entry.name || "folder");
    const nextPrefix = prefix ? `${prefix}/${cleanDir}` : cleanDir;
    const children = await readAllDirectoryEntries(entry);
    children.sort((a, b) => a.name.localeCompare(b.name));
    for (const child of children) {
      if (out.length >= MAX_FOLDER_FILES) break;
      await collectEntryRecursive(child, nextPrefix, depth + 1, out);
    }
    return;
  }
  const file = await readEntryFile(entry);
  if (!file || out.length >= MAX_FOLDER_FILES) return;
  if (!prefix) {
    out.push({ file });
    return;
  }
  const cleanRel = sanitizeRelativeUploadPath(`${prefix}/${file.name || entry.name}`)?.relativePath;
  out.push(cleanRel ? { file, relativePath: cleanRel } : { file });
}

export function dispatchDroppedUploadItems(
  dt: DataTransfer | null | undefined,
  onItems: (items: QueuedUploadFile[]) => void,
): void {
  if (!dt) return;
  const fallbackFiles = dt.files ? Array.from(dt.files) : [];
  const rootEntries: WebkitEntry[] = [];
  if (dt.items) {
    for (const item of Array.from(dt.items)) {
      const getter = (item as DataTransferItem & { webkitGetAsEntry?: () => unknown })
        .webkitGetAsEntry;
      if (typeof getter === "function") {
        const entry = asWebkitEntry(getter.call(item));
        if (entry) rootEntries.push(entry);
      }
    }
  }
  if (rootEntries.some((e) => e.isDirectory)) {
    void (async () => {
      const collected: QueuedUploadFile[] = [];
      for (const entry of rootEntries) {
        if (collected.length >= MAX_FOLDER_FILES) break;
        await collectEntryRecursive(entry, "", 0, collected);
      }
      const resolved = collected.length > 0 ? collected : normalizeUploadItems(fallbackFiles);
      if (resolved.length > 0) {
        onItems(resolved);
      }
    })();
    return;
  }
  const syncItems = normalizeUploadItems(fallbackFiles);
  if (syncItems.length > 0) {
    onItems(syncItems);
  }
}
