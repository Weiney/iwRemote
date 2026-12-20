/**
 * Shared v3 Direct P2P protocol constants.
 * Mirrors `crates/iwr-protocol/src/lib.rs` byte-for-byte.
 */

export const PROTOCOL_VERSION = 3;

export const DEFAULT_DIRECT_PORT = 21120;
export const DEFAULT_DISCOVERY_PORT = 21119;
export const DISCOVERY_MULTICAST_IPV4 = "239.255.77.88";

export const CHAN_CONTROL = 0x01;
export const CHAN_INPUT = 0x02;
export const CHAN_VIDEO = 0x03;
export const CHAN_FILE = 0x04;
export const CHAN_SCREENSHOT = 0x05;
export const CHAN_TERMINAL = 0x06;
export const CHAN_CLIPBOARD_IMAGE = 0x07;
export const CHAN_AUDIO = 0x08;

export const AUDIO_CODEC_IMA_ADPCM = 1;
export const AUDIO_CODEC_PCM_S16LE = 2;
export const AUDIO_HEADER_BYTES = 10;

export const VIDEO_CODEC_JPEG = 1;
export const VIDEO_CODEC_PNG = 2;
export const VIDEO_CODEC_TILED = 3;
export const VIDEO_CODEC_H264 = 4;
export const H264_FLAG_KEYFRAME = 0x01;
export const TILE_FLAG_KEYFRAME = 0x01;
export const TILE_FLAG_LOSSLESS_SETTLE = 0x02;
export const MAX_INFLIGHT_VIDEO_FRAMES = 2;

export const PBKDF2_ITERATIONS = 100_000;
export const KEY_BYTES = 32;
export const SALT_BYTES = 16;
export const HELLO_NONCE_BYTES = 16;

export const FINGERPRINT_REGEX = /^[0-9a-f]{16}$/;

/** Brute-force lockout thresholds enforced by the host authenticator. */
export const AUTH_MAX_FAILURES_PER_CONTROLLER = 5;
export const AUTH_MAX_FAILURES_GLOBAL = 20;
export const AUTH_LOCKOUT_WINDOW_MS = 10 * 60_000;

/** How long the host user has to answer an approval prompt. */
export const APPROVAL_TIMEOUT_MS = 30_000;

/** Temporary password: 6 chars, no ambiguous characters (0/o, 1/l/i). */
export const TEMP_PASSWORD_LENGTH = 6;
export const TEMP_PASSWORD_ALPHABET = "23456789abcdefghjkmnpqrstuvwxyz";

/** File & screenshot chunking limits. */
export const FILE_CHUNK_BYTES = 64 * 1024;
export const FILE_DOWNLOAD_WINDOW_BYTES = 16 * FILE_CHUNK_BYTES;
export const FILE_BUFFER_HIGH_WATER = 4 * 1024 * 1024;
export const FILE_BUFFER_LOW_WATER = 1 * 1024 * 1024;
export const SCREENSHOT_SLICE_BYTES = 64 * 1024;
export const SCREENSHOT_MAX_BYTES = 16 * 1024 * 1024;
export const CLIPBOARD_IMAGE_SLICE_BYTES = 64 * 1024;
export const CLIPBOARD_IMAGE_MAX_BYTES = 16 * 1024 * 1024;
export const CLIPBOARD_IMAGE_MAX_CHUNKS = 512;
export const HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN = 512 * 1024;
export const TERMINAL_CHUNK_BYTES = 32 * 1024;

/** Stats & RTT sampling intervals on the controller. */
export const STATS_INTERVAL_MS = 1_000;
export const PING_INTERVAL_MS = 2_000;

/** Wheel: one notch = 120 units (Windows WHEEL_DELTA). */
export const WHEEL_DELTA = 120;

/** Well-known session close reasons. */
export const CloseReasons = {
  userHangup: "user_hangup",
  hostDisconnect: "host_disconnect",
  sessionPreempted: "session_preempted",
  authFailed: "auth_failed",
  rejected: "rejected",
  timeout: "timeout",
  fingerprintMismatch: "fingerprint_mismatch",
  reciprocalControl: "reciprocal_control",
  selfConnection: "self_connection",
  protocolError: "protocol_error",
  unreachable: "unreachable",
  peerGone: "peer_gone",
  error: "error",
} as const;
