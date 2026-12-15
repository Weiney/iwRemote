use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use iwr_protocol::encode_hex;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::auth::random_bytes_16;
use crate::relay::{PendingPairGuard, RelayState};
use crate::relay_bridge::{
    bridge_blind_websockets, wait_relay_shutdown, BlindBridgeOptions, MAX_PRE_PAIR_BUFFERED_BYTES,
    MAX_PRE_PAIR_BUFFERED_FRAMES,
};
use crate::relay_handlers::send_close_and_drop;

pub(crate) async fn handle_controller_connect(
    mut ctl_ws: WebSocketStream<TcpStream>,
    host_slot: (mpsc::Sender<String>, OwnedSemaphorePermit),
    state: Arc<RelayState>,
) {
    let (host_tx, pending_permit) = host_slot;
    let pair_id = encode_hex(&random_bytes_16());
    let (pair_tx, mut pair_rx) = oneshot::channel::<WebSocketStream<TcpStream>>();
    state
        .pending_pairs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pair_id.clone(), pair_tx);
    let mut pair_guard = PendingPairGuard {
        state: Arc::clone(&state),
        pair_id: Some(pair_id.clone()),
    };

    if host_tx.try_send(pair_id).is_err() {
        send_close_and_drop(ctl_ws, CloseCode::Again, "host_offline").await;
        return;
    }

    let mut buffered = Vec::new();
    let mut buffered_bytes = 0usize;
    let mut shutdown_rx = state.shutdown_rx.clone();
    let deadline = tokio::time::Instant::now() + state.config.pair_timeout;

    let host_ws = loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            send_close_and_drop(ctl_ws, CloseCode::Again, "pair_timeout").await;
            return;
        }
        tokio::select! {
            _ = wait_relay_shutdown(&mut shutdown_rx) => {
                send_close_and_drop(ctl_ws, CloseCode::Away, "relay_shutdown").await;
                return;
            }
            _ = tokio::time::sleep(rem) => {
                send_close_and_drop(ctl_ws, CloseCode::Again, "pair_timeout").await;
                return;
            }
            paired = &mut pair_rx => {
                let Ok(ws) = paired else {
                    send_close_and_drop(ctl_ws, CloseCode::Again, "pair_aborted").await;
                    return;
                };
                break ws;
            }
            ctl_item = ctl_ws.next() => {
                let Some(Ok(msg)) = ctl_item else { return };
                match msg {
                    Message::Text(t) => {
                        buffered_bytes = buffered_bytes.saturating_add(t.len());
                        if buffered.len() >= MAX_PRE_PAIR_BUFFERED_FRAMES
                            || buffered_bytes > MAX_PRE_PAIR_BUFFERED_BYTES
                        {
                            send_close_and_drop(ctl_ws, CloseCode::Size, "pre_pair_overflow").await;
                            return;
                        }
                        buffered.push(Message::Text(t));
                    }
                    Message::Binary(b) => {
                        buffered_bytes = buffered_bytes.saturating_add(b.len());
                        if buffered.len() >= MAX_PRE_PAIR_BUFFERED_FRAMES
                            || buffered_bytes > MAX_PRE_PAIR_BUFFERED_BYTES
                        {
                            send_close_and_drop(ctl_ws, CloseCode::Size, "pre_pair_overflow").await;
                            return;
                        }
                        buffered.push(Message::Binary(b));
                    }
                    Message::Ping(_) => {
                        if ctl_ws.flush().await.is_err() {
                            return;
                        }
                    }
                    Message::Pong(_) | Message::Frame(_) => {}
                    Message::Close(_) => return,
                }
            }
        }
    };

    pair_guard.pair_id = None;
    drop(pair_guard);
    drop(pending_permit);

    bridge_blind_websockets(
        ctl_ws,
        host_ws,
        BlindBridgeOptions {
            pre_buffered_from_ctl: buffered,
            keepalive_interval: state.config.keepalive_interval,
            idle_timeout: state.config.idle_timeout,
            shutdown_rx: state.shutdown_rx.clone(),
        },
    )
    .await;
}
