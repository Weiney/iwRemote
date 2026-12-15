use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use crate::updater_install::remove_best_effort;
use tokio::net::TcpStream;
use url::{Host, Url};

pub const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CHECKSUM_BYTES: usize = 256 * 1024;
pub const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportPolicy {
    pub allow_loopback_http: bool,
}

struct ParsedHeaders {
    status: u16,
    content_length: Option<usize>,
    location: Option<String>,
}

pub fn validate_update_url(raw: &str, policy: TransportPolicy) -> Result<Url, String> {
    let parsed = Url::parse(raw).map_err(|e| format!("invalid update URL '{raw}': {e}"))?;
    match parsed.scheme() {
        "https" if parsed.host().is_some() => Ok(parsed),
        "https" => Err(format!("missing host in HTTPS URL '{raw}'")),
        "http" => {
            let is_loopback = match parsed.host() {
                Some(Host::Ipv4(ip)) => ip.is_loopback(),
                Some(Host::Ipv6(ip)) => ip.is_loopback(),
                Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
                None => false,
            };
            if !is_loopback {
                return Err("plaintext http:// update URLs are rejected for non-loopback hosts".to_string());
            }
            if !policy.allow_loopback_http {
                return Err("loopback http:// update URLs require IWR_UPDATER_API_URL".to_string());
            }
            Ok(parsed)
        }
        other => Err(format!("unsupported update URL scheme '{other}'")),
    }
}

pub async fn fetch_bytes(raw_url: &str, max_bytes: usize, policy: TransportPolicy) -> Result<Vec<u8>, String> {
    fetch_target(raw_url, max_bytes, (None, policy)).await
}

pub async fn download_to_path(raw_url: &str, dest: &Path, policy: TransportPolicy) -> Result<u64, String> {
    fetch_target(raw_url, MAX_ASSET_BYTES, (Some(dest), policy)).await.map(|_| ())?;
    fs::metadata(dest).map(|m| m.len()).map_err(|e| format!("missing downloaded asset: {e}"))
}

async fn fetch_target(raw_url: &str, max_bytes: usize, (dest, policy): (Option<&Path>, TransportPolicy)) -> Result<Vec<u8>, String> {
    let mut current = validate_update_url(raw_url, policy)?;
    for _ in 0..=MAX_REDIRECTS {
        if current.scheme() == "https" {
            return curl_run(current.as_str(), max_bytes, dest).await;
        }
        let (mut stream, hdrs, initial) = open_loopback_request(&current).await?;
        if matches!(hdrs.status, 301 | 302 | 303 | 307 | 308) {
            let loc = hdrs.location.ok_or_else(|| format!("HTTP {} missing Location", hdrs.status))?;
            let joined = current.join(&loc).map_err(|e| format!("invalid Location '{loc}': {e}"))?;
            current = validate_update_url(joined.as_str(), policy)?;
            continue;
        }
        if hdrs.status != 200 {
            return Err(format!("HTTP {} from {current}", hdrs.status));
        }
        if hdrs.content_length.is_some_and(|n| n > max_bytes) || initial.len() > max_bytes {
            return Err(format!("HTTP payload exceeds {max_bytes} byte limit"));
        }
        let res = read_http_body(&mut stream, initial, (hdrs.content_length, max_bytes, dest)).await;
        if res.is_err() {
            if let Some(p) = dest { remove_best_effort(p); }
        }
        return res;
    }
    if let Some(p) = dest { remove_best_effort(p); }
    Err("too many HTTP redirects".to_string())
}

async fn read_http_body(
    stream: &mut TcpStream,
    initial: Vec<u8>,
    (expected_len, max_bytes, dest): (Option<usize>, usize, Option<&Path>),
) -> Result<Vec<u8>, String> {
    let mut total = initial.len();
    let (mut file, mut mem) = match dest {
        Some(p) => {
            let mut f = tokio::fs::File::create(p).await.map_err(|e| format!("failed creating {}: {e}", p.display()))?;
            if !initial.is_empty() { f.write_all(&initial).await.map_err(|e| format!("failed writing staged asset: {e}"))?; }
            (Some(f), Vec::new())
        }
        None => (None, initial),
    };
    let mut tmp = [0u8; 65536];
    while expected_len.is_none_or(|cl| total < cl) {
        let n = read_timed(stream, &mut tmp).await?;
        if n == 0 { break; }
        total = total.saturating_add(n);
        if total > max_bytes { return Err(format!("HTTP payload exceeds {max_bytes} byte limit")); }
        if let Some(ref mut f) = file {
            f.write_all(&tmp[..n]).await.map_err(|e| format!("failed writing staged asset: {e}"))?;
        } else {
            mem.extend_from_slice(&tmp[..n]);
        }
    }
    if let Some(ref mut f) = file { f.flush().await.map_err(|e| format!("failed flushing staged asset: {e}"))?; }
    if expected_len.is_some_and(|cl| total != cl) { return Err("truncated HTTP response body".to_string()); }
    Ok(mem)
}

async fn read_timed(stream: &mut TcpStream, buf: &mut [u8]) -> Result<usize, String> {
    tokio::time::timeout(Duration::from_secs(30), stream.read(buf))
        .await
        .map_err(|_| "HTTP read timed out".to_string())?
        .map_err(|e| format!("HTTP read error: {e}"))
}

