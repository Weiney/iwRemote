use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use iwr_protocol::{sanitize_file_name, truncate_utf8_bytes, FsEntry, FsListResult};

use crate::files_zip::StoreZipStream;

pub const MAX_UPLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB
pub const MAX_CONCURRENT_TRANSFERS: usize = 64;
const MAX_UPLOAD_SUBPATH_DEPTH: usize = 32;

static PART_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn has_forbidden_traversal(raw: &str) -> bool {
    if raw.contains('\0') {
        return true;
    }
    if raw.split(['/', '\\']).any(|seg| seg == "..") {
        return true;
    }
    Path::new(raw)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
}

fn normalize_bare_drive_input(raw: &str) -> Cow<'_, str> {
    #[cfg(target_os = "windows")]
    {
        let bytes = raw.as_bytes();
        if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Cow::Owned(format!("{raw}\\"));
        }
    }
    Cow::Borrowed(raw)
}

fn ensure_canonical_root(download_dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(download_dir)
        .map_err(|e| format!("failed to create download directory: {e}"))?;
    download_dir
        .canonicalize()
        .map_err(|e| format!("failed to canonicalize download directory: {e}"))
}

pub fn resolve_existing_sandboxed_path(
    download_dir: &Path,
    raw: Option<&str>,
) -> Result<(PathBuf, PathBuf), String> {
    let canon_root = ensure_canonical_root(download_dir)?;
    let Some(path_str) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((canon_root.clone(), canon_root));
    };

    if has_forbidden_traversal(path_str) {
        return Err("path traversal is not allowed".to_string());
    }

    let normalized = normalize_bare_drive_input(path_str);
    let input_path = Path::new(normalized.as_ref());
    let joined = if input_path.is_absolute() {
        input_path.to_path_buf()
    } else {
        canon_root.join(input_path)
    };

    let canon_target = joined
        .canonicalize()
        .map_err(|e| format!("path does not exist: {e}"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err("access outside sandboxed transfer directory is denied".to_string());
    }
    Ok((canon_root, canon_target))
}

fn resolve_existing_path(
    download_dir: &Path,
    raw: Option<&str>,
    sandbox_files: bool,
) -> Result<(PathBuf, PathBuf), String> {
    if sandbox_files {
        return resolve_existing_sandboxed_path(download_dir, raw);
    }

    let canon_root = ensure_canonical_root(download_dir)?;
    let Some(path_str) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((canon_root.clone(), canon_root));
    };

    if has_forbidden_traversal(path_str) {
        return Err("path traversal is not allowed".to_string());
    }

    let normalized = normalize_bare_drive_input(path_str);
    let input_path = Path::new(normalized.as_ref());
    let joined = if input_path.is_absolute() {
        input_path.to_path_buf()
    } else {
        canon_root.join(input_path)
    };

    let canon_target = joined
        .canonicalize()
        .map_err(|e| format!("path does not exist: {e}"))?;
    Ok((canon_root, canon_target))
}

pub fn resolve_upload_target_dir(
    download_dir: &Path,
    target_dir: Option<&str>,
    sandbox_files: bool,
) -> Result<PathBuf, String> {
    let canon_root = ensure_canonical_root(download_dir)?;
    let Some(dir_str) = target_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(canon_root);
    };
    if has_forbidden_traversal(dir_str) {
        return Err("invalid target directory".to_string());
    }
    let normalized = normalize_bare_drive_input(dir_str);
    let rel_or_abs = Path::new(normalized.as_ref());
    let candidate = if rel_or_abs.is_absolute() {
        rel_or_abs.to_path_buf()
    } else {
        canon_root.join(rel_or_abs)
    };

    let deepest_existing = candidate
        .ancestors()
        .find(|a| !a.as_os_str().is_empty() && a.exists())
        .ok_or_else(|| "target directory has no existing ancestor".to_string())?;
    let canon_ancestor = deepest_existing
        .canonicalize()
        .map_err(|e| format!("failed to canonicalize target directory ancestor: {e}"))?;

    if canon_ancestor.starts_with(&canon_root) {
        let mut cur = canon_ancestor;
        if let Ok(rel_tail) = candidate.strip_prefix(deepest_existing) {
            for comp in rel_tail.components() {
                if let Component::Normal(os_seg) = comp {
                    let clean_seg = sanitize_file_name(&os_seg.to_string_lossy());
                    cur.push(&clean_seg);
                    if let Ok(sm) = fs::symlink_metadata(&cur) {
                        if sm.file_type().is_symlink() {
                            return Err("symlink not allowed in target directory".to_string());
                        }
                        if !sm.is_dir() {
                            return Err("target directory is not a directory".to_string());
                        }
                    } else {
                        fs::create_dir(&cur)
                            .map_err(|e| format!("failed to prepare target directory: {e}"))?;
                    }
                }
            }
        }
        let canon_dest = cur
            .canonicalize()
            .map_err(|e| format!("failed to canonicalize target directory: {e}"))?;
        if sandbox_files && !canon_dest.starts_with(&canon_root) {
            return Err("target directory escapes download sandbox".to_string());
        }
        if !canon_dest.is_dir() {
            return Err("target directory is not a directory".to_string());
        }
        return Ok(canon_dest);
    }

    if sandbox_files {
        return Err("target directory escapes download sandbox".to_string());
    }

    // Outside `download_dir` when unsandboxed: require an existing directory; never auto-create.
    if !candidate.exists() {
        return Err("target directory does not exist".to_string());
    }
    if !candidate.is_dir() {
        return Err("target directory is not a directory".to_string());
    }
    let canon_dest = candidate
        .canonicalize()
        .map_err(|e| format!("failed to canonicalize target directory: {e}"))?;
    if !canon_dest.is_dir() {
        return Err("target directory is not a directory".to_string());
    }
    Ok(canon_dest)
}

