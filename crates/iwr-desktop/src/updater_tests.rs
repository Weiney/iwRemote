use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::ipc::{IpcRouter, IpcRouterConfig};
use crate::updater::{
    backup_path_for, check_for_updates_with_config, cleanup_stale_update_backups_for,
    fetch_bytes, install_update_with_config, macos_app_bundle_from_exe,
    parse_sha256_sums, select_platform_asset, stage_dir_for_version, validate_update_url,
    verify_ed25519_detached, GithubAsset, InstallRequest, PlatformAssetTarget, SemVer,
    TransportPolicy, UpdaterConfig, MAX_JSON_BYTES,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);
static ENV_TEST_LOCK: Mutex<()> = Mutex::new(());

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "iwr-updater-test-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
enum MockRoute {
    Ok(Vec<u8>),
    Redirect(String),
}

async fn start_mock_release_server(routes: HashMap<String, MockRoute>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
    let addr = listener.local_addr().expect("local_addr");
    let routes = Arc::new(routes);
    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let resp = match routes.get(path) {
                    Some(MockRoute::Ok(body)) => {
                        let mut head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        head.extend_from_slice(body);
                        head
                    }
                    Some(MockRoute::Redirect(loc)) => format!(
                        "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes(),
                    None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found".to_vec(),
                };
                let _ = stream.write_all(&resp).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), handle)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    hex_encode(&digest)
}

#[test]
fn semver_orders_releases_and_prereleases_and_rejects_malformed() {
    let v3_0_39 = SemVer::parse("3.0.39").expect("3.0.39");
    let v3_1_0_rc1 = SemVer::parse("v3.1.0-rc.1").expect("v3.1.0-rc.1");
    let v3_1_0_rc2 = SemVer::parse("3.1.0-rc.2").expect("3.1.0-rc.2");
    let v3_1_0_rc10 = SemVer::parse("3.1.0-rc.10").expect("3.1.0-rc.10");
    let v3_1_0 = SemVer::parse("3.1.0").expect("3.1.0");
    let v3_1_0_build = SemVer::parse("v3.1.0+20261214.git123").expect("build meta");

    assert!(v3_1_0 > v3_0_39);
    assert!(v3_1_0_rc1 > v3_0_39);
    assert!(v3_1_0 > v3_1_0_rc1);
    assert!(v3_1_0 > v3_1_0_rc10);
    assert!(v3_1_0_rc10 > v3_1_0_rc2);
    assert!(v3_1_0_rc2 > v3_1_0_rc1);
    assert_eq!(v3_1_0, v3_1_0_build);
    assert_eq!(v3_1_0_rc1.normalized(), "3.1.0-rc.1");

    for invalid in ["", "v", "3.1", "3.1.0.4", "03.1.0", "3.1.0-", "3.1.0-rc.01", "3.1.0+"] {
        assert!(SemVer::parse(invalid).is_err(), "expected error for '{invalid}'");
    }
}

