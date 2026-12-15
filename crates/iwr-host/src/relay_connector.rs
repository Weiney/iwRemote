use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use iwr_protocol::{
    decode_base64_fixed, decode_hex, encode_base64, normalize_relay_base_url,
};
use tokio::net::TcpStream;
use tokio::sync::{watch, Semaphore};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async_with_config, MaybeTlsStream, WebSocketStream};

use crate::relay_bridge::{
    build_relay_bind_transcript, is_valid_pair_id, wait_relay_shutdown, RelayBindMsg,
    RelayChallengeMsg, RelayIncomingMsg, MAX_RELAY_CTRL_FRAME_BYTES,
};
use crate::relay_http::relay_ws_config;
use crate::server::{handle_ws_connection, IncomingWsMeta, SharedHostState, PRE_AUTH_MAX_FRAME_BYTES};

const INITIAL_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(15);
const HEALTHY_RESET_AFTER: Duration = Duration::from_secs(2);
const RELAY_DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const RELAY_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
const RELAY_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CONCURRENT_RELAY_PAIRS: usize = 64;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RelayConnectorTarget {
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
    pub allow_incoming: bool,
}

impl RelayConnectorTarget {
    pub fn from_fields(
        relay_url: Option<&str>,
        relay_token: Option<&str>,
        allow_incoming: bool,
    ) -> Self {
        Self {
            relay_url: relay_url
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(normalize_relay_base_url),
            relay_token: relay_token
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            allow_incoming,
        }
    }
}

fn peer_addr_from_ws(ws: &WebSocketStream<MaybeTlsStream<TcpStream>>) -> SocketAddr {
    match ws.get_ref() {
        MaybeTlsStream::Plain(tcp) => tcp.peer_addr().unwrap_or_else(|_| (Ipv4Addr::LOCALHOST, 0).into()),
        _ => (Ipv4Addr::LOCALHOST, 0).into(),
    }
}

enum TunnelExit {
    Shutdown,
    TargetChanged,
    Disconnected(bool),
}

pub(crate) async fn run_host_relay_connector(
    state: Arc<SharedHostState>,
    mut target_rx: watch::Receiver<RelayConnectorTarget>,
) {
    let pair_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_RELAY_PAIRS));
    let mut shutdown_rx = state.subscribe_shutdown();
    let mut backoff = INITIAL_BACKOFF;

    while !state.is_shutting_down() {
        let current = target_rx.borrow_and_update().clone();
        let Some(base_url) = current.relay_url.as_deref().filter(|_| current.allow_incoming) else {
            backoff = INITIAL_BACKOFF;
            tokio::select! {
                _ = wait_relay_shutdown(&mut shutdown_rx) => break,
                res = target_rx.changed() => if res.is_err() { break },
            }
            continue;
        };

        match run_single_relay_tunnel(&state, &current, (&mut target_rx, &pair_sem, base_url)).await {
            TunnelExit::Shutdown => break,
            TunnelExit::TargetChanged => backoff = INITIAL_BACKOFF,
            TunnelExit::Disconnected(was_healthy) => {
                if was_healthy {
                    backoff = INITIAL_BACKOFF;
                }
                let sleep_for = backoff;
                backoff = backoff.saturating_mul(2).min(MAX_BACKOFF);
                tokio::select! {
                    _ = wait_relay_shutdown(&mut shutdown_rx) => break,
                    res = target_rx.changed() => { if res.is_err() { break; } backoff = INITIAL_BACKOFF; }
                    _ = tokio::time::sleep(sleep_for) => {}
                }
            }
        }
    }
}

async fn read_challenge_and_bind(
    ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    state: &SharedHostState,
    relay_token: Option<&str>,
) -> bool {
    let Ok(fp_vec) = decode_hex(&state.fingerprint) else { return false };
    let Ok(fp_bytes): Result<[u8; 8], _> = fp_vec.try_into() else { return false };
    let challenge: RelayChallengeMsg = loop {
        let Ok(Some(Ok(frame))) = tokio::time::timeout(RELAY_DIAL_TIMEOUT, ws.next()).await else {
            return false;
        };
        match frame {
            Message::Text(txt) if txt.len() <= MAX_RELAY_CTRL_FRAME_BYTES => {
                match serde_json::from_str::<RelayChallengeMsg>(&txt) {
                    Ok(c) if c.t == "relay-challenge" => break c,
                    _ => return false,
                }
            }
            Message::Ping(_) => { let _ = ws.flush().await; }
            Message::Pong(_) => {}
            _ => return false,
        }
    };
    let Ok(nonce) = decode_base64_fixed::<16>(&challenge.nonce) else { return false };
    let sig = state.identity.sign(&build_relay_bind_transcript(&fp_bytes, &nonce));
    let bind = RelayBindMsg {
        t: "relay-bind".to_string(),
        identity_pk: encode_base64(&state.identity.public_bytes()),
        signature: encode_base64(&sig),
        token: relay_token.map(str::to_string),
    };
    let Ok(bind_json) = serde_json::to_string(&bind) else { return false };
    ws.send(Message::Text(bind_json)).await.is_ok()
}

