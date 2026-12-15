use std::sync::atomic::{AtomicU64, Ordering};

use iwr_protocol::{
    encode_json_vec, is_valid_clipboard_image_id, ClipboardImageChunkHeader, ClipboardImageMime,
    DirectControlMsg, CHAN_CLIPBOARD_IMAGE, CHAN_CONTROL, CLIPBOARD_IMAGE_MAX_BYTES,
    CLIPBOARD_IMAGE_MAX_CHUNKS, CLIPBOARD_IMAGE_SLICE_BYTES,
};
use tokio::sync::mpsc;

use crate::outbound::CtrlOutboundItem;

static HOST_CLIPBOARD_IMAGE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn next_host_clipboard_image_id() -> String {
    let seq = HOST_CLIPBOARD_IMAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("hclip_{seq}")
}

pub struct EncodedClipboardImageStream {
    pub start_payload: Vec<u8>,
    pub chunk_frames: Vec<Vec<u8>>,
}

pub fn encode_clipboard_image_stream(
    preferred_id: Option<&str>,
    png_bytes: &[u8],
) -> Option<EncodedClipboardImageStream> {
    if png_bytes.is_empty() || png_bytes.len() > CLIPBOARD_IMAGE_MAX_BYTES {
        return None;
    }
    let total_bytes = u32::try_from(png_bytes.len()).ok()?;
    let total_chunks_usize = png_bytes.len().div_ceil(CLIPBOARD_IMAGE_SLICE_BYTES);
    let total_chunks = u16::try_from(total_chunks_usize).ok()?;
    if total_chunks == 0 || total_chunks > CLIPBOARD_IMAGE_MAX_CHUNKS {
        return None;
    }

    let id = match preferred_id {
        Some(raw) if is_valid_clipboard_image_id(raw) => raw.to_string(),
        _ => next_host_clipboard_image_id(),
    };

    let start_msg = DirectControlMsg::ClipboardImageStart {
        id: id.clone(),
        mime: ClipboardImageMime::Png,
        total_bytes,
        total_chunks,
    };
    let start_payload = encode_json_vec(&start_msg).ok()?;

    let mut chunk_frames = Vec::with_capacity(total_chunks_usize);
    for (idx, slice) in png_bytes.chunks(CLIPBOARD_IMAGE_SLICE_BYTES).enumerate() {
        let chunk_index = u16::try_from(idx).ok()?;
        let frame = ClipboardImageChunkHeader {
            id: id.clone(),
            chunk_index,
            total_chunks,
        }
        .encode(slice)
        .ok()?;
        chunk_frames.push(frame);
    }

    Some(EncodedClipboardImageStream {
        start_payload,
        chunk_frames,
    })
}

pub fn send_encoded_clipboard_image(
    tx: &mpsc::UnboundedSender<CtrlOutboundItem>,
    encoded: &EncodedClipboardImageStream,
) {
    if tx
        .send(CtrlOutboundItem::Frame {
            channel: CHAN_CONTROL,
            payload: encoded.start_payload.clone(),
        })
        .is_err()
    {
        return;
    }
    for frame in &encoded.chunk_frames {
        if tx
            .send(CtrlOutboundItem::Frame {
                channel: CHAN_CLIPBOARD_IMAGE,
                payload: frame.clone(),
            })
            .is_err()
        {
            break;
        }
    }
}