#[test]
fn selects_platform_asset_across_macos_bundle_cli_windows_and_linux() {
    let mk = |name: &str| GithubAsset {
        name: name.to_string(),
        browser_download_url: format!("https://example.com/{name}"),
        size: 1024,
    };
    let all_assets = vec![
        mk("iwRemote-macos-arm64"),
        mk("iwRemote-macos-arm64.app.zip"),
        mk("iwRemote-macos-x64"),
        mk("iwRemote-macos-x64.app.zip"),
        mk("iwRemote-windows-x64.exe"),
        mk("iwRemote-linux-x64"),
    ];

    let bundle_exe = Path::new("/Applications/iwRemote.app/Contents/MacOS/iwRemote");
    assert_eq!(
        macos_app_bundle_from_exe(bundle_exe),
        Some(PathBuf::from("/Applications/iwRemote.app"))
    );
    assert_eq!(macos_app_bundle_from_exe(Path::new("/usr/local/bin/iwRemote")), None);

    let mac_arm_bundle = PlatformAssetTarget::detect_for_os_arch("macos", "aarch64", Some(bundle_exe));
    let mac_arm_cli =
        PlatformAssetTarget::detect_for_os_arch("macos", "aarch64", Some(Path::new("/usr/local/bin/iwRemote")));
    let mac_x64_bundle = PlatformAssetTarget::detect_for_os_arch("macos", "x86_64", Some(bundle_exe));
    let win_x64 = PlatformAssetTarget::detect_for_os_arch("windows", "x86_64", None);
    let linux_x64 = PlatformAssetTarget::detect_for_os_arch("linux", "x86_64", None);

    assert_eq!(
        select_platform_asset(&all_assets, mac_arm_bundle).map(|a| a.name.as_str()),
        Some("iwRemote-macos-arm64.app.zip")
    );
    assert_eq!(
        select_platform_asset(&all_assets, mac_arm_cli).map(|a| a.name.as_str()),
        Some("iwRemote-macos-arm64")
    );
    assert_eq!(
        select_platform_asset(&all_assets, mac_x64_bundle).map(|a| a.name.as_str()),
        Some("iwRemote-macos-x64.app.zip")
    );
    assert_eq!(
        select_platform_asset(&all_assets, win_x64).map(|a| a.name.as_str()),
        Some("iwRemote-windows-x64.exe")
    );
    assert_eq!(
        select_platform_asset(&all_assets, linux_x64).map(|a| a.name.as_str()),
        Some("iwRemote-linux-x64")
    );
    assert!(stage_dir_for_version(Path::new("/tmp/data"), "../evil").is_err());
    assert!(parse_sha256_sums(b"0000000000000000000000000000000000000000000000000000000000000000  ../evil\n").is_err());
}

#[tokio::test]
async fn http_transport_rejects_non_loopback_plaintext_and_follows_loopback_302() {
    assert!(
        validate_update_url(
            "http://api.github.com/repos/Weiney/iwRemote/releases/latest",
            TransportPolicy { allow_loopback_http: true }
        )
        .is_err()
    );
    assert!(
        validate_update_url(
            "http://192.168.1.20:8080/releases/latest",
            TransportPolicy { allow_loopback_http: true }
        )
        .is_err()
    );
    assert!(
        validate_update_url(
            "http://127.0.0.1:8080/releases/latest",
            TransportPolicy { allow_loopback_http: false }
        )
        .is_err()
    );
    assert!(
        validate_update_url(
            "http://localhost:8080/releases/latest",
            TransportPolicy { allow_loopback_http: true }
        )
        .is_ok()
    );

    let mut routes = HashMap::new();
    routes.insert("/old".to_string(), MockRoute::Redirect("/final".to_string()));
    routes.insert("/final".to_string(), MockRoute::Ok(b"redirect-ok".to_vec()));
    routes.insert(
        "/evil-redir".to_string(),
        MockRoute::Redirect("http://example.com/pwn".to_string()),
    );
    let (base, server) = start_mock_release_server(routes).await;

    let body = fetch_bytes(
        &format!("{base}/old"),
        MAX_JSON_BYTES,
        TransportPolicy { allow_loopback_http: true },
    )
    .await
    .expect("follow loopback 302");
    assert_eq!(body, b"redirect-ok");

    let evil_err = fetch_bytes(
        &format!("{base}/evil-redir"),
        MAX_JSON_BYTES,
        TransportPolicy { allow_loopback_http: true },
    )
    .await
    .expect_err("redirect to non-loopback http must fail");
    assert!(evil_err.contains("non-loopback"));
    server.abort();
}

