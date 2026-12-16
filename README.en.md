<div align="center">

<img src="apps/web/public/favicon.svg" width="80" height="80" alt="iwRemote Blinky Logo" />

# iwRemote

**Serverless-First · End-to-End Encrypted · Cross-Platform P2P Remote Desktop & Virtual Display Suite**

*Zero central accounts, hardware-accelerated H.264, adaptive virtual displays & embedded PTY terminal*

<p>
  <a href="https://github.com/Weiney/iwRemote/releases"><img src="https://img.shields.io/badge/release-v3.1.2-059669?style=flat-square" alt="Release v3.1.2" /></a>
  <a href="https://github.com/Weiney/iwRemote/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Weiney/iwRemote/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-18181b?style=flat-square" alt="License MIT" /></a>
  <a href="#architecture--documentation"><img src="https://img.shields.io/badge/Engine-Rust%20%2B%20TypeScript-18181b?style=flat-square" alt="Engine Rust + TypeScript" /></a>
  <a href="SECURITY.md"><img src="https://img.shields.io/badge/E2EE-X25519%20%C2%B7%20ChaCha20--Poly1305-059669?style=flat-square" alt="E2EE X25519 ChaCha20-Poly1305" /></a>
  <a href="#downloads--platforms"><img src="https://img.shields.io/badge/Platforms-Win%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20%C2%B7%20Web-334155?style=flat-square" alt="Supported Platforms" /></a>
</p>

<p>
  🌐 <a href="README.md">简体中文</a> &nbsp;·&nbsp; <b>English</b>
</p>

<p>
  <a href="#feature-showcase">Feature Showcase</a> &nbsp;·&nbsp;
  <a href="#core-capabilities">Core Capabilities</a> &nbsp;·&nbsp;
  <a href="#downloads--platforms">Downloads</a> &nbsp;·&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;·&nbsp;
  <a href="#architecture--documentation">Architecture &amp; Docs</a>
</p>

</div>

**iwRemote** is built on a native **Rust multi-crate engine** (`tao` + `wry` OS WebView) paired with a **TypeScript / React 19 / Capacitor 7** client—eliminating cloud account walls and central signaling servers so connections, passcodes, and encryption keys stay strictly on your own devices.

## Feature Showcase

<table>
  <tr>
    <th width="72%" align="center">🖥️ Desktop · macOS / Win / Linux</th>
    <th width="28%" align="center">📱 Mobile · iOS &amp; Android</th>
  </tr>
  <tr>
    <td align="center" valign="middle">
      <img src="docs/assets/demo-desktop.gif" alt="iwRemote Desktop Light-Mode Feature Demo" width="100%" />
    </td>
    <td align="center" valign="middle">
      <img src="docs/assets/demo-mobile.gif" alt="iwRemote Mobile Light-Mode Feature Demo" width="100%" />
    </td>
  </tr>
  <tr>
    <td align="center"><sub>Paper Stone Home &amp; <code>iwr://</code> QR · WoL Devices · Daylight Desktop · Live Telemetry HUD · Files &amp; PTY Terminal</sub></td>
    <td align="center"><sub><code>iwr://</code> Deep-Link · <code>1080×1842</code> Portrait Display · Dual Capsules &amp; 5-Orb Fan · Workbench · CJK IME Strip</sub></td>
  </tr>
</table>

## Core Capabilities

