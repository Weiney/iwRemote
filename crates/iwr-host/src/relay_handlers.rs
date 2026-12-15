use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use iwr_protocol::{
    decode_base64_fixed, encode_base64, fingerprint_of, verify_identity_sig,
};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::auth::random_bytes_16;
use crate::relay::{HostRegGuard, RegisteredHost, RelayState};
use crate::relay_bridge::{
    build_relay_bind_transcript, verify_relay_token_ct, wait_relay_shutdown, RelayBindMsg,
    RelayChallengeMsg, RelayIncomingMsg, MAX_RELAY_CTRL_FRAME_BYTES,
};

const RELAY_BIND_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) async fn send_close_and_drop(
    mut ws: WebSocketStream<TcpStream>,
    code: CloseCode,
    reason: &'static str,
) {
    let _ = ws
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
    let _ = ws.close(None).await;
}

pub(crate) async fn handle_host_tunnel(
    mut ws: WebSocketStream<TcpStream>,
    fp: (String, [u8; 8]),
    state: Arc<RelayState>,
) {
    let (fp_hex, fp_bytes) = fp;
    let nonce = random_bytes_16();
    let challenge = RelayChallengeMsg {
        t: "relay-challenge".to_string(),
        nonce: encode_base64(&nonce),
    };
    let Ok(challenge_json) = serde_json::to_string(&challenge) else {
        return;
    };
    if ws.send(Message::Text(challenge_json)).await.is_err() {
        return;
    }

    let bind_deadline = tokio::time::Instant::now() + RELAY_BIND_TIMEOUT;
    let bind_msg: RelayBindMsg = loop {
        let rem = bind_deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            send_close_and_drop(ws, CloseCode::Policy, "bind_timeout").await;
            return;
        }
        let Ok(Some(Ok(frame))) = tokio::time::timeout(rem, ws.next()).await else {
            return;
        };
        match frame {
            Message::Text(txt) if txt.len() <= MAX_RELAY_CTRL_FRAME_BYTES => {
                match serde_json::from_str::<RelayBindMsg>(&txt) {
                    Ok(m) if m.t == "relay-bind" => break m,
                    _ => {
                        send_close_and_drop(ws, CloseCode::Policy, "invalid_bind").await;
                        return;
                    }
                }
            }
            Message::Ping(_) => {
                let _ = ws.flush().await;
            }
            Message::Pong(_) => {}
            _ => {
                send_close_and_drop(ws, CloseCode::Policy, "invalid_bind").await;
                return;
            }
        }
    };

    if !verify_relay_token_ct(
        state.config.auth_token.as_deref(),
        bind_msg.token.as_deref(),
    ) {
        send_close_and_drop(ws, CloseCode::Policy, "unauthorized").await;
        return;
    }
    let (Ok(id_pk), Ok(sig)) = (
        decode_base64_fixed::<32>(&bind_msg.identity_pk),
        decode_base64_fixed::<64>(&bind_msg.signature),
    ) else {
        send_close_and_drop(ws, CloseCode::Policy, "invalid_bind").await;
        return;
    };
    let transcript = build_relay_bind_transcript(&fp_bytes, &nonce);
    if fingerprint_of(&id_pk) != fp_hex || !verify_identity_sig(&id_pk, &transcript, &sig) {
        send_close_and_drop(ws, CloseCode::Policy, "invalid_signature").await;
        return;
    }

    let conn_id = state.next_conn_id.fetch_add(1, Ordering::Relaxed);
    let (incoming_tx, mut incoming_rx) =
        mpsc::channel::<String>(state.config.max_pending_pairs.max(8));
    let (replace_tx, mut replace_rx) = watch::channel(false);
    let prev = state
        .hosts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            fp_hex.clone(),
            RegisteredHost {
                conn_id,
                incoming_tx,
                replace_tx,
            },
        );
    if let Some(stale) = prev {
        let _ = stale.replace_tx.send(true);
    }
    let _reg_guard = HostRegGuard {
        state: Arc::clone(&state),
        fp: fp_hex,
        conn_id,
    };

    let mut shutdown_rx = state.shutdown_rx.clone();
    let ping_period = state.config.keepalive_interval.max(Duration::from_millis(50));
    let mut ticker = tokio::time::interval(ping_period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    let mut last_rx = Instant::now();

    loop {
        tokio::select! {
            _ = wait_relay_shutdown(&mut shutdown_rx) => break,
            _ = wait_relay_shutdown(&mut replace_rx) => break,
            _ = ticker.tick() => {
                if last_rx.elapsed() >= state.config.idle_timeout
                    || ws.send(Message::Ping(Vec::new())).await.is_err()
                {
                    break;
                }
            }
            Some(pair_id) = incoming_rx.recv() => {
                let msg = RelayIncomingMsg {
                    t: "relay-incoming".to_string(),
                    pair_id,
                };
                if let Ok(json) = serde_json::to_string(&msg) {
                    if ws.send(Message::Text(json)).await.is_err() {
                        break;
                    }
                }
            }
            item = ws.next() => {
                let Some(Ok(frame)) = item else { break };
                last_rx = Instant::now();
                match frame {
                    Message::Ping(_) => {
                        if ws.flush().await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }
    let _ = ws.send(Message::Close(None)).await;
}
