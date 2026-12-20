use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::updater_install::remove_best_effort;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::{Host, Url};

pub const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_CHECKSUM_BYTES: usize = 256 * 1024;
pub const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 4 * 1024;
const MAX_REDIRECTS: usize = 5;

pub const ALLOWED_GITHUB_RELEASE_HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "objects-origin.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

static HDR_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportPolicy {
    pub allow_loopback_http: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHeaders {
    pub status: u16,
    pub content_length: Option<usize>,
    pub location: Option<String>,
    pub etag: Option<String>,
    pub rate_limit_remaining: Option<u64>,
    pub rate_limit_reset: Option<u64>,
    pub retry_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpHopResponse {
    pub url: Url,
    pub headers: ParsedHeaders,
    pub body: Vec<u8>,
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        remove_best_effort(&self.0);
    }
}

pub fn is_allowed_github_host(host: &str) -> bool {
    ALLOWED_GITHUB_RELEASE_HOSTS
        .iter()
        .any(|allowed| host.eq_ignore_ascii_case(allowed))
}

fn is_github_api_host(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("api.github.com"))
}

pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.port_or_known_default() == b.port_or_known_default()
        && match (a.host_str(), b.host_str()) {
            (Some(ha), Some(hb)) => ha.eq_ignore_ascii_case(hb),
            _ => false,
        }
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
                return Err(
                    "plaintext http:// update URLs are rejected for non-loopback hosts".to_string(),
                );
            }
            if !policy.allow_loopback_http {
                return Err("loopback http:// update URLs require IWR_UPDATER_API_URL".to_string());
            }
            Ok(parsed)
        }
        other => Err(format!("unsupported update URL scheme '{other}'")),
    }
}

pub fn validate_redirect_target(
    from: &Url,
    location: &str,
    policy: TransportPolicy,
) -> Result<Url, String> {
    let joined = from
        .join(location)
        .map_err(|e| format!("invalid redirect Location '{location}': {e}"))?;
    let target = validate_update_url(joined.as_str(), policy)?;
    if from.scheme().eq_ignore_ascii_case("https") && !target.scheme().eq_ignore_ascii_case("https")
    {
        return Err(format!(
            "refused HTTPS-to-{} redirect to '{}'",
            target.scheme(),
            target
        ));
    }
    let from_host = from
        .host_str()
        .ok_or_else(|| format!("missing host in source URL '{from}'"))?;
    let target_host = target
        .host_str()
        .ok_or_else(|| format!("missing host in redirect target '{target}'"))?;
    let host_allowed = if is_allowed_github_host(from_host) {
        is_allowed_github_host(target_host)
    } else {
        from_host.eq_ignore_ascii_case(target_host)
    };
    if !host_allowed {
        return Err(format!(
            "redirect target host '{target_host}' is not allowed from '{from_host}'"
        ));
    }
    Ok(target)
}

pub async fn fetch_once(
    raw_url: &str,
    max_bytes: usize,
    policy: TransportPolicy,
    extra_headers: &[(&str, &str)],
) -> Result<HttpHopResponse, String> {
    let url = validate_update_url(raw_url, policy)?;
    fetch_hop(&url, max_bytes, None, extra_headers).await
}

pub async fn fetch_bytes(
    raw_url: &str,
    max_bytes: usize,
    policy: TransportPolicy,
) -> Result<Vec<u8>, String> {
    fetch_target(raw_url, max_bytes, (None, policy), &[])
        .await
        .map(|resp| resp.body)
}

pub async fn fetch_bytes_with_headers(
    raw_url: &str,
    max_bytes: usize,
    policy: TransportPolicy,
    extra_headers: &[(&str, &str)],
) -> Result<HttpHopResponse, String> {
    fetch_target(raw_url, max_bytes, (None, policy), extra_headers).await
}

pub async fn download_to_path(
    raw_url: &str,
    dest: &Path,
    policy: TransportPolicy,
) -> Result<u64, String> {
    fetch_target(raw_url, MAX_ASSET_BYTES, (Some(dest), policy), &[]).await?;
    fs::metadata(dest)
        .map(|m| m.len())
        .map_err(|e| format!("missing downloaded asset: {e}"))
}

