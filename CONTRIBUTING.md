# Contributing to iwRemote

Thank you for your interest in contributing to **iwRemote**! This guide covers prerequisites, workspace structure, local build and mobile packaging commands, verification gates, and code standards.

---

## 1. Prerequisites

- **Rust**: `>= 1.85` (`stable` toolchain via `rustup`).
- **Node.js**: `>= 22` (Node 24 recommended) and **pnpm** `12` (`corepack enable` or `npm i -g pnpm@12`).
- **Linux Desktop Dependencies** (Ubuntu / Debian):
  ```bash
  sudo apt-get update
  sudo apt-get install -y \
    libwebkit2gtk-4.1-dev \
    libgtk-3-dev \
    libayatana-appindicator3-dev \
    librsvg2-dev \
    libx11-dev \
    libxtst-dev
  ```
- **Mobile Builds (optional)**:
  - **Android**: JDK 21 + Android SDK (API 35 / Build-Tools 35.0.0).
  - **iOS / iPadOS**: macOS with Xcode and CocoaPods.

---

## 2. Workspace Layout

| Directory | Language | Purpose |
|---|---|---|
| `crates/iwr-protocol` | Rust | v3 binary framing, `X25519` / `Ed25519` / `ChaCha20-Poly1305` / `PBKDF2`, `AuthResume`, `iwr://` & QR |
| `crates/iwr-lan` | Rust | Interface enumeration, UDP `:21119` discovery / mDNS, MAC learning, Wake-on-LAN |
| `crates/iwr-capture` | Rust | Screen & audio capture (`DXGI`/`WGC`, VideoToolbox H.264 / ScreenCaptureKit, Wayland / X11 / PipeWire) |
| `crates/iwr-input` | Rust | Keyboard, pointer & stylus injection (`SendInput`, `CGEvent`/Pencil, `uinput`/XTest) & stuck-key tracking |
| `crates/iwr-host` | Rust | Direct P2P host (`:21120`), blind relay (`:21121`), VDD / Snug bridge, Privacy Curtain, lock unlock, PTY & files |
| `crates/iwr-desktop` | Rust | `tao` + `wry` desktop application, tray, `iwRemoteService`, biometric auth & Ed25519 self-updater |
| `packages/protocol` | TypeScript | `@iwr/protocol` — byte-exact protocol constants, type guards, link parser & pure-TS crypto |
| `packages/core` | TypeScript | `@iwr/core` — `DirectControllerPeer`, multi-address racing, flow control & biometric vaults |
| `packages/ui` | TypeScript | `@iwr/ui` — React 19 UI, WebCodecs / Canvas stage, touch & Apple Pencil engine, xterm PTY |
| `apps/web` | TypeScript | `@iwr/web` — Embedded desktop UI & standalone browser client |
| `apps/mobile` | TypeScript | `@iwr/mobile` — Capacitor 7 iOS/iPadOS & Android shell + native plugin injection scripts |
| `e2e` | TypeScript | Playwright live Rust binary P2P & 7-viewport zero-overflow E2E suite |

---

## 3. Local Development & Builds

Install JavaScript workspace dependencies first:

```bash
pnpm install
```

### Desktop & Web

`crates/iwr-desktop` embeds the compiled `@iwr/web` bundle, so build `@iwr/web` before building or running the Rust desktop app:

```bash
pnpm --filter @iwr/web build
cargo run -p iwr-desktop
```

For headless host or blind relay testing:

```bash
cargo run -p iwr-desktop -- --headless-host --port 21120 --fake-capture --fake-vdd
cargo run -p iwr-desktop -- --relay --port 21121
```

### Mobile (Capacitor 7)

```bash
# Android APK (injects 6 Kotlin native plugins)
pnpm --filter @iwr/mobile build
pnpm --filter @iwr/mobile add:android
pnpm --filter @iwr/mobile sync:android
pnpm --filter @iwr/mobile patch:android
cd apps/mobile/android && ./gradlew assembleRelease

# iOS / iPadOS Xcode workspace (macOS + Xcode)
pnpm --filter @iwr/mobile build
pnpm --filter @iwr/mobile add:ios
pnpm --filter @iwr/mobile sync:ios
pnpm --filter @iwr/mobile open:ios
```

---

## 4. Mandatory Verification Gates

Run the full verification suite before opening a Pull Request:

```bash
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm typecheck
pnpm test
pnpm e2e
```

> **Note:** `pnpm e2e` expects built `@iwr/web`, `@iwr/mobile`, and `iwr-desktop` artifacts. See [docs/testing.md](docs/testing.md) for `--fake-*` test flags and platform-specific manual verification checklists.

---

## 5. Code Standards

- **Wire Parity**: Any change to binary frames, message tags, crypto primitives, or `iwr://` parameters MUST stay byte-for-byte compatible between [`crates/iwr-protocol`](crates/iwr-protocol) and [`packages/protocol`](packages/protocol), verified against `crates/iwr-protocol/fixtures/v3-test-vectors.json` and [docs/protocol.md](docs/protocol.md).
- **Rust Safety**:
  - Avoid `.unwrap()` / `.expect()` on fallible runtime paths in production crates; propagate typed errors or handle gracefully.
  - Every `unsafe` block MUST carry an adjacent `// SAFETY: ...` comment explaining the upheld invariants (especially around Win32 / CoreGraphics / AX / `uinput` FFI boundaries).
- **TypeScript & UI**:
  - Keep strict TypeScript compilation clean (`pnpm typecheck` passes with zero errors).
  - Follow the tokens and layout rules in [docs/design-system.md](docs/design-system.md) (zero horizontal overflow across mobile and desktop viewports).
- **Privacy & Hygiene**: Never commit local credentials, keys (`*.pem`, `*.key`, `*.p12`, `*.keystore`), personal filesystem paths, or `*.relay.md` notes.

---

## 6. Pull Request Workflow

1. Fork the repository and create a focused branch from `main`.
2. Keep changes scoped to a single feature, fix, or refactor.
3. Add or update unit/E2E tests covering your changes.
4. Run the verification commands above and note which OS targets you tested in the PR checklist.
5. Open a Pull Request using [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md).
