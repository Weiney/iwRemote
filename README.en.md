<div align="center">

<img src="apps/web/public/favicon.svg" width="80" height="80" alt="iwRemote Blinky Logo" />

# iwRemote

**Serverless-First · End-to-End Encrypted · Cross-Platform P2P Remote Desktop with Mobile-Native UX**

*Zero central accounts, Snug-class mobile-to-desktop UI adaptation (macOS & Windows), hardware H.264 & embedded PTY terminal*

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
  <a href="#mobile-to-desktop-ux--snug">Mobile UX (Snug)</a> &nbsp;·&nbsp;
  <a href="#core-capabilities">Core Capabilities</a> &nbsp;·&nbsp;
  <a href="#mobile-to-desktop-control--interaction">Mobile Controls</a> &nbsp;·&nbsp;
  <a href="#downloads--platforms">Downloads</a> &nbsp;·&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;·&nbsp;
  <a href="#architecture--documentation">Architecture &amp; Docs</a>
</p>

</div>

**iwRemote** is built on a native **Rust multi-crate engine** (`tao` + `wry` OS WebView) paired with a **TypeScript / React 19 / Capacitor 7** client—eliminating cloud account walls and central signaling servers so connections, passcodes, and encryption keys stay strictly on your own devices. Built to solve **the UI and interaction mismatch when controlling a desktop from a phone or tablet**, **iwRemote pairs seamlessly with [`snug`](https://github.com/zephyr4123/snug) on macOS and ships a built-in Snug-class mobile UI adaptation directly on Windows**—replacing black-bar letterboxing, microscopic text, and virtual-mouse fumbling with single-app full-screen framing, instant app switching, and native-feeling touch gestures.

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
    <td align="center"><sub><code>iwr://</code> Deep-Link · Single-App Mobile Full-Screen Fit · App Console · Dual Capsules &amp; 5-Orb Fan · CJK IME Strip</sub></td>
  </tr>
</table>

## Mobile-to-Desktop UX & Snug

> **Why does desktop remote control feel so awkward on a phone or tablet?**
> Traditional remote desktop tools simply shrink a `16:9` monitor designed for a mouse onto a small portrait screen—leaving thick black bars, overlapping windows, unreadable tiny text, accidental drags on single-finger swipes, and an ant-sized taskbar just to switch apps.
> **[`zephyr4123/snug`](https://github.com/zephyr4123/snug)** (`brew install --cask snug`) is a widely loved open-source macOS remote-UI and touch enhancer built specifically to **fix the mobile-to-desktop layout mismatch**: it reshapes cluttered desktop windows into a **single-app full-screen view matched to your phone or iPad proportions**, scales text to comfortable readability, and adds a phone-like **App Library** plus intuitive **touch scrolling and tap gestures**—making desktop tools like Claude Code, Cursor, terminals, or browsers feel as natural as native mobile apps. **iwRemote supports Snug out of the box on macOS and builds that same mobile-first adaptation directly into Windows.**

<table>
  <tr>
    <td width="50%" valign="top">
      <b>🍎 macOS · Seamless Native Snug Support (Plug &amp; Play)</b><br/>
      <sub>
        • <b>Zero-Fuss Connect &amp; Rotate</b>: With <a href="https://github.com/zephyr4123/snug">Snug</a> running on the host Mac, iwRemote automatically syncs your phone or tablet proportions on connect and rotation—no manual display picking, mouse-mode toggling, or cursor cleanup required (technical details in <a href="docs/snug-macos-integration.md">macOS Snug Integration</a>).<br/>
        • <b>Single-App Fit + Native Touch Gestures</b>: Your chosen desktop app fills the phone portrait or iPad screen cleanly; mobile clients automatically switch to <b>1:1 Direct Touch</b> so tapping, scrolling, and long-press right-clicking match mobile intuition.<br/>
        • <b>Clean Desktop Restore on Disconnect</b>: Your Mac's original desktop layout stays untouched during the session and restores cleanly the moment you hang up.
      </sub>
    </td>
    <td width="50%" valign="top">
      <b>🪟 Windows · Built-In Snug-Class Mobile UI Adaptation (No Companion App Needed)</b><br/>
      <sub>
        <i>Snug officially supports macOS only—so iwRemote builds the same mobile UI and interaction reshaping directly into the Windows host:</i><br/>
        • <b>Desktop Windows Become Full-Screen Mobile Pages</b>: Automatically reframes apps to match portrait phone or tablet proportions with <b>Readable / Sharpest</b> clarity presets and hides taskbar clutter—ending black bars, squinting at tiny text, and overlapping windows (even desktop apps with strict minimum widths scale cleanly in full).<br/>
        • <b>Phone-Style App Console for Instant Launch &amp; Switching</b>: Opens straight into a clean grid of <b>running windows and installed apps</b> with pinned favorites and <b>Pinyin initial search</b> (e.g. <code>wx</code> / <code>zd</code>)—tap any app to fill the screen, and swipe along the bottom bar to switch apps without poking tiny Start menus or taskbars.<br/>
        • <b>Fluid Touch Input + Zero-Trace Restore</b>: Combined with inertial scroll / 1:1 direct touch gestures and a zero-bleed CJK IME input strip, you can code, read docs, or reply one-handed; your physical monitor's window layout stays undisturbed and every moved window returns to its exact place on disconnect.
      </sub>
    </td>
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
      <b>Mobile-Native Desktop UX (macOS Snug &amp; Built-In Windows)</b><br/>
      <sub>Solves mobile-to-desktop layout mismatch with single-app full-screen framing, readable scaling, a Pinyin-searchable App Console with bottom quick switching, intuitive touch gestures, and automatic window restore—paired with VideoToolbox H.264 + WebCodecs and Linux Wayland/X11.</sub>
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
      <b>Thumb-First Mobile &amp; Tablet Peripherals</b><br/>
      <sub>Thumb-zone dual capsules &amp; radial fans, 3-mode touch engine, focus-aware auto keyboard with stage lift, plus iPad Magic Keyboard &amp; Apple Pencil pass-through (see <a href="#mobile-to-desktop-control--interaction">Mobile Controls</a>).</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>Developer Workbench &amp; Streaming Transfers</b><br/>
      <sub>Multi-tab PTY terminal (bundled offline <code>Symbols Nerd Font Mono</code>), bidirectional PNG clipboard, recursive folder upload, streaming STORE ZIP download, Window Workbench (single-app fill &amp; quick switch), and lossless PNG capture.</sub>
    </td>
    <td width="50%" valign="top">
      <b>Compact Single Binary &amp; Signed Self-Updates</b><br/>
      <sub>~12–14 MB desktop executable over native OS WebView with built-in GitHub Release checks and <code>SHA256SUMS</code> + Ed25519 dual-verified upgrades; full details in <a href="docs/features.md">Feature Reference</a>.</sub>
    </td>
  </tr>
</table>

## Mobile-to-Desktop Control & Interaction

Beyond single-app display framing, iwRemote rebuilds the entire mobile input pipeline around one-handed thumb reach, keyboard occlusion prevention, and pro tablet peripherals:

<table>
  <tr>
    <td width="50%" valign="top">
      <b>Thumb-Zone Morphing Dual Capsules &amp; Press-Drag Radial Fans</b><br/>
      <sub>Symmetrical bottom-left/right thumb capsules (expanding one collapses the opposite into a pebble micro-capsule, guarded by a <code>Ghost-Click Guard</code>); horizontal swipe across the right capsule blind-switches monitors with two-stage Safari-style haptics (<code>.rigid</code> arm / cancel / <code>.medium</code> commit); press-and-drag without lifting blooms corner radial fans—the <b>left fan</b> switches up to 4 pooled live sessions &amp; quick-connect hosts, while the <b>right 5-orb fan</b> toggles touch modes, clipboard sync, lossless PNG screenshot, audio, and Privacy Curtain / reset zoom / show desktop; the remote lock overlay minimizes into a non-blocking top pill.</sub>
    </td>
    <td width="50%" valign="top">
      <b>3-Mode Touch Engine &amp; Instant Window Summoning</b><br/>
      <sub>One-tap switch between <b>Inertial</b> (direct tap + haptic-damped inertial scroll), <b>Touchpad</b> (<code>1.5×</code> relative cursor micro-precision &amp; 3-finger marquee drag), and <b>Direct</b> (<code>1:1</code> absolute touch/drag)—all with 2-finger tap right-click and up to <code>5×</code> anchored pinch zoom. An empty virtual display auto-surfaces the <b>Window Summon Card</b> to pull host apps onto your mobile screen in one tap, while 3-finger swipe up opens the Pinyin-searchable Workbench and horizontal swipe on the stage bar cycles active windows.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>Focus-Aware Auto Keyboard &amp; Stage Auto-Lift</b><br/>
      <sub>Tapping a remote editable text field detects input focus to pop up the soft keyboard (or a non-intrusive floating prompt pill), automatically suppressed whenever a hardware keyboard or mouse/trackpad is attached; when the remote caret sits in the lower screen half, <b>Stage Auto-Lift</b> pans the viewport upward above the keyboard and resets cleanly on dismiss—paired with a zero-bleed CJK IME composition strip, <code>Esc / Tab / Del / Arrows / F1–F12</code>, and double-tap sticky modifiers (<code>Ctrl / Alt / Cmd / Shift</code>).</sub>
    </td>
    <td width="50%" valign="top">
      <b>iPad Pro Magic Keyboard &amp; Apple Pencil Pass-Through</b><br/>
      <sub>Native edge-to-edge fullscreen (hidden status bar &amp; Home indicator) with active foreground wake-lock and real-time peripheral hot-plug detection; <b>Magic Keyboard</b> two-finger indirect trackpad scrolling (<code>UIApplicationSupportsIndirectInputEvents</code> + throttled haptics); <b>Apple Pencil</b> coalesced pressure, tilt, barrel/twist, and eraser pass-through strictly isolated from palm and finger touch.</sub>
    </td>
  </tr>
</table>

| Surface / Gesture | Action | Interaction Details |
|---|---|---|
| **Bottom capsules · press & drag** | Bloom left / right corner radial fan | `320 ms` hold without lifting: left fan switches up to 4 pooled sessions / hosts; right 5-orb fan toggles touch mode, paste, PNG shot, audio & Privacy Curtain / reset zoom |
| **Right capsule horiz. swipe / swipe up** | Blind-switch monitor / open HUD & sheet | Horizontal swipe (`32 px`) cycles displays with two-stage haptics; swipe up toggles Telemetry HUD (left) or Control Center sheet (right) |
| **Stage 1-finger tap & move** | Drive remote input in active touch mode | **Inertial** (direct tap + haptic inertial scroll / `350 ms` drag) · **Touchpad** (`1.5×` relative cursor) · **Direct** (`1:1` absolute touch/drag) |
| **Stage 2-finger tap / pinch / pan** | Right-click / up to `5×` zoom / scroll or pan | 2-finger tap right-clicks; pinch zooms up to `5×`; parallel 2-finger pan scrolls wheel or pans zoomed / lifted viewport |
| **Stage 3-finger swipe up / stage-bar swipe** | Open Window Workbench / cycle windows | 3-finger swipe up opens Pinyin-searchable Workbench (3-finger move in Touchpad drags `360°`); bottom stage-bar horizontal swipe cycles active windows |
| **Tap remote text field / attach peripheral** | Auto keyboard + Stage Auto-Lift / pass-through | `950 ms` focus gate raises keyboard & pans lower-half carets above occlusion; hardware keyboard/mouse or Apple Pencil auto-suppresses soft keyboard |

> For the full 3-mode touch matrix, capsule thresholds, and peripheral bridge internals, see **[Full Feature Reference · Section 4](docs/features.md#4-移动端ipad-pro-妙控键盘与-apple-pencil-引擎)**.

## Downloads & Platforms

All official release packages and `SHA256SUMS.txt` are published on [GitHub Releases](https://github.com/Weiney/iwRemote/releases):

| Platform | Role | Artifacts (`v3.1.2`) | Size | Core Capabilities |
|---|---|---|---|---|
| **Windows x64** | Host + Controller | `iwRemote-windows-x64.exe` / `-portable.zip` | ~14 MB / ~5.5 MB | WebView2, built-in Snug-class mobile UI adaptation & App Console, `iwRemoteService` Winlogon unlock, `Windows Hello` / `DPAPI` |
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
