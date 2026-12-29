# Changelog

All notable changes to **iwRemote** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.1.10] - 2026-12-29

### Fixed

- **Deterministic Dual-NIC LAN Discovery & Gateway `senderIp` Filtering** (#16):
  - Unified deterministic Tier 1 / Tier 2 / Tier 3 address resolution across Rust (`iwr-lan`), iOS Swift (`IwrLanPlugin`), Android Kotlin (`IwrLanPlugin`), and Web/Capacitor (`browser-adapter` / `capacitor-adapter`) so dual-NIC hosts preserve stable host priority order across alternating NIC beacons without `addrs[0]` flapping.
  - Dropped unmatched same-`/24` RFC 1918 `senderIp` values caused by local router/gateway SNAT or multicast reflection while keeping cross-subnet NAT fallback at the tail and empty/loopback-only fallback at index `0`, and added deterministic IP tie-breaking for same-priority NICs in `enumerate_interface_info`.
- **Unified Storage Deduplication & Legacy Self-Healing** (#16):
  - Shared normalized `fingerprint` and overlapping `[addr, ...altAddrs]` identity matching and coalescing across `@iwr/protocol`, `browser-adapter`, `iwr-desktop` `store.rs`, `useConnect`, and `useViewerSession` so alternate NICs merge cleanly in Recent Connections and Address Book without duplicate rows while preserving explicit `mac` / `note` clearing when editing an existing bookmark by `id`.
  - Synced verified LAN peer addresses into matching saved entries and cleaned stale same-subnet gateway IPs from `recents` and `altAddrs`.
- **Cross-Section Device Deduplication (Home & Devices `"all"` Views)** (#16):
  - Filtered online LAN peers out of Recent Connections in `ConnectCard` (desktop and mobile) and deduplicated across LAN, Address Book, and Recents on `DevicesPage`'s `"all"` tab with updated badge counts and mobile empty-card suppression, while keeping single-category tabs (`"lan"`, `"book"`, `"recents"`) complete for direct management and preserving the mobile 2-row card layout.

## [3.1.9] - 2026-12-29

### Fixed

- **macOS Idle Accessibility Access Gate (`iwr-macos-compositor-healer`)** (#15):
  - Gated the macOS `CALayerHost` compositor healer thread on active authenticated remote visual sessions (`Control` / `View`) or a bounded `10s` post-disconnect / post-restore / post-crash-recovery cooldown window via `CompositorHealerGate` and RAII `VisualSessionHealerGuard`.
  - Clean startup now initializes at generation `0` with zero startup `FullHeal`, blocks indefinitely on `Condvar::wait` while idle with zero `750ms` polling, zero `CGWindowListCopyWindowInfo` queries, and zero `AXUIElement*` calls, and treats idle `on_display_reconfigured` callbacks as strict no-ops.
  - Transitioning from idle to active cleanly seeds `last_calayer_windows` without spuriously nudging untouched existing windows, while connection-level `SessionRecordDropGuard` guarantees abrupt disconnects, cancellations, or panics cannot leave a stuck active session count.
- **Desktop Shortcut-Grab Idle Teardown** (#15):
  - Stopped `shortcut_grab` in `reconcile_shortcut_grab` once zero Viewer windows remain open so no idle macOS `CGEventTap` (`kCGHIDEventTap`) or Windows `WH_KEYBOARD_LL` hook lingers after closing all Viewer windows.

## [3.1.8] - 2026-12-25

### Fixed

- **Windows Remote Unlock (LockApp Curtain vs LogonUI & Pipe Timeout)** (#14):
  - Distinguished Windows 10/11 `LockApp.exe` clock/Spotlight curtain from `LogonUI.exe` on the `Winlogon` desktop so unlock and `WakeAndDismissCurtain` reliably dismiss the curtain with `Space` and wait for `LogonUI` focus before typing credentials.
  - Split Windows service/worker pipe timeouts with bounded overlapped I/O (`1200ms` for fast control/input operations, `10s` for `Unlock`), stopped swallowing `SetThreadDesktop` attachment failures so password keystrokes are never injected into the wrong desktop, and reported `requiresService` / `canUnlock` accurately when `iwRemoteService` is not running.
- **Windows Post-Unlock Control Recovery & Caller-Verified Elevated-Window Fallback** (#14):
  - Moved host Win32 input injection onto a dedicated bounded windowless OS thread (`iwr-win32-input`), attached the active input desktop before foreground probing so elevated windows no longer pin `locked = true`, and eliminated the silent-drop dead zone by resetting `SESSION_LOCKED_HINT` and falling back to local `SendInput` whenever the worker rejects unlocked-desktop input.
  - Verified `SendInput` return counts and `GetLastError()`, added a controlled SYSTEM `--winlogon-worker` UIPI fallback path when `iwRemoteService` is running and an authenticated `Control` session is active — gated by 3-layer caller verification (client PID executable path matching the installed `iwRemote` binary, active console session binding, and a host-registered control-session token) — and surfaced a one-time client `Notice` (`win32_input_uipi_blocked`) if input remains blocked.
- **Windows Virtual Display Error Fidelity, Locked Deferral, Parsec VDD & Virtual-Display-Driver** (#14):
  - Replaced opaque virtual display failure returns with structured `VirtualDisplayError` variants and accurate per-error client `Notice` messages, reserving "driver not installed" strictly for `DriverNotInstalled`.
  - Deferred Windows virtual display `Ensure` requests while locked without allocating or leaking slots, sending a gentle `Notice` and auto-creating/switching after unlock via `ReconcileViewport`.
  - Hardened Parsec VDD with a single persistent device handle shared across `ADD`/`UPDATE`/`REMOVE`/`VERSION` IOCTLs and immediate keepalive across display activation; hardened `Virtual-Display-Driver` (`MttVDD`, labeled `Virtual Display Driver (HDR)`) by waiting for pipe recovery after `RELOAD_DRIVER` before `SETDISPLAYCOUNT 1` and applying `SetDisplayConfig(SDC_TOPOLOGY_EXTEND | SDC_APPLY)`.
  - Added runtime `reprobe()` on virtual display ensure (including stale VDD device-path recovery) and allowed verified primary virtual displays on headless or closed-lid hosts.

### Improved

- **Privacy-Safe Windows Host Diagnostics** (#14):
  - Added rate-limited, non-identifying events in `host-diagnostics.log` for lock-state transitions, unlock attempt outcome and duration (never logging passwords, tokens, or IPs), UIPI denials and worker-fallback usage, and virtual display failure stages with Win32 error codes.

## [3.1.7] - 2026-12-24

### Fixed

- **macOS Privacy Curtain Fullscreen Space Coverage, Verification & Self-Healing** (#13):
  - Upgraded `IwrPrivacyCurtainWindow` from plain `NSWindow` to a non-activating `NSPanel` (`Borderless | NonactivatingPanel`) with `setFloatingPanel(true)`, `setHidesOnDeactivate(false)`, `setCanHide(false)`, `setWorksWhenModal(true)`, `setBecomesKeyOnlyIfNeeded(true)`, `FullScreenDisallowsTiling`, and elevated window level (`kCGAssistiveTechHighWindowLevel`, `1500`) above `NSScreenSaverWindowLevel` / `coreautha` (`1000`) while remaining below Lock Screen shielding and the hardware cursor, so the physical display is reliably blanked even over native macOS Fullscreen Spaces and cannot be bypassed via `Cmd+H` or `Hide Others`.
  - Added post-activation visibility/active-Space (`isVisible() && isOnActiveSpace()`) and WindowServer on-screen (`CGWindowListCopyWindowInfo`) verification with automatic rollback, `NSWorkspaceActiveSpaceDidChangeNotification` / `NSWorkspaceScreensDidWakeNotification` self-healing re-ordering, and a `DirectControlMsg::Notice` warning toast (`privacy_curtain_failed`) when activation fails so clients never display a false-active state.
  - Scoped macOS ScreenCaptureKit privacy curtain window exclusion per target `cg_id` (`current_curtain_snapshot_for_display`) and added bounded retry backoff for unmatched `SCShareableContent` window lookups so virtual-display streaming is unaffected and zero-copy H.264 never stalls in `sck_filter_updating`.
  - Fixed `MACOS_VIRTUAL_EDID_VENDOR_ID` (`0x1e6d` / LG Electronics `GSM`) display classification so real LG external physical monitors are no longer misclassified as virtual displays and skipped by the privacy curtain.

### Improved

- **Privacy-Safe Host Curtain Diagnostics** (#13):
  - Added compact, non-identifying privacy curtain lifecycle events (`privacy_curtain_req`, `privacy_curtain_apply`, `privacy_curtain_reconcile`, `privacy_curtain_exit`) to the bounded rolling `host-diagnostics.log`.

## [3.1.6] - 2026-12-22

### Fixed

- **iPadOS / Mobile LAN Viewer Freeze & End-to-End Backpressure** (#12):
  - Tracked synchronous `opChain` backlog in `h264Decode.pendingCount()` (closing the zero-pending blind spot during `VideoDecoder.isConfigSupported` probing), bounded `opChain` depth with keyframe resync, removed premature pre-decode Fast-ACK across H.264/Tiled/Full codecs, and deferred `isSettle` ACKs while earlier motion frames remain queued so host `max_inflight` and ABR throttling respond accurately to client saturation.
  - Replaced unbounded `DirectControllerPeer` Promise microtask chaining with a time-sliced FIFO queue (`5 ms` budget with macrotask yielding) and restricted full Annex-B NAL scanning in `decodeH264VideoPayload` to keyframes (O(1) framing check for delta frames) so touch input and floating UI stay responsive under high-FPS streams.
  - Coalesced `VideoDecoder.output` canvas painting into `requestAnimationFrame` with immediate `VideoFrame.close()` on superseded frames, omitted `desynchronized: true` canvas contexts on iOS/iPadOS WebKit, and disabled heavy `backdrop-filter: blur(...)` compositing over live video on coarse-pointer devices.
  - Guarded H.264 `decode-stall` fallback behind an actually-fed keyframe, added bounded H.264 recovery re-probing, disabled mobile/WebKit tiled decode lookahead, and bounded host tiled fallback FPS and dirty-rect strip concurrency for mobile and high-resolution clients.

### Improved

- **Unidirectional iOS Native Audio Bridge & Bounded Host Diagnostics** (#12):
  - Switched `IwrAudio.enqueue` to fire-and-forget `CAPPluginReturnNone` (eliminating per-packet reverse `evaluateJavaScript` callbacks to WebKit), replaced array-heavy base64 encoding with a reusable lookup-table encoder, and added bounded overload dropping for bursty native audio packets.
  - Added a privacy-safe, size-bounded rolling diagnostic log (`512 KiB × 2` backups max) in `iwr-host` / `iwr-desktop` recording session lifecycle events, codec switches, ABR transitions, rate-limited backpressure stalls, and audio state changes without logging credentials, tokens, IP addresses, or personal data.

## [3.1.5] - 2026-12-21

### Fixed

- **iPad -> macOS H.264/WebKit Black Screen & Snug Reconnect Race** (#10):
  - Enabled VideoToolbox low-latency rate control and Constrained Baseline profile (with `Baseline_AutoLevel` fallback when software VT rejects Constrained Baseline) so SPS carries VUI bitstream restrictions, eliminating Apple WebKit's 16-frame DPB reorder buffer deadlock against the 13-frame sliding ACK window.
  - Capped VideoToolbox H.264 expected FPS within Level 5.2 macroblock rate limits so 4K@120fps no longer promotes to Level 6.0 (`avc1.42003c`) rejected by WebKit.
  - Added automatic client H.264 -> Tiled/JPEG fallback on unsupported codec configuration, decode stall, or consecutive decode errors, and guarded against async probe races re-enabling H.264 after fallback.
  - Deferred premature Snug attachment to form-factor-incompatible displays during cold start and post-unlock reconnect settling when a compatible virtual screen is configured.

### Improved

- **Mobile Device List Card Layout & Single-Row Action Bar** (#11):
  - Unified each mobile and narrow-web (`<640px`) device entry into a single cohesive 2-row card container (`Row 1`: platform avatar with online indicator, truncated device name, status badges, and metadata; `Row 2`: integrated subtle-divider single-row `flex-nowrap` action bar with right-aligned primary `Connect`/`Resume` pill and `>=36px` touch targets), preserving desktop 2-column Bento layout unchanged.
  - Added an accessible viewport-clamped overflow menu (`...`) with keyboard navigation and `zh-CN`/`en` i18n labels so secondary actions fold cleanly on narrow mobile widths (`320px`, `375px`, `390px`) and expand inline on tablet (`768px`) without ever wrapping onto a 3rd row or causing horizontal page overflow.

## [3.1.4] - 2026-12-20

### Added

- **Selective Desktop Viewer System Shortcut Grab (macOS & Windows)** (#7):
  - Added native OS shortcut interception for focused desktop Viewer windows using macOS `CGEventTap` (with non-Edit `NSApp.mainMenu` shortcut suppression while actively grabbing) and Windows `SetWindowsHookExW(WH_KEYBOARD_LL)` (paired with WebView2 browser accelerator suppression), forwarding system and app shortcuts cleanly to the remote host while letting normal text input, clipboard shortcuts, and local CJK/IME composition pass through untouched.
  - Added anti-lockout escape hatches: double-tap **Right Option** on macOS or **Right Ctrl** on Windows toggles pause/resume with guaranteed paired key-up/reset delivery, alongside a compact Viewer toolbar status pill with click-to-toggle and macOS Accessibility permission guidance.
- **3-Layer Ed25519 Reciprocal-Control & Self-Connection Guard** (#8):
  - Blocked desktop-to-desktop self-connection (`A -> A`) and reciprocal desktop control (`A <-> B`) loops in `Control` and `View` modes across controller pre-check, desktop IPC (`viewer.reportTarget`), and host-side `CtlHello` verification using permanent Ed25519 host fingerprints, while keeping `File` and `Terminal` modes allowed and preserving backward compatibility for web, mobile, and legacy clients.

### Fixed

- **macOS Physical Display Default & Share Link Cleanup** (#6):
  - Made macOS Snug virtual display activation opt-in via `CtlHello.preferVirtualDisplay` so desktop-to-macOS sessions default to the physical display unless explicitly requested, and removed hardcoded `vd=auto` from tray share links.
- **Remote Chord Injection Fidelity (`iwr-input`)** (#7):
  - Added CoreGraphics `NumericPad` / `SecondaryFn` key flags, low-16-bit left/right device modifier masks, and `NonCoalesced` flags on macOS synthesized keyboard events so `Ctrl+Arrow` (Spaces/Mission Control) and left/right modifier chords inject reliably.
  - Added realistic modifier-settle and chord-dwell pacing to `InputBackend::special()` and `Win32InputBackend::special()` so macOS Dock and Windows DWM do not drop `Cmd+Tab` / `Alt+Tab` switcher chords.

## [3.1.3] - 2026-12-20

### Performance & Video Pipeline

- **macOS Hardware H.264 End-to-End Unlock**:
  - Served the embedded macOS desktop UI over a hardened, loopback-only (`127.0.0.1`) HTTP asset server with deterministic port binding (`21129`, fallback `21130..=21138`) so WKWebView exposes `[SecureContext]` (`VideoDecoder` / WebCodecs H.264 & `crypto.subtle`) while preserving `localStorage` preferences across restarts and locking navigation/IPC handlers strictly to the active loopback origin.
  - Updated `CodecPreference::Auto` in `iwr-host` to automatically negotiate hardware H.264 whenever the controller advertises WebCodecs H.264 support, with graceful fallback to `VIDEO_CODEC_TILED` when hardware encoding is unavailable or explicit `Jpeg`/`Png` is selected.
- **Zero-Copy macOS ScreenCaptureKit -> Async VideoToolbox H.264 Pipeline**:
  - Passed retained native `CVPixelBuffer` handles (`MacosPixelBuffer`) directly from ScreenCaptureKit callbacks (`queueDepth = 5`) into `VTCompressionSessionEncodeFrame`, eliminating `BGRA -> RGBA -> BGRA` software roundtrip copies on the H.264 path and moving Tiled readback outside the SCK mutex.
  - Replaced per-frame synchronous `VTCompressionSessionCompleteFrames` drains with a bounded async output queue (`kVTCompressionPropertyKey_MaxFrameDelayCount = 1`) and guarded H.264 full-frame lossless PNG settle (`<= 1 MP` / `<= 512 KiB`) to eliminate Retina pipeline stalls.
- **Viewport-Aware Auto Scaling, NEON BGRA Conversion & High-MP Tiled Fallback**:
  - Added viewport-aware default `outputScalePermille` negotiation (`500..=1000`, 50‰ steps) when unpinned so 1080p/2K viewer windows avoid pulling full 4K/5K physical frames, while preserving explicit user selections, `<= 1080p` hosts, `original` 1:1 mode, and Snug/virtual displays.
  - Added an `aarch64` NEON (`vld4q_u8`/`vst4q_u8`) BGRA -> RGBA row converter and tightened `> 3.2 MP` Tiled fallback budgets (fast 4:2:0 JPEG Q84 cap on high-MP keyframes/large motion and lighter idle settle passes).
- **Network & LAN Discovery Quietness**:
  - Stopped expanding historical off-subnet `scan_hints` into full `/24` TCP sweeps (off-subnet hints now probe only their exact saved `IP:port`) and paused periodic background active LAN scanning while remote viewer windows are open (preserving manual Refresh).

### Fixed

- **Mobile Touch Gestures**:
  - Prevented two-finger vertical scrolling from mis-triggering pinch-to-zoom on mobile touch viewports (#4).

### Documentation

- Redesigned `README.md` and `README.en.md` as landing pages highlighting mobile-to-desktop control, Snug virtual display adaptation, and end-to-end encrypted P2P architecture (#2, #3).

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

[3.1.10]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.10
[3.1.9]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.9
[3.1.8]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.8
[3.1.7]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.7
[3.1.6]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.6
[3.1.5]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.5
[3.1.4]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.4
[3.1.3]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.3
[3.1.2]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.2
[3.1.1]: https://github.com/Weiney/iwRemote/releases/tag/v3.1.1