<table>
  <tr>
    <td width="50%" valign="top">
      <b>Serverless P2P &amp; Zero-Knowledge Relay</b><br/>
      <sub>LAN UDP <code>:21119</code> / mDNS discovery, automatic MAC learning with Wake-on-LAN, <code>iwr://</code> multi-address racing, and self-hosted <code>--relay</code> (<code>:21121</code>) blind ciphertext forwarding.</sub>
    </td>
    <td width="50%" valign="top">
      <b>Full-Path End-to-End Encryption</b><br/>
      <sub>Ephemeral <code>X25519</code> key exchange, <code>Ed25519</code> 16-hex TOFU fingerprint pinning (<code>fingerprint_mismatch</code> circuit breaker), <code>ChaCha20-Poly1305</code> AEAD framing, and 60s <code>AuthResume</code>.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>Hardware H.264 &amp; Adaptive Virtual Displays</b><br/>
      <sub>VideoToolbox H.264 to WebCodecs hardware decoding (adaptive JPEG/PNG settle), Windows 3-tier Parsec VDD, macOS <a href="https://github.com/zephyr4123/snug"><code>snug</code></a> window restoration, and Linux Wayland/X11.</sub>
    </td>
    <td width="50%" valign="top">
      <b>Zero-Exposure Lock &amp; Privacy Curtain</b><br/>
      <sub>0 ms <code>hangup</code> / 5 s drop atomic lock behind OS Privacy Curtain (<code>WDA_EXCLUDEFROMCAPTURE</code> / <code>NSWindowSharingNone</code>, <code>3x Esc</code> in <code>0.9s</code> panic exit), plus <code>iwRemoteService</code> Winlogon unlock.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>Hardware Biometric Credential Vault</b><br/>
      <sub><code>Face ID</code> / <code>Touch ID</code> / <code>Windows Hello</code> backed by <code>DPAPI</code> / Keychain / <code>BiometricPrompt</code> / WebAuthn protects saved passwords with zero plaintext resident in idle UI.</sub>
    </td>
    <td width="50%" valign="top">
      <b>Mobile, Magic Keyboard &amp; Apple Pencil</b><br/>
      <sub>iPadOS native fullscreen &amp; keep-awake, morphing dual capsules &amp; 5-orb radial fan, zero-bleed CJK IME strip, Magic Keyboard indirect scroll, Apple Pencil pressure/tilt, and 3-mode touch engine.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>Developer Workbench &amp; Streaming Transfers</b><br/>
      <sub>Multi-tab PTY terminal (bundled offline <code>Symbols Nerd Font Mono</code>), bidirectional PNG clipboard, recursive folder upload, streaming STORE ZIP download, Window Workbench, and lossless PNG capture.</sub>
    </td>
    <td width="50%" valign="top">
      <b>Compact Single Binary &amp; Signed Self-Updates</b><br/>
      <sub>~12–14 MB desktop executable over native OS WebView with built-in GitHub Release checks and <code>SHA256SUMS</code> + Ed25519 dual-verified upgrades; full details in <a href="docs/features.md">Feature Reference</a>.</sub>
    </td>
  </tr>
</table>

## Downloads & Platforms

