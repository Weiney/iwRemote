use serde::{Deserialize, Serialize};

pub mod audio;
pub mod crypto;
pub mod links;
pub mod qr;
pub mod wire;
pub mod ws_url;

pub use audio::*;
pub use crypto::*;
pub use links::*;
pub use qr::*;
pub use wire::*;
pub use ws_url::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoLockPolicy {
    Auto,
    #[default]
    Always,
    IfWasLocked,
    Never,
}

pub const PROTOCOL_VERSION: u32 = 3;
pub const DEFAULT_DIRECT_PORT: u16 = 21120;
pub const DEFAULT_DISCOVERY_PORT: u16 = 21119;

pub const CHAN_CONTROL: u8 = 0x01;
pub const CHAN_INPUT: u8 = 0x02;
pub const CHAN_VIDEO: u8 = 0x03;
pub const CHAN_FILE: u8 = 0x04;
pub const CHAN_SCREENSHOT: u8 = 0x05;
pub const CHAN_TERMINAL: u8 = 0x06;
pub const CHAN_CLIPBOARD_IMAGE: u8 = 0x07;
pub const CHAN_AUDIO: u8 = 0x08;

pub const AUDIO_CODEC_IMA_ADPCM: u8 = 1;
pub const AUDIO_CODEC_PCM_S16LE: u8 = 2;
pub const AUDIO_HEADER_BYTES: usize = 10;

pub const PBKDF2_ITERATIONS: u32 = 100_000;

pub const VIDEO_CODEC_JPEG: u8 = 1;
pub const VIDEO_CODEC_PNG: u8 = 2;
pub const VIDEO_CODEC_TILED: u8 = 3;
pub const VIDEO_CODEC_H264: u8 = 4;
pub const H264_FLAG_KEYFRAME: u8 = 0x01;
pub const TILE_FLAG_KEYFRAME: u8 = 0x01;
pub const TILE_FLAG_LOSSLESS_SETTLE: u8 = 0x02;
pub const MAX_INFLIGHT_VIDEO_FRAMES: usize = 2;
pub const FILE_CHUNK_BYTES: usize = 64 * 1024;
pub const FILE_DOWNLOAD_WINDOW_BYTES: u64 = 16 * (FILE_CHUNK_BYTES as u64);
pub const SCREENSHOT_SLICE_BYTES: usize = 64 * 1024;
pub const SCREENSHOT_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const CLIPBOARD_IMAGE_SLICE_BYTES: usize = 64 * 1024;
pub const CLIPBOARD_IMAGE_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const CLIPBOARD_IMAGE_MAX_CHUNKS: u16 = 512;
pub const HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN: usize = 512 * 1024;
pub const TEMP_PASSWORD_LENGTH: usize = 6;
pub const TEMP_PASSWORD_ALPHABET: &[u8] = b"23456789abcdefghjkmnpqrstuvwxyz";
pub const DISCOVERY_MULTICAST_IPV4: [u8; 4] = [239, 255, 77, 88];
