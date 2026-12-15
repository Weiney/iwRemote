use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_tungstenite::accept_async_with_config;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::relay::RelayState;
use crate::relay_bridge::{
    decode_fp16_query, decode_pair_id_query, wait_relay_shutdown, RelayHealthResponse,
};
use crate::relay_handlers::handle_host_tunnel;
use crate::relay_pair::handle_controller_connect;

const MAX_CONCURRENT_RELAY_SOCKETS: usize = 256;

pub(crate) fn relay_ws_config() -> WebSocketConfig {
    WebSocketConfig {
        max_message_size: Some(32 * 1024 * 1024),
        max_frame_size: Some(16 * 1024 * 1024),
        ..Default::default()
    }
}

pub(crate) async fn run_relay_accept_loop(listener: TokioTcpListener, state: Arc<RelayState>) {
    let conn_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_RELAY_SOCKETS));
    let mut shutdown_rx = state.shutdown_rx.clone();
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = wait_relay_shutdown(&mut shutdown_rx) => break,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let _ = stream.set_nodelay(true);
                let st = Arc::clone(&state);
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_relay_tcp(stream, st).await;
                });
            }
        }
    }
}

struct HttpReply<'a> {
    hdr_end: usize,
    status: &'a str,
    body: &'a [u8],
    send_body: bool,
}

async fn consume_and_reply(stream: &mut TcpStream, reply: HttpReply<'_>) {
    let mut discard = vec![0u8; reply.hdr_end];
    if stream.read_exact(&mut discard).await.is_err() {
        return;
    }
    let hdr = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\n\
         Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reply.status,
        reply.body.len()
    );
    let _ = stream.write_all(hdr.as_bytes()).await;
    if reply.send_body && !reply.body.is_empty() {
        let _ = stream.write_all(reply.body).await;
    }
    let _ = stream.shutdown().await;
}

struct PeekedRequest {
    hdr_end: usize,
    method: String,
    path: String,
    query: Option<String>,
    is_ws: bool,
}

async fn peek_http_request(stream: &TcpStream) -> Option<PeekedRequest> {
    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let hdr_end = loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return None;
        }
        let Ok(Ok(n)) = tokio::time::timeout(rem, stream.peek(&mut buf)).await else {
            return None;
        };
        if n == 0 {
            return None;
        }
        if let Some(pos) = buf[..n].windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if n >= buf.len() {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let text = std::str::from_utf8(&buf[..hdr_end]).ok()?;
    let mut lines = text.split("\r\n");
    let mut req = lines.next()?.split_whitespace();
    let method = req.next()?.to_string();
    let target = req.next()?;
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (target.to_string(), None),
    };
    let is_ws = lines.any(|l| {
        l.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("upgrade") && v.trim().eq_ignore_ascii_case("websocket")
        })
    });
    Some(PeekedRequest {
        hdr_end,
        method,
        path,
        query,
        is_ws,
    })
}

