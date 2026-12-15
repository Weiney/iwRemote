use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::files::MAX_UPLOAD_BYTES;
use crate::files_zip_format::{
    append_central_header, append_eocd, build_local_header, collect_zip_entries,
};

pub use crate::files_zip_format::{compute_crc32, crc32_update, MAX_ZIP_DEPTH, MAX_ZIP_ENTRIES};

enum ZipSegment {
    Bytes(Vec<u8>),
    FileData { path: PathBuf, expected_size: u64 },
}

impl ZipSegment {
    fn byte_len(&self) -> u64 {
        match self {
            Self::Bytes(b) => b.len() as u64,
            Self::FileData { expected_size, .. } => *expected_size,
        }
    }
}

pub struct StoreZipStream {
    segments: Vec<ZipSegment>,
    total_size: u64,
    seg_idx: usize,
    seg_offset: u64,
    open_file: Option<File>,
    position: u64,
}

impl StoreZipStream {
    pub fn prepare(canon_root: &Path, canon_dir: &Path, sandbox_files: bool) -> Result<Self, String> {
        if sandbox_files && !canon_dir.starts_with(canon_root) {
            return Err("access outside sandboxed transfer directory is denied".to_string());
        }
        if !canon_dir.is_dir() {
            return Err("requested ZIP path is not a directory".to_string());
        }

        let entries = collect_zip_entries(canon_root, canon_dir, sandbox_files)?;
        let entry_count = u16::try_from(entries.len())
            .map_err(|_| "ZIP entry count exceeds standard ZIP limit".to_string())?;
        let mut segments = Vec::with_capacity(entries.len() * 2 + 1);
        let mut cd_buf = Vec::with_capacity(entries.len() * 64 + 22);
        let mut offset: u64 = 0;

        for entry in entries {
            let local_off_u32 = u32::try_from(offset)
                .map_err(|_| "ZIP archive offset exceeds 4 GiB standard ZIP limit".to_string())?;
            let size_u32 = u32::try_from(entry.size)
                .map_err(|_| "ZIP entry exceeds 4 GiB standard ZIP limit".to_string())?;
            let name_bytes = entry.zip_name.as_bytes();
            let local_hdr = build_local_header(name_bytes, entry.crc32, size_u32)?;
            offset = offset.checked_add(local_hdr.len() as u64).ok_or_else(|| "ZIP size overflow".to_string())?;
            segments.push(ZipSegment::Bytes(local_hdr));

            if let Some(path) = entry.source_path {
                if entry.size > 0 {
                    offset = offset.checked_add(entry.size).ok_or_else(|| "ZIP size overflow".to_string())?;
                    segments.push(ZipSegment::FileData { path, expected_size: entry.size });
                }
            }
            append_central_header(&mut cd_buf, name_bytes, entry.crc32, size_u32, entry.is_dir, local_off_u32)?;
        }

        let cd_offset_u32 = u32::try_from(offset)
            .map_err(|_| "ZIP central directory offset exceeds 4 GiB limit".to_string())?;
        let cd_size_u32 = u32::try_from(cd_buf.len())
            .map_err(|_| "ZIP central directory size exceeds 4 GiB limit".to_string())?;
        append_eocd(&mut cd_buf, entry_count, cd_size_u32, cd_offset_u32);

        let total_size = offset.checked_add(cd_buf.len() as u64).ok_or_else(|| "ZIP size overflow".to_string())?;
        if total_size > MAX_UPLOAD_BYTES {
            return Err("ZIP archive exceeds maximum allowed size".to_string());
        }
        segments.push(ZipSegment::Bytes(cd_buf));

        Ok(Self { segments, total_size, seg_idx: 0, seg_offset: 0, open_file: None, position: 0 })
    }

    pub const fn total_size(&self) -> u64 {
        self.total_size
    }

    pub fn seek_to(&mut self, target_offset: u64) -> Result<(), String> {
        if target_offset > self.total_size {
            return Err("ZIP seek offset exceeds archive size".to_string());
        }
        self.open_file = None;
        let mut cursor = 0u64;
        for (idx, seg) in self.segments.iter().enumerate() {
            let len = seg.byte_len();
            if target_offset < cursor + len {
                self.seg_idx = idx;
                self.seg_offset = target_offset - cursor;
                self.position = target_offset;
                return Ok(());
            }
            cursor += len;
        }
        self.seg_idx = self.segments.len();
        self.seg_offset = 0;
        self.position = self.total_size;
        Ok(())
    }

    pub fn read_chunk(&mut self, out: &mut [u8]) -> Result<usize, String> {
        let mut written = 0usize;
        while written < out.len() && self.seg_idx < self.segments.len() {
            let dst = &mut out[written..];
            match &self.segments[self.seg_idx] {
                ZipSegment::Bytes(buf) => {
                    let start = usize::try_from(self.seg_offset)
                        .map_err(|_| "ZIP buffer offset overflow".to_string())?;
                    let avail = buf.len().saturating_sub(start);
                    if avail == 0 {
                        self.seg_idx += 1;
                        self.seg_offset = 0;
                        continue;
                    }
                    let take = avail.min(dst.len());
                    dst[..take].copy_from_slice(&buf[start..start + take]);
                    written += take;
                    self.seg_offset += take as u64;
                    self.position += take as u64;
                    if self.seg_offset >= buf.len() as u64 {
                        self.seg_idx += 1;
                        self.seg_offset = 0;
                    }
                }
                ZipSegment::FileData { path, expected_size } => {
                    let remaining = expected_size.saturating_sub(self.seg_offset);
                    if remaining == 0 {
                        self.open_file = None;
                        self.seg_idx += 1;
                        self.seg_offset = 0;
                        continue;
                    }
                    if self.open_file.is_none() {
                        let mut f = File::open(path).map_err(|e| format!("failed opening ZIP source file: {e}"))?;
                        if self.seg_offset > 0 {
                            f.seek(SeekFrom::Start(self.seg_offset))
                                .map_err(|e| format!("failed seeking ZIP source file: {e}"))?;
                        }
                        self.open_file = Some(f);
                    }
                    let max_take = dst.len().min(usize::try_from(remaining).unwrap_or(dst.len()));
                    let Some(ref mut f) = self.open_file else {
                        return Err("internal ZIP file handle missing".to_string());
                    };
                    let n = f.read(&mut dst[..max_take]).map_err(|e| format!("failed reading ZIP source file: {e}"))?;
                    if n == 0 {
                        self.open_file = None;
                        return Err("ZIP source file truncated during download".to_string());
                    }
                    written += n;
                    self.seg_offset += n as u64;
                    self.position += n as u64;
                    if self.seg_offset >= *expected_size {
                        self.open_file = None;
                        self.seg_idx += 1;
                        self.seg_offset = 0;
                    }
                }
            }
        }
        Ok(written)
    }
}
