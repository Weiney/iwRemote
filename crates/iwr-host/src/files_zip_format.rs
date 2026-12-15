use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use iwr_protocol::sanitize_file_name;

use crate::files::{has_forbidden_traversal, MAX_UPLOAD_BYTES};

pub const MAX_ZIP_ENTRIES: usize = 16_384;
pub const MAX_ZIP_DEPTH: usize = 64;
const UTF8_EFS_FLAG: u16 = 0x0800;
const DOS_MIN_VALID_DATE: u16 = 0x0021; // 1980-01-01
const CRC_SCAN_BUF_BYTES: usize = 64 * 1024;

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i: u32 = 0;
    while i < 256 {
        let mut crc = i;
        let mut j = 0;
        while j < 8 {
            crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            j += 1;
        }
        table[i as usize] = crc;
        i += 1;
    }
    table
};

pub fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc = (crc >> 8) ^ CRC32_TABLE[usize::from((crc as u8) ^ byte)];
    }
    crc
}

pub fn compute_crc32(data: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFF, data)
}

pub(crate) struct ZipEntryMeta {
    pub zip_name: String,
    pub source_path: Option<PathBuf>,
    pub is_dir: bool,
    pub size: u64,
    pub crc32: u32,
}

fn scan_file_crc_and_size(path: &Path, buf: &mut [u8]) -> Result<(u64, u32), String> {
    let mut file = File::open(path).map_err(|e| format!("failed to open ZIP entry file: {e}"))?;
    let mut crc: u32 = 0xFFFF_FFFF;
    let mut total: u64 = 0;
    loop {
        let n = file.read(buf).map_err(|e| format!("failed reading ZIP entry file: {e}"))?;
        if n == 0 {
            break;
        }
        crc = crc32_update(crc, &buf[..n]);
        total = total.checked_add(n as u64).ok_or_else(|| "ZIP entry size overflow".to_string())?;
        if total > MAX_UPLOAD_BYTES {
            return Err("ZIP archive exceeds maximum allowed size".to_string());
        }
    }
    Ok((total, !crc))
}

#[allow(clippy::too_many_arguments)]
fn collect_recursive(
    canon_root: &Path,
    dir: &Path,
    rel_prefix: &str,
    depth: usize,
    sandbox_files: bool,
    running_bytes: &mut u64,
    scan_buf: &mut [u8],
    out: &mut Vec<ZipEntryMeta>,
) -> Result<(), String> {
    if depth > MAX_ZIP_DEPTH {
        return Err("directory nesting exceeds maximum ZIP depth".to_string());
    }
    let read_dir = fs::read_dir(dir).map_err(|e| format!("failed reading directory for ZIP: {e}"))?;
    let mut children: Vec<(String, PathBuf)> = Vec::new();
    for item in read_dir {
        let entry = item.map_err(|e| format!("failed reading directory entry for ZIP: {e}"))?;
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        if !(raw_name.starts_with('.') && raw_name.ends_with(".part")) {
            children.push((raw_name, entry.path()));
        }
    }
    children.sort_by(|a, b| a.0.cmp(&b.0));

    for (raw_name, path) in children {
        let Ok(sym_meta) = fs::symlink_metadata(&path) else { continue };
        // Skip symlinks to prevent traversal escapes and directory cycles.
        if sym_meta.file_type().is_symlink() {
            continue;
        }
        if sandbox_files {
            let canon = path.canonicalize().map_err(|e| format!("failed to canonicalize ZIP entry: {e}"))?;
            if !canon.starts_with(canon_root) {
                return Err("ZIP entry escapes sandbox directory".to_string());
            }
        }
        let clean_seg = sanitize_file_name(&raw_name);
        let rel_path = if rel_prefix.is_empty() { clean_seg } else { format!("{rel_prefix}/{clean_seg}") };
        if has_forbidden_traversal(&rel_path) || rel_path.len() > usize::from(u16::MAX) - 1 {
            return Err("invalid relative path inside ZIP directory".to_string());
        }
        if out.len() >= MAX_ZIP_ENTRIES {
            return Err("directory contains too many entries for ZIP download".to_string());
        }
        if sym_meta.is_dir() {
            out.push(ZipEntryMeta { zip_name: format!("{rel_path}/"), source_path: None, is_dir: true, size: 0, crc32: 0 });
            collect_recursive(canon_root, &path, &rel_path, depth + 1, sandbox_files, running_bytes, scan_buf, out)?;
        } else if sym_meta.is_file() {
            let (size, crc32) = scan_file_crc_and_size(&path, scan_buf)?;
            *running_bytes = running_bytes.checked_add(size).ok_or_else(|| "ZIP total size overflow".to_string())?;
            if *running_bytes > MAX_UPLOAD_BYTES {
                return Err("ZIP archive exceeds maximum allowed size".to_string());
            }
            out.push(ZipEntryMeta { zip_name: rel_path, source_path: Some(path), is_dir: false, size, crc32 });
        }
    }
    Ok(())
}

