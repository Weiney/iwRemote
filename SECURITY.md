# Security Policy

## Supported Versions

| Version | Supported | Notes |
|---|---|---|
| `3.1.x` | Yes | Current release branch receiving security fixes |
| `< 3.1.0` | No | Unsupported; please upgrade to `3.1.x` |

---

## Reporting a Vulnerability

**Please do NOT open a public GitHub issue for security vulnerabilities.**

Report suspected vulnerabilities privately via **GitHub Private Vulnerability Reporting**:

- Submit an advisory at: **https://github.com/Weiney/iwRemote/security/advisories/new**

Please include as much detail as possible to help reproduce and assess the issue:

1. Affected component (`iwr-protocol`, `iwr-host`, `iwr-desktop`, `@iwr/core`, `@iwr/ui`, mobile native bridge, etc.) and version.
2. Target host/controller OS and connection mode (Direct P2P, `--relay`, `iwr://` deep link, or Winlogon service).
3. Step-by-step reproduction instructions, proof-of-concept, or protocol trace.
4. Potential impact and any suggested remediation.

### Target Response Timelines

- **Initial acknowledgement**: Within **3 business days**.
- **Triage & severity assessment**: Within **7 business days**.
- **Patch & coordinated disclosure**: Target **30–90 days** depending on severity and platform complexity, with credit given to reporters who wish to be acknowledged.

---

## Cryptographic & Security Architecture

`iwRemote` is designed as a serverless, end-to-end encrypted P2P system:

- **Key Exchange & Peer Pinning**: Ephemeral `X25519` ECDH paired with `Ed25519` 16-hex-char device fingerprint pinning (`fingerprint_mismatch` aborts before password proof transmission) and `HMAC-SHA256` key derivation.
- **Transport Encryption**: RFC 8439 `ChaCha20-Poly1305` AEAD with strict monotonic `aad = seq_be_8B` replay and tampering protection across video, input, file transfer, clipboard, and PTY channels.
- **Zero-Knowledge Blind Relay (`--relay`)**: Optional relay nodes route outer frames only and cannot inspect inner `X25519 + ChaCha20-Poly1305` payloads or session credentials.
- **Hardware Biometric Vaults**: Saved connection and unlock passwords are bound to the remote 16-char fingerprint and sealed by platform hardware vaults (`LAContext` + Keychain on macOS/iOS, `Windows Hello` + `DPAPI`, Android `BiometricPrompt` + Keystore, WebAuthn + WebCrypto `AES-GCM`) with zero plaintext resident while idle.
- **Zero-Exposure Lock Teardown**: Disconnects (`0 ms` on `hangup`, `5 s` on abrupt drop) reclaim virtual displays and lock the host OS (`ScreenLockController`) before releasing the Privacy Curtain (`WDA_EXCLUDEFROMCAPTURE` / `NSWindowSharingNone`).
- **Path Sandboxing & Release Integrity**: File transfers enforce sandbox root canonicalization against traversal (`../`) and non-overwriting renames; release assets ship with `SHA256SUMS.txt` and optional Ed25519 `.sig` verification for in-app updates.

---

## Out of Scope & Threat Model Caveats

The following scenarios are outside `iwRemote`'s threat model or rely on platform-level guarantees:

- **Physical local access & cold-boot disk decryption**: Unlocking pre-boot FileVault / BitLocker requires physical presence at the machine.
- **Intentional local administrator / service privileges**: Installing `iwRemoteService` on Windows or granting macOS Screen Recording / Accessibility permissions is an explicit local administrator/user action; compromising the host OS as administrator is out of scope.
- **Compromised endpoint hardware or OS kernel**: `iwRemote` protects data in transit and idle local secrets via OS keystores, not against a malicious kernel/rootkit already running on either endpoint.