All official release packages and `SHA256SUMS.txt` are published on [GitHub Releases](https://github.com/Weiney/iwRemote/releases):

| Platform | Role | Artifacts (`v3.1.2`) | Size | Core Capabilities |
|---|---|---|---|---|
| **Windows x64** | Host + Controller | `iwRemote-windows-x64.exe` / `-portable.zip` | ~14 MB / ~5.5 MB | WebView2, Parsec VDD 3-tier virtual display, `iwRemoteService` Winlogon unlock, `Windows Hello` / `DPAPI` |
| **macOS** (`arm64` / `x64`) | Host + Controller | `iwRemote-macos-{arm64,x64}.dmg` / `.app.zip` | ~12 MB / ~5.7 MB | VideoToolbox H.264, `zephyr4123/snug` companion, `NSWindowSharingNone` curtain, `Touch ID` vault |
| **Linux x64** | Host + Controller | `iwRemote-linux-x64.deb` / `.tar.gz` | ~12 MB | Wayland & X11 (XRandR) capture, `uinput` / XTest input, PipeWire audio, `loginctl` session lock |
| **iOS / iPadOS** | Controller | `iwRemote-ios-unsigned.ipa` | ~2.3 MB | Native fullscreen, Magic Keyboard indirect scroll, Apple Pencil pressure/tilt, `Face ID` / Keychain vault |
| **Android** | Controller | `iwRemote-android.apk` | ~4.8 MB | Capacitor 7 + 6 Kotlin plugins (orientation, haptics, audio, LAN, `BiometricPrompt`, image clipboard) |
| **Web Browser** | Controller | `iwRemote-web.zip` | ~1.6 MB | Zero-install browser client (`WebCodecs` + `WebCrypto AES-GCM` + `WebAuthn`), static-hosting ready |

> [!NOTE]
> The desktop client embeds the native OS WebView (`tao` + `wry`), keeping the single binary at **12–14 MB** (**2.3–5.7 MB** compressed) with no Electron or Chromium bundle.

## Quick Start

### 1. Two-Step Desktop & Mobile Connect

1. **Start the Host**: Download the desktop binary from [GitHub Releases](https://github.com/Weiney/iwRemote/releases) and launch it; the home card generates your device fingerprint and temporary passcode.
2. **Connect**: On Desktop / Web, click an online peer under LAN Devices (or wake offline hosts via WoL) or enter `IP:21120`; on iOS / Android, scan the host's **Share Link** QR (`iwr://connect?...`) for automatic multi-address racing and fingerprint verification.

> [!TIP]
> **OS Permissions**: On macOS, run `xattr -cr /Applications/iwRemote.app` on unsigned builds and grant **Screen Recording** and **Accessibility** (TCC) in System Settings → Privacy & Security; on Windows, enable **`iwRemoteService`** in one click under Settings → Advanced → Security & Lock Screen to unlock Winlogon / UAC desktops.

### 2. Headless Daemon & Zero-Knowledge Blind Relay

```bash
# Headless controlled host (CLI daemon mode, no GUI window)
iwRemote --headless-host --port 21120 --data-dir /var/lib/iwremote --status-file /run/iwremote/status.json

# Self-hosted zero-knowledge E2EE blind relay (forwards ciphertext only, optional access token)
iwRemote --relay --port 21121 --relay-token "your-secret-relay-token"
```

### 3. Build from Source

Requires **Rust** ≥ 1.85, **Node.js** ≥ 22, and **pnpm** 12 (see [CONTRIBUTING.md](CONTRIBUTING.md) for Linux system libraries and Capacitor iOS/Android packaging):

```bash
pnpm install
pnpm --filter @iwr/web build
cargo build --release -p iwr-desktop
cargo test --workspace
pnpm typecheck && pnpm test
pnpm e2e
```

## Architecture & Documentation

```text
iwRemote/
├── crates/
│   ├── iwr-protocol/   # v3 binary frame codec, X25519 / Ed25519 / ChaCha20-Poly1305, AuthResume & iwr://
│   ├── iwr-lan/        # IPv4/IPv6/VPN NIC enumeration, UDP :21119 broadcast/multicast, mDNS & Wake-on-LAN
│   ├── iwr-capture/    # Cross-platform screen & audio capture (Win32 DXGI/WGC, macOS VideoToolbox/SCK, Linux Wayland/X11)
│   ├── iwr-input/      # Cross-platform keyboard, mouse & stylus injection (SendInput, CGEvent/Pencil, uinput/XTest)
│   ├── iwr-host/       # :21120 host server, :21121 blind relay, VDD/Snug, Privacy Curtain, lock traversal & PTY/files
│   └── iwr-desktop/    # tao + wry native desktop shell, tray, iwRemoteService manager, biometrics & Ed25519 updater
├── packages/
│   ├── protocol/       # @iwr/protocol: byte-aligned protocol constants, type guards, and pure-TS cryptography
│   ├── core/           # @iwr/core: DirectControllerPeer, multi-address racing, 2-frame flow control & vault
│   └── ui/             # @iwr/ui: React 19 UI, WebCodecs/Canvas stage, touch & Pencil engine, multi-tab PTY terminal
├── apps/
│   ├── web/            # @iwr/web: embedded desktop controller UI and standalone zero-install browser client
│   └── mobile/         # @iwr/mobile: Capacitor 7 iOS/iPadOS & Android native shell and 6 native plugin bridges
├── e2e/                # Playwright live-binary direct P2P integration tests and 7-viewport zero-overflow audit
└── docs/               # Full feature reference, wire protocol, Snug integration, Paper & Pebble design system & testing
```

| Documentation | Community & Governance |
|---|---|
| [Full Features & CLI Reference (`docs/features.md`)](docs/features.md) — Gesture matrix, CLI flags & FAQ | [Contributing Guide (`CONTRIBUTING.md`)](CONTRIBUTING.md) — Dev setup, build & PR workflow |
| [Wire Protocol Specification (`docs/protocol.md`)](docs/protocol.md) — v3 frame layout & E2EE handshake | [Security Policy (`SECURITY.md`)](SECURITY.md) — Cryptographic audit & disclosure channel |
| [macOS Snug Integration (`docs/snug-macos-integration.md`)](docs/snug-macos-integration.md) — `CGEventSource` & schema | [Code of Conduct (`CODE_OF_CONDUCT.md`)](CODE_OF_CONDUCT.md) — Community collaboration standards |
| [UI Design System (`docs/design-system.md`)](docs/design-system.md) — Paper & Pebble v4 tokens & typography | [Changelog (`CHANGELOG.md`)](CHANGELOG.md) — Release history & version notes |
| [Full-Stack Testing Guide (`docs/testing.md`)](docs/testing.md) — Rust / Vitest / Playwright QA checklist | |

## License & Acknowledgements

Licensed under the **[MIT License](LICENSE)** (`Copyright © 2026 Weiney`).
Thanks to [`zephyr4123/snug`](https://github.com/zephyr4123/snug) for macOS adaptive virtual display ecosystem support, **Parsec VDD** for Windows virtual display driver capabilities, and [Nerd Fonts](https://www.nerdfonts.com/) for `Symbols Nerd Font Mono` ([font license](packages/ui/src/viewer/terminal/fonts/LICENSE.txt)).