#[tokio::test]
async fn check_for_updates_covers_up_to_date_and_update_available() {
    let bin_bytes = b"mock-linux-binary-v3.1.0";
    let sums = format!("{}  iwRemote-linux-x64\n", sha256_hex(bin_bytes));

    let mut routes = HashMap::new();
    let (base_placeholder, listener) = {
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let a = l.local_addr().expect("addr");
        (format!("http://{a}"), l)
    };
    let manifest = json!({
        "tag_name": "v3.1.0",
        "html_url": "https://github.com/Weiney/iwRemote/releases/tag/v3.1.0",
        "body": "Signed self-updater & stability fixes",
        "draft": false,
        "assets": [
            {
                "name": "iwRemote-linux-x64",
                "browser_download_url": format!("{base_placeholder}/dl/iwRemote-linux-x64"),
                "size": bin_bytes.len()
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": format!("{base_placeholder}/dl/SHA256SUMS.txt"),
                "size": sums.len()
            }
        ]
    });
    routes.insert("/releases/latest".to_string(), MockRoute::Ok(serde_json::to_vec(&manifest).expect("json")));
    routes.insert("/dl/SHA256SUMS.txt".to_string(), MockRoute::Ok(sums.into_bytes()));
    let routes = Arc::new(routes);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                if let Some(MockRoute::Ok(body)) = routes.get(path) {
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = stream.write_all(body).await;
                }
            });
        }
    });

    let up_to_date_cfg = UpdaterConfig {
        api_url: format!("{base_placeholder}/releases/latest"),
        allow_loopback_http: true,
        current_version: "3.1.0".to_string(),
        public_key_hex: None,
        target: PlatformAssetTarget::LinuxX64,
    };
    let same = check_for_updates_with_config(&up_to_date_cfg).await.expect("up-to-date check");
    assert!(!same.update_available);
    assert_eq!(same.current_version, "3.1.0");
    assert_eq!(same.latest_version, "3.1.0");
    assert_eq!(same.verified_signature, Some(false));

    let newer_cfg = UpdaterConfig {
        current_version: "3.0.39".to_string(),
        ..up_to_date_cfg
    };
    let avail = check_for_updates_with_config(&newer_cfg).await.expect("update-available check");
    assert!(avail.update_available);
    assert_eq!(avail.current_version, "3.0.39");
    assert_eq!(avail.latest_version, "3.1.0");
    assert_eq!(avail.release_tag, "v3.1.0");
    assert_eq!(avail.asset_name.as_deref(), Some("iwRemote-linux-x64"));
    assert_eq!(avail.asset_size, Some(bin_bytes.len() as u64));
    assert_eq!(avail.release_notes.as_deref(), Some("Signed self-updater & stability fixes"));
    assert_eq!(avail.verified_signature, Some(false));

    server.abort();
}

