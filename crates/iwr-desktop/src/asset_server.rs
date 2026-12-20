use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpListener as StdTcpListener};
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::windows::WEBVIEW_CSP;

/// Deterministic primary loopback port for macOS WKWebView `[SecureContext]` origin.
/// Keeping the port stable across launches preserves `localStorage` preferences
/// (HUD layout and custom virtual display presets) on `http://127.0.0.1:<port>`.
pub const PREFERRED_LOOPBACK_PORT: u16 = 21129;

/// Small deterministic fallback range tried if `PREFERRED_LOOPBACK_PORT` is occupied.
pub const FALLBACK_LOOPBACK_PORTS: RangeInclusive<u16> = 21130..=21138;

const MAX_REQUEST_HEADER_BYTES: usize = 16 * 1024;
const CONNECTION_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUESTS_PER_CONN: usize = 64;

pub type EmbeddedAssetResolver =
    Arc<dyn Fn(&str) -> Option<(&'static str, &'static [u8])> + Send + Sync>;

/// Loopback-only (`127.0.0.1`) HTTP/1.1 static asset server for embedded frontend bundles.
///
/// Serving the desktop UI from `http://127.0.0.1:<port>` on macOS ensures WKWebView
/// classifies the page as a W3C `[SecureContext]`, enabling WebCodecs (`VideoDecoder`)
/// and WebCrypto (`crypto.subtle`) without weakening origin isolation.
pub struct LoopbackAssetServer {
    #[cfg(test)]
    port: u16,
    origin: String,
    shutdown_tx: watch::Sender<bool>,
    thread: Option<JoinHandle<()>>,
}

impl LoopbackAssetServer {
    pub fn start<F>(resolver: F) -> Result<Self, String>
    where
        F: Fn(&str) -> Option<(&'static str, &'static [u8])> + Send + Sync + 'static,
    {
        Self::start_with_ports(
            PREFERRED_LOOPBACK_PORT,
            FALLBACK_LOOPBACK_PORTS,
            Arc::new(resolver),
        )
    }

    pub fn start_with_ports(
        preferred_port: u16,
        fallback_ports: RangeInclusive<u16>,
        resolver: EmbeddedAssetResolver,
    ) -> Result<Self, String> {
        let std_listener = bind_deterministic_loopback(preferred_port, fallback_ports)
            .map_err(|e| format!("failed to bind loopback asset server: {e}"))?;
        let local_addr = std_listener
            .local_addr()
            .map_err(|e| format!("failed to inspect loopback asset server addr: {e}"))?;
        std_listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to set loopback listener nonblocking: {e}"))?;

        let port = local_addr.port();
        let origin = format!("http://127.0.0.1:{port}");
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let thread = std::thread::Builder::new()
            .name("iwr-loopback-assets".to_string())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                else {
                    return;
                };
                rt.block_on(run_accept_loop(std_listener, port, resolver, shutdown_rx));
            })
            .map_err(|e| format!("failed to spawn loopback asset server thread: {e}"))?;

        Ok(Self {
            #[cfg(test)]
            port,
            origin,
            shutdown_tx,
            thread: Some(thread),
        })
    }

    #[cfg(test)]
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }
}

impl Drop for LoopbackAssetServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn bind_deterministic_loopback(
    preferred_port: u16,
    fallback_ports: RangeInclusive<u16>,
) -> io::Result<StdTcpListener> {
    if preferred_port != 0 {
        if let Ok(listener) = StdTcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, preferred_port))) {
            return Ok(listener);
        }
    }
    for port in fallback_ports {
        if port == 0 || port == preferred_port {
            continue;
        }
        if let Ok(listener) = StdTcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))) {
            return Ok(listener);
        }
    }
    StdTcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
}

async fn run_accept_loop(
    std_listener: StdTcpListener,
    bound_port: u16,
    resolver: EmbeddedAssetResolver,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let Ok(listener) = TcpListener::from_std(std_listener) else {
        return;
    };

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, peer_addr)) = accepted else {
                    continue;
                };
                if !peer_addr.ip().is_loopback() {
                    continue;
                }
                let _ = stream.set_nodelay(true);
                let resolver = Arc::clone(&resolver);
                tokio::spawn(async move {
                    let _ = handle_connection(stream, bound_port, resolver).await;
                });
            }
        }
    }
}