async fn fetch_target(
    raw_url: &str,
    max_bytes: usize,
    (dest, policy): (Option<&Path>, TransportPolicy),
    extra_headers: &[(&str, &str)],
) -> Result<HttpHopResponse, String> {
    let mut current = validate_update_url(raw_url, policy)?;
    for _ in 0..=MAX_REDIRECTS {
        let hop = fetch_hop(&current, max_bytes, dest, extra_headers).await?;
        let status = hop.headers.status;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(p) = dest {
                remove_best_effort(p);
            }
            let loc = hop
                .headers
                .location
                .as_deref()
                .ok_or_else(|| format!("HTTP {status} missing Location header"))?;
            current = validate_redirect_target(&current, loc, policy)?;
            continue;
        }
        if status == 304 && dest.is_none() {
            return Ok(hop);
        }
        if status != 200 {
            if let Some(p) = dest {
                remove_best_effort(p);
            }
            return Err(format_http_error(
                &current,
                &hop.headers,
                &hop.body,
                now_epoch_secs(),
            ));
        }
        return Ok(hop);
    }
    if let Some(p) = dest {
        remove_best_effort(p);
    }
    Err("too many HTTP redirects".to_string())
}

async fn fetch_hop(
    url: &Url,
    max_bytes: usize,
    dest: Option<&Path>,
    extra_headers: &[(&str, &str)],
) -> Result<HttpHopResponse, String> {
    if url.scheme().eq_ignore_ascii_case("https") {
        return curl_run_hop(url, max_bytes, dest, extra_headers).await;
    }
    let (mut stream, hdrs, initial) = open_loopback_request(url, extra_headers).await?;
    if matches!(hdrs.status, 301 | 302 | 303 | 304 | 307 | 308) {
        return Ok(HttpHopResponse {
            url: url.clone(),
            headers: hdrs,
            body: Vec::new(),
        });
    }
    if hdrs.status != 200 {
        let body = read_error_body(&mut stream, initial, hdrs.content_length).await;
        return Ok(HttpHopResponse {
            url: url.clone(),
            headers: hdrs,
            body,
        });
    }
    if hdrs.content_length.is_some_and(|n| n > max_bytes) || initial.len() > max_bytes {
        return Err(format!("HTTP payload exceeds {max_bytes} byte limit"));
    }
    let res = read_http_body(&mut stream, initial, (hdrs.content_length, max_bytes, dest)).await;
    match res {
        Ok(body) => Ok(HttpHopResponse {
            url: url.clone(),
            headers: hdrs,
            body,
        }),
        Err(err) => {
            if let Some(p) = dest {
                remove_best_effort(p);
            }
            Err(err)
        }
    }
}

async fn read_error_body(
    stream: &mut TcpStream,
    mut initial: Vec<u8>,
    expected_len: Option<usize>,
) -> Vec<u8> {
    if initial.len() >= MAX_ERROR_BODY_BYTES {
        initial.truncate(MAX_ERROR_BODY_BYTES);
        return initial;
    }
    let limit = expected_len.map_or(MAX_ERROR_BODY_BYTES, |cl| cl.min(MAX_ERROR_BODY_BYTES));
    let mut tmp = vec![0u8; 1024];
    while initial.len() < limit {
        match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
            Ok(Ok(n)) => {
                let take = n.min(limit - initial.len());
                initial.extend_from_slice(&tmp[..take]);
            }
        }
    }
    initial
}

async fn read_http_body(
    stream: &mut TcpStream,
    initial: Vec<u8>,
    (expected_len, max_bytes, dest): (Option<usize>, usize, Option<&Path>),
) -> Result<Vec<u8>, String> {
    let mut total = initial.len();
    let (mut file, mut mem) = match dest {
        Some(p) => {
            let mut f = tokio::fs::File::create(p)
                .await
                .map_err(|e| format!("failed creating {}: {e}", p.display()))?;
            if !initial.is_empty() {
                f.write_all(&initial)
                    .await
                    .map_err(|e| format!("failed writing staged asset: {e}"))?;
            }
            (Some(f), Vec::new())
        }
        None => (None, initial),
    };
    let mut tmp = vec![0u8; 65536];
    while expected_len.is_none_or(|cl| total < cl) {
        let n = read_timed(stream, &mut tmp).await?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n);
        if total > max_bytes {
            return Err(format!("HTTP payload exceeds {max_bytes} byte limit"));
        }
        if let Some(f) = &mut file {
            f.write_all(&tmp[..n])
                .await
                .map_err(|e| format!("failed writing staged asset: {e}"))?;
        } else {
            mem.extend_from_slice(&tmp[..n]);
        }
    }
    if let Some(f) = &mut file {
        f.flush()
            .await
            .map_err(|e| format!("failed flushing staged asset: {e}"))?;
    }
    if expected_len.is_some_and(|cl| total != cl) {
        return Err("truncated HTTP response body".to_string());
    }
    Ok(mem)
}

