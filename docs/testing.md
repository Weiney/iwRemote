# Testing iwRemote v3

This guide covers automated verification across the Native Rust workspace, TypeScript packages, and live Playwright direct P2P + 7-viewport zero-overflow E2E suite, as well as hardware/OS manual verification checklists (`UNVERIFIED-ON-LIVE-PARSEC-VDD`, `UNVERIFIED-ON-MACOS`, `UNVERIFIED-ON-LINUX`, `UNVERIFIED-ON-IOS`).

---

## 1. Automated Test Suites

### 1.1 Native Rust Workspace (`Cargo.toml` + `crates/*`)

```bash
# Run all unit and integration tests across all 6 Rust crates
cargo test --workspace

# Crate-focused runs while iterating
cargo test -p iwr-protocol
cargo test -p iwr-lan
cargo test -p iwr-capture
cargo test -p iwr-input
cargo test -p iwr-host
cargo test -p iwr-desktop
```

Covered Rust invariants include:
- **`iwr-protocol`**: RFC 7748 `X25519` + `Ed25519` + RFC 8439 `ChaCha20-Poly1305` (`aad = seq_be_8B`, strict monotonic sequence enforcement, tamper/replay rejection), `PBKDF2-HMAC-SHA256` proofs, cross-runtime `v3-test-vectors.json` parity, `iwr://` / IPv6 link parsing, filename sanitization, and ISO 18004 QR generation.
- **`iwr-lan`**: Loopback UDP beacon broadcast/probe round-trips, self-fingerprint filtering, and local IPv4/IPv6 interface enumeration.
- **`iwr-capture` & `iwr-input`**: Synthetic animated RGBA capture, JPEG quality scaling, 64-point perceptual frame-hash idle skip, lossless PNG encoding, physical keycode scancode mapping, and `TrackedInputDispatcher` automatic sticky-key release.
- **`iwr-host` & `iwr-desktop`**: Full `ws://127.0.0.1:<port>/iwr-direct` + `GET /healthz` handshake, password lockout & approval flow, 2-frame-in-flight `video-ack` backpressure, simulated Virtual Display (`ensure`/`resize`/`remove` + disconnect teardown), Privacy Curtain state & local emergency exit, Window Workbench actions, sandboxed chunked file upload/download with path-traversal blocking and non-overwriting `name (1).ext` rename, and `IpcRouter` JSON-RPC persistence/port-rebind lifecycle.

### 1.2 TypeScript Workspace (`packages/*` & `apps/*`)

```bash
# Strict typecheck across all packages and apps
pnpm typecheck

# Run all Vitest suites
pnpm test

# Package-focused runs
pnpm --filter @iwr/protocol test
pnpm --filter @iwr/core test
pnpm --filter @iwr/ui test
pnpm --filter @iwr/web test
pnpm --filter @iwr/mobile test
```

### 1.3 Live Direct P2P & 7-Viewport Zero-Overflow E2E (`Playwright`)

`pnpm e2e` ([`e2e/direct-remote.spec.ts`](../e2e/direct-remote.spec.ts)) spawns the **real compiled Rust `iwRemote` binary** in `--headless-host` mode on an ephemeral port (`--port 0`) alongside an in-process static UI server serving `apps/web/dist` and `apps/mobile/dist`:

```bash
pnpm --filter @iwr/web build
pnpm --filter @iwr/mobile build
cargo build --release -p iwr-desktop
pnpm e2e
```

#### Headless Host CLI Flags & Environment Overrides

| Flag / Variable | Effect |
|---|---|
| `--headless-host` | Runs `iwRemote` as a headless Direct P2P host daemon without opening GUI windows |
| `--port <u16>` | Overrides direct listen port (`0` selects an ephemeral OS port) |
| `--data-dir <path>` | Isolates persistent identity keypair, settings, and address book directory |
| `--status-file <path>` | Atomically writes `{ port, fingerprint, tempPassword, addrs }` JSON once listening |
| `--download-dir <path>` | Overrides sandboxed file transfer root directory (`IWR_DOWNLOAD_DIR`) |
| `--fake-capture` | Uses deterministic animated `SyntheticCaptureBackend` (`1280×720` primary + virtual displays; `IWR_FAKE_CAPTURE=1`) |
| `--fake-vdd` | Enables simulated Virtual Display driver supporting live portrait/landscape resize (`IWR_FAKE_VDD=1`) |
| `--fake-windows` | Enables deterministic host windows for `WorkbenchSheet` focus/maximize/snap/minimize (`IWR_FAKE_WINDOWS=1`) |
| `--fake-input-log <path>` | Records injected mouse/keyboard/wheel operations as JSONL (`IWR_FAKE_INPUT_LOG`) |
| `--auto-accept` | Auto-accepts incoming manual approval requests (`IWR_AUTO_ACCEPT=1`) |
| `IWR_SCREENSHOT_DIR` | Directory where `e2e/direct-remote.spec.ts` saves `v3-*.png` visual inspection screenshots |

#### Covered Live E2E Specs