async fn run_single_relay_tunnel(
    state: &Arc<SharedHostState>,
    expected_target: &RelayConnectorTarget,
    ctx: (&mut watch::Receiver<RelayConnectorTarget>, &Arc<Semaphore>, &str),
) -> TunnelExit {
    let (target_rx, pair_sem, base_url) = ctx;
    let mut shutdown_rx = state.subscribe_shutdown();
    let host_url = format!("{base_url}/iwr-relay/host?fp={}", state.fingerprint);
    let dial_fut = connect_async_with_config(&host_url, Some(relay_ws_config()), true);
    let mut ws = tokio::select! {
        _ = wait_relay_shutdown(&mut shutdown_rx) => return TunnelExit::Shutdown,
        res = target_rx.changed() => return if res.is_err() { TunnelExit::Shutdown } else { TunnelExit::TargetChanged },
        res = tokio::time::timeout(RELAY_DIAL_TIMEOUT, dial_fut) => match res {
            Ok(Ok((stream, _))) => stream,
            _ => return TunnelExit::Disconnected(false),
        },
    };

    if !read_challenge_and_bind(&mut ws, state, expected_target.relay_token.as_deref()).await {
        let _ = ws.close(None).await;
        return TunnelExit::Disconnected(false);
    }

    let bound_at = Instant::now();
    let mut last_rx = Instant::now();
    let mut paired_any = false;
    let mut ticker = tokio::time::interval(RELAY_KEEPALIVE_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;

    let exit = loop {
        let healthy = paired_any || bound_at.elapsed() >= HEALTHY_RESET_AFTER;
        tokio::select! {
            _ = wait_relay_shutdown(&mut shutdown_rx) => break TunnelExit::Shutdown,
            res = target_rx.changed() => {
                if res.is_err() { break TunnelExit::Shutdown; }
                if &*target_rx.borrow_and_update() != expected_target { break TunnelExit::TargetChanged; }
            }
            _ = ticker.tick() => {
                if last_rx.elapsed() >= RELAY_IDLE_TIMEOUT || ws.send(Message::Ping(Vec::new())).await.is_err() {
                    break TunnelExit::Disconnected(healthy);
                }
            }
            item = ws.next() => {
                let Some(Ok(frame)) = item else { break TunnelExit::Disconnected(healthy) };
                last_rx = Instant::now();
                match frame {
                    Message::Text(txt) if txt.len() <= MAX_RELAY_CTRL_FRAME_BYTES => {
                        if let Ok(inc) = serde_json::from_str::<RelayIncomingMsg>(&txt) {
                            if inc.t == "relay-incoming" && is_valid_pair_id(&inc.pair_id) {
                                paired_any = true;
                                if let Ok(permit) = pair_sem.clone().try_acquire_owned() {
                                    let pair_url = format!("{base_url}/iwr-relay/pair?id={}", inc.pair_id);
                                    let st = Arc::clone(state);
                                    tokio::spawn(async move { let _p = permit; dial_and_serve_relay_pair(pair_url, st).await; });
                                }
                            }
                        }
                    }
                    Message::Ping(_) => if ws.flush().await.is_err() { break TunnelExit::Disconnected(healthy); },
                    Message::Close(_) => break TunnelExit::Disconnected(healthy),
                    _ => {}
                }
            }
        }
    };
    let _ = ws.send(Message::Close(None)).await;
    exit
}

async fn dial_and_serve_relay_pair(pair_url: String, state: Arc<SharedHostState>) {
    if state.is_shutting_down() {
        return;
    }
    let dial = connect_async_with_config(&pair_url, Some(relay_ws_config()), true);
    let Ok(Ok((pair_ws, _))) = tokio::time::timeout(RELAY_DIAL_TIMEOUT, dial).await else {
        return;
    };
    let meta = IncomingWsMeta {
        peer_addr: peer_addr_from_ws(&pair_ws),
        pre_auth_authenticated: Arc::new(AtomicBool::new(false)),
        pre_auth_budget: Arc::new(AtomicUsize::new(PRE_AUTH_MAX_FRAME_BYTES + 1024)),
    };
    handle_ws_connection(pair_ws, meta, state).await;
}