fn strip_verbatim_prefix(p: &Path) -> String {
    let raw = p.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.into_owned()
    }
}

#[cfg(target_os = "windows")]
fn list_windows_logical_drives() -> Vec<FsEntry> {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;

    // SAFETY: `GetLogicalDrives` takes no arguments and returns a bitmask of active drives A..=Z.
    let mask = unsafe { GetLogicalDrives() };
    let mut entries = Vec::new();
    if mask != 0 {
        for bit in 0..26u32 {
            if (mask & (1u32 << bit)) != 0 {
                let letter = (b'A' + bit as u8) as char;
                entries.push(FsEntry {
                    name: format!("{letter}:\\"),
                    dir: true,
                    size: 0,
                    mtime: 0,
                });
            }
        }
    } else {
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            if Path::new(&root).exists() {
                entries.push(FsEntry {
                    name: root,
                    dir: true,
                    size: 0,
                    mtime: 0,
                });
            }
        }
    }
    entries
}

pub fn fs_list(
    download_dir: &Path,
    raw_path: Option<&str>,
    sandbox_files: bool,
) -> Result<FsListResult, String> {
    if !sandbox_files {
        if let Some(p) = raw_path {
            if p.trim().is_empty() {
                #[cfg(target_os = "windows")]
                {
                    return Ok(FsListResult {
                        path: String::new(),
                        parent: None,
                        entries: list_windows_logical_drives(),
                        sep: "\\".to_string(),
                    });
                }
                #[cfg(not(target_os = "windows"))]
                {
                    return fs_list(download_dir, Some("/"), false);
                }
            }
        }
    }

    let (canon_root, canon_dir) = resolve_existing_path(download_dir, raw_path, sandbox_files)?;
    if !canon_dir.is_dir() {
        return Err("requested path is not a directory".to_string());
    }

    let read_dir =
        fs::read_dir(&canon_dir).map_err(|e| format!("failed to list directory: {e}"))?;
    let mut entries = Vec::new();

    for item in read_dir.flatten() {
        let os_name = item.file_name();
        let name = os_name.to_string_lossy().into_owned();
        if name.starts_with('.') && name.ends_with(".part") {
            continue;
        }
        let Ok(sym_meta) = fs::symlink_metadata(item.path()) else {
            continue;
        };
        if sandbox_files && sym_meta.file_type().is_symlink() {
            let Ok(canon_target) = item.path().canonicalize() else {
                continue;
            };
            if !canon_target.starts_with(&canon_root) {
                continue;
            }
        }
        let Ok(meta) = item.metadata() else {
            continue;
        };
        let dir = meta.is_dir();
        let size = if dir { 0 } else { meta.len() };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        entries.push(FsEntry {
            name,
            dir,
            size,
            mtime,
        });
    }

    entries.sort_by(|a, b| {
        b.dir.cmp(&a.dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });

    let parent = if sandbox_files {
        if canon_dir == canon_root {
            None
        } else {
            canon_dir
                .parent()
                .filter(|p| p.starts_with(&canon_root))
                .map(strip_verbatim_prefix)
        }
    } else {
        canon_dir.parent().map(strip_verbatim_prefix).or({
            #[cfg(target_os = "windows")]
            {
                Some(String::new())
            }
            #[cfg(not(target_os = "windows"))]
            {
                None
            }
        })
    };

    Ok(FsListResult {
        path: strip_verbatim_prefix(&canon_dir),
        parent,
        entries,
        sep: std::path::MAIN_SEPARATOR.to_string(),
    })
}

pub fn fs_mkdir(
    download_dir: &Path,
    parent: Option<&str>,
    name: &str,
    sandbox_files: bool,
) -> Result<String, String> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty()
        || trimmed_name == "."
        || trimmed_name == ".."
        || trimmed_name.chars().all(|c| c == '.' || c == ' ')
        || name.contains(['/', '\\', '\0'])
        || trimmed_name
            .chars()
            .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || c <= '\u{001f}')
    {
        return Err("invalid directory name".to_string());
    }
    let clean_name = sanitize_file_name(trimmed_name);
    if clean_name.is_empty() || clean_name == "." || clean_name == ".." {
        return Err("invalid directory name".to_string());
    }

    #[cfg(target_os = "windows")]
    if matches!(parent, Some(p) if p.trim().is_empty()) {
        return Err("cannot create directory in drive root list".to_string());
    }

    #[cfg(not(target_os = "windows"))]
    let parent_arg = match parent {
        Some(p) if !sandbox_files && p.trim().is_empty() => Some("/"),
        other => other,
    };
    #[cfg(target_os = "windows")]
    let parent_arg = parent;

    let (canon_root, parent_dir) = resolve_existing_path(download_dir, parent_arg, sandbox_files)?;
    if !parent_dir.is_dir() {
        return Err("parent path is not a directory".to_string());
    }

    let target = parent_dir.join(&clean_name);
    fs::create_dir(&target).map_err(|e| format!("failed to create directory: {e}"))?;
    let canon_created = target
        .canonicalize()
        .map_err(|e| format!("failed to canonicalize created directory: {e}"))?;
    if sandbox_files && !canon_created.starts_with(&canon_root) {
        let _ = fs::remove_dir(&canon_created);
        return Err("created directory escapes download sandbox".to_string());
    }
    Ok(strip_verbatim_prefix(&canon_created))
}

pub enum PreparedDownload {
    RegularFile {
        path: PathBuf,
        name: String,
        size: u64,
    },
    DirectoryZip {
        stream: StoreZipStream,
        name: String,
        size: u64,
    },
}

