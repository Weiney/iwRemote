# iwRemote Direct Encrypted Wire Protocol (`PROTOCOL_VERSION = 3`)

Human-readable specification of the iwRemote v3 serverless direct peer-to-peer protocol. The authoritative implementations are [`crates/iwr-protocol`](../crates/iwr-protocol) (Rust) and [`packages/protocol`](../packages/protocol) (TypeScript), cross-verified byte-for-byte via [`crates/iwr-protocol/fixtures/v3-test-vectors.json`](../crates/iwr-protocol/fixtures/v3-test-vectors.json).

```mermaid
sequenceDiagram
  participant C as Controller (Desktop / iOS / Web)
  participant L as UDP :21119 (LAN Multicast/Broadcast)
  participant H as Rust Host (iwRemote :21120)

  opt Optional Zero-Config LAN Discovery
    C->>L: {"t":"iwr-discover","proto":3}
    H-->>C: {"t":"iwr-beacon","proto":3,"fingerprint":"...","port":21120,"addrs":[...]}
  end

  Note over C,H: TCP / WebSocket GET ws://<host>:<port>/iwr-direct
  C->>H: Text JSON: ctl-hello {proto:3, ephemeralPk, nonce, client, mode}
  H-->>C: Text JSON: host-hello {proto:3, ephemeralPk, nonce, identityPk, signature, host, auth}
  Note over C,H: Verify Ed25519 signature + optional pinned fingerprint (fp)<br/>Derive c2h_key, h2c_key, auth_token via X25519 + HMAC-SHA256
  Note over C,H: All subsequent WebSocket frames are ChaCha20-Poly1305 encrypted binary envelopes
  C->>H: [0x01 control] auth-password {proof} OR auth-approve {}
  H-->>C: [0x01 control] auth-result {ok:true, permissions, hostInfo}
  H-->>C: [0x03 video] Encrypted JPEG/PNG frames (<= 2 in flight)
  C->>H: [0x01 control] video-ack {seq}
  C->>H: [0x02 input] Mouse / keyboard / wheel / text events
  C<<->>H: [0x04 file] / [0x05 screenshot] 64 KiB binary chunks
```

---

## 1. Protocol Constants

| Constant | Value | Description |
|---|---|---|
| `PROTOCOL_VERSION` | `3` | Wire protocol version (`proto: 3`) |
| `DEFAULT_DIRECT_PORT` | `21120` | Default TCP port for `GET /iwr-direct` and `GET /healthz` |
| `DEFAULT_DISCOVERY_PORT` | `21119` | UDP multicast/broadcast LAN discovery port |
| `DISCOVERY_MULTICAST_IPV4` | `239.255.77.88` | IPv4 multicast group joined for LAN beacons |
| `PBKDF2_ITERATIONS` | `100_000` | Default `PBKDF2-HMAC-SHA256` rounds (`32`-byte derived key, `16`-byte salt) |
| `TEMP_PASSWORD_LENGTH` | `6` | Unambiguous alphabet `23456789abcdefghjkmnpqrstuvwxyz` |
| `CHAN_CONTROL` | `0x01` | Control & authentication JSON channel |
| `CHAN_INPUT` | `0x02` | Mouse / keyboard / wheel / text JSON channel |
| `CHAN_VIDEO` | `0x03` | Binary encoded video frame channel |
| `CHAN_FILE` | `0x04` | Binary file transfer chunk channel |
| `CHAN_SCREENSHOT` | `0x05` | Binary lossless PNG screenshot slice channel |
| `VIDEO_CODEC_JPEG` / `PNG` | `1` / `2` | Codec byte in `VideoFrameHeader` |
| `MAX_INFLIGHT_VIDEO_FRAMES` | `2` | Maximum unacknowledged `frame_seq` frames allowed in flight |
| `FILE_CHUNK_BYTES` | `65_536` (64 KiB) | Maximum raw payload slice per `0x04` file chunk |
| `SCREENSHOT_SLICE_BYTES` | `65_536` (64 KiB) | Maximum PNG byte slice per `0x05` screenshot chunk |
| `SCREENSHOT_MAX_BYTES` | `16_777_216` (16 MiB) | Maximum total assembled lossless PNG screenshot size |