1. **Spec 1 — Desktop Direct P2P Control, File Transfer & Wrong-Password Guard**:
   - Exercises the full Desktop 2-column Bento UI (`window.__IWR_NATIVE__`), verifies wrong-password rejection, authenticates with the live host's temporary password, verifies encrypted `0x03` JPEG frames painted onto `<canvas data-testid="remote-canvas">`, injects mouse move/click + keyboard events verified in `fake-input.jsonl`, uploads a multi-chunk binary file twice (verifying byte-for-byte integrity AND non-overwriting `payload (1).bin`), downloads a binary file from the Rust host verifying exact bytes, and disconnects cleanly.
2. **Spec 2 — iOS Mobile `iwr://` Deep Link, `fingerprint_mismatch` Guard, Live Orientation VDD Sync, Privacy Curtain, Workbench & Lossless PNG Screenshot**:
   - Verifies forged `fp` aborts immediately with `"fingerprint_mismatch"` before password proof transmission; connects via `iwr://connect?addr=...&fp=...&pwd=...&vd=auto` at `393×852` portrait and verifies portrait virtual display creation (`width < height`); rotates viewport to `852×393` landscape and verifies live virtual display + `<canvas>` stream resize (`width > height`); toggles Privacy Curtain; snaps a minimized host window via `WorkbenchSheet` (`left-half`); and downloads a chunked `0x05` lossless PNG screenshot verifying the `89 50 4E 47 0D 0A 1A 0A` header.
3. **Spec 3 — 7-Viewport Zero-Overflow Responsive Audit**:
   - Audits Desktop (`800×560`, `900×620`, `1040×680` Dark & Light, `1040×680` @ `1.25×` scale + `832×544` @ `1.25×` OS DPI, `1280×800`), Auxiliary Desktop windows (`ApprovalWindow` `380×248`, `ControlBar` `440×56`), and Mobile (`393×852` Portrait, `852×393` Landscape) across `HomePage`, `ShareLinkDialog`, `VirtualDisplayModal`, `DevicesPage`, `SettingsPage` (all category tabs), and `ViewerPage`, asserting `scrollWidth <= clientWidth + 1` and strict child bounding-box containment.

---

## 2. Manual Verification Checklists

### Windows Desktop (`UNVERIFIED-ON-LIVE-PARSEC-VDD`)

- [ ] **Parsec Virtual Display Driver (`parsec-vdd` kernel IOCTL):** On Windows 10/11 with the signed Parsec Virtual Display Driver installed (`{00b41627-04c4-429e-a26e-0265cf50c8fa}`), verify `VDD_IOCTL_ADD` (`0x0022e004`), keepalive `VDD_IOCTL_UPDATE` (`0x0022a00c`), `ChangeDisplaySettingsExW` portrait/landscape resolution switching on verified virtual adapters only, and `VDD_IOCTL_REMOVE` (`0x0022a008`, 32B input / 4B output buffer) cleanly create, resize, and remove virtual displays on disconnect or quit without touching physical monitor settings.
- [ ] **Win32 Privacy Curtain (`WDA_EXCLUDEFROMCAPTURE`):** Toggle Privacy Curtain during a live session; verify physical monitors turn opaque black while remote stream continues showing the live desktop and clicks pass through (`WS_EX_TRANSPARENT`), and pressing `Esc` 3 times within 0.9 s (or `Ctrl+Alt+Esc`) on the physical keyboard immediately restores the screen.

### macOS Desktop (`UNVERIFIED-ON-MACOS`)

- [ ] **Launch & OS permissions:** Run `iwRemote-macos-arm64` (clear quarantine with `xattr -cr` if unsigned); verify Screen Recording & Accessibility permission banners open System Settings and CoreGraphics capture + `CGEvent` mouse/keyboard injection work across Retina and negative-origin secondary monitors.
- [ ] **Stuck-key safety:** Hold `ShiftLeft` + mouse button in Viewer, sever the TCP connection, and confirm the macOS host releases both immediately.

### Linux Desktop (`UNVERIFIED-ON-LINUX`)

- [ ] **WebKitGTK + X11/XTest session:** Run `iwRemote-linux-x64` under X11 / XWayland (`webkit2gtk-4.1`, `libx11-6`, `libxtst6` installed); verify screen capture via `XGetImage`, pointer/scroll/keyboard injection via `libXtst`, clean process exit when the main window closes, and headless daemon operation via `--headless-host`.

### iOS Controller (`UNVERIFIED-ON-IOS`)

- [ ] **Sideload & `iwr://` deep links:** Install `iwRemote-ios-unsigned.ipa` via AltStore / Sideloadly or Xcode; verify Dynamic Island & bottom safe-area insets in portrait and landscape, `NSLocalNetworkUsageDescription` prompt on first LAN connection to `ws://<lan-ip>:21120/iwr-direct`, and QR camera scan wakeup via `iwr://connect?...`.
- [ ] **Touch modes & rotation:** Verify inertial scroll (`inertial`), trackpad (`touchpad`), and 1:1 direct touch (`touch`, auto-selected when remoting into macOS with `zephyr4123/snug`), 1-finger inertial wheel scroll, tap/double-tap, 350 ms hold-drag, 500 ms long-press right-click, 2-finger pinch zoom, 3-finger swipe-up `WorkbenchSheet`, live portrait/landscape virtual display rotation, and native Share sheet saving for downloaded files and lossless PNG screenshots.