pub(crate) fn collect_zip_entries(
    canon_root: &Path,
    canon_dir: &Path,
    sandbox_files: bool,
) -> Result<Vec<ZipEntryMeta>, String> {
    let mut entries = Vec::new();
    let mut running_bytes = 0u64;
    let mut scan_buf = vec![0u8; CRC_SCAN_BUF_BYTES];
    collect_recursive(canon_root, canon_dir, "", 0, sandbox_files, &mut running_bytes, &mut scan_buf, &mut entries)?;
    Ok(entries)
}

pub(crate) fn build_local_header(name_bytes: &[u8], crc32: u32, size_u32: u32) -> Result<Vec<u8>, String> {
    let name_len = u16::try_from(name_bytes.len()).map_err(|_| "ZIP entry name too long".to_string())?;
    let mut hdr = Vec::with_capacity(30 + name_bytes.len());
    hdr.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    hdr.extend_from_slice(&20u16.to_le_bytes());
    hdr.extend_from_slice(&UTF8_EFS_FLAG.to_le_bytes());
    hdr.extend_from_slice(&0u16.to_le_bytes()); // STORE (0)
    hdr.extend_from_slice(&0u16.to_le_bytes());
    hdr.extend_from_slice(&DOS_MIN_VALID_DATE.to_le_bytes());
    hdr.extend_from_slice(&crc32.to_le_bytes());
    hdr.extend_from_slice(&size_u32.to_le_bytes());
    hdr.extend_from_slice(&size_u32.to_le_bytes());
    hdr.extend_from_slice(&name_len.to_le_bytes());
    hdr.extend_from_slice(&0u16.to_le_bytes());
    hdr.extend_from_slice(name_bytes);
    Ok(hdr)
}

pub(crate) fn append_central_header(
    cd: &mut Vec<u8>,
    name_bytes: &[u8],
    crc32: u32,
    size_u32: u32,
    is_dir: bool,
    local_offset_u32: u32,
) -> Result<(), String> {
    let name_len = u16::try_from(name_bytes.len()).map_err(|_| "ZIP entry name too long".to_string())?;
    let ext_attr: u32 = if is_dir { (0o040755u32 << 16) | 0x10 } else { 0o100644u32 << 16 };
    cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    cd.extend_from_slice(&0x0314u16.to_le_bytes());
    cd.extend_from_slice(&20u16.to_le_bytes());
    cd.extend_from_slice(&UTF8_EFS_FLAG.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes()); // STORE (0)
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&DOS_MIN_VALID_DATE.to_le_bytes());
    cd.extend_from_slice(&crc32.to_le_bytes());
    cd.extend_from_slice(&size_u32.to_le_bytes());
    cd.extend_from_slice(&size_u32.to_le_bytes());
    cd.extend_from_slice(&name_len.to_le_bytes());
    cd.extend_from_slice(&[0u8; 8]); // extra len, comment len, disk start, internal attrs
    cd.extend_from_slice(&ext_attr.to_le_bytes());
    cd.extend_from_slice(&local_offset_u32.to_le_bytes());
    cd.extend_from_slice(name_bytes);
    Ok(())
}

pub(crate) fn append_eocd(cd_buf: &mut Vec<u8>, entry_count: u16, cd_size_u32: u32, cd_offset_u32: u32) {
    cd_buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    cd_buf.extend_from_slice(&[0u8; 4]); // disk numbers
    cd_buf.extend_from_slice(&entry_count.to_le_bytes());
    cd_buf.extend_from_slice(&entry_count.to_le_bytes());
    cd_buf.extend_from_slice(&cd_size_u32.to_le_bytes());
    cd_buf.extend_from_slice(&cd_offset_u32.to_le_bytes());
    cd_buf.extend_from_slice(&0u16.to_le_bytes());
}