---

## 2. HTTP & WebSocket Listener (`:21120`)

`iwr-host` multiplexes HTTP health probes and WebSocket upgrades on a single TCP listener:

- **`GET /healthz`** (also `HEAD` / `OPTIONS` with CORS headers): returns `200 OK` with `{"ok":true,"proto":3}`.
- **`GET /iwr-direct`** (with `Upgrade: websocket`): upgrades to the v3 direct session stream (`max_message_size = 32 MiB`, `max_frame_size = 16 MiB`). Plain HTTP `GET /iwr-direct` without WebSocket upgrade returns `426 Upgrade Required`.

---

## 3. 1-RTT Authenticated Handshake & Key Derivation

Only the first two WebSocket messages are UTF-8 JSON text frames (`ctl-hello` and `host-hello`). Every subsequent frame MUST be an encrypted binary frame; receiving any plaintext text frame after `host-hello` immediately terminates the connection.

### 3.1 `ctl-hello` (Controller → Host)

```json
{
  "t": "ctl-hello",
  "proto": 3,
  "ephemeralPk": "<base64 32B X25519 public key>",
  "nonce": "<base64 16B random>",
  "client": {
    "id": "a1b2c3d4e5f60718",
    "name": "iPhone",
    "platform": "ios"
  },
  "mode": "control"
}
```

- `mode`: `"control"` | `"view"` | `"file"`.
- `platform`: `"windows"` | `"macos"` | `"linux"` | `"ios"` | `"android"` | `"web"`.

### 3.2 `host-hello` (Host → Controller)

The host generates a fresh `X25519` keypair `(host_sk, host_pk)` and `16`-byte `host_nonce`, computes the handshake transcript hash:

```text
transcript_hash = SHA256("iwr-v3-hello" || ctl_pk || ctl_nonce || host_pk || host_nonce)
```

and signs `transcript_hash` with its persistent `Ed25519` identity keypair (`fingerprint = hex(SHA256(identity_pk)[0..8])`, 16 lowercase hex chars):

```json
{
  "t": "host-hello",
  "proto": 3,
  "ephemeralPk": "<base64 32B X25519 public key>",
  "nonce": "<base64 16B random>",
  "identityPk": "<base64 32B Ed25519 public key>",
  "signature": "<base64 64B Ed25519 signature>",
  "host": {
    "fingerprint": "a1b2c3d4e5f60718",
    "name": "Studio-PC",
    "platform": "windows"
  },
  "auth": {
    "methods": ["password", "approve"],
    "salt": "<base64 16B persistent salt>",
    "iterations": 100000
  }
}
```

### 3.3 Identity Verification & Fingerprint Pinning (`fp`)

1. The controller recomputes `hex(SHA256(identityPk)[0..8])`, verifies it equals `host.fingerprint`, and verifies `Ed25519.verify_strict(identityPk, transcript_hash, signature)`. Any mismatch aborts with `"protocol_error"`.
2. **Pinned Fingerprint Guard**: If the connection originated from an `iwr://` or `#/connect` link, LAN discovery peer, or saved AddressBook/Recent entry carrying an expected `fp`, the controller enforces `host.fingerprint === expected_fp` **before** sending any authentication frame. On mismatch, it closes immediately with `"fingerprint_mismatch"` without transmitting any password proof.
3. Bare `IP:Port` connections without an expected `fp` use Trust-On-First-Use (TOFU) and persist the verified `fingerprint` into Recents upon authentication.

### 3.4 Directional Key Derivation

```text
shared     = X25519(my_ephemeral_sk, peer_ephemeral_pk)   // reject all-zero 32B output
prk        = HMAC-SHA256(key = ctl_nonce || host_nonce, data = shared)
c2h_key    = HMAC-SHA256(key = prk, data = "iwr-v3-c2h"  || transcript_hash)
h2c_key    = HMAC-SHA256(key = prk, data = "iwr-v3-h2c"  || transcript_hash)
auth_token = HMAC-SHA256(key = prk, data = "iwr-v3-auth" || transcript_hash)
```

