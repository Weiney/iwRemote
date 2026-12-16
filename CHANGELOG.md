# Changelog

All notable changes to **iwRemote** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.1.2] - 2026-12-16

### Fixed

- **Cross-Platform CI & Rust 1.100 Toolchain Compatibility**:
  - Resolved Windows, Linux, and macOS `cargo clippy --all-targets -- -D warnings` diagnostics across `iwr-capture`, `iwr-lan`, and `iwr-host`, including Windows DXGI BGRA dead-code scoping, Linux MAC candidate ranking structs (`LinuxMacCandidate` / `LinuxMacCandidateRank`), non-macOS `DockBackend` pattern matching, and fixed-size `as_chunks` / `as_chunks_mut` slice conversions.
  - Optimized `[profile.dev.package]` levels for cryptographic (`pbkdf2`, `sha2`, `hmac`, `chacha20poly1305`, `x25519-dalek`, `ed25519-dalek`) and image/frame crates (`image`, `iwr-protocol`, `iwr-capture`) so parallel workspace test suites avoid 100k-round PBKDF2 CPU starvation under debug builds.
  - Migrated GitHub Actions macOS CI and Release jobs (`macos-check`, `build-macos`, `build-ios`) to `macos-15-intel` runners to avoid hosted `macos-15` arm64 runner queue starvation while preserving dual-architecture (`aarch64-apple-darwin` + `x86_64-apple-darwin`) and iOS IPA builds.
- **WebSocket Preemption & Graceful Close Drain**:
  - Added RFC 6455 close-handshake draining (`ws_close::graceful_close_ws`) in `iwr-host` outbound session teardown so preempted controllers deterministically receive encrypted `Hangup { reason: Some("session_preempted") }` frames before TCP socket closure under heavy concurrent load.
- **Desktop & Mobile/iPadOS UI Polish**:
  - Tightened compact desktop `--topbar` Settings layout (`.iwr-settings__update` inline header row and zero-overflow grid spacing) to maintain zero vertical scroll at `700×460` minimum window dimensions.
  - Scoped iPadOS landscape safe-virtual stage sizing to native Capacitor shells (`!adapter.isBrowser`), restored applied safe-area insets during raw viewport measurement, deferred `virtual_display` creation while the remote lock-screen overlay is blocking, and improved `FileDrawer` exact accessible-label matching.

## [3.1.1] - 2026-12-14

Initial open-source release of **iwRemote**.

### Added

- **Native Engine & Serverless P2P**:
  - 6-crate Rust workspace (`iwr-protocol`, `iwr-lan`, `iwr-capture`, `iwr-input`, `iwr-host`, `iwr-desktop`) with `tao` + `wry` native shell.
  - Serverless UDP `:21119` / mDNS LAN discovery, automatic MAC learning with Wake-on-LAN (`9`/`7/udp`), `iwr://connect?...` multi-address racing (`addr` + `alt`), and self-hosted zero-knowledge `--relay` (`:21121`).
  - `X25519` ephemeral ECDH, `Ed25519` 16-hex-char TOFU fingerprint pinning (`fingerprint_mismatch` abort), `ChaCha20-Poly1305` AEAD binary framing, `PBKDF2-HMAC-SHA256` proofs, and 60 s `AuthResume` reconnect tokens.
- **Video & Adaptive Virtual Display**:
  - macOS VideoToolbox H.264 hardware encoding (`CHAN_VIDEO` `codec = 4`) paired with WebCodecs hardware decoding and adaptive JPEG fallback under 2-frame `video-ack` backpressure.
  - Windows 3-tier virtual display architecture (Parsec VDD IOCTL lifecycle, external virtual/dummy displays, `--fake-vdd` test driver).
  - macOS [`zephyr4123/snug`](https://github.com/zephyr4123/snug) bridge (`snug-observation.json`, form-factor/resolution/aspect matching, 500 ms hotplug detection, `WindowRestoreManager` geometry & Dock auto-hide restoration).
  - Linux Wayland & X11 (XRandR) capture, PipeWire audio, and `/dev/uinput` / XTest input injection.
- **Security, Privacy Curtain & Lock Penetration**:
  - Zero-exposure disconnect auto-lock (`0 ms` on synchronous `hangup`, `5 s` abrupt-drop grace) enforcing `reclaim virtual display -> lock OS -> release Privacy Curtain` ordering.
  - Physical Privacy Curtain (`WDA_EXCLUDEFROMCAPTURE` + RawInput on Windows, `NSWindowSharingNone` + `CGEventTap` on macOS) with local `3x Esc` in `0.9s` (`TRIPLE_ESC_WINDOW_MS = 900`), `Ctrl+Alt+Esc`, and 4-click panic exit.
  - Cross-platform lock-screen unlock via `iwRemoteService` Winlogon bridge (Windows), CoreGraphics/IOKit unlock (macOS), and `loginctl` integration (Linux), guarded by 3-failure / 30 s cooldown rate limiting.
  - Hardware-backed local biometric vaults (`Face ID` / `Touch ID` / Keychain, `Windows Hello` + `DPAPI`, Android `BiometricPrompt` + Keystore, WebAuthn + WebCrypto `AES-GCM`).
- **Mobile, Magic Keyboard & Apple Pencil**:
  - iOS / iPadOS fullscreen `IwrBridgeViewController`, foreground wake-lock, dual-capsule bottom dock with two-stage haptics, zero-bleed CJK IME input strip (`--iwr-kb-inset` + 7-bit `CGKeyCode`), Magic Keyboard indirect scroll, and Apple Pencil pressure/tilt/eraser pass-through.
  - 3-mode touch gesture engine (`Inertial`, `Touchpad`, `Direct`) with 1/2/3-finger gestures.
  - Android Capacitor 7 6-plugin native bridge (`IwrOrientation`, `IwrHaptics`, `IwrAudio`, `IwrLan`, `IwrSecureStore`, `IwrClipboard`) and `iwr://` deep-link routing.
- **Workbench, Files & Self-Updater**:
  - Multi-tab `@xterm/xterm` PTY terminal with offline `Symbols Nerd Font Mono` (`10,624` glyphs).
  - Bidirectional PNG image clipboard (`CHAN_CLIPBOARD_IMAGE`), recursive folder upload, streaming STORE ZIP download with byte-offset resume and non-overwriting `name (1).ext` rename.
  - Remote window workbench (`focus`, `maximize`, `left-half`, `right-half`, `minimize`), lossless `0x05` PNG capture, and Ed25519 + SHA-256 verified in-app self-updater.

[3.1.2]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.2
[3.1.1]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.1