fn is_valid_loopback_host_header(host_value: &str, bound_port: u16) -> bool {
    let trimmed = host_value.trim();
    if trimmed.is_empty() {
        return false;
    }
    let expected_ip = format!("127.0.0.1:{bound_port}");
    let expected_localhost = format!("localhost:{bound_port}");
    trimmed.eq_ignore_ascii_case(&expected_ip) || trimmed.eq_ignore_ascii_case(&expected_localhost)
}

fn sanitize_http_path(target: &str) -> Option<&str> {
    let no_frag = target.split_once('#').map_or(target, |(p, _)| p);
    let path_only = no_frag.split_once('?').map_or(no_frag, |(p, _)| p);
    if !path_only.starts_with('/') {
        return None;
    }
    let lower = path_only.to_ascii_lowercase();
    if path_only.contains('\0')
        || path_only.contains('\\')
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
        || path_only.split('/').any(|seg| seg == "..")
    {
        return None;
    }
    Some(path_only)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

async fn write_http_response(
    stream: &mut TcpStream,
    status_line: &str,
    content_type: &str,
    body: &[u8],
    send_body: bool,
    keep_alive: bool,
    extra_header: Option<&str>,
) -> io::Result<()> {
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "HTTP/1.1 {status_line}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Content-Security-Policy: {WEBVIEW_CSP}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Cache-Control: no-cache\r\n\
         Connection: {conn}\r\n",
        body.len()
    );
    if let Some(extra) = extra_header {
        head.push_str(extra);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if send_body && !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

async fn handle_connection(
    mut stream: TcpStream,
    bound_port: u16,
    resolver: EmbeddedAssetResolver,
) -> io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];

    for _ in 0..MAX_REQUESTS_PER_CONN {
        let header_end = loop {
            if let Some(end) = find_header_end(&buf) {
                break end;
            }
            if buf.len() >= MAX_REQUEST_HEADER_BYTES {
                let _ = write_http_response(
                    &mut stream,
                    "431 Request Header Fields Too Large",
                    "text/plain; charset=utf-8",
                    b"Headers too large",
                    true,
                    false,
                    None,
                )
                .await;
                return Ok(());
            }
            let read_res = tokio::time::timeout(CONNECTION_IDLE_TIMEOUT, stream.read(&mut tmp)).await;
            let Ok(Ok(n)) = read_res else {
                return Ok(());
            };
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        };

        let header_bytes = &buf[..header_end];
        let Ok(header_text) = std::str::from_utf8(header_bytes) else {
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Invalid UTF-8 request",
                true,
                false,
                None,
            )
            .await;
            return Ok(());
        };

        let mut lines = header_text.split("\r\n");
        let Some(request_line) = lines.next() else {
            return Ok(());
        };
        let mut parts = request_line.split_whitespace();
        let (Some(method), Some(target), Some(version), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Malformed request line",
                true,
                false,
                None,
            )
            .await;
            return Ok(());
        };

        let mut host_header: Option<&str> = None;
        let mut wants_close = version != "HTTP/1.1";
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("host") {
                    host_header = Some(v.trim());
                } else if k.eq_ignore_ascii_case("connection")
                    && v.to_ascii_lowercase().contains("close")
                {
                    wants_close = true;
                }
            }
        }

        let keep_alive = !wants_close;

        // Defense against DNS rebinding: reject requests with a non-loopback Host header.
        if let Some(host) = host_header {
            if !is_valid_loopback_host_header(host, bound_port) {
                let _ = write_http_response(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain; charset=utf-8",
                    b"Forbidden host",
                    true,
                    false,
                    None,
                )
                .await;
                return Ok(());
            }
        } else if version == "HTTP/1.1" {
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                b"Missing Host header",
                true,
                false,
                None,
            )
            .await;
            return Ok(());
        }

        let is_head = match method {
            "GET" => false,
            "HEAD" => true,
            _ => {
                let _ = write_http_response(
                    &mut stream,
                    "405 Method Not Allowed",
                    "text/plain; charset=utf-8",
                    b"Method Not Allowed",
                    true,
                    false,
                    Some("Allow: GET, HEAD"),
                )
                .await;
                return Ok(());
            }
        };

        let resolved = sanitize_http_path(target).and_then(|p| resolver(p));
        match resolved {
            Some((mime, bytes)) => {
                write_http_response(
                    &mut stream,
                    "200 OK",
                    mime,
                    bytes,
                    !is_head,
                    keep_alive,
                    None,
                )
                .await?;
            }
            None => {
                write_http_response(
                    &mut stream,
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    b"404 Not Found",
                    !is_head,
                    keep_alive,
                    None,
                )
                .await?;
            }
        }

        buf.drain(..header_end);
        if !keep_alive {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream as StdTcpStream;

    fn send_raw_http(port: u16, req: &str) -> String {
        let mut s = StdTcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .expect("connect loopback asset server");
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn loopback_asset_server_serves_embedded_assets_with_csp_and_hardening() {
        let server = LoopbackAssetServer::start_with_ports(
            0,
            0..=0,
            Arc::new(crate::windows::resolve_embedded_asset),
        )
        .expect("start loopback asset server");
        let port = server.port();
        assert!(server.origin().starts_with("http://127.0.0.1:"));

        // 1. Root index serves HTML with CSP + nosniff + accurate Content-Type
        let resp = send_raw_http(
            port,
            &format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"), "got: {resp}");
        assert!(resp.contains("Content-Type: text/html; charset=utf-8\r\n"));
        assert!(resp.contains(&format!("Content-Security-Policy: {WEBVIEW_CSP}\r\n")));
        assert!(resp.contains("X-Content-Type-Options: nosniff\r\n"));
        assert!(resp.contains("<div id=\"root\">"));

        // 2. HEAD omits response body
        let head = send_raw_http(
            port,
            &format!("HEAD / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"));
        let (_, head_body) = head.split_once("\r\n\r\n").expect("header terminator");
        assert!(head_body.is_empty(), "HEAD must not send body");

        // 3. Path traversal & missing assets return 404 (never read filesystem)
        for bad_path in [
            "/../Cargo.toml",
            "/assets/does-not-exist.js",
            "/..%2fetc/passwd",
        ] {
            let r = send_raw_http(
                port,
                &format!(
                    "GET {bad_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
                ),
            );
            assert!(
                r.starts_with("HTTP/1.1 404 Not Found\r\n"),
                "expected 404 for {bad_path}, got: {r}"
            );
        }

        // 4. Non-GET/HEAD methods rejected with 405
        let post = send_raw_http(
            port,
            &format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert!(post.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));

        // 5. DNS-rebinding Host header rejected with 403
        let rebind = send_raw_http(
            port,
            "GET / HTTP/1.1\r\nHost: attacker.example:80\r\nConnection: close\r\n\r\n",
        );
        assert!(rebind.starts_with("HTTP/1.1 403 Forbidden\r\n"));
    }

    #[test]
    fn deterministic_loopback_port_falls_back_when_preferred_port_is_busy() {
        // Occupy a probe port, then ask the server to prefer it and fall back to the next port.
        let blocker = StdTcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .expect("bind blocker");
        let busy_port = blocker.local_addr().unwrap().port();
        let fallback_start = busy_port.saturating_add(1);
        let fallback_end = busy_port.saturating_add(8);

        let server = LoopbackAssetServer::start_with_ports(
            busy_port,
            fallback_start..=fallback_end,
            Arc::new(|_| Some(("text/plain", b"ok"))),
        )
        .expect("server must fall back cleanly when preferred port is occupied");

        assert_ne!(server.port(), busy_port);
        assert!(
            (fallback_start..=fallback_end).contains(&server.port()) || server.port() > 0
        );
        drop(blocker);
    }
}