---

## 4. Encrypted Binary Envelope

Every post-hello WebSocket binary frame uses `DirectionalCipher` (`c2h_key` for Controller → Host, `h2c_key` for Host → Controller) with RFC 8439 `ChaCha20-Poly1305`:

```text
wire_frame = [seq_be: u64 BE (8B)] || ChaCha20Poly1305.seal(
    key       = dir_key,
    nonce     = [0x00, 0x00, 0x00, 0x00] || seq_be_8B,   // 12 bytes
    aad       = seq_be_8B,                               // 8-byte sequence authenticated as AAD
    plaintext = [channel: u8 (1B)] || payload_bytes
)
```

- Minimum encrypted frame length: `25` bytes (`8B seq + 1B channel + 16B Poly1305 tag`).
- Each direction maintains an independent monotonic counter `seq = 0, 1, 2, ...`.
- The receiver checks `u64::from_be_bytes(frame[0..8]) == expected_rx_seq` and verifies the Poly1305 tag over `aad = seq_be_8B`. Out-of-order, replayed, or tampered frames close the WebSocket immediately.

---

## 5. Multiplexed Channels (`0x01` – `0x05`)

### 5.1 Channel `0x01` — Control & Authentication (UTF-8 JSON)

#### Authentication Phase
- **`auth-password`** (Controller → Host):
  ```text
  pw_key = PBKDF2-HMAC-SHA256(password_utf8, salt, iterations, 32)
  proof  = base64(HMAC-SHA256(key = pw_key, data = auth_token))
  ```
  Payload: `{"t":"auth-password","proof":"<base64 32B>"}`. Plaintext passwords and `pw_key` never cross the network. Failed attempts are rate-limited per IP (lockout after repeated failures).
- **`auth-approve`** (Controller → Host): `{"t":"auth-approve"}` — triggers a 30-second native approval window on the host (`ApprovalWindow`).
- **`auth-result`** (Host → Controller):
  - Success: `{"t":"auth-result","ok":true,"permissions":{...},"hostInfo":{...}}`
  - Failure: `{"t":"auth-result","ok":false,"reason":"bad_password"|"locked"|"rejected"|"timeout"|"disabled"|"busy","retry":true,"remaining":4}`

#### Active Session Control Messages (`t`)

