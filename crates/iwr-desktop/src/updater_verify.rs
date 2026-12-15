use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use crate::updater_install::remove_best_effort;
use std::io::Read;
use std::path::Path;

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

pub const DEFAULT_UPDATER_PUBLIC_KEY: Option<&str> = option_env!("IWR_UPDATER_PUBLIC_KEY");
pub const SHA256SUMS_ASSET_NAME: &str = "SHA256SUMS.txt";
pub const SHA256SUMS_SIG_ASSET_NAME: &str = "SHA256SUMS.txt.sig";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PreIdent {
    Numeric(u64),
    AlphaNumeric(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pre: Vec<PreIdent>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let s = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
        if s.is_empty() {
            return Err("empty version string".to_string());
        }
        let (core_pre, build_opt) = s.split_once('+').map_or((s, None), |(l, b)| (l, Some(b)));
        if build_opt.is_some_and(|b| b.is_empty() || b.split('.').any(|p| !is_ident_chars(p))) {
            return Err(format!("invalid semver build metadata in '{raw}'"));
        }
        let (core, pre_opt) = core_pre.split_once('-').map_or((core_pre, None), |(l, p)| (l, Some(p)));
        let mut parts = core.split('.');
        let major = parse_core_num(parts.next(), raw)?;
        let minor = parse_core_num(parts.next(), raw)?;
        let patch = parse_core_num(parts.next(), raw)?;
        if parts.next().is_some() {
            return Err(format!("invalid semver core '{raw}'"));
        }
        let mut pre = Vec::new();
        if let Some(pre_str) = pre_opt {
            if pre_str.is_empty() {
                return Err(format!("empty semver pre-release in '{raw}'"));
            }
            for seg in pre_str.split('.') {
                if !is_ident_chars(seg) {
                    return Err(format!("invalid semver pre-release segment '{seg}'"));
                }
                if seg.bytes().all(|b| b.is_ascii_digit()) {
                    if seg.len() > 1 && seg.starts_with('0') {
                        return Err(format!("leading zero in numeric pre-release '{seg}'"));
                    }
                    pre.push(PreIdent::Numeric(
                        seg.parse::<u64>().map_err(|_| format!("overflow in '{seg}'"))?,
                    ));
                } else {
                    pre.push(PreIdent::AlphaNumeric(seg.to_string()));
                }
            }
        }
        Ok(Self { major, minor, patch, pre })
    }

    pub fn normalized(&self) -> String {
        self.to_string()
    }
}

fn is_ident_chars(seg: &str) -> bool {
    !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn parse_core_num(seg: Option<&str>, full: &str) -> Result<u64, String> {
    let s = seg.ok_or_else(|| format!("invalid semver '{full}'"))?;
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
        return Err(format!("invalid numeric component '{s}' in '{full}'"));
    }
    s.parse::<u64>().map_err(|_| format!("semver numeric overflow in '{full}'"))
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        for (idx, ident) in self.pre.iter().enumerate() {
            f.write_str(if idx == 0 { "-" } else { "." })?;
            match ident {
                PreIdent::Numeric(n) => write!(f, "{n}")?,
                PreIdent::AlphaNumeric(s) => f.write_str(s)?,
            }
        }
        Ok(())
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        let core_cmp = (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch));
        if core_cmp != Ordering::Equal {
            return core_cmp;
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self.pre.cmp(&other.pre),
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub fn decode_hex_fixed<const N: usize>(hex_str: &str) -> Result<[u8; N], String> {
    let bytes = hex_str.as_bytes();
    let expected_len = N.saturating_mul(2);
    if bytes.len() != expected_len {
        return Err(format!("expected {expected_len} hex chars, got {}", bytes.len()));
    }
    let mut out = [0u8; N];
    for (idx, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[idx * 2]).ok_or_else(|| "invalid hex character".to_string())?;
        let lo = hex_nibble(bytes[idx * 2 + 1]).ok_or_else(|| "invalid hex character".to_string())?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn parse_sha256_sums(raw: &[u8]) -> Result<BTreeMap<String, [u8; 32]>, String> {
    let text = std::str::from_utf8(raw).map_err(|_| "SHA256SUMS.txt is not valid UTF-8".to_string())?;
    let mut map = BTreeMap::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if line.len() < 66 || !line.is_char_boundary(64) {
            return Err(format!("malformed SHA256SUMS.txt line {}", idx + 1));
        }
        let (hex_part, rest) = line.split_at(64);
        let digest = decode_hex_fixed::<32>(hex_part)
            .map_err(|_| format!("invalid SHA-256 hex on line {}", idx + 1))?;
        if !rest.starts_with([' ', '\t']) {
            return Err(format!("missing separator in SHA256SUMS.txt line {}", idx + 1));
        }
        let trimmed = rest.trim_start_matches([' ', '\t']);
        let name = trimmed.strip_prefix('*').unwrap_or(trimmed).trim();
        if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
            return Err(format!("invalid filename '{name}' in SHA256SUMS.txt"));
        }
        map.insert(name.to_string(), digest);
    }
    if map.is_empty() {
        return Err("SHA256SUMS.txt contains no checksum entries".to_string());
    }
    Ok(map)
}

pub fn verify_staged_file_sha256(path: &Path, expected: &[u8; 32]) -> Result<(), String> {
    let mut file = File::open(path).map_err(|err| {
        remove_best_effort(path);
        format!("failed opening staged download {}: {err}", path.display())
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            remove_best_effort(path);
            format!("failed reading staged download {}: {err}", path.display())
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    drop(file);
    let actual: [u8; 32] = hasher.finalize().into();
    if &actual != expected {
        remove_best_effort(path);
        return Err("SHA-256 checksum mismatch for downloaded update asset".to_string());
    }
    Ok(())
}

pub fn verify_ed25519_detached(sums_bytes: &[u8], sig_bytes: &[u8], public_key_hex: &str) -> Result<(), String> {
    let pk_raw = decode_hex_fixed::<32>(public_key_hex.trim())
        .map_err(|_| "invalid IWR_UPDATER_PUBLIC_KEY (expected 64 hex chars)".to_string())?;
    let verifying_key = VerifyingKey::from_bytes(&pk_raw)
        .map_err(|e| format!("invalid Ed25519 updater public key: {e}"))?;
    let sig_raw: [u8; 64] = if sig_bytes.len() == 64 {
        let mut arr = [0u8; 64];
        arr.copy_from_slice(sig_bytes);
        arr
    } else {
        let sig_text = std::str::from_utf8(sig_bytes)
            .map_err(|_| "invalid SHA256SUMS.txt.sig encoding".to_string())?;
        decode_hex_fixed::<64>(sig_text.trim())
            .map_err(|_| "invalid SHA256SUMS.txt.sig (expected 128 hex chars or 64 raw bytes)".to_string())?
    };
    let signature = Signature::from_bytes(&sig_raw);
    verifying_key
        .verify_strict(sums_bytes, &signature)
        .map_err(|e| format!("Ed25519 signature verification failed for SHA256SUMS.txt: {e}"))
}
