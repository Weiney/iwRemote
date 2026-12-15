use std::time::Duration;

use futures_util::{Stream, StreamExt};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

const WS_WRITER_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
const WS_CLOSE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow_and_update() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow_and_update() {
            return;
        }
    }
}

/// Awaits outbound writer completion (bounded by shutdown and drain timeout) and then
/// drains incoming frames until the peer replies with `Close` / EOF.
pub(crate) async fn finish_ws_writer_and_close_handshake<S>(
    writer_task: tokio::task::JoinHandle<()>,
    ws_stream: &mut S,
    mut shutdown_rx: watch::Receiver<bool>,
) where
    S: Stream<Item = Result<Message, WsError>> + Unpin,
{
    let writer_finished = tokio::select! {
        _ = wait_shutdown(&mut shutdown_rx) => false,
        res = tokio::time::timeout(WS_WRITER_DRAIN_TIMEOUT, writer_task) => matches!(res, Ok(Ok(()))),
    };
    if writer_finished {
        drain_ws_close_handshake(ws_stream, shutdown_rx).await;
    }
}

/// Drains incoming frames after the server has flushed its WebSocket `Close` frame
/// until the peer replies with `Close` / EOF, host shutdown starts, or timeout expires.
async fn drain_ws_close_handshake<S>(
    ws_stream: &mut S,
    mut shutdown_rx: watch::Receiver<bool>,
) where
    S: Stream<Item = Result<Message, WsError>> + Unpin,
{
    if *shutdown_rx.borrow() {
        return;
    }
    let drain_loop = async {
        while let Some(Ok(msg)) = ws_stream.next().await {
            if matches!(msg, Message::Close(_)) {
                break;
            }
        }
    };
    tokio::select! {
        _ = wait_shutdown(&mut shutdown_rx) => {}
        _ = tokio::time::timeout(WS_CLOSE_HANDSHAKE_TIMEOUT, drain_loop) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbound::{
        run_ws_writer, BulkOutboundItem, CtrlOutboundItem, OutboundChannels,
    };
    use futures_util::StreamExt;
    use iwr_protocol::{
        decode_json_slice, encode_json_vec, DirectionalCipher, DirectControlMsg, CHAN_CONTROL,
    };
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;
    use tokio_tungstenite::{accept_async, connect_async};

    #[tokio::test]
    async fn preempt_hangup_survives_multiple_unread_pings_before_client_reads() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let key = [0x5Au8; 32];
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (flushed_tx, flushed_rx) = tokio::sync::oneshot::channel();

        let server_task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let ws = accept_async(tcp).await.expect("accept ws");
            let (ws_sink, mut ws_stream) = ws.split();
            let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel::<CtrlOutboundItem>();
            let (video_tx, video_rx) = mpsc::unbounded_channel::<Vec<u8>>();
            let (_bulk_tx, bulk_rx) = mpsc::unbounded_channel::<BulkOutboundItem>();
            let (writer_done_tx, mut writer_done_rx) = watch::channel(false);

            let writer_task = tokio::spawn(run_ws_writer(
                ws_sink,
                DirectionalCipher::new(key),
                OutboundChannels {
                    ctrl_rx,
                    video_rx,
                    bulk_rx,
                    audio_rx: None,
                },
                writer_done_tx,
            ));

            for _ in 0..8 {
                video_tx.send(vec![0xAB; 16 * 1024]).expect("send video 1");
            }
            tokio::task::yield_now().await;
            let (f1_tx, f1_rx) = tokio::sync::oneshot::channel();
            ctrl_tx.send(CtrlOutboundItem::WsPing).expect("send ping 1");
            ctrl_tx
                .send(CtrlOutboundItem::FlushNotify(f1_tx))
                .expect("flush 1");
            f1_rx.await.expect("flushed 1");

            video_tx.send(vec![0xCD; 32 * 1024]).expect("send video 2");
            tokio::task::yield_now().await;
            let (f2_tx, f2_rx) = tokio::sync::oneshot::channel();
            ctrl_tx.send(CtrlOutboundItem::WsPing).expect("send ping 2");
            ctrl_tx
                .send(CtrlOutboundItem::FlushNotify(f2_tx))
                .expect("flush 2");
            f2_rx.await.expect("flushed 2");

            let payload = encode_json_vec(&DirectControlMsg::Hangup {
                reason: Some("session_preempted".to_string()),
            })
            .expect("encode hangup");
            ctrl_tx
                .send(CtrlOutboundItem::Frame {
                    channel: CHAN_CONTROL,
                    payload,
                })
                .expect("send hangup");
            ctrl_tx.send(CtrlOutboundItem::Close).expect("send close");
            drop(video_tx);
            drop(ctrl_tx);

            while !*writer_done_rx.borrow_and_update() {
                if writer_done_rx.changed().await.is_err() {
                    break;
                }
            }
            finish_ws_writer_and_close_handshake(writer_task, &mut ws_stream, shutdown_rx).await;
            let _ = flushed_tx.send(());
        });

        let (mut client_ws, _) = connect_async(format!("ws://127.0.0.1:{port}"))
            .await
            .expect("connect ws");
        let _ = tokio::time::timeout(Duration::from_millis(50), flushed_rx).await;

        let mut rx_cipher = DirectionalCipher::new(key);
        let mut got_hangup = false;
        let mut got_close = false;
        while let Some(item) = client_ws.next().await {
            match item.expect("client frame without reset") {
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Binary(raw) => {
                    let (ch, body) = rx_cipher.open(&raw).expect("decrypt frame");
                    if ch == CHAN_CONTROL {
                        let msg: DirectControlMsg = decode_json_slice(&body).expect("decode hangup");
                        assert_eq!(
                            msg,
                            DirectControlMsg::Hangup {
                                reason: Some("session_preempted".to_string())
                            }
                        );
                        got_hangup = true;
                    }
                }
                Message::Close(_) => {
                    got_close = true;
                    break;
                }
                other => panic!("unexpected ws message: {other:?}"),
            }
        }
        let _ = shutdown_tx.send(true);
        server_task.await.expect("server task");
        assert!(got_hangup, "client must receive Hangup after queued Pings");
        assert!(got_close, "client must receive Close after Hangup");
    }
}