| `t` | Direction | Fields & Semantics |
|---|---|---|
| `host-info` | Host → Ctl | `fingerprint`, `name`, `platform`, `displays[]` (with optional `preset`), `activeDisplayId`, `permissions`, `quality`, `audio`, `capabilities` (incl. `snugCompanion?: boolean`), `privacyCurtain` |
| `select-display` | Ctl → Host | `displayId` |
| `display-changed` | Host → Ctl | `displays[]`, `activeDisplayId` |
| `set-quality` | Ctl → Host | `quality { preset: "smooth"\|"balanced"\|"hd"\|"custom", bitrateKbps?, fps?, codec }` |
| `set-audio` | Ctl → Host | `enabled` |
| `video-ack` | Ctl → Host | `seq: u32` — acknowledges rendered `frame_seq` to release host send window |
| `clipboard` | Both | `text` (UTF-8, honored when `permissions.clipboard` is true) |
| `special` | Ctl → Host | `action` ∈ `ctrl-alt-del`, `lock-screen`, `task-manager`, `show-desktop`, `alt-tab`, `win`, `print-screen` |
| `client-viewport` | Ctl → Host | `width`, `height`, `scaleFactor` — reports live controller viewport dimensions & DPR for adaptive virtual displays and macOS Snug cooperation |
| `virtual-display` | Ctl → Host | `action` (`"ensure" \| "resize" \| "remove"`), `width?`, `height?`, `scaleFactor?`, `preset?` (`"auto" \| "phone" \| "tablet" \| "desktop" \| "custom"`) |
| `privacy-curtain` | Ctl → Host | `enabled: boolean` |
| `privacy-state` | Host → Ctl | `enabled: boolean` |
| `window-list` | Ctl → Host | `reqId` |
| `window-list-result` | Host → Ctl | `reqId`, `windows?: [{ id, title, appName, minimized }]`, `error?` |
| `window-action` | Ctl → Host | `windowId`, `action` ∈ `focus`, `maximize`, `left-half`, `right-half`, `minimize` |
| `capture-shot` | Ctl → Host | `reqId` — requests lossless PNG screenshot over `0x05` chunks |
| `capture-shot-result` | Host → Ctl | `reqId`, `width?`, `height?`, `totalChunks?`, `error?` |
| `fs-list` | Ctl → Host | `reqId`, `path: string \| null` (`null` lists host sandbox download root) |
| `fs-list-result` | Host → Ctl | `reqId`, `result?: { path, parent, entries: [{ name, dir, size, mtime }], sep }`, `error?` |
| `file-offer` | Sender → Receiver | `id`, `name`, `size`, `targetDir?` |
| `file-accept` / `file-reject` | Receiver → Sender | `id` (plus `reason` on reject) |
| `file-end` | Sender → Receiver | `id` — sent after final `0x04` chunk |
| `file-done` | Receiver → Sender | `id`, `path` — finalized non-overwriting destination path |
| `file-cancel` | Either | `id`, `reason` |
| `file-request` | Ctl → Host | `id`, `path` — requests host file download (sandboxed inside download root) |
| `ping` / `pong` | Both | `ts: f64` — RTT measurement & keepalive |
| `notice` | Host → Ctl | `level` (`"info" \| "warn" \| "error"`), `code`, `text` |
| `hangup` | Either | `reason?` |

### 5.2 Channel `0x02` — Input Events (UTF-8 JSON)

Accepted only after authentication when `mode == "control"` and `permissions.control == true`:

| `t` | Fields | Description |
|---|---|---|
| `mm` | `x`, `y` | Normalized `[0..1]` absolute pointer coordinates on active display |
| `mr` | `dx`, `dy` | Relative pointer delta in pixels (Pointer Lock Game Mode / Touchpad) |
| `md` / `mu` | `b` | Mouse button down/up (`0` left, `1` middle, `2` right, `3` back, `4` forward) |
| `wh` | `dx`, `dy` | Scroll wheel delta |
| `kd` / `ku` | `code` | Physical `KeyboardEvent.code` key down/up |
| `tx` | `text` | Unicode text commit (IME / soft keyboard) |
| `reset` | — | Releases all tracked held keys and mouse buttons |

`TrackedInputDispatcher` automatically releases any held keys or mouse buttons on `reset` or session teardown.

### 5.3 Channel `0x03` — Video Frame Binary (`VideoFrameHeader`)

17-byte big-endian binary header followed immediately by encoded image bytes:

```text
[codec: u8] [frame_seq: u32 BE] [width: u16 BE] [height: u16 BE] [ts_ms: u64 BE] [image_bytes...]
   1 byte         4 bytes            2 bytes          2 bytes         8 bytes
```

- `codec`: `1` = JPEG (`image/jpeg`), `2` = PNG (`image/png`).
- **Credit Flow Control (`MAX_INFLIGHT_VIDEO_FRAMES = 2`)**: The host pauses encoding new frames while `sent_frame_seq - acked_frame_seq >= 2`. As soon as the controller decodes and paints a frame onto `<canvas>`, it sends `{"t":"video-ack","seq":frame_seq}` on `0x01`, keeping latency bounded on slow links without bufferbloat.
- **Perceptual Idle Skip**: A 64-point stride hash skips re-encoding identical frames when the desktop is static, forcing a refresh at least once every `1000 ms` or immediately on display/quality change.

### 5.4 Channel `0x04` — File Transfer Chunk Binary (`FileChunkHeader`)

```text
[id_len: u8] [id_utf8: id_len B] [offset: u64 BE (8B)] [chunk_bytes (<= 64 KiB)...]
```

