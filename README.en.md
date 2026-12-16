<div align="center">

<img src="apps/web/public/favicon.svg" width="76" height="76" alt="iwRemote Logo" />

# iwRemote

**Control Your Desktop from Phone & Tablet Like a Native App**

Account-Free Direct P2P · End-to-End Encrypted · ~12 MB Single Binary (Windows · macOS · Linux · iOS · Android · Web)

<p>
  <a href="https://github.com/Weiney/iwRemote/releases"><img src="https://img.shields.io/badge/release-v3.1.2-059669?style=flat-square" alt="Release v3.1.2" /></a>
  <a href="https://github.com/Weiney/iwRemote/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Weiney/iwRemote/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="#download"><img src="https://img.shields.io/badge/Platforms-Win%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20%C2%B7%20Web-334155?style=flat-square" alt="Platforms" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-18181b?style=flat-square" alt="License MIT" /></a>
</p>
<p>🌐 <a href="README.md">简体中文</a> · <b>English</b><br/><a href="#download">Download</a> · <a href="#why-iwremote">Why iwRemote</a> · <a href="#mobile-and-tablet-experience">Mobile UX</a> · <a href="#docs-and-source">Docs &amp; Source</a></p>
</div>

<table>
  <tr><th width="72%" align="center">🖥️ Desktop (Windows · macOS · Linux)</th><th width="28%" align="center">📱 Mobile (iOS · iPadOS · Android)</th></tr>
  <tr>
    <td align="center" valign="middle"><img src="docs/assets/demo-desktop.gif" alt="iwRemote Desktop Demo" width="100%" /></td>
    <td align="center" valign="middle"><img src="docs/assets/demo-mobile.gif" alt="iwRemote Mobile Demo" width="100%" /></td>
  </tr>
  <tr>
    <td align="center"><sub>Zero-config pairing QR · LAN auto-discovery &amp; Wake-on-LAN (WoL) · Built-in multi-tab terminal &amp; file transfer</sub></td>
    <td align="center"><sub>Desktop apps fit mobile proportions cleanly · Instant initial/Pinyin app launcher · One-handed dual thumb capsules</sub></td>
  </tr>
</table>

## Download

