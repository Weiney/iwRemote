use std::time::{Duration, Instant};

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use iwr_protocol::decode_hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use url::form_urlencoded;

pub const RELAY_BIND_DOMAIN: &[u8; 15] = b"iwr-relay-bind:";
pub const MAX_RELAY_CTRL_FRAME_BYTES: usize = 16 * 1024;
pub const MAX_PRE_PAIR_BUFFERED_FRAMES: usize = 4;
pub const MAX_PRE_PAIR_BUFFERED_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayChallengeMsg {
    pub t: String,
    pub nonce: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayBindMsg {
    pub t: String,
    pub identity_pk: String,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayIncomingMsg {
    pub t: String,
    pub pair_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayHealthResponse {
    pub ok: bool,
    pub mode: &'static str,
    pub registered_hosts: usize,
}

pub fn build_relay_bind_transcript(fp_bytes: &[u8; 8], nonce: &[u8; 16]) -> [u8; 39] {
    let mut out = [0u8; 39];
    out[0..15].copy_from_slice(RELAY_BIND_DOMAIN);
    out[15..23].copy_from_slice(fp_bytes);
    out[23..39].copy_from_slice(nonce);
    out
}

pub(crate) fn verify_relay_token_ct(expected: Option<&str>, candidate: Option<&str>) -> bool {
    let Some(exp) = expected.filter(|s| !s.is_empty()) else {
        return true;
    };
    let Some(cand) = candidate else {
        return false;
    };
    let exp_hash = Sha256::digest(exp.as_bytes());
    let cand_hash = Sha256::digest(cand.as_bytes());
    bool::from(exp_hash.as_slice().ct_eq(cand_hash.as_slice()))
}

pub(crate) fn is_valid_pair_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn decode_fp16_query(query: Option<&str>) -> Option<(String, [u8; 8])> {
    let q = query?;
    for (k, v) in form_urlencoded::parse(q.as_bytes()) {
        if k == "fp" || k == "fingerprint" {
            let trimmed = v.trim();
            if trimmed.len() != 16 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let lower = trimmed.to_ascii_lowercase();
            let raw_vec = decode_hex(&lower).ok()?;
            let arr: [u8; 8] = raw_vec.try_into().ok()?;
            return Some((lower, arr));
        }
    }
    None
}

pub(crate) fn decode_pair_id_query(query: Option<&str>) -> Option<String> {
    let q = query?;
    for (k, v) in form_urlencoded::parse(q.as_bytes()) {
        if k == "id" || k == "pairId" {
            let trimmed = v.trim();
            if !is_valid_pair_id(trimmed) {
                return None;
            }
            return Some(trimmed.to_string());
        }
    }
    None
}

pub(crate) async fn wait_relay_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() {
            return;
        }
    }
}

pub(crate) struct BlindBridgeOptions {
    pub pre_buffered_from_ctl: Vec<Message>,
    pub keepalive_interval: Duration,
    pub idle_timeout: Duration,
    pub shutdown_rx: watch::Receiver<bool>,
}

async fn forward_one_ws_msg<S: Sink<Message, Error = WsError> + Unpin>(
    msg: Message,
    same_sink: &mut S,
    peer_sink: &mut S,
) -> bool {
    match msg {
        Message::Text(txt) => peer_sink.send(Message::Text(txt)).await.is_ok(),
        Message::Binary(bin) => peer_sink.send(Message::Binary(bin)).await.is_ok(),
        Message::Close(frame) => {
            let _ = peer_sink.send(Message::Close(frame)).await;
            false
        }
        Message::Ping(_) => same_sink.flush().await.is_ok(),
        Message::Pong(_) | Message::Frame(_) => true,
    }
}

pub(crate) async fn bridge_blind_websockets<W>(ctl_ws: W, host_ws: W, opts: BlindBridgeOptions)
where
    W: Stream<Item = Result<Message, WsError>> + Sink<Message, Error = WsError> + Unpin,
{
    let (mut ctl_sink, mut ctl_stream) = ctl_ws.split();
    let (mut host_sink, mut host_stream) = host_ws.split();
    let mut shutdown_rx = opts.shutdown_rx;

    for buffered in opts.pre_buffered_from_ctl {
        if host_sink.send(buffered).await.is_err() {
            let _ = ctl_sink.send(Message::Close(None)).await;
            return;
        }
    }

    let ping_period = opts.keepalive_interval.max(Duration::from_millis(50));
    let mut ticker = tokio::time::interval(ping_period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    let mut last_activity = Instant::now();

    loop {
        tokio::select! {
            _ = wait_relay_shutdown(&mut shutdown_rx) => {
                let _ = ctl_sink.send(Message::Close(None)).await;
                let _ = host_sink.send(Message::Close(None)).await;
                break;
            }
            _ = ticker.tick() => {
                if last_activity.elapsed() >= opts.idle_timeout {
                    let _ = ctl_sink.send(Message::Close(None)).await;
                    let _ = host_sink.send(Message::Close(None)).await;
                    break;
                }
                if ctl_sink.send(Message::Ping(Vec::new())).await.is_err()
                    || host_sink.send(Message::Ping(Vec::new())).await.is_err()
                {
                    break;
                }
            }
            ctl_item = ctl_stream.next() => {
                let Some(Ok(msg)) = ctl_item else {
                    let _ = host_sink.send(Message::Close(None)).await;
                    break;
                };
                last_activity = Instant::now();
                if !forward_one_ws_msg(msg, &mut ctl_sink, &mut host_sink).await {
                    break;
                }
            }
            host_item = host_stream.next() => {
                let Some(Ok(msg)) = host_item else {
                    let _ = ctl_sink.send(Message::Close(None)).await;
                    break;
                };
                last_activity = Instant::now();
                if !forward_one_ws_msg(msg, &mut host_sink, &mut ctl_sink).await {
                    break;
                }
            }
        }
    }
}