- Receiver validates contiguous `offset == written_bytes` and writes into a temporary `.part` file.
- Upon `file-end`, the receiver atomically renames the `.part` file to a sanitized, non-overwriting filename (`name.ext`, `name (1).ext`, ...); aborted or disconnected sessions delete incomplete `.part` files automatically.

### 5.5 Channel `0x05` — Lossless Screenshot Chunk Binary (`ScreenshotChunkHeader`)

```text
[req_id_len: u8] [req_id_utf8: req_id_len B] [chunk_idx: u16 BE] [total_chunks: u16 BE] [width: u16 BE] [height: u16 BE] [png_slice (<= 64 KiB)...]
```

- `0 <= chunk_idx < total_chunks`, total assembled PNG size `<= 16 MiB`.
- Followed by `capture-shot-result` on `0x01` (`{ reqId, width, height, totalChunks }`), after which the controller verifies all slices `[0..totalChunks-1]` are present and saves the lossless PNG.

---

## 6. LAN UDP Auto-Discovery (`:21119`)

When `lanDiscovery` is enabled, `iwr-lan` binds UDP `:21119`, joins IPv4 multicast group `239.255.77.88:21119`, and exchanges compact UTF-8 JSON datagrams (`<= 512` bytes):

- **Periodic / Unicast Reply Beacon (`iwr-beacon`)**:
  ```json
  {
    "t": "iwr-beacon",
    "proto": 3,
    "fingerprint": "a1b2c3d4e5f60718",
    "name": "Studio-PC",
    "platform": "windows",
    "port": 21120,
    "addrs": ["192.168.1.50:21120", "100.64.0.8:21120"]
  }
  ```
- **Active Discovery Probe (`iwr-discover`)**:
  ```json
  { "t": "iwr-discover", "proto": 3 }
  ```
  Sent to `239.255.77.88:21119` and `255.255.255.255:21119`; active hosts reply immediately with `iwr-beacon` via unicast UDP to the requester. Self-beacons matching `local_fingerprint` are filtered out, and stale peers expire automatically.

---

## 7. Serverless Direct Links (`iwr://`, `#/connect`) & QR Codes

`parseConnectLink` / `buildConnectLink` (`crates/iwr-protocol/src/links.rs` & `packages/protocol/src/links.ts`) support `iwr://connect?...`, `http(s)://<origin>/#/connect?...`, `#/connect?...`, bare `IPv4:Port`, `IPv4` (defaults to `:21120`), `[IPv6]:Port`, `hostname:Port`, and multi-line invite text snippets. Custom scheme `snug://` is intentionally rejected so `iwRemote` never collides with external [`zephyr4123/snug`](https://github.com/zephyr4123/snug) (see [Snug macOS Integration](snug-macos-integration.md)):

| Query Param | Values | Description |
|---|---|---|
| `addr` / `host` | `IPv4:port`, `[IPv6]:port`, `hostname:port` | Primary direct host endpoint (port `1..65535`, defaults to `21120`) |
| `alt` | Comma-separated or repeated endpoints | Optional fallback candidate addresses (e.g., Tailscale / IPv6) |
| `fp` | 16 lowercase hex chars (`^[0-9a-f]{16}$`) | Pinned host `Ed25519` identity fingerprint |
| `pwd` / `password` | UTF-8 string (`1..128` chars) | Optional temporary or permanent password |
| `mode` | `control` \| `view` \| `file` | Session mode (defaults to `control`) |
| `vd` / `vdisplay` | `auto` \| `phone` \| `tablet` \| `desktop` \| `custom` | Adaptive virtual display preset |
| `privacy` | `1` / `true` or `0` / `false` | Requests host Privacy Curtain upon connect |

Dangerous URI schemes (`javascript:`, `data:`, `file:`, `vbscript:`, `blob:`, `about:`), credentials in endpoints, invalid ports, and inputs over `2048` characters are strictly rejected. QR payloads are rendered in-app via a zero-dependency ISO/IEC 18004 Byte Mode encoder (`crates/iwr-protocol/src/qr.rs` & `packages/protocol/src/qr.ts`).