pub fn prepare_download(
    download_dir: &Path,
    raw_path: &str,
    sandbox_files: bool,
) -> Result<(PathBuf, String, u64), String> {
    if raw_path.trim().is_empty() {
        return Err("empty file request path".to_string());
    }
    let (_root, canon_file) = resolve_existing_path(download_dir, Some(raw_path), sandbox_files)?;
    let meta = fs::metadata(&canon_file).map_err(|e| format!("cannot stat file: {e}"))?;
    if !meta.is_file() {
        return Err("requested path is not a regular file".to_string());
    }
    let name = canon_file
        .file_name()
        .map(|n| sanitize_file_name(&n.to_string_lossy()))
        .unwrap_or_else(|| "file".to_string());
    Ok((canon_file, name, meta.len()))
}

pub fn prepare_download_target(
    download_dir: &Path,
    raw_path: &str,
    sandbox_files: bool,
) -> Result<PreparedDownload, String> {
    if raw_path.trim().is_empty() {
        return Err("empty file request path".to_string());
    }
    let (canon_root, canon_target) =
        resolve_existing_path(download_dir, Some(raw_path), sandbox_files)?;
    let meta = fs::metadata(&canon_target).map_err(|e| format!("cannot stat path: {e}"))?;
    if meta.is_file() {
        let name = canon_target
            .file_name()
            .map(|n| sanitize_file_name(&n.to_string_lossy()))
            .unwrap_or_else(|| "file".to_string());
        return Ok(PreparedDownload::RegularFile {
            path: canon_target,
            name,
            size: meta.len(),
        });
    }
    if meta.is_dir() {
        let base = canon_target
            .file_name()
            .map(|n| sanitize_file_name(&n.to_string_lossy()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "archive".to_string());
        let stem = truncate_utf8_bytes(&base, 251);
        let name = format!("{stem}.zip");
        let stream = StoreZipStream::prepare(&canon_root, &canon_target, sandbox_files)?;
        let size = stream.total_size();
        return Ok(PreparedDownload::DirectoryZip { stream, name, size });
    }
    Err("requested path is not a regular file or directory".to_string())
}

fn split_stem_and_ext(clean_name: &str) -> (&str, &str) {
    match clean_name.rfind('.') {
        Some(idx) if idx > 0 && idx < clean_name.len() - 1 => {
            (&clean_name[..idx], &clean_name[idx..])
        }
        _ => (clean_name, ""),
    }
}

pub fn pick_non_overwriting_path(dest_dir: &Path, clean_name: &str) -> PathBuf {
    let first = dest_dir.join(clean_name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = split_stem_and_ext(clean_name);
    for n in 1u32..=10_000 {
        let candidate = dest_dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    let seq = PART_COUNTER.fetch_add(1, Ordering::Relaxed);
    dest_dir.join(format!("{stem} ({seq}){ext}"))
}

pub struct FileTransferManager {
    download_dir: PathBuf,
    sandbox_files: bool,
    rename_lock: Mutex<()>,
}

impl FileTransferManager {
    pub fn new(download_dir: PathBuf, sandbox_files: bool) -> Self {
        let _ = fs::create_dir_all(&download_dir);
        Self {
            download_dir,
            sandbox_files,
            rename_lock: Mutex::new(()),
        }
    }

    pub fn download_dir(&self) -> &Path {
        &self.download_dir
    }

    pub fn sandbox_files(&self) -> bool {
        self.sandbox_files
    }

    pub fn rename_lock(&self) -> &Mutex<()> {
        &self.rename_lock
    }
}

fn prepare_upload_subpath(
    dest_dir: &Path,
    raw_name: &str,
    canon_root: &Path,
    sandbox_files: bool,
) -> Result<(PathBuf, String, String), String> {
    if has_forbidden_traversal(raw_name) {
        return Err("path traversal is not allowed in upload name".to_string());
    }
    let trimmed = raw_name.trim();
    if trimmed.starts_with(['/', '\\'])
        || (trimmed.len() >= 2
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':')
    {
        return Err("absolute path is not allowed in upload name".to_string());
    }
    let segs: Vec<&str> = trimmed
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segs.is_empty() {
        let fallback = "file".to_string();
        return Ok((dest_dir.to_path_buf(), fallback.clone(), fallback));
    }
    if segs.len() > MAX_UPLOAD_SUBPATH_DEPTH {
        return Err("upload relative path exceeds maximum nesting depth".to_string());
    }
    if segs.len() == 1 {
        let clean = sanitize_file_name(segs[0]);
        return Ok((dest_dir.to_path_buf(), clean.clone(), clean));
    }
    let mut cur = dest_dir.to_path_buf();
    let mut rel_parts = Vec::with_capacity(segs.len());
    for dir_seg in &segs[..segs.len() - 1] {
        let clean_seg = sanitize_file_name(dir_seg);
        cur.push(&clean_seg);
        if let Ok(sm) = fs::symlink_metadata(&cur) {
            if sm.file_type().is_symlink() {
                return Err("symlink not allowed in upload relative directory".to_string());
            }
            if !sm.is_dir() {
                return Err("upload relative directory collides with existing file".to_string());
            }
        } else {
            fs::create_dir(&cur)
                .map_err(|e| format!("failed creating upload subdirectory: {e}"))?;
        }
        rel_parts.push(clean_seg);
    }
    let canon_leaf_dir = cur
        .canonicalize()
        .map_err(|e| format!("failed canonicalizing upload subdirectory: {e}"))?;
    if sandbox_files && !canon_leaf_dir.starts_with(canon_root) {
        return Err("upload subdirectory escapes download sandbox".to_string());
    }
    let clean_name = sanitize_file_name(segs[segs.len() - 1]);
    rel_parts.push(clean_name.clone());
    Ok((canon_leaf_dir, clean_name, rel_parts.join("/")))
}

fn compute_resumable_part_hash(rel_key: &str, size: u64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in rel_key
        .as_bytes()
        .iter()
        .chain(std::iter::once(&0u8))
        .chain(size.to_le_bytes().iter())
    {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

struct ActiveUpload {
    clean_name: String,
    expected_size: u64,
    written: u64,
    dest_dir: PathBuf,
    part_path: PathBuf,
    file: Option<File>,
    resumable: bool,
}

impl ActiveUpload {
    fn cleanup_part(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.part_path);
    }

    fn abort_on_disconnect(&mut self) {
        if self.resumable {
            if let Some(mut f) = self.file.take() {
                let _ = f.flush();
            }
        } else {
            self.cleanup_part();
        }
    }
}

#[derive(Default)]
pub struct SessionFileState {
    uploads: HashMap<String, ActiveUpload>,
}

impl SessionFileState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start_upload(
        &mut self,
        download_dir: &Path,
        id: String,
        name: &str,
        size: u64,
        target_dir: Option<&str>,
        sandbox_files: bool,
    ) -> Result<(), String> {
        self.start_upload_with_offset(download_dir, id, name, size, target_dir, None, sandbox_files)
            .map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_upload_with_offset(
        &mut self,
        download_dir: &Path,
        id: String,
        name: &str,
        size: u64,
        target_dir: Option<&str>,
        resume_offset: Option<u64>,
        sandbox_files: bool,
    ) -> Result<Option<u64>, String> {
        if id.is_empty() || id.len() > 255 {
            return Err("invalid transfer id".to_string());
        }
        if size > MAX_UPLOAD_BYTES {
            return Err("file exceeds maximum allowed upload size".to_string());
        }
        if let Some(req_off) = resume_offset {
            if req_off > size {
                return Err("upload resume offset exceeds offered file size".to_string());
            }
        }
        if self.uploads.contains_key(&id) {
            return Err("duplicate active transfer id".to_string());
        }
        if self.uploads.len() >= MAX_CONCURRENT_TRANSFERS {
            return Err("too many concurrent file transfers".to_string());
        }

        let canon_root = ensure_canonical_root(download_dir)?;
        let base_dest_dir = resolve_upload_target_dir(download_dir, target_dir, sandbox_files)?;
        let (dest_dir, clean_name, clean_rel_key) =
            prepare_upload_subpath(&base_dest_dir, name, &canon_root, sandbox_files)?;

        if let Some(req_offset) = resume_offset {
            let key_hash = compute_resumable_part_hash(&clean_rel_key, size);
            let part_stem = truncate_utf8_bytes(&clean_name, 140);
            let part_path = dest_dir.join(format!(".{part_stem}.r-{key_hash:016x}-{size}.part"));
            if self.uploads.values().any(|u| u.part_path == part_path) {
                return Err("duplicate resumable upload for target file".to_string());
            }
            let existing_len = match fs::symlink_metadata(&part_path) {
                Ok(sm) => {
                    if sm.file_type().is_symlink() || !sm.is_file() {
                        return Err("resumable temporary file is invalid".to_string());
                    }
                    sm.len().min(size)
                }
                Err(_) => 0,
            };
            let accepted_offset = if req_offset == 0 {
                existing_len
            } else {
                req_offset.min(existing_len)
            };
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&part_path)
                .map_err(|e| format!("failed to open resumable upload file: {e}"))?;
            file.set_len(accepted_offset)
                .map_err(|e| format!("failed truncating resumable upload file: {e}"))?;
            file.seek(SeekFrom::Start(accepted_offset))
                .map_err(|e| format!("failed seeking resumable upload file: {e}"))?;

            self.uploads.insert(
                id,
                ActiveUpload {
                    clean_name,
                    expected_size: size,
                    written: accepted_offset,
                    dest_dir,
                    part_path,
                    file: Some(file),
                    resumable: true,
                },
            );
            return Ok(Some(accepted_offset));
        }

        let nonce = PART_COUNTER.fetch_add(1, Ordering::Relaxed);
        let part_stem = truncate_utf8_bytes(&clean_name, 180);
        let part_path = dest_dir.join(format!(".{part_stem}.{nonce}.part"));

        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
            .map_err(|e| format!("failed to open temporary upload file: {e}"))?;

        self.uploads.insert(
            id,
            ActiveUpload {
                clean_name,
                expected_size: size,
                written: 0,
                dest_dir,
                part_path,
                file: Some(file),
                resumable: false,
            },
        );
        Ok(None)
    }

    pub fn write_chunk(&mut self, id: &str, offset: u64, data: &[u8]) -> Result<(), String> {
        let Some(upload) = self.uploads.get_mut(id) else {
            return Err(format!("unknown upload id: {id}"));
        };
        if offset != upload.written {
            if let Some(mut removed) = self.uploads.remove(id) {
                removed.abort_on_disconnect();
                return Err(format!(
                    "chunk offset mismatch: expected {}, got {offset}",
                    removed.written
                ));
            }
            return Err(format!("unknown upload id: {id}"));
        }
        let next_written = upload
            .written
            .checked_add(data.len() as u64)
            .ok_or_else(|| "upload byte count overflow".to_string())?;
        if next_written > upload.expected_size {
            if let Some(mut removed) = self.uploads.remove(id) {
                removed.abort_on_disconnect();
            }
            return Err("uploaded bytes exceed offered file size".to_string());
        }
        if let Some(ref mut f) = upload.file {
            if let Err(err) = f.write_all(data) {
                if let Some(mut removed) = self.uploads.remove(id) {
                    removed.abort_on_disconnect();
                }
                return Err(format!("failed writing upload chunk: {err}"));
            }
        }
        upload.written = next_written;
        Ok(())
    }

    pub fn finish_upload(&mut self, rename_lock: &Mutex<()>, id: &str) -> Result<String, String> {
        let Some(mut upload) = self.uploads.remove(id) else {
            return Err(format!("unknown upload id: {id}"));
        };
        if upload.written != upload.expected_size {
            upload.abort_on_disconnect();
            return Err(format!(
                "incomplete upload: expected {} bytes, got {}",
                upload.expected_size, upload.written
            ));
        }
        if let Some(mut f) = upload.file.take() {
            if let Err(e) = f.flush() {
                let _ = fs::remove_file(&upload.part_path);
                return Err(format!("failed flushing temporary upload file: {e}"));
            }
        }

        let _guard = rename_lock.lock().unwrap_or_else(|e| e.into_inner());
        let final_path = pick_non_overwriting_path(&upload.dest_dir, &upload.clean_name);
        if let Err(e) = fs::rename(&upload.part_path, &final_path) {
            let _ = fs::remove_file(&upload.part_path);
            return Err(format!("failed to finalize uploaded file: {e}"));
        }
        Ok(strip_verbatim_prefix(&final_path))
    }

    pub fn cancel_upload(&mut self, id: &str) -> bool {
        if let Some(mut upload) = self.uploads.remove(id) {
            upload.cleanup_part();
            true
        } else {
            false
        }
    }

    pub fn abort_all(&mut self) {
        for (_, mut upload) in self.uploads.drain() {
            upload.abort_on_disconnect();
        }
    }

    pub fn abort_all_ids(&mut self) -> Vec<String> {
        let mut ids = Vec::with_capacity(self.uploads.len());
        for (id, mut upload) in self.uploads.drain() {
            upload.abort_on_disconnect();
            ids.push(id);
        }
        ids
    }
}

impl Drop for SessionFileState {
    fn drop(&mut self) {
        self.abort_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let nonce = PART_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "iwr-files-test-{tag}-{}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rejects_nul_bytes_and_parent_traversal() {
        assert!(has_forbidden_traversal("abc\0def"));
        assert!(has_forbidden_traversal("../secret.txt"));
        assert!(has_forbidden_traversal(r"nested\..\..\secret.txt"));
        assert!(!has_forbidden_traversal("nested/sub/file..name.txt"));

        let root = TempDirGuard::new("traversal");
        assert!(resolve_existing_sandboxed_path(root.path(), Some("a\0b")).is_err());
        assert!(resolve_existing_sandboxed_path(root.path(), Some("../escape")).is_err());
        assert!(resolve_upload_target_dir(root.path(), Some("sub\0dir"), true).is_err());
        assert!(resolve_upload_target_dir(root.path(), Some("../outside"), true).is_err());
        assert!(resolve_upload_target_dir(root.path(), Some("../outside"), false).is_err());

        // Absolute path pointing outside sandbox root is denied when sandbox_files == true.
        let outside = TempDirGuard::new("outside");
        let outside_str = outside.path().to_string_lossy().into_owned();
        assert!(resolve_existing_sandboxed_path(root.path(), Some(&outside_str)).is_err());
        assert!(resolve_upload_target_dir(root.path(), Some(&outside_str), true).is_err());
        // When sandbox_files == false, an existing external dir is allowed, while a non-existent one is rejected without creating it.
        assert!(resolve_upload_target_dir(root.path(), Some(&outside_str), false).is_ok());
        let missing_ext = outside.path().join("does-not-exist-yet");
        let missing_ext_str = missing_ext.to_string_lossy().into_owned();
        assert!(resolve_upload_target_dir(root.path(), Some(&missing_ext_str), false).is_err());
        assert!(
            !missing_ext.exists(),
            "unsandboxed FileOffer must never auto-create missing external dir"
        );
    }

    #[test]
    fn unsandboxed_fs_list_drives_bare_drive_and_mkdir() {
        let outer = TempDirGuard::new("unsandboxed");
        let root = outer.path().join("downloads");
        fs::create_dir_all(&root).unwrap();

        // Initial fs_list(None, false) starts at download_dir with parent pointing to outer dir.
        let initial = fs_list(&root, None, false).expect("fs_list None unsandboxed");
        assert!(
            initial.parent.is_some(),
            "unsandboxed fs_list(None) must expose parent directory"
        );
        let parent_path = initial.parent.unwrap();
        let outer_listing = fs_list(&root, Some(&parent_path), false).expect("list parent");
        assert!(outer_listing
            .entries
            .iter()
            .any(|e| e.name == "downloads" && e.dir));

        // fs_list(Some(""), false) lists Windows drives (or Unix "/").
        let root_listing = fs_list(&root, Some(""), false).expect("fs_list empty root");
        assert_eq!(root_listing.parent, None);
        #[cfg(target_os = "windows")]
        {
            assert_eq!(root_listing.path, "");
            assert_eq!(root_listing.sep, "\\");
            assert!(
                !root_listing.entries.is_empty(),
                "Windows logical drives list must be non-empty"
            );
            assert!(root_listing
                .entries
                .iter()
                .all(|e| e.dir && e.name.ends_with(":\\")));

            // Bare drive normalization ("C:" -> "C:\\")
            assert_eq!(normalize_bare_drive_input("C:"), "C:\\");
            assert_eq!(normalize_bare_drive_input("c:"), "c:\\");
            assert_eq!(normalize_bare_drive_input("C:\\Users"), "C:\\Users");

            // Drive root listing has parent == Some("") to return to drive list.
            let first_drive = &root_listing.entries[0].name;
            let bare_drive = &first_drive[..2];
            if let Ok(drive_list) = fs_list(&root, Some(bare_drive), false) {
                assert_eq!(drive_list.parent.as_deref(), Some(""));
            }

            // Cannot mkdir directly in "" ("This PC") root on Windows.
            assert!(fs_mkdir(&root, Some(""), "NewFolder", false).is_err());
        }

        // fs_mkdir rejects invalid names.
        assert!(fs_mkdir(&root, None, "", false).is_err());
        assert!(fs_mkdir(&root, None, "   ", false).is_err());
        assert!(fs_mkdir(&root, None, ".", false).is_err());
        assert!(fs_mkdir(&root, None, "..", false).is_err());
        assert!(fs_mkdir(&root, None, "a/b", false).is_err());
        assert!(fs_mkdir(&root, None, r"a\b", false).is_err());
        assert!(fs_mkdir(&root, None, "a\0b", false).is_err());

        // fs_mkdir creates subdirectory in download_dir and outside when unsandboxed.
        let created_in_root = fs_mkdir(&root, None, "my-sub", false).expect("mkdir in root");
        assert!(Path::new(&created_in_root).is_dir());

        let outer_str = outer.path().to_string_lossy().into_owned();
        let created_outside =
            fs_mkdir(&root, Some(&outer_str), "ext-dir", false).expect("mkdir outside");
        assert!(Path::new(&created_outside).is_dir());
        assert!(
            fs_mkdir(&root, Some(&outer_str), "sandbox-denied", true).is_err(),
            "sandbox_files=true must deny mkdir outside download_dir"
        );

        // prepare_download works with absolute external file when unsandboxed, denied when sandboxed.
        let ext_file = Path::new(&created_outside).join("hello.txt");
        fs::write(&ext_file, b"hi!").unwrap();
        let ext_file_str = ext_file.to_string_lossy().into_owned();
        let (_, dl_name, dl_size) =
            prepare_download(&root, &ext_file_str, false).expect("unsandboxed external download");
        assert_eq!(dl_name, "hello.txt");
        assert_eq!(dl_size, 3);
        assert!(prepare_download(&root, &ext_file_str, true).is_err());
        assert!(prepare_download(&root, "../hello.txt", false).is_err());
    }

    #[test]
    fn enforces_max_concurrent_transfers_limit() {
        let root = TempDirGuard::new("max-concurrent");
        let mut state = SessionFileState::new();

        for i in 0..MAX_CONCURRENT_TRANSFERS {
            state
                .start_upload(root.path(), format!("tx-{i}"), "chunk.bin", 16, None, true)
                .expect("within concurrency cap");
        }

        let err = state
            .start_upload(
                root.path(),
                "tx-overflow".to_string(),
                "chunk.bin",
                16,
                None,
                true,
            )
            .unwrap_err();
        assert!(err.contains("too many concurrent file transfers"));

        assert!(state.cancel_upload("tx-0"));
        state
            .start_upload(
                root.path(),
                "tx-after-cancel".to_string(),
                "chunk.bin",
                16,
                None,
                true,
            )
            .expect("cancelling frees a transfer slot");

        state.abort_all();
    }

    #[test]
    fn chunk_offset_mismatch_cleans_up_part_file() {
        let root = TempDirGuard::new("offset-mismatch");
        let mut state = SessionFileState::new();
        state
            .start_upload(root.path(), "up-1".to_string(), "demo.bin", 10, None, true)
            .expect("start upload");

        let count_parts = || {
            fs::read_dir(root.path())
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
                .count()
        };
        assert_eq!(count_parts(), 1);

        state
            .write_chunk("up-1", 0, b"1234")
            .expect("first chunk at offset 0");

        let err = state.write_chunk("up-1", 8, b"56").unwrap_err();
        assert!(err.contains("chunk offset mismatch"));
        assert_eq!(
            count_parts(),
            0,
            "temporary .part file must be removed immediately on chunk offset mismatch"
        );
        assert!(
            state.write_chunk("up-1", 4, b"56").is_err(),
            "failed upload must be evicted from active uploads"
        );
    }

    #[test]
    fn pick_non_overwriting_path_preserves_dotfiles_and_extensions() {
        let root = TempDirGuard::new("dotfiles");

        // Dotfile without secondary extension: `.gitignore` -> `.gitignore (1)`
        let dotfile = root.path().join(".gitignore");
        fs::write(&dotfile, b"target/\n").unwrap();
        let picked = pick_non_overwriting_path(root.path(), ".gitignore");
        assert_eq!(
            picked.file_name().and_then(|n| n.to_str()),
            Some(".gitignore (1)")
        );

        // Dotfile with secondary extension: `.env.local` -> `.env (1).local`
        let env_local = root.path().join(".env.local");
        fs::write(&env_local, b"KEY=1\n").unwrap();
        let picked_env = pick_non_overwriting_path(root.path(), ".env.local");
        assert_eq!(
            picked_env.file_name().and_then(|n| n.to_str()),
            Some(".env (1).local")
        );

        // Regular file with extension: `notes.txt` -> `notes (1).txt` -> `notes (2).txt`
        fs::write(root.path().join("notes.txt"), b"a").unwrap();
        let p1 = pick_non_overwriting_path(root.path(), "notes.txt");
        assert_eq!(
            p1.file_name().and_then(|n| n.to_str()),
            Some("notes (1).txt")
        );
        fs::write(&p1, b"b").unwrap();
        let p2 = pick_non_overwriting_path(root.path(), "notes.txt");
        assert_eq!(
            p2.file_name().and_then(|n| n.to_str()),
            Some("notes (2).txt")
        );
    }

    #[test]
    fn strip_verbatim_prefix_handles_unc_drive_and_plain_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\fileserver\share\dir")),
            r"\\fileserver\share\dir"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\demo\Downloads")),
            r"C:\Users\demo\Downloads"
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Users\demo\Downloads")),
            r"C:\Users\demo\Downloads"
        );
    }

    #[test]
    fn fs_mkdir_rejects_dot_only_and_illegal_characters() {
        let root = TempDirGuard::new("mkdir-invalid");
        for bad in ["...", ". .", "a:b", "foo*bar", "bad?dir", "x|y", "a<b"] {
            let err = fs_mkdir(root.path(), None, bad, true)
                .expect_err(&format!("must reject invalid directory name '{bad}'"));
            assert_eq!(err, "invalid directory name");
        }
        assert!(!root.path().join("file").exists());
    }

    #[cfg(unix)]
    #[test]
    fn fs_list_sandbox_excludes_escaping_and_broken_symlinks() {
        let outer = TempDirGuard::new("symlink-escape");
        let root = outer.path().join("sandbox");
        fs::create_dir_all(root.join("inner")).unwrap();
        let inside_file = root.join("inner").join("ok.txt");
        fs::write(&inside_file, b"ok").unwrap();

        let outside_dir = outer.path().join("secret-dir");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_file = outer.path().join("secret.txt");
        fs::write(&outside_file, b"secret").unwrap();

        std::os::unix::fs::symlink(&outside_file, root.join("link-out-file.txt")).unwrap();
        std::os::unix::fs::symlink(&outside_dir, root.join("link-out-dir")).unwrap();
        std::os::unix::fs::symlink(root.join("does-not-exist"), root.join("link-broken")).unwrap();
        std::os::unix::fs::symlink(&inside_file, root.join("link-inside.txt")).unwrap();

        let listing = fs_list(&root, None, true).expect("sandboxed fs_list");
        let names: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"inner"));
        assert!(names.contains(&"link-inside.txt"));
        assert!(!names.contains(&"link-out-file.txt"));
        assert!(!names.contains(&"link-out-dir"));
        assert!(!names.contains(&"link-broken"));
    }

    #[test]
    fn start_and_finish_upload_handles_252_byte_utf8_cjk_filename_within_name_max() {
        let root = TempDirGuard::new("cjk-252-bytes");
        let name = "测试文件".repeat(21);
        assert_eq!(name.len(), 252);

        let mut state = SessionFileState::new();
        let rename_lock = Mutex::new(());
        state
            .start_upload(root.path(), "up-cjk".to_string(), &name, 5, None, true)
            .expect("start_upload with 252-byte CJK name must not hit ENAMETOOLONG");
        state.write_chunk("up-cjk", 0, b"hello").expect("write chunk");
        let final_path = state
            .finish_upload(&rename_lock, "up-cjk")
            .expect("finish_upload must rename to full 252-byte filename");

        let final_p = Path::new(&final_path);
        assert_eq!(final_p.file_name().and_then(|n| n.to_str()), Some(name.as_str()));
        assert_eq!(fs::read(final_p).expect("read finalized file"), b"hello");
    }

    #[test]
    fn store_zip_stream_builds_valid_utf8_archive_skips_symlinks_and_supports_seek() {
        use crate::files_zip::{compute_crc32, StoreZipStream};

        // Standard IEEE 802.3 CRC-32 check vector.
        assert_eq!(compute_crc32(b"123456789"), 0xCBF4_3926);

        let outer = TempDirGuard::new("zip-stream");
        let root = outer.path().join("sandbox");
        let proj = root.join("项目Dir");
        fs::create_dir_all(proj.join("docs")).unwrap();
        fs::create_dir_all(proj.join("empty_sub")).unwrap();
        let readme_bytes = "你好 ZIP streaming!\nLine 2".as_bytes();
        let bin_bytes: Vec<u8> = (0..5000usize).map(|i| ((i * 37) & 0xff) as u8).collect();
        fs::write(proj.join("docs").join("说明.txt"), readme_bytes).unwrap();
        fs::write(proj.join("payload.bin"), &bin_bytes).unwrap();
        fs::write(proj.join(".hidden.1.part"), b"partial-ignored").unwrap();

        #[cfg(unix)]
        {
            let secret = outer.path().join("outside.txt");
            fs::write(&secret, b"top-secret").unwrap();
            std::os::unix::fs::symlink(&secret, proj.join("escape-link.txt")).unwrap();
        }

        let prepared = prepare_download_target(&root, "项目Dir", true).expect("prepare dir zip");
        let (mut stream, zip_name, total_size) = match prepared {
            PreparedDownload::DirectoryZip { stream, name, size } => (stream, name, size),
            PreparedDownload::RegularFile { .. } => panic!("expected DirectoryZip"),
        };
        assert_eq!(zip_name, "项目Dir.zip");

        let mut archive = Vec::new();
        let mut chunk = [0u8; 257]; // deliberately unaligned chunk size to stress segment boundaries
        loop {
            let n = stream.read_chunk(&mut chunk).expect("read zip chunk");
            if n == 0 {
                break;
            }
            archive.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(archive.len() as u64, total_size);

        // Verify EOCD at tail (`0x06054b50`).
        assert!(archive.len() >= 22);
        let eocd = &archive[archive.len() - 22..];
        assert_eq!(&eocd[0..4], &0x0605_4b50u32.to_le_bytes());
        let entry_count = u16::from_le_bytes([eocd[10], eocd[11]]) as usize;
        let cd_size = u32::from_le_bytes(eocd[12..16].try_into().unwrap()) as usize;
        let cd_offset = u32::from_le_bytes(eocd[16..20].try_into().unwrap()) as usize;
        assert_eq!(cd_offset + cd_size + 22, archive.len());

        // Parse every local file header and verify UTF-8 flag (0x0800), STORE (0), and CRC-32.
        let mut pos = 0usize;
        let mut extracted: HashMap<String, Vec<u8>> = HashMap::new();
        for _ in 0..entry_count {
            assert_eq!(&archive[pos..pos + 4], &0x0403_4b50u32.to_le_bytes());
            let flags = u16::from_le_bytes([archive[pos + 6], archive[pos + 7]]);
            let method = u16::from_le_bytes([archive[pos + 8], archive[pos + 9]]);
            let crc = u32::from_le_bytes(archive[pos + 14..pos + 18].try_into().unwrap());
            let comp_size =
                u32::from_le_bytes(archive[pos + 18..pos + 22].try_into().unwrap()) as usize;
            let uncomp_size =
                u32::from_le_bytes(archive[pos + 22..pos + 26].try_into().unwrap()) as usize;
            let name_len = u16::from_le_bytes([archive[pos + 26], archive[pos + 27]]) as usize;
            let extra_len = u16::from_le_bytes([archive[pos + 28], archive[pos + 29]]) as usize;
            assert_eq!(flags & 0x0800, 0x0800, "UTF-8 EFS bit must be set");
            assert_eq!(method, 0, "STORE method must be 0");
            assert_eq!(comp_size, uncomp_size);
            let name_start = pos + 30;
            let name_str =
                std::str::from_utf8(&archive[name_start..name_start + name_len]).unwrap();
            let data_start = name_start + name_len + extra_len;
            let data = &archive[data_start..data_start + comp_size];
            assert_eq!(compute_crc32(data), crc);
            extracted.insert(name_str.to_string(), data.to_vec());
            pos = data_start + comp_size;
        }
        assert_eq!(pos, cd_offset);
        assert_eq!(&archive[cd_offset..cd_offset + 4], &0x0201_4b50u32.to_le_bytes());

        assert_eq!(
            extracted.get("docs/说明.txt").map(Vec::as_slice),
            Some(readme_bytes)
        );
        assert_eq!(
            extracted.get("payload.bin").map(Vec::as_slice),
            Some(bin_bytes.as_slice())
        );
        assert!(extracted.contains_key("empty_sub/"));
        assert!(!extracted.keys().any(|k| k.contains(".part")));
        assert!(!extracted.keys().any(|k| k.contains("escape-link")));

        // Verify seek_to at multiple boundaries (header start, mid-file, central directory).
        for seek_off in [0usize, 17, 150, archive.len() / 2, cd_offset + 5, archive.len()] {
            let mut resumed = StoreZipStream::prepare(
                &root.canonicalize().unwrap(),
                &proj.canonicalize().unwrap(),
                true,
            )
            .unwrap();
            resumed.seek_to(seek_off as u64).expect("seek_to");
            let mut tail = Vec::new();
            let mut buf = [0u8; 512];
            loop {
                let n = resumed.read_chunk(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
            }
            assert_eq!(tail.as_slice(), &archive[seek_off..]);
        }
    }

    #[test]
    fn nested_folder_upload_and_resumable_part_append_across_disconnect() {
        let root = TempDirGuard::new("resumable-nested");
        let rename_lock = Mutex::new(());

        // Reject traversal or absolute paths in upload relative name.
        let mut bad_state = SessionFileState::new();
        assert!(bad_state
            .start_upload_with_offset(
                root.path(),
                "bad-1".to_string(),
                "../escape.bin",
                8,
                None,
                Some(0),
                true,
            )
            .is_err());
        assert!(bad_state
            .start_upload_with_offset(
                root.path(),
                "bad-2".to_string(),
                "/etc/passwd",
                8,
                None,
                Some(0),
                true,
            )
            .is_err());

        // 1. Start resumable nested upload (`Album/2026/video.bin`, 12_000 bytes), write 5_000 bytes, then disconnect.
        let payload: Vec<u8> = (0..12_000usize).map(|i| ((i * 73 + 19) & 0xff) as u8).collect();
        {
            let mut state1 = SessionFileState::new();
            let accepted = state1
                .start_upload_with_offset(
                    root.path(),
                    "res-1".to_string(),
                    "Album/2026/video.bin",
                    payload.len() as u64,
                    None,
                    Some(0),
                    true,
                )
                .expect("start resumable upload");
            assert_eq!(accepted, Some(0));
            state1
                .write_chunk("res-1", 0, &payload[..5_000])
                .expect("write initial 5000 bytes");
            // Simulate abrupt session drop (`Drop` -> `abort_all` preserves resumable `.part`).
        }

        let sub_dir = root.path().join("Album").join("2026");
        assert!(sub_dir.is_dir(), "nested subdirectories must be created");
        let part_count = fs::read_dir(&sub_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .count();
        assert_eq!(
            part_count, 1,
            "resumable .part file must be preserved across disconnect"
        );

        // 2. Reconnect with `offset: Some(9_000)` (ahead of disk's 5_000 bytes) -> clamped to `Some(5_000)`.
        let mut state2 = SessionFileState::new();
        let accepted2 = state2
            .start_upload_with_offset(
                root.path(),
                "res-2".to_string(),
                "Album/2026/video.bin",
                payload.len() as u64,
                None,
                Some(9_000),
                true,
            )
            .expect("resume upload");
        assert_eq!(accepted2, Some(5_000));
        state2
            .write_chunk("res-2", 5_000, &payload[5_000..])
            .expect("append remaining bytes");
        let saved_path = state2
            .finish_upload(&rename_lock, "res-2")
            .expect("finalize resumed upload");
        assert_eq!(fs::read(&saved_path).unwrap(), payload);

        let leftover_parts = fs::read_dir(&sub_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .count();
        assert_eq!(leftover_parts, 0, "finalized upload must rename .part cleanly");
    }
}
