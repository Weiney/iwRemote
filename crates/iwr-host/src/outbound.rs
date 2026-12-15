use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{Sink, SinkExt};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use iwr_protocol::{DirectionalCipher, CHAN_AUDIO, CHAN_VIDEO};

pub const MAX_BATCH_BYTES: usize = 64 * 1024;
pub const MAX_WRITE_BATCH: usize = 8;
pub const MAX_QUEUED_AUDIO_PACKETS: usize = 8;

pub enum CtrlOutboundItem {
    Frame { channel: u8, payload: Vec<u8> },
    FlushNotify(oneshot::Sender<()>),
    WsPing,
    Close,
}

pub enum BulkOutboundItem {
    Frame { channel: u8, payload: Vec<u8> },
    FlushNotify(oneshot::Sender<()>),
}

pub enum OutboundItem {
    Ctrl(CtrlOutboundItem),
    Audio(Vec<u8>),
    Video(Vec<u8>),
    Bulk(BulkOutboundItem),
}

#[derive(Default)]
pub struct AudioOutboundQueue {
    buf: Mutex<VecDeque<Vec<u8>>>,
    closed: AtomicBool,
    notify: Notify,
}

impl AudioOutboundQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, payload: Vec<u8>) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        {
            let mut guard = self.buf.lock().unwrap_or_else(|e| e.into_inner());
            while guard.len() >= MAX_QUEUED_AUDIO_PACKETS {
                guard.pop_front();
            }
            guard.push_back(payload);
        }
        self.notify.notify_one();
    }

    pub fn try_pop(&self) -> Option<Vec<u8>> {
        let mut guard = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        guard.pop_front()
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.buf.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.notify.notify_waiters();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

pub struct OutboundChannels {
    pub ctrl_rx: mpsc::UnboundedReceiver<CtrlOutboundItem>,
    pub video_rx: mpsc::UnboundedReceiver<Vec<u8>>,
    pub bulk_rx: mpsc::UnboundedReceiver<BulkOutboundItem>,
    pub audio_rx: Option<Arc<AudioOutboundQueue>>,
}

#[derive(Debug, Default)]
pub struct OutboundSchedule {
    pub ctrl_closed: bool,
    pub audio_closed: bool,
    pub video_closed: bool,
    pub bulk_closed: bool,
    pub prefer_bulk_next: bool,
}

fn try_recv_chan<T>(rx: &mut mpsc::UnboundedReceiver<T>, closed: &mut bool) -> Option<T> {
    if *closed {
        return None;
    }
    match rx.try_recv() {
        Ok(item) => Some(item),
        Err(mpsc::error::TryRecvError::Empty) => None,
        Err(mpsc::error::TryRecvError::Disconnected) => {
            *closed = true;
            None
        }
    }
}

impl OutboundSchedule {
    pub fn all_closed(&self) -> bool {
        self.ctrl_closed && self.audio_closed && self.video_closed && self.bulk_closed
    }

    pub fn next_outbound_item(
        &mut self,
        ctrl_rx: &mut mpsc::UnboundedReceiver<CtrlOutboundItem>,
        video_rx: &mut mpsc::UnboundedReceiver<Vec<u8>>,
        bulk_rx: &mut mpsc::UnboundedReceiver<BulkOutboundItem>,
    ) -> Option<OutboundItem> {
        self.audio_closed = true;
        self.next_outbound_item_with_audio(ctrl_rx, None, video_rx, bulk_rx)
    }

    pub fn next_outbound_item_with_audio(
        &mut self,
        ctrl_rx: &mut mpsc::UnboundedReceiver<CtrlOutboundItem>,
        audio_rx: Option<&AudioOutboundQueue>,
        video_rx: &mut mpsc::UnboundedReceiver<Vec<u8>>,
        bulk_rx: &mut mpsc::UnboundedReceiver<BulkOutboundItem>,
    ) -> Option<OutboundItem> {
        if let Some(c) = try_recv_chan(ctrl_rx, &mut self.ctrl_closed) {
            return Some(OutboundItem::Ctrl(c));
        }
        if !self.audio_closed {
            match audio_rx {
                Some(q) => {
                    if let Some(a) = q.try_pop() {
                        return Some(OutboundItem::Audio(a));
                    }
                    if q.is_closed() {
                        self.audio_closed = true;
                    }
                }
                None => {
                    self.audio_closed = true;
                }
            }
        }
        let take_video = |s: &mut Self, rx: &mut mpsc::UnboundedReceiver<Vec<u8>>| {
            try_recv_chan(rx, &mut s.video_closed).map(|v| {
                s.prefer_bulk_next = true;
                OutboundItem::Video(v)
            })
        };
        let take_bulk = |s: &mut Self, rx: &mut mpsc::UnboundedReceiver<BulkOutboundItem>| {
            try_recv_chan(rx, &mut s.bulk_closed).map(|b| {
                s.prefer_bulk_next = false;
                OutboundItem::Bulk(b)
            })
        };
        if self.prefer_bulk_next {
            take_bulk(self, bulk_rx).or_else(|| take_video(self, video_rx))
        } else {
            take_video(self, video_rx).or_else(|| take_bulk(self, bulk_rx))
        }
    }
}

struct WriterDoneGuard(watch::Sender<bool>);
impl Drop for WriterDoneGuard {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

async fn feed_frame<S: Sink<Message, Error = WsError> + Unpin>(
    ws_sink: &mut S,
    tx_cipher: &mut DirectionalCipher,
    channel: u8,
    payload: &[u8],
) -> bool {
    let mut encrypted = Vec::with_capacity(payload.len() + 32);
    if tx_cipher
        .seal_into(channel, payload, &mut encrypted)
        .is_err()
    {
        let _ = ws_sink.send(Message::Close(None)).await;
        return false;
    }
    ws_sink.feed(Message::Binary(encrypted)).await.is_ok()
}

pub async fn run_ws_writer<S: Sink<Message, Error = WsError> + Unpin>(
    mut ws_sink: S,
    mut tx_cipher: DirectionalCipher,
    mut channels: OutboundChannels,
    writer_done_tx: watch::Sender<bool>,
) {
    let _guard = WriterDoneGuard(writer_done_tx);
    let mut sched = OutboundSchedule {
        audio_closed: channels.audio_rx.is_none(),
        ..Default::default()
    };

    while !sched.all_closed() {
        let first = match sched.next_outbound_item_with_audio(
            &mut channels.ctrl_rx,
            channels.audio_rx.as_deref(),
            &mut channels.video_rx,
            &mut channels.bulk_rx,
        ) {
            Some(item) => Some(item),
            None if sched.all_closed() => break,
            None => {
                if let Some(ref audio_q) = channels.audio_rx {
                    if !sched.audio_closed {
                        let audio_notified = audio_q.notify.notified();
                        tokio::pin!(audio_notified);
                        audio_notified.as_mut().enable();
                        if let Some(item) = sched.next_outbound_item_with_audio(
                            &mut channels.ctrl_rx,
                            Some(audio_q),
                            &mut channels.video_rx,
                            &mut channels.bulk_rx,
                        ) {
                            Some(item)
                        } else if sched.all_closed() {
                            break;
                        } else {
                            tokio::select! {
                                biased;
                                item = channels.ctrl_rx.recv(), if !sched.ctrl_closed => match item {
                                    Some(i) => Some(OutboundItem::Ctrl(i)),
                                    None => { sched.ctrl_closed = true; continue; }
                                },
                                _ = &mut audio_notified, if !sched.audio_closed => continue,
                                item = channels.video_rx.recv(), if !sched.video_closed => match item {
                                    Some(v) => { sched.prefer_bulk_next = true; Some(OutboundItem::Video(v)) }
                                    None => { sched.video_closed = true; continue; }
                                },
                                item = channels.bulk_rx.recv(), if !sched.bulk_closed => match item {
                                    Some(b) => { sched.prefer_bulk_next = false; Some(OutboundItem::Bulk(b)) }
                                    None => { sched.bulk_closed = true; continue; }
                                },
                            }
                        }
                    } else {
                        tokio::select! {
                            biased;
                            item = channels.ctrl_rx.recv(), if !sched.ctrl_closed => match item {
                                Some(i) => Some(OutboundItem::Ctrl(i)),
                                None => { sched.ctrl_closed = true; continue; }
                            },
                            item = channels.video_rx.recv(), if !sched.video_closed => match item {
                                Some(v) => { sched.prefer_bulk_next = true; Some(OutboundItem::Video(v)) }
                                None => { sched.video_closed = true; continue; }
                            },
                            item = channels.bulk_rx.recv(), if !sched.bulk_closed => match item {
                                Some(b) => { sched.prefer_bulk_next = false; Some(OutboundItem::Bulk(b)) }
                                None => { sched.bulk_closed = true; continue; }
                            },
                        }
                    }
                } else {
                    tokio::select! {
                        biased;
                        item = channels.ctrl_rx.recv(), if !sched.ctrl_closed => match item {
                            Some(i) => Some(OutboundItem::Ctrl(i)),
                            None => { sched.ctrl_closed = true; continue; }
                        },
                        item = channels.video_rx.recv(), if !sched.video_closed => match item {
                            Some(v) => { sched.prefer_bulk_next = true; Some(OutboundItem::Video(v)) }
                            None => { sched.video_closed = true; continue; }
                        },
                        item = channels.bulk_rx.recv(), if !sched.bulk_closed => match item {
                            Some(b) => { sched.prefer_bulk_next = false; Some(OutboundItem::Bulk(b)) }
                            None => { sched.bulk_closed = true; continue; }
                        },
                    }
                }
            }
        };

        let (mut current, mut batched, mut batch_bytes) = (first, 0usize, 0usize);
        let (mut failed, mut closed) = (false, false);

        while let Some(item) = current {
            let item_bytes = match &item {
                OutboundItem::Ctrl(CtrlOutboundItem::Frame { payload, .. })
                | OutboundItem::Bulk(BulkOutboundItem::Frame { payload, .. }) => payload.len(),
                OutboundItem::Audio(payload) | OutboundItem::Video(payload) => payload.len(),
                _ => 0,
            };
            match item {
                OutboundItem::Ctrl(CtrlOutboundItem::Frame { channel, payload })
                | OutboundItem::Bulk(BulkOutboundItem::Frame { channel, payload }) => {
                    if !feed_frame(&mut ws_sink, &mut tx_cipher, channel, &payload).await {
                        failed = true;
                        break;
                    }
                }
                OutboundItem::Audio(payload) => {
                    if !feed_frame(&mut ws_sink, &mut tx_cipher, CHAN_AUDIO, &payload).await {
                        failed = true;
                        break;
                    }
                }
                OutboundItem::Video(payload) => {
                    if !feed_frame(&mut ws_sink, &mut tx_cipher, CHAN_VIDEO, &payload).await {
                        failed = true;
                        break;
                    }
                }
                OutboundItem::Ctrl(CtrlOutboundItem::FlushNotify(done_tx))
                | OutboundItem::Bulk(BulkOutboundItem::FlushNotify(done_tx)) => {
                    let res = ws_sink.flush().await;
                    let _ = done_tx.send(());
                    if res.is_err() {
                        failed = true;
                        break;
                    }
                    batch_bytes = 0;
                }
                OutboundItem::Ctrl(CtrlOutboundItem::WsPing) => {
                    if ws_sink.feed(Message::Ping(Vec::new())).await.is_err() {
                        failed = true;
                        break;
                    }
                }
                OutboundItem::Ctrl(CtrlOutboundItem::Close) => {
                    let _ = ws_sink.flush().await;
                    let _ = ws_sink.send(Message::Close(None)).await;
                    let _ = ws_sink.close().await;
                    closed = true;
                    break;
                }
            }

            batched += 1;
            batch_bytes = batch_bytes.saturating_add(item_bytes);
            if batched >= MAX_WRITE_BATCH || batch_bytes >= MAX_BATCH_BYTES {
                break;
            }
            current = sched.next_outbound_item_with_audio(
                &mut channels.ctrl_rx,
                channels.audio_rx.as_deref(),
                &mut channels.video_rx,
                &mut channels.bulk_rx,
            );
        }

        if failed || closed || ws_sink.flush().await.is_err() {
            break;
        }
    }
}