#[tokio::test]
async fn ed25519_verification_and_sha256_mismatch_rejection_and_atomic_install() {
    let temp = TempTestDir::new("e2e");
    let data_dir = temp.path().join("data");
    let target_exe = temp.path().join("bin").join("iwRemote");
    fs::create_dir_all(target_exe.parent().expect("parent")).expect("mkdir bin");
    fs::write(&target_exe, b"OLD_VERSION_3_0_39").expect("seed old binary");

    let signing_key = SigningKey::from_bytes(&[0x42u8; 32]);
    let public_key_hex = hex_encode(signing_key.verifying_key().as_bytes());

    let new_binary = b"#!/bin/sh\necho iwRemote-3.1.0\n";
    let sums_text = format!("{}  iwRemote-linux-x64\n", sha256_hex(new_binary));
    let sig = signing_key.sign(sums_text.as_bytes());
    let sig_hex = hex_encode(&sig.to_bytes());
    let mut tampered_sig_bytes = sig.to_bytes();
    tampered_sig_bytes[0] ^= 0x01;
    let tampered_sig_hex = hex_encode(&tampered_sig_bytes);

    verify_ed25519_detached(sums_text.as_bytes(), &sig.to_bytes(), &public_key_hex)
        .expect("raw 64-byte signature verifies");
    verify_ed25519_detached(sums_text.as_bytes(), sig_hex.as_bytes(), &public_key_hex)
        .expect("128-hex signature verifies");
    // Cross-language vector generated by scripts/release-hybrid.mjs signSha256SumsIfConfigured (node:crypto Ed25519)
    verify_ed25519_detached(
        b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  iwRemote-linux-x64\n",
        b"12f9836aa97bd6d122bfa9996833e9f580e2b8133624197590084d7525ac67429edccc186b52fa73c6f5cc36b4cf1fa648b8e1d76fa8bf37b67fdecebfc21100",
        "2152f8d19b791d24453242e15f2eab6cb7cffa7b6a5ed30097960e069881db12",
    )
    .expect("node:crypto Ed25519 signature verifies in ed25519-dalek");
    assert!(
        verify_ed25519_detached(sums_text.as_bytes(), tampered_sig_hex.as_bytes(), &public_key_hex)
            .is_err()
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));

    let good_manifest = json!({
        "tag_name": "v3.1.0",
        "html_url": "https://github.com/Weiney/iwRemote/releases/tag/v3.1.0",
        "body": "Ed25519 verified release",
        "assets": [
            { "name": "iwRemote-linux-x64", "browser_download_url": format!("{base}/redir/bin"), "size": new_binary.len() },
            { "name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/good/sums"), "size": sums_text.len() },
            { "name": "SHA256SUMS.txt.sig", "browser_download_url": format!("{base}/good/sig"), "size": sig_hex.len() }
        ]
    });
    let tampered_sig_manifest = json!({
        "tag_name": "v3.1.0",
        "assets": [
            { "name": "iwRemote-linux-x64", "browser_download_url": format!("{base}/good/bin"), "size": new_binary.len() },
            { "name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/good/sums"), "size": sums_text.len() },
            { "name": "SHA256SUMS.txt.sig", "browser_download_url": format!("{base}/bad/sig"), "size": tampered_sig_hex.len() }
        ]
    });
    let bad_hash_manifest = json!({
        "tag_name": "v3.1.0",
        "assets": [
            { "name": "iwRemote-linux-x64", "browser_download_url": format!("{base}/corrupt/bin"), "size": 16 },
            { "name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/good/sums"), "size": sums_text.len() },
            { "name": "SHA256SUMS.txt.sig", "browser_download_url": format!("{base}/good/sig"), "size": sig_hex.len() }
        ]
    });

    let mut routes = HashMap::new();
    routes.insert("/good/release".to_string(), MockRoute::Ok(serde_json::to_vec(&good_manifest).expect("json")));
    routes.insert("/tampered/release".to_string(), MockRoute::Ok(serde_json::to_vec(&tampered_sig_manifest).expect("json")));
    routes.insert("/corrupt/release".to_string(), MockRoute::Ok(serde_json::to_vec(&bad_hash_manifest).expect("json")));
    routes.insert("/redir/bin".to_string(), MockRoute::Redirect("/good/bin".to_string()));
    routes.insert("/good/bin".to_string(), MockRoute::Ok(new_binary.to_vec()));
    routes.insert("/corrupt/bin".to_string(), MockRoute::Ok(b"CORRUPTED_BINARY".to_vec()));
    routes.insert("/good/sums".to_string(), MockRoute::Ok(sums_text.into_bytes()));
    routes.insert("/good/sig".to_string(), MockRoute::Ok(sig_hex.into_bytes()));
    routes.insert("/bad/sig".to_string(), MockRoute::Ok(tampered_sig_hex.into_bytes()));

    let routes = Arc::new(routes);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                match routes.get(path) {
                    Some(MockRoute::Ok(body)) => {
                        let _ = stream
                            .write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                )
                                .as_bytes(),
                            )
                            .await;
                        let _ = stream.write_all(body).await;
                    }
                    Some(MockRoute::Redirect(loc)) => {
                        let _ = stream
                            .write_all(
                                format!(
                                    "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                )
                                .as_bytes(),
                            )
                            .await;
                    }
                    None => {}
                }
            });
        }
    });

    // 1. Tampered Ed25519 .sig must be rejected
    let tampered_cfg = UpdaterConfig {
        api_url: format!("{base}/tampered/release"),
        allow_loopback_http: true,
        current_version: "3.0.39".to_string(),
        public_key_hex: Some(public_key_hex.clone()),
        target: PlatformAssetTarget::LinuxX64,
    };
    let sig_err = check_for_updates_with_config(&tampered_cfg)
        .await
        .expect_err("tampered signature must fail");
    assert!(sig_err.contains("Ed25519 signature verification failed"), "got: {sig_err}");

    // 2. SHA-256 mismatch must fail, delete corrupted staged file, and leave target_exe intact
    let corrupt_cfg = UpdaterConfig {
        api_url: format!("{base}/corrupt/release"),
        ..tampered_cfg.clone()
    };
    let hash_err = install_update_with_config(
        &corrupt_cfg,
        InstallRequest {
            data_dir: &data_dir,
            target_override: Some(&target_exe),
            relaunch: false,
        },
    )
    .await
    .expect_err("corrupted asset must fail SHA-256");
    assert!(hash_err.contains("SHA-256 checksum mismatch"), "got: {hash_err}");
    assert_eq!(fs::read(&target_exe).expect("read unchanged target"), b"OLD_VERSION_3_0_39");
    let stage_part = data_dir.join("updates/3.1.0/iwRemote-linux-x64.part");
    assert!(!stage_part.exists(), "corrupted staged .part must be removed immediately");

    // 3. Valid signed release verifies signature and atomically swaps target_exe
    let good_cfg = UpdaterConfig {
        api_url: format!("{base}/good/release"),
        ..tampered_cfg
    };
    let check_res = check_for_updates_with_config(&good_cfg).await.expect("signed check");
    assert!(check_res.update_available);
    assert_eq!(check_res.verified_signature, Some(true));

    let install_res = install_update_with_config(
        &good_cfg,
        InstallRequest {
            data_dir: &data_dir,
            target_override: Some(&target_exe),
            relaunch: false,
        },
    )
    .await
    .expect("atomic install");
    assert!(install_res.ok);
    assert_eq!(install_res.installed_version.as_deref(), Some("3.1.0"));
    assert_eq!(install_res.relaunching, Some(false));
    assert_eq!(fs::read(&target_exe).expect("read updated target"), new_binary);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&target_exe).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    // 4. Startup stale .old backup cleanup
    let stale_old = backup_path_for(&target_exe);
    fs::write(&stale_old, b"STALE_LOCKED_BACKUP").expect("seed stale .old");
    assert!(stale_old.exists());
    cleanup_stale_update_backups_for(&target_exe);
    assert!(!stale_old.exists());
    assert_eq!(fs::read(&target_exe).expect("primary intact"), new_binary);

    server.abort();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_app_zip_verifies_codesign_and_atomically_swaps_bundle() {
    use crate::updater::install_staged_update_to;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let temp = TempTestDir::new("macos-app-zip");
    let stage_dir = temp.path().join("stage");
    fs::create_dir_all(&stage_dir).expect("mkdir stage");

    let build_app = |root: &Path, version: &str, sign: bool| -> PathBuf {
        let app = root.join("iwRemote.app");
        let macos = app.join("Contents/MacOS");
        fs::create_dir_all(&macos).expect("mkdir MacOS");
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\"><dict>\
             <key>CFBundleExecutable</key><string>iwRemote</string>\
             <key>CFBundleIdentifier</key><string>com.iwremote.desktop.test</string>\
             <key>CFBundleName</key><string>iwRemote</string>\
             <key>CFBundlePackageType</key><string>APPL</string>\
             <key>CFBundleShortVersionString</key><string>{version}</string>\
             <key>CFBundleVersion</key><string>{version}</string>\
             </dict></plist>\n"
        );
        fs::write(app.join("Contents/Info.plist"), plist).expect("write Info.plist");
        let bin = macos.join("iwRemote");
        fs::copy("/usr/bin/true", &bin).expect("copy mach-o stub");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("chmod");
        if sign {
            let status = Command::new("/usr/bin/codesign")
                .args(["--force", "--deep", "--sign", "-"])
                .arg(&app)
                .status()
                .expect("codesign");
            assert!(status.success(), "ad-hoc codesign failed");
        }
        app
    };

    let target_dir = temp.path().join("Applications");
    fs::create_dir_all(&target_dir).expect("mkdir Applications");
    let target_app = build_app(&target_dir, "3.0.39", true);

    // Unsigned / tampered .app.zip must fail codesign verification without touching target_app
    let unsigned_src = temp.path().join("unsigned-src");
    let unsigned_app = build_app(&unsigned_src, "9.9.9", false);
    fs::write(unsigned_app.join("Contents/MacOS/iwRemote"), b"#!/bin/sh\nexit 0\n").expect("unsigned script");
    let unsigned_zip = stage_dir.join("iwRemote-macos-arm64.app.zip");
    assert!(
        Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(&unsigned_app)
            .arg(&unsigned_zip)
            .status()
            .expect("ditto zip")
            .success()
    );
    let err = install_staged_update_to(&unsigned_zip, &target_app, false)
        .expect_err("unsigned bundle must fail codesign");
    assert!(err.contains("codesign"), "got: {err}");
    let kept_plist = fs::read_to_string(target_app.join("Contents/Info.plist")).expect("kept plist");
    assert!(kept_plist.contains("3.0.39"));

    // Valid signed .app.zip atomically replaces target_app and cleans .old backup
    let signed_src = temp.path().join("signed-src");
    let signed_app = build_app(&signed_src, "3.1.0", true);
    let signed_zip = stage_dir.join("iwRemote-macos-arm64.app.zip");
    assert!(
        Command::new("/usr/bin/ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(&signed_app)
            .arg(&signed_zip)
            .status()
            .expect("ditto zip")
            .success()
    );
    let outcome = install_staged_update_to(&signed_zip, &target_app, false).expect("signed bundle swap");
    assert_eq!(outcome.installed_path, target_app);
    assert!(!backup_path_for(&target_app).exists());
    let updated_plist = fs::read_to_string(target_app.join("Contents/Info.plist")).expect("updated plist");
    assert!(updated_plist.contains("3.1.0"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_router_dispatches_check_for_updates_and_install_update_aliases() {
    let temp = TempTestDir::new("ipc");
    let asset_name = PlatformAssetTarget::detect_current()
        .candidate_asset_names()
        .first()
        .copied()
        .unwrap_or("iwRemote-linux-x64");
    let sums = format!("{}  {asset_name}\n", sha256_hex(b"same-version-payload"));
    let (base, listener) = {
        let l = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let a = l.local_addr().expect("addr");
        (format!("http://{a}"), l)
    };
    let cur_ver = env!("CARGO_PKG_VERSION");
    let manifest = json!({
        "tag_name": format!("v{cur_ver}"),
        "html_url": format!("https://github.com/Weiney/iwRemote/releases/tag/v{cur_ver}"),
        "body": "Current release",
        "assets": [
            { "name": asset_name, "browser_download_url": format!("{base}/bin"), "size": 20 },
            { "name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/sums"), "size": sums.len() }
        ]
    });
    let mut routes = HashMap::new();
    routes.insert("/latest".to_string(), MockRoute::Ok(serde_json::to_vec(&manifest).expect("json")));
    routes.insert("/sums".to_string(), MockRoute::Ok(sums.into_bytes()));
    let routes = Arc::new(routes);
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                if let Some(MockRoute::Ok(body)) = routes.get(path) {
                    let _ = stream
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = stream.write_all(body).await;
                }
            });
        }
    });

    let router = IpcRouter::start(
        IpcRouterConfig {
            data_dir: temp.path().join("store"),
            port_override: Some(0),
            lan_bind_port: 0,
            download_dir: temp.path().join("downloads"),
            initial_deep_link: None,
            auto_accept: false,
            fake_vdd: true,
            fake_windows: true,
            fake_capture: true,
            fake_input_log: None,
            fake_clipboard: true,
            manage_os_autostart: false,
        },
        None,
        None,
    )
    .expect("start router");

    let (resp_check, resp_install) = {
        let _guard = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("IWR_UPDATER_API_URL", format!("{base}/latest"));
        std::env::remove_var("IWR_UPDATER_PUBLIC_KEY");
        let c = router.handle_rpc_json("main", r#"{"id":1,"method":"check_for_updates","params":{}}"#);
        let i = router.handle_rpc_json("main", r#"{"id":2,"method":"updater.install","params":{"relaunch":false}}"#);
        std::env::remove_var("IWR_UPDATER_API_URL");
        (c, i)
    };

    assert!(resp_check.ok, "check_for_updates failed: {:?}", resp_check.error);
    let check_val = resp_check.result.expect("result");
    assert_eq!(check_val.get("updateAvailable").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(check_val.get("currentVersion").and_then(|v| v.as_str()), Some(cur_ver));

    assert!(resp_install.ok);
    let install_val = resp_install.result.expect("install result");
    assert_eq!(install_val.get("ok").and_then(|v| v.as_bool()), Some(false));
    assert!(
        install_val
            .get("error")
            .and_then(|v| v.as_str())
            .is_some_and(|e| e.contains("already up to date"))
    );

    router.shutdown();
    server.abort();
}