async fn curl_run(url: &str, max_bytes: usize, dest: Option<&Path>) -> Result<Vec<u8>, String> {
    let timeout = if dest.is_some() { "300" } else { "45" };
    let max_str = max_bytes.to_string();
    let ua = format!("User-Agent: iwRemote/{}", env!("CARGO_PKG_VERSION"));
    let mut args: Vec<String> = [
        "--fail", "--silent", "--show-error", "--location", "--proto", "=https", "--proto-redir", "=https",
        "--max-time", timeout, "--max-filesize", &max_str, "-H", "Accept: application/vnd.github+json", "-H", &ua,
    ].into_iter().map(String::from).collect();
    let dest_owned = dest.map(Path::to_path_buf);
    if let Some(ref d) = dest_owned {
        args.extend(["-o".to_string(), d.to_string_lossy().into_owned()]);
    }
    args.push(url.to_string());
    let out = tokio::task::spawn_blocking(move || spawn_os_curl(&args))
        .await
        .map_err(|e| format!("curl task failed: {e}"))?
        .map_err(|e| format!("failed invoking OS curl: {e}"))?;
    if !out.status.success() {
        if let Some(ref d) = dest_owned { remove_best_effort(d); }
        return Err(format!("HTTPS fetch failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    if let Some(ref d) = dest_owned {
        let len = fs::metadata(d).map_err(|e| format!("missing downloaded asset: {e}"))?.len();
        if len > u64::try_from(max_bytes).unwrap_or(u64::MAX) {
            remove_best_effort(d);
            return Err(format!("downloaded asset exceeds {max_bytes} byte limit"));
        }
        return Ok(Vec::new());
    }
    if out.stdout.len() > max_bytes {
        return Err(format!("HTTPS payload exceeds {max_bytes} byte limit"));
    }
    Ok(out.stdout)
}

fn spawn_os_curl(args: &[String]) -> io::Result<Output> {
    let run = |bin: &str| {
        let mut cmd = Command::new(bin);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        { std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); }
        cmd.output()
    };
    #[cfg(windows)]
    return match run("curl.exe") { Err(e) if e.kind() == io::ErrorKind::NotFound => run("curl"), r => r };
    #[cfg(not(windows))]
    run("curl")
}

async fn open_loopback_request(url: &Url) -> Result<(TcpStream, ParsedHeaders, Vec<u8>), String> {
    let port = url.port_or_known_default().unwrap_or(80);
    let conn = async {
        match url.host() {
            Some(Host::Ipv4(ip)) if ip.is_loopback() => TcpStream::connect((ip, port)).await,
            Some(Host::Ipv6(ip)) if ip.is_loopback() => TcpStream::connect((ip, port)).await,
            Some(Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") => TcpStream::connect(("localhost", port)).await,
            _ => Err(io::Error::new(io::ErrorKind::PermissionDenied, "non-loopback host")),
        }
    };
    let mut stream = tokio::time::timeout(Duration::from_secs(15), conn)
        .await
        .map_err(|_| format!("timeout connecting to {url}"))?
        .map_err(|e| format!("failed connecting to {url}: {e}"))?;
    let host_raw = url.host_str().unwrap_or("127.0.0.1");
    let host_hdr = if port == 80 { host_raw.to_string() } else { format!("{host_raw}:{port}") };
    let path = if url.path().is_empty() { "/" } else { url.path() };
    let target = url.query().map_or_else(|| path.to_string(), |q| format!("{path}?{q}"));
    let req = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_hdr}\r\nAccept: application/vnd.github+json\r\nUser-Agent: iwRemote/{}\r\nConnection: close\r\n\r\n",
        env!("CARGO_PKG_VERSION")
    );
    stream.write_all(req.as_bytes()).await.map_err(|e| format!("HTTP write failed: {e}"))?;
    let (mut buf, mut tmp) = (Vec::with_capacity(4096), [0u8; 4096]);
    let end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") { break pos; }
        if buf.len() >= MAX_HEADER_BYTES { return Err("HTTP response headers exceed 64 KiB limit".to_string()); }
        let n = read_timed(&mut stream, &mut tmp).await?;
        if n == 0 { return Err("unexpected EOF reading HTTP response headers".to_string()); }
        buf.extend_from_slice(&tmp[..n]);
    };
    let hdr_text = std::str::from_utf8(&buf[..end]).map_err(|_| "invalid UTF-8 in HTTP headers".to_string())?;
    Ok((stream, parse_http_headers(hdr_text)?, buf[end + 4..].to_vec()))
}

fn parse_http_headers(raw: &str) -> Result<ParsedHeaders, String> {
    let mut lines = raw.split("\r\n");
    let status_line = lines.next().ok_or_else(|| "missing HTTP status line".to_string())?;
    let code_str = status_line.split_whitespace().nth(1).ok_or_else(|| "malformed HTTP status line".to_string())?;
    let status = code_str.parse::<u16>().map_err(|_| format!("invalid HTTP status '{code_str}'"))?;
    let (mut content_length, mut location) = (None, None);
    for line in lines {
        let Some((name, val)) = line.split_once(':') else { continue };
        let v = val.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(v.parse::<usize>().map_err(|_| "invalid Content-Length".to_string())?);
        } else if name.eq_ignore_ascii_case("location") {
            location = Some(v.to_string());
        }
    }
    Ok(ParsedHeaders { status, content_length, location })
}