async fn read_timed(stream: &mut TcpStream, buf: &mut [u8]) -> Result<usize, String> {
    tokio::time::timeout(Duration::from_secs(30), stream.read(buf))
        .await
        .map_err(|_| "HTTP read timed out".to_string())?
        .map_err(|e| format!("HTTP read error: {e}"))
}

async fn curl_run_hop(
    url: &Url,
    max_bytes: usize,
    dest: Option<&Path>,
    extra_headers: &[(&str, &str)],
) -> Result<HttpHopResponse, String> {
    let timeout = if dest.is_some() { "300" } else { "45" };
    let max_str = max_bytes.to_string();
    let ua = format!("User-Agent: iwRemote/{}", env!("CARGO_PKG_VERSION"));
    let hdr_seq = HDR_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let hdr_path = std::env::temp_dir().join(format!(
        "iwr-updater-hdr-{}-{hdr_seq}.txt",
        std::process::id()
    ));
    let _hdr_guard = TempFileGuard(hdr_path.clone());

    let mut args: Vec<String> = [
        "--silent",
        "--show-error",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-time",
        timeout,
        "--max-filesize",
        &max_str,
        "--dump-header",
        &hdr_path.to_string_lossy(),
        "-H",
        &ua,
    ]
    .into_iter()
    .map(String::from)
    .collect();

    if is_github_api_host(url) {
        args.extend([
            "-H".to_string(),
            "Accept: application/vnd.github+json".to_string(),
        ]);
    }
    for (k, v) in extra_headers {
        args.extend(["-H".to_string(), format!("{k}: {v}")]);
    }

    let dest_owned = dest.map(Path::to_path_buf);
    if let Some(d) = &dest_owned {
        args.extend(["-o".to_string(), d.to_string_lossy().into_owned()]);
    }
    args.push(url.as_str().to_string());

    let out = tokio::task::spawn_blocking(move || spawn_os_curl(&args))
        .await
        .map_err(|e| format!("curl task failed: {e}"))?
        .map_err(|e| format!("failed invoking OS curl: {e}"))?;

    if !out.status.success() {
        if let Some(d) = &dest_owned {
            remove_best_effort(d);
        }
        return Err(format!(
            "HTTPS fetch failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    let hdr_raw = read_bounded_file(&hdr_path, MAX_HEADER_BYTES)?;
    let hdr_text =
        std::str::from_utf8(&hdr_raw).map_err(|_| "invalid UTF-8 in HTTPS response headers")?;
    let headers = parse_last_http_headers(hdr_text)?;

    if matches!(headers.status, 301 | 302 | 303 | 304 | 307 | 308) {
        if let Some(d) = &dest_owned {
            remove_best_effort(d);
        }
        return Ok(HttpHopResponse {
            url: url.clone(),
            headers,
            body: Vec::new(),
        });
    }

    if headers.status != 200 {
        let body = if let Some(d) = &dest_owned {
            let err_bytes = read_bounded_file(d, MAX_ERROR_BODY_BYTES).unwrap_or_default();
            remove_best_effort(d);
            err_bytes
        } else {
            let mut b = out.stdout;
            b.truncate(MAX_ERROR_BODY_BYTES);
            b
        };
        return Ok(HttpHopResponse {
            url: url.clone(),
            headers,
            body,
        });
    }

    if let Some(d) = &dest_owned {
        let len = fs::metadata(d)
            .map_err(|e| format!("missing downloaded asset: {e}"))?
            .len();
        if len > u64::try_from(max_bytes).unwrap_or(u64::MAX) {
            remove_best_effort(d);
            return Err(format!("downloaded asset exceeds {max_bytes} byte limit"));
        }
        return Ok(HttpHopResponse {
            url: url.clone(),
            headers,
            body: Vec::new(),
        });
    }

    if out.stdout.len() > max_bytes {
        return Err(format!("HTTPS payload exceeds {max_bytes} byte limit"));
    }
    Ok(HttpHopResponse {
        url: url.clone(),
        headers,
        body: out.stdout,
    })
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let file =
        File::open(path).map_err(|e| format!("failed reading {}: {e}", path.display()))?;
    let mut buf = Vec::new();
    file.take(u64::try_from(max_bytes.saturating_add(1)).unwrap_or(u64::MAX))
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
    }
    Ok(buf)
}

fn spawn_os_curl(args: &[String]) -> io::Result<Output> {
    let run = |bin: &str| {
        let mut cmd = Command::new(bin);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
        }
        cmd.output()
    };
    #[cfg(windows)]
    return match run("curl.exe") {
        Err(e) if e.kind() == io::ErrorKind::NotFound => run("curl"),
        r => r,
    };
    #[cfg(not(windows))]
    run("curl")
}

async fn open_loopback_request(
    url: &Url,
    extra_headers: &[(&str, &str)],
) -> Result<(TcpStream, ParsedHeaders, Vec<u8>), String> {
    let port = url.port_or_known_default().unwrap_or(80);
    let conn = async {
        match url.host() {
            Some(Host::Ipv4(ip)) if ip.is_loopback() => TcpStream::connect((ip, port)).await,
            Some(Host::Ipv6(ip)) if ip.is_loopback() => TcpStream::connect((ip, port)).await,
            Some(Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") => {
                TcpStream::connect(("localhost", port)).await
            }
            _ => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "non-loopback host",
            )),
        }
    };
    let mut stream = tokio::time::timeout(Duration::from_secs(15), conn)
        .await
        .map_err(|_| format!("timeout connecting to {url}"))?
        .map_err(|e| format!("failed connecting to {url}: {e}"))?;
    let host_raw = url.host_str().unwrap_or("127.0.0.1");
    let host_hdr = if port == 80 {
        host_raw.to_string()
    } else {
        format!("{host_raw}:{port}")
    };
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    let target = url
        .query()
        .map_or_else(|| path.to_string(), |q| format!("{path}?{q}"));
    let mut req = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: iwRemote/{}\r\nConnection: close\r\n",
        env!("CARGO_PKG_VERSION")
    );
    for (k, v) in extra_headers {
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("HTTP write failed: {e}"))?;
    let (mut buf, mut tmp) = (Vec::with_capacity(4096), vec![0u8; 4096]);
    let end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err("HTTP response headers exceed 64 KiB limit".to_string());
        }
        let n = read_timed(&mut stream, &mut tmp).await?;
        if n == 0 {
            return Err("unexpected EOF reading HTTP response headers".to_string());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let hdr_text = std::str::from_utf8(&buf[..end])
        .map_err(|_| "invalid UTF-8 in HTTP headers".to_string())?;
    Ok((
        stream,
        parse_http_headers(hdr_text)?,
        buf[end + 4..].to_vec(),
    ))
}