| Platform | 1-Click Download (`v3.1.2`) | Size & Highlights |
|---|---|---|
| **Windows (`x64`)** | [`iwRemote-windows-x64.exe`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-windows-x64.exe) (Installer) · [`iwRemote-windows-x64-portable.zip`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-windows-x64-portable.zip) (Portable) | ~14 MB · Host + Controller, built-in mobile full-screen fit & App Console |
| **macOS (`Apple Silicon` / `Intel`)** | [`iwRemote-macos-arm64.dmg`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-macos-arm64.dmg) (Apple Silicon) · [`iwRemote-macos-x64.dmg`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-macos-x64.dmg) (Intel) | ~12 MB · Host + Controller, plug-and-play with [Snug](https://github.com/zephyr4123/snug) |
| **Linux (`x64`)** | [`iwRemote-linux-x64.deb`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-linux-x64.deb) · [`iwRemote-linux-x64.tar.gz`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-linux-x64.tar.gz) | ~12 MB · Host + Controller, Wayland & X11 support |
| **iOS / iPadOS** | [`iwRemote-ios-unsigned.ipa`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-ios-unsigned.ipa) | ~2.3 MB · Controller, Magic Keyboard & Apple Pencil pass-through |
| **Android** | [`iwRemote-android.apk`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-android.apk) | ~4.8 MB · Controller, full one-handed capsule touch controls |
| **Web Browser** | [`iwRemote-web.zip`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-web.zip) | ~1.6 MB · Zero-install encrypted browser client, static self-hosting ready |

Browse [all release packages & checksums (`SHA256SUMS.txt`)](https://github.com/Weiney/iwRemote/releases/latest).

**Connect in 30 Seconds:**
1. **Open iwRemote on your computer**: No sign-up required—your connection passcode and pairing QR code appear immediately on the home screen.
2. **Scan or connect in one click**: Tap **Share Link / Scan QR** on your phone for instant multi-path P2P racing, or click any online peer under **LAN Devices** on desktop/web (sleeping PCs support Wake-on-LAN).

<details>
<summary>💡 First-Run Permissions, Headless Daemon &amp; Self-Hosted Blind Relay (Click to expand)</summary>

- **macOS**: On first launch of an unsigned build, run `xattr -cr /Applications/iwRemote.app` and grant **Screen Recording** and **Accessibility** in System Settings → Privacy & Security (`brew install --cask snug` enables macOS adaptive mobile display framing).
- **Windows**: To remotely unlock Windows lock screens and UAC secure desktops, enable `iwRemoteService` in one click under Settings → Advanced → Security & Lock Screen.

```bash
# Headless controlled host (CLI daemon mode, no GUI window)
iwRemote --headless-host --port 21120
# Self-hosted zero-knowledge blind relay (forwards end-to-end encrypted ciphertext only)
iwRemote --relay --port 21121 --relay-token "your-secret-relay-token"
```

</details>

## Why iwRemote

<table>
  <tr>
    <td width="50%" valign="top"><b>📱 Mobile-Native Desktop UX, No Black Bars</b><br/>Pairs seamlessly with <a href="https://github.com/zephyr4123/snug">Snug</a> on macOS (<a href="docs/snug-macos-integration.md">integration guide</a>) and <b>builds the same single-app full-screen framing and searchable App Console directly into Windows</b>—apps fit your phone or tablet cleanly, and your desktop layout restores without a trace on disconnect.</td>
    <td width="50%" valign="top"><b>⚡ Zero Accounts, ~12 MB Instant P2P</b><br/>No cloud account walls or third-party central servers. Combines LAN auto-discovery, Wake-on-LAN (WoL), and multi-path QR connection racing (compatible with Tailscale / WireGuard and self-hosted blind relays), plus a zero-install Web client.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>🔒 Instant Lock &amp; End-to-End Encryption</b><br/>Every frame and input event is end-to-end encrypted with device fingerprint verification. Includes one-tap <b>Privacy Curtain</b> display blacking, <b>0-second auto-lock</b> on hangup, Windows lock-screen/UAC traversal, and <code>Face ID</code> / <code>Touch ID</code> / <code>Windows Hello</code> password protection.</td>
    <td width="50%" valign="top"><b>🛠️ Built for Developers &amp; On-the-Go Work</b><br/>Ships a multi-tab remote terminal (with bundled offline Nerd Font icons for tailing logs, running CLI tools, or driving Claude Code), two-way image clipboard, resumable folder transfers, and signature-verified one-click self-updates.</td>
  </tr>
</table>

## Mobile and Tablet Experience

Beyond fitting desktop apps cleanly onto a mobile screen, iwRemote redesigns the entire touch and peripheral experience for one-handed reach and pro tablets:

- **Thumb-Zone Dual Capsules & Radial Fans**: Symmetrical bottom capsules sit in your natural thumb zone—press and drag without lifting to blind-switch hosts, touch modes, paste, screenshot, or Privacy Curtain; swipe horizontally to switch monitors with haptic feedback.
- **Three Intuitive Touch Modes + Instant App Switching**: Switch anytime between **Inertial Scroll** (scrolls like a native mobile app), **Virtual Trackpad**, and **1:1 Direct Touch**; swipe up with three fingers to launch desktop apps by initials/Pinyin, or swipe the bottom bar to cycle active windows.
- **Auto Soft Keyboard with Anti-Occlusion Lift**: Tapping a remote input field raises your mobile keyboard automatically and smoothly lifts the viewport whenever the cursor sits in the lower screen half—complete with a clean CJK input bar and double-tap sticky modifier keys.
- **iPad Pro Desktop-Class Peripherals**: Immersive wake-locked fullscreen automatically hides the soft keyboard when a **Magic Keyboard or physical keyboard/mouse** connects, supporting smooth two-finger trackpad scrolling and native **Apple Pencil** pressure/tilt pass-through with palm rejection.

> For the complete touch gesture table, CLI flags, and cryptographic protocol details, see the **[Full Feature Reference](docs/features.md)**.

## Docs and Source

[Features & CLI](docs/features.md) · [Wire Protocol](docs/protocol.md) · [macOS Snug Integration](docs/snug-macos-integration.md) · [UI Design System](docs/design-system.md) · [Testing Guide](docs/testing.md) · [Contributing](CONTRIBUTING.md) · [Security Policy](SECURITY.md) · [Changelog](CHANGELOG.md)

<details>
<summary>🛠️ Build from Source (Rust ≥ 1.85 · Node.js ≥ 22 · pnpm 12)</summary>

```bash
pnpm install && pnpm --filter @iwr/web build && cargo build --release -p iwr-desktop
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for Linux system dependencies and iOS / Android native packaging steps.

</details>

Released under the **[MIT License](LICENSE)** (`Copyright © 2026 Weiney`). Thanks to [`zephyr4123/snug`](https://github.com/zephyr4123/snug), **Parsec VDD**, and [Nerd Fonts](https://www.nerdfonts.com/) (`Symbols Nerd Font Mono`, [font license](packages/ui/src/viewer/terminal/fonts/LICENSE.txt)).