async fn handle_plain_http(stream: &mut TcpStream, req: &PeekedRequest, state: &RelayState) {
    if req.path == "/iwr-relay/health" {
        if req.method.eq_ignore_ascii_case("OPTIONS") {
            consume_and_reply(stream, HttpReply { hdr_end: req.hdr_end, status: "204 No Content", body: b"", send_body: false }).await;
        } else if req.method.eq_ignore_ascii_case("GET") || req.method.eq_ignore_ascii_case("HEAD") {
            let payload = RelayHealthResponse {
                ok: true,
                mode: "blind-relay",
                registered_hosts: state.registered_host_count(),
            };
            if let Ok(body) = serde_json::to_vec(&payload) {
                consume_and_reply(stream, HttpReply {
                    hdr_end: req.hdr_end,
                    status: "200 OK",
                    body: &body,
                    send_body: req.method.eq_ignore_ascii_case("GET"),
                }).await;
            }
        } else {
            consume_and_reply(stream, HttpReply { hdr_end: req.hdr_end, status: "405 Method Not Allowed", body: br#"{"ok":false}"#, send_body: true }).await;
        }
    } else if matches!(
        req.path.as_str(),
        "/iwr-relay/host" | "/iwr-relay/pair" | "/iwr-relay/connect" | "/iwr-direct"
    ) {
        consume_and_reply(stream, HttpReply { hdr_end: req.hdr_end, status: "426 Upgrade Required", body: br#"{"ok":false,"error":"upgrade_required"}"#, send_body: true }).await;
    } else {
        consume_and_reply(stream, HttpReply { hdr_end: req.hdr_end, status: "404 Not Found", body: br#"{"ok":false,"error":"not_found"}"#, send_body: true }).await;
    }
}

async fn handle_relay_tcp(mut stream: TcpStream, state: Arc<RelayState>) {
    let Some(req) = peek_http_request(&stream).await else {
        return;
    };
    if !req.is_ws {
        handle_plain_http(&mut stream, &req, &state).await;
        return;
    }
    if !req.method.eq_ignore_ascii_case("GET") {
        consume_and_reply(&mut stream, HttpReply { hdr_end: req.hdr_end, status: "405 Method Not Allowed", body: br#"{"ok":false}"#, send_body: true }).await;
        return;
    }

    match req.path.as_str() {
        "/iwr-relay/host" => {
            let Some(fp) = decode_fp16_query(req.query.as_deref()) else {
                consume_and_reply(&mut stream, HttpReply { hdr_end: req.hdr_end, status: "400 Bad Request", body: br#"{"ok":false,"error":"invalid_fp"}"#, send_body: true }).await;
                return;
            };
            if let Ok(ws) = accept_async_with_config(stream, Some(relay_ws_config())).await {
                handle_host_tunnel(ws, fp, state).await;
            }
        }
        "/iwr-direct" | "/iwr-relay/connect" => {
            let Some((fp, _)) = decode_fp16_query(req.query.as_deref()) else {
                consume_and_reply(&mut stream, HttpReply { hdr_end: req.hdr_end, status: "400 Bad Request", body: br#"{"ok":false,"error":"invalid_fp"}"#, send_body: true }).await;
                return;
            };
            let host_tx = state
                .hosts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&fp)
                .map(|h| h.incoming_tx.clone())
                .filter(|tx| !tx.is_closed());
            let permit = state.pending_sem.clone().try_acquire_owned().ok();
            let (Some(tx), Some(p)) = (host_tx, permit) else {
                consume_and_reply(&mut stream, HttpReply { hdr_end: req.hdr_end, status: "503 Service Unavailable", body: br#"{"ok":false,"error":"host_offline"}"#, send_body: true }).await;
                return;
            };
            if let Ok(ctl_ws) = accept_async_with_config(stream, Some(relay_ws_config())).await {
                handle_controller_connect(ctl_ws, (tx, p), state).await;
            }
        }
        "/iwr-relay/pair" => {
            let Some(pair_id) = decode_pair_id_query(req.query.as_deref()) else {
                consume_and_reply(&mut stream, HttpReply { hdr_end: req.hdr_end, status: "400 Bad Request", body: br#"{"ok":false,"error":"invalid_pair_id"}"#, send_body: true }).await;
                return;
            };
            let pair_tx = state
                .pending_pairs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&pair_id);
            let Some(tx) = pair_tx else {
                consume_and_reply(&mut stream, HttpReply { hdr_end: req.hdr_end, status: "404 Not Found", body: br#"{"ok":false,"error":"pair_not_found"}"#, send_body: true }).await;
                return;
            };
            if let Ok(host_ws) = accept_async_with_config(stream, Some(relay_ws_config())).await {
                let _ = tx.send(host_ws);
            }
        }
        _ => {
            consume_and_reply(&mut stream, HttpReply { hdr_end: req.hdr_end, status: "404 Not Found", body: br#"{"ok":false,"error":"not_found"}"#, send_body: true }).await;
        }
    }
}