pub fn parse_last_http_headers(raw: &str) -> Result<ParsedHeaders, String> {
    let normalized = raw.replace("\r\n", "\n");
    let last_block = normalized
        .split("\n\n")
        .map(str::trim)
        .filter(|block| !block.is_empty() && block.starts_with("HTTP/"))
        .last()
        .ok_or_else(|| "missing HTTP response headers".to_string())?;
    parse_http_headers(last_block)
}

pub fn parse_http_headers(raw: &str) -> Result<ParsedHeaders, String> {
    let mut lines = raw.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| "missing HTTP status line".to_string())?;
    let code_str = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "malformed HTTP status line".to_string())?;
    let status = code_str
        .parse::<u16>()
        .map_err(|_| format!("invalid HTTP status '{code_str}'"))?;
    let mut content_length = None;
    let mut location = None;
    let mut etag = None;
    let mut rate_limit_remaining = None;
    let mut rate_limit_reset = None;
    let mut retry_after = None;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let v = val.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(
                v.parse::<usize>()
                    .map_err(|_| "invalid Content-Length".to_string())?,
            );
        } else if name.eq_ignore_ascii_case("location") {
            location = Some(v.to_string());
        } else if name.eq_ignore_ascii_case("etag") && !v.is_empty() {
            etag = Some(v.to_string());
        } else if name.eq_ignore_ascii_case("x-ratelimit-remaining") {
            rate_limit_remaining = v.parse::<u64>().ok();
        } else if name.eq_ignore_ascii_case("x-ratelimit-reset") {
            rate_limit_reset = v.parse::<u64>().ok();
        } else if name.eq_ignore_ascii_case("retry-after") && !v.is_empty() {
            retry_after = Some(v.to_string());
        }
    }
    Ok(ParsedHeaders {
        status,
        content_length,
        location,
        etag,
        rate_limit_remaining,
        rate_limit_reset,
        retry_after,
    })
}

pub fn format_http_error(
    url: &Url,
    hdrs: &ParsedHeaders,
    body: &[u8],
    now_epoch_secs: u64,
) -> String {
    let host = url.host_str().unwrap_or("update server");
    let detail = extract_error_message(body);
    let body_mentions_rate_limit = detail
        .as_deref()
        .is_some_and(|m| m.to_ascii_lowercase().contains("rate limit"));
    let is_rate_limited = matches!(hdrs.status, 403 | 429)
        && (hdrs.rate_limit_remaining == Some(0)
            || hdrs.retry_after.is_some()
            || body_mentions_rate_limit);

    if is_rate_limited {
        let prefix = if is_allowed_github_host(host) {
            format!("GitHub rate limit exceeded (HTTP {} from {host})", hdrs.status)
        } else {
            format!("rate limit exceeded (HTTP {} from {host})", hdrs.status)
        };
        if let Some(reset_ts) = hdrs.rate_limit_reset {
            let utc_hm = format_utc_hhmm(reset_ts);
            if reset_ts > now_epoch_secs {
                let wait = format_duration_hint(reset_ts - now_epoch_secs);
                return format!("{prefix}; retry in {wait} (resets at {utc_hm} UTC)");
            }
            return format!("{prefix}; quota window reset at {utc_hm} UTC, please retry");
        }
        if let Some(ra) = &hdrs.retry_after {
            if let Ok(secs) = ra.parse::<u64>() {
                return format!("{prefix}; retry after {}", format_duration_hint(secs));
            }
            return format!("{prefix}; retry after {ra}");
        }
        return format!("{prefix}; please retry later or switch network/proxy");
    }

    match hdrs.status {
        403 => match detail {
            Some(msg) => format!("access forbidden (HTTP 403 from {host}): {msg}"),
            None => format!("access forbidden (HTTP 403 from {host})"),
        },
        404 => match detail {
            Some(msg) => format!("update resource not found (HTTP 404 from {host}): {msg}"),
            None => format!("update resource not found (HTTP 404 from {host})"),
        },
        500..=599 => match detail {
            Some(msg) => format!("update server error (HTTP {} from {host}): {msg}", hdrs.status),
            None => format!(
                "update server error (HTTP {} from {host}); please retry later",
                hdrs.status
            ),
        },
        other => match detail {
            Some(msg) => format!("HTTP {other} from {host}: {msg}"),
            None => format!("HTTP {other} from {host}"),
        },
    }
}

fn extract_error_message(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    let slice = &body[..body.len().min(MAX_ERROR_BODY_BYTES)];
    let parsed: serde_json::Value = serde_json::from_slice(slice).ok()?;
    let raw = parsed.get("message").and_then(serde_json::Value::as_str)?;
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_chars(&collapsed, 180))
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn format_duration_hint(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        let mins = secs.div_ceil(60);
        format!("~{mins} min")
    }
}

fn format_utc_hhmm(epoch_secs: u64) -> String {
    let secs_of_day = epoch_secs % 86_400;
    let hours = secs_of_day / 3_600;
    let mins = (secs_of_day % 3_600) / 60;
    format!("{hours:02}:{mins:02}")
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
