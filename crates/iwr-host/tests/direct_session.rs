use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use iwr_host::{
    build_parsec_vdd_ioctl_buffers, build_relay_bind_transcript,
    outbound::{
        run_ws_writer, AudioOutboundQueue, BulkOutboundItem, CtrlOutboundItem, OutboundChannels,
        OutboundItem, OutboundSchedule,
    },
    start_blind_relay_server, DetectedAuthDialog, HostConfigPatch, HostRuntime, HostRuntimeEvent,
    HostServerConfig, RelayConfig, TextFocusProbeResult,
};
use iwr_input::RecordedInputOp;
use iwr_protocol::{
    compute_password_proof, compute_transcript_hash, decode_base64, decode_base64_fixed,
    decode_ima_adpcm_stereo, decode_json_slice, derive_password_key, derive_session_keys,
    encode_base64, encode_json_vec, fingerprint_of, verify_identity_sig, x25519_diffie_hellman,
    x25519_keypair, AudioFrameHeader, AuthFailReason, AutoLockPolicy, ClientViewportInfo,
    ClipboardImageChunkHeader, ClipboardImageMime, CtlHello, CtlHelloTag, DirectControlMsg,
    DirectionalCipher, DisplayInfo, FileChunkHeader, HelloClientInfo, HostAuthDialogKey,
    HostAuthDialogOp, HostHello, IdentityKeypair, InputEvent, NormalizedRect, NoticeLevel,
    PenPhase, Permissions, Platform, PrivacyCurtainPolicy,
    ScreenshotChunkHeader, SessionKeys, SessionMode,
    TempPasswordPolicy, VideoFrameHeader, VirtualDisplayAction, VirtualDisplayClarity,
    VirtualDisplayDriver, VirtualDisplayPreset, WindowWorkbenchAction, AUDIO_CODEC_IMA_ADPCM,
    CHAN_AUDIO,
    CHAN_CLIPBOARD_IMAGE, CHAN_CONTROL, CHAN_FILE, CHAN_INPUT, CHAN_SCREENSHOT, CHAN_TERMINAL,
    CHAN_VIDEO, CLIPBOARD_IMAGE_SLICE_BYTES, FILE_CHUNK_BYTES, FILE_DOWNLOAD_WINDOW_BYTES,
    MAX_INFLIGHT_VIDEO_FRAMES, PROTOCOL_VERSION, VIDEO_CODEC_JPEG,
};
#[cfg(unix)]
use iwr_protocol::TerminalDataHeader;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type WsClient = WebSocketStream<MaybeTlsStream<TcpStream>>;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "iwr-host-test-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn make_test_config(dir: &TempTestDir) -> HostServerConfig {
    let download_dir = dir.path.join("downloads");
    std::fs::create_dir_all(&download_dir).expect("create downloads dir");
    HostServerConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        identity: IdentityKeypair::generate(),
        device_name: "Test-Desktop-Host".to_string(),
        allow_incoming: true,
        lan_discovery: true,
        accept_password: true,
        accept_approve: true,
        default_permissions: Permissions::default(),
        quality: Default::default(),
        share_audio: true,
        clipboard_sync: true,
        temp_password_policy: TempPasswordPolicy::AfterSession,
        auto_accept: false,
        fake_vdd: true,
        fake_windows: true,
        fake_capture: true,
        fake_input_log: Some(dir.path.join("fake-input.jsonl")),
        download_dir,
        sandbox_files: true,
        snug_state_path: None,
        fake_snug_companion: false,
        privacy_curtain: false,
        privacy_curtain_policy: None,
        resume_window: Duration::from_secs(60),
        drop_auto_lock_grace: iwr_host::DEFAULT_DROP_AUTO_LOCK_GRACE,
        auto_lock_on_disconnect: AutoLockPolicy::Always,
        allow_remote_unlock: true,
        relay_url: None,
        relay_token: None,
        diag_log_path: None,
    }
}

struct EncryptedTestClient {
    ws: WsClient,
    tx: DirectionalCipher,
    rx: DirectionalCipher,
    keys: SessionKeys,
    host_hello: HostHello,
}

impl EncryptedTestClient {
    async fn connect_and_hello(port: u16, mode: SessionMode) -> Self {
        Self::connect_and_hello_with_client_id(port, mode, "0123456789abcdef").await
    }

    async fn connect_and_hello_with_client_id(
        port: u16,
        mode: SessionMode,
        client_id: &str,
    ) -> Self {
        Self::connect_and_hello_full(port, mode, client_id, None).await
    }

    async fn connect_and_hello_with_viewport(
        port: u16,
        mode: SessionMode,
        viewport: Option<ClientViewportInfo>,
    ) -> Self {
        Self::connect_and_hello_full(port, mode, "0123456789abcdef", viewport).await
    }

    async fn connect_and_hello_full(
        port: u16,
        mode: SessionMode,
        client_id: &str,
        viewport: Option<ClientViewportInfo>,
    ) -> Self {
        let url = format!("ws://127.0.0.1:{port}/iwr-direct");
        Self::connect_url_and_hello(&url, mode, client_id, viewport).await
    }

    async fn connect_url_and_hello(
        url: &str,
        mode: SessionMode,
        client_id: &str,
        viewport: Option<ClientViewportInfo>,
    ) -> Self {
        Self::connect_url_and_hello_with_client(
            url,
            mode,
            HelloClientInfo {
                id: client_id.to_string(),
                name: "Test-iPhone".to_string(),
                platform: Platform::Ios,
                host_fingerprint: None,
            },
            viewport,
            None,
        )
        .await
    }

    async fn connect_and_hello_custom(
        port: u16,
        mode: SessionMode,
        client: HelloClientInfo,
        viewport: Option<ClientViewportInfo>,
        prefer_virtual_display: Option<bool>,
    ) -> Self {
        let url = format!("ws://127.0.0.1:{port}/iwr-direct");
        Self::connect_url_and_hello_with_client(
            &url,
            mode,
            client,
            viewport,
            prefer_virtual_display,
        )
        .await
    }

    async fn connect_url_and_hello_with_client(
        url: &str,
        mode: SessionMode,
        client: HelloClientInfo,
        viewport: Option<ClientViewportInfo>,
        prefer_virtual_display: Option<bool>,
    ) -> Self {
        let (mut ws, _) = connect_async(url).await.expect("connect WS");

        let (ctl_sk, ctl_pk) = x25519_keypair();
        let ctl_nonce = [0x42u8; 16];
        let ctl_hello = CtlHello {
            t: CtlHelloTag::CtlHello,
            proto: PROTOCOL_VERSION,
            ephemeral_pk: encode_base64(&ctl_pk),
            nonce: encode_base64(&ctl_nonce),
            client,
            mode,
            viewport,
            prefer_virtual_display,
        };
        ws.send(Message::Text(
            serde_json::to_string(&ctl_hello).expect("serialize ctl-hello"),
        ))
        .await
        .expect("send ctl-hello");

        let raw_reply = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("host-hello timeout")
            .expect("ws open")
            .expect("host-hello frame");
        let Message::Text(reply_txt) = raw_reply else {
            panic!("expected text host-hello frame, got {raw_reply:?}");
        };
        let host_hello: HostHello =
            serde_json::from_str(&reply_txt).expect("deserialize host-hello");
        assert_eq!(host_hello.proto, PROTOCOL_VERSION);

        let host_eph_pk = decode_base64_fixed::<32>(&host_hello.ephemeral_pk).unwrap();
        let host_nonce = decode_base64_fixed::<16>(&host_hello.nonce).unwrap();
        let host_id_pk = decode_base64_fixed::<32>(&host_hello.identity_pk).unwrap();
        let host_sig = decode_base64_fixed::<64>(&host_hello.signature).unwrap();

        assert_eq!(fingerprint_of(&host_id_pk), host_hello.host.fingerprint);
        let transcript = compute_transcript_hash(&ctl_pk, &ctl_nonce, &host_eph_pk, &host_nonce);
        assert!(
            verify_identity_sig(&host_id_pk, &transcript, &host_sig),
            "Ed25519 host-hello transcript signature must verify"
        );

        let shared = x25519_diffie_hellman(&ctl_sk, &host_eph_pk).expect("X25519 DH");
        let keys =
            derive_session_keys(&shared, &ctl_nonce, &host_nonce, &transcript).expect("keys");

        Self {
            ws,
            tx: DirectionalCipher::new(keys.c2h_key),
            rx: DirectionalCipher::new(keys.h2c_key),
            keys,
            host_hello,
        }
    }

    async fn send_encrypted(&mut self, channel: u8, payload: &[u8]) {
        let frame = self.tx.seal(channel, payload).expect("seal client frame");
        self.ws
            .send(Message::Binary(frame))
            .await
            .expect("send encrypted binary frame");
    }

    async fn send_control(&mut self, msg: &DirectControlMsg) {
        let bytes = encode_json_vec(msg).expect("encode control JSON");
        self.send_encrypted(CHAN_CONTROL, &bytes).await;
    }

    async fn send_input(&mut self, evt: &InputEvent) {
        let bytes = encode_json_vec(evt).expect("encode input JSON");
        self.send_encrypted(CHAN_INPUT, &bytes).await;
    }

    async fn recv_decrypted(&mut self, timeout: Duration) -> Option<(u8, Vec<u8>)> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                return None;
            }
            let item = tokio::time::timeout(rem, self.ws.next()).await.ok()??;
            match item.ok()? {
                Message::Binary(raw) => {
                    let opened = self.rx.open(&raw).expect("decrypt host frame");
                    return Some(opened);
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(_) => return None,
                other => panic!("unexpected plaintext post-hello frame: {other:?}"),
            }
        }
    }

    async fn auth_with_password(&mut self, password: &str) -> DirectControlMsg {
        let salt = decode_base64(&self.host_hello.auth.salt).expect("decode salt");
        let pw_key = derive_password_key(password, &salt, self.host_hello.auth.iterations);
        let proof = compute_password_proof(&pw_key, &self.keys.auth_token);
        self.send_control(&DirectControlMsg::AuthPassword {
            proof: encode_base64(&proof),
        })
        .await;

        loop {
            let (ch, body) = self
                .recv_decrypted(Duration::from_secs(5))
                .await
                .expect("receive auth-result");
            if ch == CHAN_CONTROL {
                let ctrl: DirectControlMsg =
                    decode_json_slice(&body).expect("decode control message");
                if matches!(ctrl, DirectControlMsg::AuthResult { .. }) {
                    return ctrl;
                }
            }
        }
    }

    async fn auth_with_resume(&mut self, token: &str) -> DirectControlMsg {
        self.send_control(&DirectControlMsg::AuthResume {
            token: token.to_string(),
        })
        .await;

        loop {
            let (ch, body) = self
                .recv_decrypted(Duration::from_secs(5))
                .await
                .expect("receive resume auth-result");
            if ch == CHAN_CONTROL {
                let ctrl: DirectControlMsg =
                    decode_json_slice(&body).expect("decode control message");
                if matches!(ctrl, DirectControlMsg::AuthResult { .. }) {
                    return ctrl;
                }
            }
        }
    }
}

#[tokio::test]
async fn test_1_handshake_auth_video_flow_control_input_and_key_release_on_disconnect() {
    let dir = TempTestDir::new("t1");
    let cfg = make_test_config(&dir);
    let expected_fp = cfg.identity.fingerprint();
    let input_log_path = cfg.fake_input_log.clone().unwrap();

    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    let port = runtime.bound_port();
    assert!(port > 0);
    assert_eq!(runtime.fingerprint(), expected_fp);

    // Verify HTTP /healthz and 404 on unknown paths on the same TcpListener port.
    {
        let mut http_sock = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect /healthz");
        http_sock
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        http_sock.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "got: {resp}");
        assert!(
            resp.contains(r#"{"ok":true,"proto":3}"#),
            "healthz body mismatch: {resp}"
        );

        let mut nf_sock = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect /unknown");
        nf_sock
            .write_all(b"GET /unknown HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut nf_resp = String::new();
        nf_sock.read_to_string(&mut nf_resp).await.unwrap();
        assert!(
            nf_resp.starts_with("HTTP/1.1 404 Not Found"),
            "got: {nf_resp}"
        );
    }

    let initial_temp_pw = runtime.get_passwords().temp;
    assert_eq!(initial_temp_pw.len(), 6);

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert_eq!(client.host_hello.host.fingerprint, expected_fp);

    let auth_res = client.auth_with_password(&initial_temp_pw).await;
    match auth_res {
        DirectControlMsg::AuthResult {
            ok,
            host_info: Some(info),
            ..
        } => {
            assert!(ok);
            assert_eq!(info.fingerprint, expected_fp);
            assert!(!info.displays.is_empty());
        }
        other => panic!("expected AuthResult ok=true, got {other:?}"),
    }

    // Receive up to MAX_INFLIGHT_VIDEO_FRAMES (2) video frames WITHOUT sending video-ack.
    let mut received_video_seqs = Vec::new();
    while received_video_seqs.len() < MAX_INFLIGHT_VIDEO_FRAMES {
        let (ch, payload) = client
            .recv_decrypted(Duration::from_secs(5))
            .await
            .expect("receive video frame");
        if ch == CHAN_VIDEO {
            let (hdr, jpeg_bytes) = VideoFrameHeader::decode(&payload).expect("decode video hdr");
            assert_eq!(hdr.codec, VIDEO_CODEC_JPEG);
            assert_eq!(hdr.width, 1280);
            assert_eq!(hdr.height, 720);
            assert_eq!(&jpeg_bytes[0..2], &[0xff, 0xd8], "JPEG SOI");
            received_video_seqs.push(hdr.frame_seq);
        }
    }
    assert_eq!(received_video_seqs, vec![1, 2]);

    // Verify 2-frame-in-flight flow control stalls frame #3 while unacknowledged.
    let stalled = client.recv_decrypted(Duration::from_millis(250)).await;
    if let Some((ch, _)) = stalled {
        assert_ne!(
            ch, CHAN_VIDEO,
            "host must NOT send a 3rd video frame before video-ack!"
        );
    }

    // Send video-ack for seq 2 and verify frame #3 arrives immediately.
    client
        .send_control(&DirectControlMsg::VideoAck { seq: 2 })
        .await;
    let mut got_seq_3 = false;
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < wait_deadline {
        if let Some((ch, payload)) = client.recv_decrypted(Duration::from_millis(500)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&payload).unwrap();
                assert_eq!(hdr.frame_seq, 3);
                got_seq_3 = true;
                break;
            }
        }
    }
    assert!(
        got_seq_3,
        "video streaming must resume immediately on video-ack"
    );

    // Inject mouse move, mouse down, and key down (leaving ShiftLeft + button 0 held!).
    client
        .send_input(&InputEvent::MouseMove { x: 0.5, y: 0.5 })
        .await;
    client
        .send_input(&InputEvent::KeyDown {
            code: "ShiftLeft".to_string(),
        })
        .await;
    client.send_input(&InputEvent::MouseDown { b: 0 }).await;

    // Ping-pong roundtrip ensures prior input frames have been processed by the host.
    client
        .send_control(&DirectControlMsg::Ping { ts: 1234.5 })
        .await;
    loop {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await pong");
        if ch == CHAN_CONTROL {
            let msg: DirectControlMsg = decode_json_slice(&body).unwrap();
            if matches!(msg, DirectControlMsg::Pong { ts } if (ts - 1234.5).abs() < f64::EPSILON) {
                break;
            }
        }
    }

    // Disconnect cleanly and verify held ShiftLeft + mouse button 0 are released!
    client
        .send_control(&DirectControlMsg::Hangup {
            reason: Some("done".to_string()),
        })
        .await;
    let _ = client.ws.close(None).await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime.list_sessions().is_empty());

    // TempPasswordPolicy::AfterSession must rotate temporary password after disconnect.
    assert_ne!(
        runtime.get_passwords().temp,
        initial_temp_pw,
        "temp password must rotate after temp-password session disconnects"
    );

    let ops = runtime.recorded_input_ops();
    assert!(ops
        .iter()
        .any(|op| matches!(op, RecordedInputOp::MoveAbs { .. })));
    assert!(ops.contains(&RecordedInputOp::Key {
        code: "ShiftLeft".to_string(),
        down: true,
    }));
    assert!(
        ops.contains(&RecordedInputOp::Key {
            code: "ShiftLeft".to_string(),
            down: false,
        }),
        "ShiftLeft must be automatically released on session disconnect"
    );
    assert!(
        ops.contains(&RecordedInputOp::MouseButton {
            button: 0,
            down: false,
        }),
        "Mouse button 0 must be automatically released on session disconnect"
    );
    assert!(
        std::fs::read_to_string(&input_log_path)
            .expect("read fake-input.jsonl")
            .lines()
            .count()
            >= 5
    );

    // Also verify tampered ciphertext / sequence error immediately closes the WebSocket (Review Focus #2).
    let mut bad_client = EncryptedTestClient::connect_and_hello(port, SessionMode::View).await;
    let mut forged = bad_client
        .tx
        .seal(
            CHAN_CONTROL,
            &encode_json_vec(&DirectControlMsg::Ping { ts: 1.0 }).unwrap(),
        )
        .unwrap();
    let last_idx = forged.len() - 1;
    forged[last_idx] ^= 0xff; // Corrupt Poly1305 tag
    bad_client.ws.send(Message::Binary(forged)).await.unwrap();
    let closed_check = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(item) = bad_client.ws.next().await {
            match item {
                Ok(Message::Close(_)) | Err(_) => break,
                _ => continue,
            }
        }
    })
    .await;
    assert!(
        closed_check.is_ok(),
        "tampered AEAD frame must immediately close WebSocket"
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_2_wrong_password_lockout_and_manual_approval_flow() {
    // Part A: 5 wrong password attempts trigger per-IP lockout.
    let dir = TempTestDir::new("t2a");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start runtime");
    let port = runtime.bound_port();

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    for attempt in 1..=4u32 {
        let res = client.auth_with_password("wrong!").await;
        match res {
            DirectControlMsg::AuthResult {
                ok,
                reason,
                retry,
                remaining,
                ..
            } => {
                assert!(!ok);
                assert_eq!(reason, Some(AuthFailReason::BadPassword));
                assert_eq!(retry, Some(true));
                assert_eq!(remaining, Some(5 - attempt));
            }
            other => panic!("unexpected auth response on attempt {attempt}: {other:?}"),
        }
    }

    // 5th wrong attempt triggers IP lockout.
    let fifth = client.auth_with_password("wrong!").await;
    match fifth {
        DirectControlMsg::AuthResult {
            ok,
            reason,
            retry,
            remaining,
            ..
        } => {
            assert!(!ok);
            assert_eq!(reason, Some(AuthFailReason::Locked));
            assert_eq!(retry, Some(false));
            assert_eq!(remaining, Some(0));
        }
        other => panic!("expected Locked on 5th attempt, got {other:?}"),
    }

    // Even a brand new connection from the same IP with the RIGHT password must remain locked!
    let right_pw = runtime.get_passwords().temp;
    let mut locked_client =
        EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let locked_res = locked_client.auth_with_password(&right_pw).await;
    match locked_res {
        DirectControlMsg::AuthResult { ok, reason, .. } => {
            assert!(!ok);
            assert_eq!(reason, Some(AuthFailReason::Locked));
        }
        other => panic!("expected Locked on subsequent connection, got {other:?}"),
    }
    runtime.shutdown();

    // Part B: Manual approval emits IncomingApproval and succeeds on respond_approval(id, true).
    let dir_b = TempTestDir::new("t2b");
    let runtime_b = HostRuntime::start(make_test_config(&dir_b)).expect("start runtime B");
    let mut events_rx = runtime_b.subscribe_events();
    let port_b = runtime_b.bound_port();

    let mut approve_client =
        EncryptedTestClient::connect_and_hello(port_b, SessionMode::View).await;
    approve_client
        .send_control(&DirectControlMsg::AuthApprove)
        .await;

    let approval_session_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(HostRuntimeEvent::IncomingApproval {
                session_id,
                client_id,
                client_name,
                mode,
                ..
            }) = events_rx.recv().await
            {
                assert_eq!(client_id, "0123456789abcdef");
                assert_eq!(client_name, "Test-iPhone");
                assert_eq!(mode, SessionMode::View);
                return session_id;
            }
        }
    })
    .await
    .expect("receive IncomingApproval event");

    runtime_b.respond_approval(&approval_session_id, true);

    let approved_msg = loop {
        let (ch, body) = approve_client
            .recv_decrypted(Duration::from_secs(5))
            .await
            .expect("receive approval auth-result");
        if ch == CHAN_CONTROL {
            let msg: DirectControlMsg = decode_json_slice(&body).unwrap();
            if matches!(msg, DirectControlMsg::AuthResult { .. }) {
                break msg;
            }
        }
    };
    match approved_msg {
        DirectControlMsg::AuthResult {
            ok,
            host_info: Some(_),
            ..
        } => assert!(ok),
        other => panic!("expected AuthResult ok=true after approval, got {other:?}"),
    }

    // Verify permanent password authentication + host-initiated disconnect_all.
    assert!(runtime_b.set_permanent_password(Some("short")).is_err());
    runtime_b
        .set_permanent_password(Some("PermPass#2026"))
        .expect("set permanent password");
    assert!(runtime_b.get_passwords().has_permanent);
    let temp_before_perm = runtime_b.get_passwords().temp;

    let mut perm_client = EncryptedTestClient::connect_and_hello(port_b, SessionMode::View).await;
    let perm_auth = perm_client.auth_with_password("PermPass#2026").await;
    assert!(matches!(
        perm_auth,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    runtime_b.disconnect_all();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime_b.list_sessions().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime_b.list_sessions().is_empty());
    assert_eq!(
        runtime_b.get_passwords().temp,
        temp_before_perm,
        "authenticating with permanent password must not rotate temporary password"
    );

    runtime_b.shutdown();
}

#[tokio::test]
async fn test_3_virtual_display_resize_privacy_curtain_workbench_screenshot_and_abrupt_drop_teardown(
) {
    // Verify Parsec VDD IOCTL buffer layout helper first.
    let (empty_in, empty_out) = build_parsec_vdd_ioctl_buffers(None);
    assert_eq!(empty_in, [0u8; 32]);
    assert_eq!(empty_out, [0u8; 4]);
    let (rm_in, rm_out) = build_parsec_vdd_ioctl_buffers(Some(&3u16.to_be_bytes()));
    assert_eq!(&rm_in[0..2], &[0x00, 0x03]);
    assert_eq!(&rm_in[2..32], &[0u8; 30]);
    assert_eq!(rm_out, [0u8; 4]);

    let dir = TempTestDir::new("t3");
    let mut cfg = make_test_config(&dir);
    cfg.drop_auto_lock_grace = Duration::from_millis(100);
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let mut events_rx = runtime.subscribe_events();
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let auth = client.auth_with_password(&pw).await;
    assert!(matches!(
        auth,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. Ensure 393x852 portrait virtual display.
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(393),
            height: Some(852),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: None,
        })
        .await;

    let mut saw_portrait_frame = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_portrait_frame {
        if let Some((ch, payload)) = client.recv_decrypted(Duration::from_millis(500)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&payload).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if hdr.width == 393 && hdr.height == 852 {
                    saw_portrait_frame = true;
                }
            }
        }
    }
    assert!(
        saw_portrait_frame,
        "must stream 393x852 portrait virtual display frames"
    );
    assert_eq!(runtime.virtual_display_status().displays.len(), 1);

    // 2. Resize virtual display to 852x393 landscape.
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Resize,
            width: Some(852),
            height: Some(393),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: None,
        })
        .await;

    let mut saw_landscape_frame = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_landscape_frame {
        if let Some((ch, payload)) = client.recv_decrypted(Duration::from_millis(500)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&payload).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if hdr.width == 852 && hdr.height == 393 {
                    saw_landscape_frame = true;
                }
            }
        }
    }
    assert!(
        saw_landscape_frame,
        "stream dimensions must update to 852x393 after virtual display resize"
    );

    // 3. Privacy Curtain toggle + simulated local Triple-Esc exit.
    client
        .send_control(&DirectControlMsg::PrivacyCurtain { enabled: true })
        .await;
    let mut saw_privacy_on = false;
    while !saw_privacy_on {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await privacy-state true");
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            if let DirectControlMsg::PrivacyState { enabled: true } =
                decode_json_slice(&body).unwrap()
            {
                saw_privacy_on = true;
            }
        }
    }
    assert!(runtime.virtual_display_status().privacy_curtain);

    // Simulate local Triple-Esc emergency exit on host!
    runtime.trigger_local_privacy_exit();
    let mut saw_privacy_off = false;
    while !saw_privacy_off {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await privacy-state false broadcast");
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            if let DirectControlMsg::PrivacyState { enabled: false } =
                decode_json_slice(&body).unwrap()
            {
                saw_privacy_off = true;
            }
        }
    }
    assert!(!runtime.virtual_display_status().privacy_curtain);

    // Drain runtime events to verify PrivacyCurtainChanged { enabled: false } was emitted.
    let mut saw_curtain_event_off = false;
    while let Ok(ev) = events_rx.try_recv() {
        if matches!(
            ev,
            HostRuntimeEvent::PrivacyCurtainChanged { enabled: false }
        ) {
            saw_curtain_event_off = true;
        }
    }
    assert!(saw_curtain_event_off);

    // Re-enable privacy curtain so we can verify abrupt WS drop tears it down too!
    client
        .send_control(&DirectControlMsg::PrivacyCurtain { enabled: true })
        .await;
    loop {
        let (ch, body) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL
            && matches!(
                decode_json_slice(&body).unwrap(),
                DirectControlMsg::PrivacyState { enabled: true }
            )
        {
            break;
        }
    }

    // 4. Window Workbench list + action.
    client
        .send_control(&DirectControlMsg::WindowList {
            req_id: "wl-1".to_string(),
        })
        .await;
    let first_win_id = loop {
        let (ch, body) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            if let DirectControlMsg::WindowListResult {
                req_id,
                windows: Some(wins),
                error: None,
            } = decode_json_slice(&body).unwrap()
            {
                assert_eq!(req_id, "wl-1");
                assert!(!wins.is_empty());
                let target = wins
                    .iter()
                    .find(|w| !w.minimized)
                    .expect("unminimized window");
                break target.id.clone();
            }
        }
    };

    client
        .send_control(&DirectControlMsg::WindowAction {
            window_id: first_win_id.clone(),
            action: WindowWorkbenchAction::Minimize,
        })
        .await;
    client
        .send_control(&DirectControlMsg::WindowList {
            req_id: "wl-2".to_string(),
        })
        .await;
    loop {
        let (ch, body) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            if let DirectControlMsg::WindowListResult {
                req_id,
                windows: Some(wins),
                ..
            } = decode_json_slice(&body).unwrap()
            {
                if req_id == "wl-2" {
                    let updated = wins.iter().find(|w| w.id == first_win_id).unwrap();
                    assert!(
                        updated.minimized,
                        "WindowAction::Minimize must update state"
                    );
                    break;
                }
            }
        }
    }

    // 5. Lossless PNG capture-shot on 0x05.
    client
        .send_control(&DirectControlMsg::CaptureShot {
            req_id: "shot-1".to_string(),
        })
        .await;
    let mut expected_chunks: Option<u16> = None;
    let mut shot_slices: Vec<(u16, Vec<u8>)> = Vec::new();
    while expected_chunks.is_none()
        || shot_slices.len() < usize::from(expected_chunks.unwrap_or(u16::MAX))
    {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(5))
            .await
            .expect("await capture-shot chunks");
        match ch {
            CHAN_VIDEO => {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            }
            CHAN_CONTROL => {
                if let DirectControlMsg::CaptureShotResult {
                    req_id,
                    width,
                    height,
                    total_chunks,
                    error,
                } = decode_json_slice(&body).unwrap()
                {
                    assert_eq!(req_id, "shot-1");
                    assert_eq!(error, None);
                    assert_eq!(width, Some(852));
                    assert_eq!(height, Some(393));
                    expected_chunks = total_chunks;
                }
            }
            CHAN_SCREENSHOT => {
                let (hdr, slice) = ScreenshotChunkHeader::decode(&body).unwrap();
                assert_eq!(hdr.req_id, "shot-1");
                assert_eq!(hdr.width, 852);
                assert_eq!(hdr.height, 393);
                shot_slices.push((hdr.chunk_idx, slice.to_vec()));
            }
            _ => {}
        }
    }
    shot_slices.sort_by_key(|(idx, _)| *idx);
    let mut png_bytes = Vec::new();
    for (_, part) in shot_slices {
        png_bytes.extend_from_slice(&part);
    }
    assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png_bytes[12..16], b"IHDR");
    assert_eq!(
        u32::from_be_bytes(png_bytes[16..20].try_into().unwrap()),
        852
    );
    assert_eq!(
        u32::from_be_bytes(png_bytes[20..24].try_into().unwrap()),
        393
    );

    // 6. Abrupt WebSocket drop MUST tear down session virtual display and privacy curtain!
    assert_eq!(runtime.virtual_display_status().displays.len(), 1);
    assert!(runtime.virtual_display_status().privacy_curtain);
    drop(client);

    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while (!runtime.list_sessions().is_empty()
        || !runtime.virtual_display_status().displays.is_empty()
        || runtime.virtual_display_status().privacy_curtain)
        && tokio::time::Instant::now() < drop_deadline
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(runtime.list_sessions().is_empty());
    assert!(
        runtime.virtual_display_status().displays.is_empty(),
        "abrupt WS drop must tear down session virtual display"
    );
    assert!(
        !runtime.virtual_display_status().privacy_curtain,
        "abrupt WS drop must release session privacy curtain"
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_4_chunked_file_upload_non_overwriting_rename_download_and_traversal_rejection() {
    let dir = TempTestDir::new("t4");
    let cfg = make_test_config(&dir);
    let download_dir = cfg.download_dir.clone();

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::File).await;
    let auth = client.auth_with_password(&pw).await;
    assert!(matches!(
        auth,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. Upload 150 KiB binary file across 3 chunks (`payload.bin`).
    let upload_1: Vec<u8> = (0..150_000usize)
        .map(|i| ((i.wrapping_mul(37) ^ (i >> 3)) & 0xff) as u8)
        .collect();

    client
        .send_control(&DirectControlMsg::FileOffer {
            id: "up-1".to_string(),
            name: "payload.bin".to_string(),
            size: upload_1.len() as u64,
            target_dir: None,
            offset: None,
        })
        .await;

    let (ch, body) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
    assert_eq!(ch, CHAN_CONTROL);
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(&body).unwrap(),
        DirectControlMsg::FileAccept {
            id: "up-1".to_string(),
            offset: None,
        }
    );

    let mut offset = 0usize;
    while offset < upload_1.len() {
        let end = (offset + FILE_CHUNK_BYTES).min(upload_1.len());
        let chunk = FileChunkHeader {
            id: "up-1".to_string(),
            offset: offset as u64,
        }
        .encode_chunk(&upload_1[offset..end])
        .unwrap();
        client.send_encrypted(CHAN_FILE, &chunk).await;
        offset = end;
    }
    client
        .send_control(&DirectControlMsg::FileEnd {
            id: "up-1".to_string(),
        })
        .await;

    let saved_path_1 = match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FileDone { id, path } => {
            assert_eq!(id, "up-1");
            PathBuf::from(path)
        }
        other => panic!("expected FileDone for up-1, got {other:?}"),
    };
    assert_eq!(
        saved_path_1.file_name().unwrap().to_str().unwrap(),
        "payload.bin"
    );
    assert_eq!(std::fs::read(&saved_path_1).unwrap(), upload_1);

    // 2. Upload second file with identical name `payload.bin` -> must save as `payload (1).bin`.
    let upload_2: Vec<u8> = (0..4096usize).map(|i| (255 - (i & 0xff)) as u8).collect();
    client
        .send_control(&DirectControlMsg::FileOffer {
            id: "up-2".to_string(),
            name: "payload.bin".to_string(),
            size: upload_2.len() as u64,
            target_dir: None,
            offset: None,
        })
        .await;
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(
            &client
                .recv_decrypted(Duration::from_secs(3))
                .await
                .unwrap()
                .1
        )
        .unwrap(),
        DirectControlMsg::FileAccept {
            id: "up-2".to_string(),
            offset: None,
        }
    );
    let chunk2 = FileChunkHeader {
        id: "up-2".to_string(),
        offset: 0,
    }
    .encode_chunk(&upload_2)
    .unwrap();
    client.send_encrypted(CHAN_FILE, &chunk2).await;
    client
        .send_control(&DirectControlMsg::FileEnd {
            id: "up-2".to_string(),
        })
        .await;

    let saved_path_2 = match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FileDone { id, path } => {
            assert_eq!(id, "up-2");
            PathBuf::from(path)
        }
        other => panic!("expected FileDone for up-2, got {other:?}"),
    };
    assert_eq!(
        saved_path_2.file_name().unwrap().to_str().unwrap(),
        "payload (1).bin"
    );
    assert_eq!(std::fs::read(&saved_path_1).unwrap(), upload_1);
    assert_eq!(std::fs::read(&saved_path_2).unwrap(), upload_2);

    // 3. FsList + FileRequest download verification.
    client
        .send_control(&DirectControlMsg::FsList {
            req_id: "ls-1".to_string(),
            path: None,
        })
        .await;
    match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FsListResult {
            req_id,
            result: Some(listing),
            error: None,
        } => {
            assert_eq!(req_id, "ls-1");
            assert!(listing.entries.iter().any(|e| e.name == "payload.bin"));
            assert!(listing.entries.iter().any(|e| e.name == "payload (1).bin"));
        }
        other => panic!("expected FsListResult, got {other:?}"),
    }

    client
        .send_control(&DirectControlMsg::FileRequest {
            id: "dl-1".to_string(),
            path: "payload.bin".to_string(),
            offset: None,
        })
        .await;

    let mut dl_expected_size = None;
    let mut dl_buf = Vec::new();
    loop {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(5))
            .await
            .expect("await download frames");
        match ch {
            CHAN_CONTROL => match decode_json_slice::<DirectControlMsg>(&body).unwrap() {
                DirectControlMsg::FileOffer { id, name, size, .. } => {
                    assert_eq!(id, "dl-1");
                    assert_eq!(name, "payload.bin");
                    dl_expected_size = Some(size as usize);
                }
                DirectControlMsg::FileEnd { id } => {
                    assert_eq!(id, "dl-1");
                    break;
                }
                other => panic!("unexpected control message during download: {other:?}"),
            },
            CHAN_FILE => {
                let (hdr, slice) = FileChunkHeader::decode(&body).unwrap();
                assert_eq!(hdr.id, "dl-1");
                assert_eq!(hdr.offset as usize, dl_buf.len());
                dl_buf.extend_from_slice(slice);
            }
            other => panic!("unexpected channel {other} during File mode download"),
        }
    }
    assert_eq!(dl_expected_size, Some(upload_1.len()));
    assert_eq!(dl_buf, upload_1);

    // 4. Path traversal (`../`) MUST be rejected on both FsList and FileRequest!
    let outside_secret = download_dir.parent().unwrap().join("outside-secret.txt");
    std::fs::write(&outside_secret, b"top-secret").unwrap();

    client
        .send_control(&DirectControlMsg::FsList {
            req_id: "ls-bad".to_string(),
            path: Some("../".to_string()),
        })
        .await;
    match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FsListResult {
            req_id,
            result,
            error,
        } => {
            assert_eq!(req_id, "ls-bad");
            assert!(result.is_none());
            assert!(error.is_some());
        }
        other => panic!("expected FsListResult error on traversal, got {other:?}"),
    }

    client
        .send_control(&DirectControlMsg::FileRequest {
            id: "dl-bad".to_string(),
            path: "../outside-secret.txt".to_string(),
            offset: None,
        })
        .await;
    match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FileReject { id, .. } => assert_eq!(id, "dl-bad"),
        other => panic!("expected FileReject on ../ traversal, got {other:?}"),
    }

    // 5. Partial upload followed by abrupt disconnect must clean up any `.part` temporary file!
    client
        .send_control(&DirectControlMsg::FileOffer {
            id: "up-aborted".to_string(),
            name: "incomplete.dat".to_string(),
            size: 100_000,
            target_dir: None,
            offset: None,
        })
        .await;
    let _ = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
    let partial_chunk = FileChunkHeader {
        id: "up-aborted".to_string(),
        offset: 0,
    }
    .encode_chunk(&[0xabu8; 4096])
    .unwrap();
    client.send_encrypted(CHAN_FILE, &partial_chunk).await;
    drop(client);

    let cleanup_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < cleanup_deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let has_leftover_part = std::fs::read_dir(&download_dir)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".part"));
    assert!(
        !has_leftover_part,
        "abrupt disconnect during upload must delete temporary .part file"
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_5_companion_virtual_display_vs_none_when_fake_vdd_is_false() {
    let dir = TempTestDir::new("t5");
    let mut cfg = make_test_config(&dir);
    cfg.fake_vdd = false; // Real non-simulated mode with SyntheticCaptureBackend (only primary display initially)
    cfg.temp_password_policy = TempPasswordPolicy::Manual;

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. With no Parsec VDD and zero companion displays, driver must be None and unsupported.
    let status_none = runtime.virtual_display_status();
    assert_eq!(status_none.driver, VirtualDisplayDriver::None);
    assert!(!status_none.supported);
    assert_eq!(status_none.max_displays, 0);
    assert!(status_none.displays.is_empty());
    assert!(runtime
        .create_manual_virtual_display(VirtualDisplayPreset::Phone, None, None, None)
        .is_none());

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let auth = client.auth_with_password(&pw).await;
    assert!(matches!(
        auth,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // Ensure when driver is None must NOT inject a synthetic virtual display and must emit Warn Notice!
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(393),
            height: Some(852),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: None,
        })
        .await;

    let mut saw_unavail_notice = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !saw_unavail_notice {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::Notice { level, code, .. } =
                    decode_json_slice(&body).unwrap()
                {
                    if level == NoticeLevel::Warn && code == "virtual_display_unavailable" {
                        saw_unavail_notice = true;
                    }
                }
            }
        }
    }
    assert!(
        saw_unavail_notice,
        "unavailable virtual display must emit Warn Notice"
    );
    assert_eq!(
        runtime.capture_backend().list_displays().len(),
        1,
        "fake_vdd=false must never call upsert_virtual_display to inject a synthetic display"
    );

    // 2. Simulate an external companion/dummy monitor attached on the host.
    runtime
        .capture_backend()
        .upsert_virtual_display(DisplayInfo {
            id: "hdmi-dummy-portrait".to_string(),
            name: "HDMI Dummy Plug".to_string(),
            x: 1280,
            y: 0,
            width: 1080,
            height: 1920,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        });

    let status_comp = runtime.virtual_display_status();
    assert_eq!(status_comp.driver, VirtualDisplayDriver::Companion);
    assert!(status_comp.supported);
    assert_eq!(status_comp.max_displays, 1);
    assert_eq!(status_comp.displays.len(), 1);
    assert_eq!(status_comp.displays[0].id, "hdmi-dummy-portrait");
    assert!(runtime
        .create_manual_virtual_display(VirtualDisplayPreset::Phone, None, None, None)
        .is_none());
    assert!(!runtime.remove_manual_virtual_display("hdmi-dummy-portrait"));

    // Ensure selects the existing companion display without mutating its 1080x1920 resolution.
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(393),
            height: Some(852),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: None,
        })
        .await;

    let mut switched_to_companion = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !switched_to_companion {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if hdr.width == 1080 && hdr.height == 1920 {
                    switched_to_companion = true;
                }
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    active_display_id, ..
                } = decode_json_slice(&body).unwrap()
                {
                    assert_eq!(active_display_id, "hdmi-dummy-portrait");
                }
            }
        }
    }
    assert!(
        switched_to_companion,
        "companion ensure must switch stream to existing 1080x1920 companion display unmodified"
    );

    drop(client);
    let cleanup_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < cleanup_deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Companion hardware display must NOT be removed from capture backend on session disconnect!
    assert_eq!(runtime.virtual_display_status().displays.len(), 1);

    runtime.shutdown();
}

#[tokio::test]
async fn test_6_session_mode_permission_clamping_clipboard_sync_and_target_dir_pre_sandbox() {
    let dir = TempTestDir::new("t6");
    let mut cfg = make_test_config(&dir);
    cfg.temp_password_policy = TempPasswordPolicy::Manual;
    cfg.default_permissions = Permissions {
        control: true,
        clipboard: true,
        files: true,
        audio: true,
        terminal: true,
    };

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // Seed stale host clipboard BEFORE any clipboard-permitted session connects -> must be baselined on 0->1 connect!
    assert!(runtime.write_local_clipboard("stale-pre-session-secret"));

    // 1. SessionMode::View clamps permissions.control == false and rejects WindowList / VirtualDisplay / PrivacyCurtain.
    let mut view_client = EncryptedTestClient::connect_and_hello(port, SessionMode::View).await;
    match view_client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            host_info: Some(info),
            ..
        } => {
            assert!(
                !perms.control,
                "View mode must clamp permissions.control to false"
            );
            assert!(!info.permissions.control);
            assert!(perms.clipboard);
        }
        other => panic!("unexpected View AuthResult: {other:?}"),
    }

    view_client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(393),
            height: Some(852),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: None,
        })
        .await;
    view_client
        .send_control(&DirectControlMsg::PrivacyCurtain { enabled: true })
        .await;
    view_client
        .send_control(&DirectControlMsg::WindowList {
            req_id: "wl-denied".to_string(),
        })
        .await;

    let mut saw_wl_denied = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !saw_wl_denied {
        if let Some((ch, body)) = view_client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                view_client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::WindowListResult {
                    req_id,
                    windows,
                    error,
                } = decode_json_slice(&body).unwrap()
                {
                    if req_id == "wl-denied" {
                        assert!(windows.is_none());
                        assert_eq!(error.as_deref(), Some("permission_denied"));
                        saw_wl_denied = true;
                    }
                } else if let DirectControlMsg::Clipboard { text } =
                    decode_json_slice(&body).unwrap()
                {
                    panic!(
                        "stale pre-session clipboard must not be pushed on connect, got: {text}"
                    );
                }
            }
        }
    }
    assert!(saw_wl_denied);
    assert!(
        runtime.virtual_display_status().displays.is_empty(),
        "View mode must not create virtual displays"
    );
    assert!(
        !runtime.virtual_display_status().privacy_curtain,
        "View mode must not enable privacy curtain"
    );

    // 2. SessionMode::File clamps control=false, audio=false; connect a second session with clipboard=false!
    runtime.update_config(HostConfigPatch {
        default_permissions: Some(Permissions {
            control: true,
            clipboard: false,
            files: true,
            audio: true,
            terminal: true,
        }),
        ..Default::default()
    });
    let mut file_no_clip_client =
        EncryptedTestClient::connect_and_hello(port, SessionMode::File).await;
    match file_no_clip_client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            host_info: Some(info),
            ..
        } => {
            assert!(!perms.control);
            assert!(!perms.audio);
            assert!(!perms.clipboard);
            assert!(!info.permissions.control);
            assert!(!info.permissions.audio);
        }
        other => panic!("unexpected File AuthResult: {other:?}"),
    }

    // 3. Host -> Controller clipboard sync pushes to clipboard-permitted session ONLY (and suppresses controller self-echo).
    assert!(runtime.write_local_clipboard("host-clipboard-push-777"));

    let mut got_host_clip = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !got_host_clip {
        if let Some((ch, body)) = view_client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                view_client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::Clipboard { text } = decode_json_slice(&body).unwrap() {
                    assert_eq!(text, "host-clipboard-push-777");
                    got_host_clip = true;
                }
            }
        }
    }
    assert!(
        got_host_clip,
        "host clipboard change must sync to permitted session"
    );

    // Unpermitted session must NOT receive the host clipboard push!
    if let Some((ch, body)) = file_no_clip_client
        .recv_decrypted(Duration::from_millis(350))
        .await
    {
        if ch == CHAN_CONTROL {
            let msg: DirectControlMsg = decode_json_slice(&body).unwrap();
            assert!(
                !matches!(msg, DirectControlMsg::Clipboard { .. }),
                "session with permissions.clipboard == false must not receive clipboard push"
            );
        }
    }

    // Controller-written clipboard must NOT echo back to the writing controller on next poll cycle!
    view_client
        .send_control(&DirectControlMsg::Clipboard {
            text: "controller-wrote-888".to_string(),
        })
        .await;
    let echo_deadline = tokio::time::Instant::now() + Duration::from_millis(650);
    while tokio::time::Instant::now() < echo_deadline {
        if let Some((ch, body)) = view_client.recv_decrypted(Duration::from_millis(200)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                view_client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::Clipboard { text } = decode_json_slice(&body).unwrap() {
                    panic!("unexpected self-echo of controller clipboard: {text}");
                }
            }
        }
    }

    // 4. Upload `target_dir` outside `download_dir` must be rejected WITHOUT creating external directory on disk!
    let external_parent = dir.path.join("must-not-be-created-outside");
    let external_nested = external_parent.join("sub");
    assert!(!external_parent.exists());

    file_no_clip_client
        .send_control(&DirectControlMsg::FileOffer {
            id: "ext-dir-offer".to_string(),
            name: "escape.txt".to_string(),
            size: 5,
            target_dir: Some(external_nested.to_string_lossy().into_owned()),
            offset: None,
        })
        .await;

    match decode_json_slice::<DirectControlMsg>(
        &file_no_clip_client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await FileReject")
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FileReject { id, .. } => assert_eq!(id, "ext-dir-offer"),
        other => panic!("expected FileReject for external target_dir, got {other:?}"),
    }
    assert!(
        !external_parent.exists(),
        "resolve_upload_target_dir must reject external path BEFORE calling create_dir_all!"
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_7_replaying_duplicate_seq_frame_immediately_closes_websocket() {
    let dir = TempTestDir::new("t7");
    let mut cfg = make_test_config(&dir);
    cfg.temp_password_policy = TempPasswordPolicy::Manual;

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. Replay `seq = 0` encrypted binary frame twice -> WebSocket must close immediately!
    let mut client0 = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let ping_bytes = encode_json_vec(&DirectControlMsg::Ping { ts: 42.0 }).unwrap();
    let raw_seq0 = client0
        .tx
        .seal(CHAN_CONTROL, &ping_bytes)
        .expect("seal seq=0 frame");

    client0
        .ws
        .send(Message::Binary(raw_seq0.clone()))
        .await
        .expect("send first seq=0 frame");
    let (ch, body) = client0
        .recv_decrypted(Duration::from_secs(3))
        .await
        .expect("receive Pong for seq=0");
    assert_eq!(ch, CHAN_CONTROL);
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(&body).unwrap(),
        DirectControlMsg::Pong { ts: 42.0 }
    );

    // Replay the exact same `seq = 0` ciphertext a second time!
    let _ = client0.ws.send(Message::Binary(raw_seq0)).await;
    assert!(
        client0
            .recv_decrypted(Duration::from_secs(2))
            .await
            .is_none(),
        "replaying seq=0 encrypted frame must immediately close the WebSocket"
    );

    // 2. Also verify replay during an authenticated session immediately closes and cleans up session!
    let mut authed = EncryptedTestClient::connect_and_hello(port, SessionMode::File).await;
    let auth_res = authed.auth_with_password(&pw).await;
    assert!(matches!(
        auth_res,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    assert_eq!(runtime.list_sessions().len(), 1);

    let raw_seq1 = authed
        .tx
        .seal(CHAN_CONTROL, &ping_bytes)
        .expect("seal post-auth frame");
    authed
        .ws
        .send(Message::Binary(raw_seq1.clone()))
        .await
        .unwrap();
    let (_, pong_body) = authed
        .recv_decrypted(Duration::from_secs(3))
        .await
        .expect("receive post-auth Pong");
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(&pong_body).unwrap(),
        DirectControlMsg::Pong { ts: 42.0 }
    );

    let _ = authed.ws.send(Message::Binary(raw_seq1)).await;
    assert!(
        authed
            .recv_decrypted(Duration::from_secs(2))
            .await
            .is_none(),
        "replaying encrypted frame in authenticated session must immediately close WebSocket"
    );
    let close_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < close_deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime.list_sessions().is_empty());

    runtime.shutdown();
}

#[tokio::test]
async fn test_8_chan_input_mouse_and_key_injection_uses_cached_display_snapshot() {
    let dir = TempTestDir::new("t8");
    let cfg = make_test_config(&dir);

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let auth = client.auth_with_password(&pw).await;
    assert!(matches!(
        auth,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. Inject mouse + key events against primary display cached bounds (1280x720 -> center ~640,360)
    client
        .send_input(&InputEvent::MouseMove { x: 0.5, y: 0.5 })
        .await;
    client.send_input(&InputEvent::MouseDown { b: 0 }).await;
    client.send_input(&InputEvent::MouseUp { b: 0 }).await;
    client
        .send_input(&InputEvent::KeyDown {
            code: "KeyA".to_string(),
        })
        .await;
    client
        .send_input(&InputEvent::KeyUp {
            code: "KeyA".to_string(),
        })
        .await;

    // 2. Create a session virtual display (updates cached_displays snapshot immediately)
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(800),
            height: Some(600),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: None,
        })
        .await;

    let (vd_x, vd_y, vd_w, vd_h) = loop {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await DisplayChanged");
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            if let DirectControlMsg::DisplayChanged {
                displays,
                active_display_id,
            } = decode_json_slice(&body).unwrap()
            {
                let active = displays.iter().find(|d| d.id == active_display_id).unwrap();
                break (active.x, active.y, active.width, active.height);
            }
        }
    };
    assert_eq!((vd_w, vd_h), (800, 600));

    // 3. Inject mouse move + key events against the updated virtual display cached bounds
    client
        .send_input(&InputEvent::MouseMove { x: 0.5, y: 0.5 })
        .await;
    client
        .send_input(&InputEvent::KeyDown {
            code: "Enter".to_string(),
        })
        .await;
    client
        .send_input(&InputEvent::KeyUp {
            code: "Enter".to_string(),
        })
        .await;

    // Barrier ping/pong to guarantee all CHAN_INPUT frames have been processed
    client
        .send_control(&DirectControlMsg::Ping { ts: 999.0 })
        .await;
    loop {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await barrier Pong");
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            if let DirectControlMsg::Pong { ts } = decode_json_slice(&body).unwrap() {
                if (ts - 999.0).abs() < f64::EPSILON {
                    break;
                }
            }
        }
    }

    let ops = runtime.recorded_input_ops();
    // Primary 1280x720 center ~ (639..=640, 359..=360)
    assert!(
        ops.iter().any(|op| matches!(
            op,
            RecordedInputOp::MoveAbs { x, y, .. }
                if (*x - 640).abs() <= 2 && (*y - 360).abs() <= 2
        )),
        "expected primary display center mouse move in recorded ops: {ops:?}"
    );
    // Virtual display 800x600 at (vd_x, vd_y): physical pixels on Windows/Linux, logical points (scale=2.0) on macOS
    let vd_scale = if cfg!(target_os = "macos") { 2 } else { 1 };
    let exp_vx = vd_x + (400 / vd_scale);
    let exp_vy = vd_y + (300 / vd_scale);
    assert!(
        ops.iter().any(|op| matches!(
            op,
            RecordedInputOp::MoveAbs { x, y, .. }
                if (*x - exp_vx).abs() <= 2 && (*y - exp_vy).abs() <= 2
        )),
        "expected virtual display center mouse move ({exp_vx}, {exp_vy}) in recorded ops: {ops:?}"
    );
    assert!(ops.contains(&RecordedInputOp::Key {
        code: "KeyA".to_string(),
        down: true,
    }));
    assert!(ops.contains(&RecordedInputOp::Key {
        code: "KeyA".to_string(),
        down: false,
    }));
    assert!(ops.contains(&RecordedInputOp::Key {
        code: "Enter".to_string(),
        down: true,
    }));
    assert!(ops.contains(&RecordedInputOp::Key {
        code: "Enter".to_string(),
        down: false,
    }));

    runtime.shutdown();
}

#[tokio::test]
async fn test_9_macos_snug_companion_auto_attaches_hotplug_display_and_writes_observation_json() {
    use iwr_host::snug_bridge::{ClientViewport, SnugObservationSnapshot};

    let dir = TempTestDir::new("t9-snug");
    let snug_state_path = dir.path.join("snug-observation.json");
    let mut cfg = make_test_config(&dir);
    cfg.fake_vdd = false;
    cfg.temp_password_policy = TempPasswordPolicy::Manual;
    cfg.snug_state_path = Some(snug_state_path.clone());
    cfg.fake_snug_companion = true;

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    match client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            let caps = info.capabilities.expect("host capabilities");
            assert!(
                caps.snug_companion,
                "fake_snug_companion must report capabilities.snug_companion == true"
            );
        }
        other => panic!("expected AuthResult ok=true with snug_companion, got {other:?}"),
    }

    // 1. Report iPhone viewport and barrier-sync via Ping/Pong.
    client
        .send_control(&DirectControlMsg::ClientViewport {
            width: 393,
            height: 852,
            scale_factor: 3.0,
        })
        .await;
    client
        .send_control(&DirectControlMsg::Ping { ts: 4242.0 })
        .await;
    loop {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await Pong barrier");
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            if let DirectControlMsg::Pong { ts } = decode_json_slice(&body).unwrap() {
                if (ts - 4242.0).abs() < f64::EPSILON {
                    break;
                }
            }
        }
    }

    let snap1_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut snap1: Option<SnugObservationSnapshot> = None;
    while tokio::time::Instant::now() < snap1_deadline {
        if let Ok(raw) = std::fs::read_to_string(&snug_state_path) {
            if let Ok(parsed) = serde_json::from_str::<SnugObservationSnapshot>(&raw) {
                if parsed
                    .controllers
                    .first()
                    .and_then(|c| c.viewport.as_ref())
                    .is_some()
                {
                    snap1 = Some(parsed);
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let snap1 = snap1.expect("snug-observation.json must record viewport after ClientViewport");
    assert_eq!(snap1.schema_version, 1);
    assert!(snap1.present);
    assert_eq!(snap1.host_pid, std::process::id());
    assert_eq!(snap1.executable_name, "iwRemote");
    assert_eq!(snap1.active_display_id.as_deref(), Some("synthetic-0"));
    assert_eq!(snap1.streamed_display, None);
    assert_eq!(snap1.controllers.len(), 1);
    assert_eq!(snap1.controllers[0].platform, Platform::Ios);
    assert_eq!(snap1.controllers[0].mode, SessionMode::Control);
    assert_eq!(
        snap1.controllers[0].viewport,
        Some(ClientViewport {
            width: 393,
            height: 852,
            scale_factor: 3.0,
        })
    );

    // 2. Simulate Snug.app hot-plugging its CGVirtualDisplay ("cg-42" named "Snug").
    runtime
        .capture_backend()
        .upsert_virtual_display(DisplayInfo {
            id: "cg-42".to_string(),
            name: "Snug".to_string(),
            x: 1280,
            y: 0,
            width: 786,
            height: 1704,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        });

    let mut saw_snug_display_changed = false;
    let mut saw_snug_video_frame = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline
        && !(saw_snug_display_changed && saw_snug_video_frame)
    {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(500)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if hdr.width == 786 && hdr.height == 1704 {
                    saw_snug_video_frame = true;
                }
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    displays,
                    active_display_id,
                } = decode_json_slice(&body).unwrap()
                {
                    if active_display_id == "cg-42"
                        && displays.iter().any(|d| d.id == "cg-42" && d.name == "Snug")
                    {
                        saw_snug_display_changed = true;
                    }
                }
            }
        }
    }
    assert!(
        saw_snug_display_changed,
        "hot-plugged Snug display must emit DisplayChanged with active_display_id == cg-42"
    );
    assert!(
        saw_snug_video_frame,
        "video loop must automatically stream frames from hot-plugged 786x1704 Snug display"
    );

    let snap2: SnugObservationSnapshot = serde_json::from_str(
        &std::fs::read_to_string(&snug_state_path)
            .expect("read snug-observation.json after hotplug"),
    )
    .expect("parse snug-observation.json after hotplug");
    assert!(snap2.present);
    assert_eq!(snap2.active_display_id.as_deref(), Some("cg-42"));
    assert_eq!(snap2.streamed_display, Some(42));
    assert_eq!(snap2.controllers[0].viewport, snap1.controllers[0].viewport);

    // 3. Explicit user SelectDisplay pins choice and prevents auto-attach from hijacking back.
    client
        .send_control(&DirectControlMsg::SelectDisplay {
            display_id: "synthetic-0".to_string(),
        })
        .await;
    let mut switched_back = false;
    let sel_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < sel_deadline && !switched_back {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    displays,
                    active_display_id,
                } = decode_json_slice(&body).unwrap()
                {
                    if active_display_id == "synthetic-0" {
                        assert!(
                            displays.iter().any(|d| d.id == "cg-42"),
                            "SelectDisplay from Snug to physical must keep cg-42 online in displays"
                        );
                        switched_back = true;
                    }
                }
            }
        }
    }
    assert!(
        switched_back,
        "manual SelectDisplay must switch back to synthetic-0"
    );

    // Wait past one 500ms display poll cycle to ensure user selection is respected.
    let hold_deadline = tokio::time::Instant::now() + Duration::from_millis(750);
    while tokio::time::Instant::now() < hold_deadline {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(200)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    active_display_id, ..
                } = decode_json_slice(&body).unwrap()
                {
                    assert_ne!(
                        active_display_id, "cg-42",
                        "manual SelectDisplay must prevent auto-switching back to Snug display"
                    );
                }
            }
        }
    }

    let snap3: SnugObservationSnapshot = serde_json::from_str(
        &std::fs::read_to_string(&snug_state_path)
            .expect("read snug-observation.json after manual select"),
    )
    .expect("parse snug-observation.json after manual select");
    assert_eq!(snap3.active_display_id.as_deref(), Some("synthetic-0"));
    assert_eq!(snap3.streamed_display, None);

    // 3b. Switching back to cg-42 via SelectDisplay succeeds immediately with Snug still online.
    client
        .send_control(&DirectControlMsg::SelectDisplay {
            display_id: "cg-42".to_string(),
        })
        .await;
    let mut switched_back_snug = false;
    let back_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < back_deadline && !switched_back_snug {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    displays,
                    active_display_id,
                } = decode_json_slice(&body).unwrap()
                {
                    if active_display_id == "cg-42"
                        && displays.iter().any(|d| d.id == "cg-42")
                    {
                        switched_back_snug = true;
                    }
                }
            }
        }
    }
    assert!(
        switched_back_snug,
        "SelectDisplay back to still-online Snug cg-42 must succeed immediately"
    );
    let snap4: SnugObservationSnapshot = serde_json::from_str(
        &std::fs::read_to_string(&snug_state_path)
            .expect("read snug-observation.json after switch back to cg-42"),
    )
    .expect("parse snug-observation.json after switch back to cg-42");
    assert_eq!(snap4.active_display_id.as_deref(), Some("cg-42"));
    assert_eq!(snap4.streamed_display, Some(42));

    // 4. Disconnect controller and verify observation JSON flips to present=false, controllers=[].
    client
        .send_control(&DirectControlMsg::Hangup {
            reason: Some("done".to_string()),
        })
        .await;
    let _ = client.ws.close(None).await;
    let disc_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut snap_disc: Option<SnugObservationSnapshot> = None;
    while tokio::time::Instant::now() < disc_deadline {
        if runtime.list_sessions().is_empty() {
            if let Ok(raw) = std::fs::read_to_string(&snug_state_path) {
                if let Ok(parsed) = serde_json::from_str::<SnugObservationSnapshot>(&raw) {
                    if !parsed.present && parsed.controllers.is_empty() {
                        snap_disc = Some(parsed);
                        break;
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime.list_sessions().is_empty());
    let snap_disc =
        snap_disc.expect("snug-observation.json must flip to present=false after disconnect");
    assert!(!snap_disc.present);
    assert!(snap_disc.controllers.is_empty());
    assert_eq!(snap_disc.streamed_display, None);
    assert_eq!(snap_disc.active_display_id, None);

    runtime.shutdown();

    let snap_shut: SnugObservationSnapshot = serde_json::from_str(
        &std::fs::read_to_string(&snug_state_path)
            .expect("read snug-observation.json after shutdown"),
    )
    .expect("parse snug-observation.json after shutdown");
    assert!(!snap_shut.present);
    assert!(snap_shut.controllers.is_empty());
}

#[tokio::test]
async fn test_8_full_filesystem_drives_mkdir_file_ack_flow_control_and_clipboard_pull() {
    let dir = TempTestDir::new("t8-full-fs");
    let mut cfg = make_test_config(&dir);
    cfg.sandbox_files = false;
    cfg.temp_password_policy = TempPasswordPolicy::Manual;
    cfg.default_permissions = Permissions {
        control: true,
        clipboard: true,
        files: true,
        audio: false,
        terminal: true,
    };

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // Seed host clipboard text prior to connecting (ClipboardPull must return it on demand!).
    assert!(runtime.write_local_clipboard("on-demand-host-clipboard-42"));

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::File).await;
    let auth = client.auth_with_password(&pw).await;
    assert!(matches!(
        auth,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. fs-list(None) in unsandboxed mode opens download_dir and exposes its parent directory.
    client
        .send_control(&DirectControlMsg::FsList {
            req_id: "ls-init".to_string(),
            path: None,
        })
        .await;
    let init_listing = match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FsListResult {
            req_id,
            result: Some(listing),
            error: None,
        } => {
            assert_eq!(req_id, "ls-init");
            listing
        }
        other => panic!("expected FsListResult for ls-init, got {other:?}"),
    };
    assert!(
        init_listing.parent.is_some(),
        "sandbox_files=false fs_list(None) must expose parent directory"
    );

    // 2. fs-list(Some("")) enumerates Windows drives (or Unix "/").
    client
        .send_control(&DirectControlMsg::FsList {
            req_id: "ls-drives".to_string(),
            path: Some(String::new()),
        })
        .await;
    let drives_listing = match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FsListResult {
            req_id,
            result: Some(listing),
            error: None,
        } => {
            assert_eq!(req_id, "ls-drives");
            listing
        }
        other => panic!("expected FsListResult for ls-drives, got {other:?}"),
    };
    assert_eq!(drives_listing.parent, None);
    #[cfg(target_os = "windows")]
    {
        assert_eq!(drives_listing.path, "");
        assert_eq!(drives_listing.sep, "\\");
        assert!(
            !drives_listing.entries.is_empty(),
            "Windows drive listing must return active logical drives"
        );
        assert!(drives_listing
            .entries
            .iter()
            .all(|e| e.dir && e.name.ends_with(":\\")));
    }

    // 3. fs-mkdir creates a subdirectory outside download_dir (in dir.path) and returns its path.
    let parent_dir_str = dir.path.to_string_lossy().into_owned();
    client
        .send_control(&DirectControlMsg::FsMkdir {
            req_id: "mk-1".to_string(),
            parent: Some(parent_dir_str),
            name: "created-sub".to_string(),
        })
        .await;
    let created_dir_path = match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FsMkdirResult {
            req_id,
            path: Some(p),
            error: None,
        } => {
            assert_eq!(req_id, "mk-1");
            p
        }
        other => panic!("expected FsMkdirResult success, got {other:?}"),
    };
    assert!(PathBuf::from(&created_dir_path).is_dir());

    // 4. Upload a 1.25 MiB binary payload directly into the newly created directory via `target_dir`.
    let big_len = (FILE_DOWNLOAD_WINDOW_BYTES as usize) + (256 * 1024); // 1.25 MiB = 1_310_720 bytes
    let big_payload: Vec<u8> = (0..big_len)
        .map(|i| ((i.wrapping_mul(131) ^ (i >> 5)) & 0xff) as u8)
        .collect();

    client
        .send_control(&DirectControlMsg::FileOffer {
            id: "up-big".to_string(),
            name: "big-blob.bin".to_string(),
            size: big_payload.len() as u64,
            target_dir: Some(created_dir_path.clone()),
            offset: None,
        })
        .await;
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(
            &client
                .recv_decrypted(Duration::from_secs(3))
                .await
                .unwrap()
                .1
        )
        .unwrap(),
        DirectControlMsg::FileAccept {
            id: "up-big".to_string(),
            offset: None,
        }
    );

    let mut up_off = 0usize;
    while up_off < big_payload.len() {
        let end = (up_off + FILE_CHUNK_BYTES).min(big_payload.len());
        let frame = FileChunkHeader {
            id: "up-big".to_string(),
            offset: up_off as u64,
        }
        .encode_chunk(&big_payload[up_off..end])
        .unwrap();
        client.send_encrypted(CHAN_FILE, &frame).await;
        up_off = end;
    }
    client
        .send_control(&DirectControlMsg::FileEnd {
            id: "up-big".to_string(),
        })
        .await;

    let uploaded_path = match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(5))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FileDone { id, path } => {
            assert_eq!(id, "up-big");
            path
        }
        other => panic!("expected FileDone for up-big, got {other:?}"),
    };
    assert!(
        PathBuf::from(&uploaded_path).starts_with(PathBuf::from(&created_dir_path)),
        "uploaded file {uploaded_path} must reside inside {created_dir_path}"
    );
    assert_eq!(std::fs::read(&uploaded_path).unwrap(), big_payload);

    // 5. FileRequest download of 1.25 MiB stalls at ~1 MiB (FILE_DOWNLOAD_WINDOW_BYTES) until FileAck!
    client
        .send_control(&DirectControlMsg::FileRequest {
            id: "dl-big".to_string(),
            path: uploaded_path.clone(),
            offset: None,
        })
        .await;

    let mut dl_expected_size: Option<u64> = None;
    let mut dl_buf = Vec::with_capacity(big_len);

    // Drain chunks until the 1 MiB download flow-control window stalls further chunks.
    loop {
        match client.recv_decrypted(Duration::from_millis(300)).await {
            Some((CHAN_CONTROL, body)) => {
                match decode_json_slice::<DirectControlMsg>(&body).unwrap() {
                    DirectControlMsg::FileOffer { id, name, size, .. } => {
                        assert_eq!(id, "dl-big");
                        assert_eq!(name, "big-blob.bin");
                        dl_expected_size = Some(size);
                    }
                    DirectControlMsg::FileEnd { .. } => {
                        panic!("download must stall at 1 MiB window before sending FileEnd without FileAck");
                    }
                    other => panic!("unexpected control message before FileAck: {other:?}"),
                }
            }
            Some((CHAN_FILE, body)) => {
                let (hdr, slice) = FileChunkHeader::decode(&body).unwrap();
                assert_eq!(hdr.id, "dl-big");
                assert_eq!(hdr.offset as usize, dl_buf.len());
                dl_buf.extend_from_slice(slice);
            }
            Some((other, _)) => panic!("unexpected channel {other}"),
            None => break,
        }
    }
    assert_eq!(dl_expected_size, Some(big_payload.len() as u64));
    assert_eq!(
        dl_buf.len() as u64,
        FILE_DOWNLOAD_WINDOW_BYTES,
        "download must stall cleanly at FILE_DOWNLOAD_WINDOW_BYTES (1 MiB)"
    );

    // Verify prioritized control channel stays responsive (Ping/Pong works while download is stalled!).
    client
        .send_control(&DirectControlMsg::Ping { ts: 777.0 })
        .await;
    let (ping_ch, ping_body) = client
        .recv_decrypted(Duration::from_secs(2))
        .await
        .expect("Pong while download stalled");
    assert_eq!(ping_ch, CHAN_CONTROL);
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(&ping_body).unwrap(),
        DirectControlMsg::Pong { ts: 777.0 }
    );

    // Send FileAck for the received 1 MiB -> remaining 256 KiB + FileEnd must arrive byte-identical!
    client
        .send_control(&DirectControlMsg::FileAck {
            id: "dl-big".to_string(),
            bytes: dl_buf.len() as u64,
        })
        .await;

    loop {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(5))
            .await
            .expect("receive remaining download chunks and FileEnd");
        match ch {
            CHAN_FILE => {
                let (hdr, slice) = FileChunkHeader::decode(&body).unwrap();
                assert_eq!(hdr.id, "dl-big");
                assert_eq!(hdr.offset as usize, dl_buf.len());
                dl_buf.extend_from_slice(slice);
            }
            CHAN_CONTROL => match decode_json_slice::<DirectControlMsg>(&body).unwrap() {
                DirectControlMsg::FileEnd { id } => {
                    assert_eq!(id, "dl-big");
                    break;
                }
                other => panic!("unexpected control message after FileAck: {other:?}"),
            },
            other => panic!("unexpected channel {other}"),
        }
    }
    assert_eq!(dl_buf.len(), big_payload.len());
    assert_eq!(dl_buf, big_payload);

    // 6. ClipboardPull returns current host clipboard when permitted...
    client
        .send_control(&DirectControlMsg::ClipboardPull {
            req_id: "cp-ok".to_string(),
        })
        .await;
    match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::ClipboardPullResult {
            req_id,
            text,
            error,
        } => {
            assert_eq!(req_id, "cp-ok");
            assert_eq!(text.as_deref(), Some("on-demand-host-clipboard-42"));
            assert_eq!(error, None);
        }
        other => panic!("expected ClipboardPullResult success, got {other:?}"),
    }

    // ...and returns "permission_denied" when clipboard_sync or clipboard permission is disabled!
    runtime.update_config(HostConfigPatch {
        clipboard_sync: Some(false),
        ..Default::default()
    });
    client
        .send_control(&DirectControlMsg::ClipboardPull {
            req_id: "cp-denied-sync".to_string(),
        })
        .await;
    match decode_json_slice::<DirectControlMsg>(
        &client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::ClipboardPullResult {
            req_id,
            text,
            error,
        } => {
            assert_eq!(req_id, "cp-denied-sync");
            assert_eq!(text, None);
            assert_eq!(error.as_deref(), Some("permission_denied"));
        }
        other => panic!("expected ClipboardPullResult permission_denied, got {other:?}"),
    }

    // Re-enable clipboard_sync, connect a second session with permissions.clipboard == false -> denied too!
    runtime.update_config(HostConfigPatch {
        clipboard_sync: Some(true),
        default_permissions: Some(Permissions {
            control: true,
            clipboard: false,
            files: false,
            audio: false,
            terminal: true,
        }),
        ..Default::default()
    });
    let mut denied_client = EncryptedTestClient::connect_and_hello(port, SessionMode::File).await;
    let auth2 = denied_client.auth_with_password(&pw).await;
    assert!(matches!(
        auth2,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    denied_client
        .send_control(&DirectControlMsg::ClipboardPull {
            req_id: "cp-denied-perm".to_string(),
        })
        .await;
    match decode_json_slice::<DirectControlMsg>(
        &denied_client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::ClipboardPullResult {
            req_id,
            text,
            error,
        } => {
            assert_eq!(req_id, "cp-denied-perm");
            assert_eq!(text, None);
            assert_eq!(error.as_deref(), Some("permission_denied"));
        }
        other => panic!("expected ClipboardPullResult permission_denied, got {other:?}"),
    }

    // Also confirm fs-mkdir returns permission_denied when permissions.files == false.
    denied_client
        .send_control(&DirectControlMsg::FsMkdir {
            req_id: "mk-denied".to_string(),
            parent: None,
            name: "nope".to_string(),
        })
        .await;
    match decode_json_slice::<DirectControlMsg>(
        &denied_client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .unwrap()
            .1,
    )
    .unwrap()
    {
        DirectControlMsg::FsMkdirResult {
            req_id,
            path,
            error,
        } => {
            assert_eq!(req_id, "mk-denied");
            assert_eq!(path, None);
            assert_eq!(error.as_deref(), Some("permission_denied"));
        }
        other => panic!("expected FsMkdirResult permission_denied, got {other:?}"),
    }

    runtime.shutdown();
}

#[tokio::test]
async fn test_9_privacy_curtain_policy_only_activates_on_control_session_and_restores_on_disconnect(
) {
    let dir = TempTestDir::new("t9-privacy-policy");
    let mut cfg = make_test_config(&dir);
    cfg.drop_auto_lock_grace = Duration::from_millis(100);
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. Enabling manual privacy policy while idle keeps physical curtain inactive.
    assert!(runtime.set_manual_privacy_curtain(true));
    let idle_status = runtime.virtual_display_status();
    assert!(idle_status.privacy_curtain_enabled);
    assert!(!idle_status.privacy_curtain);

    // 2. View and Terminal sessions MUST NOT activate the curtain.
    let mut view_client = EncryptedTestClient::connect_and_hello(port, SessionMode::View).await;
    let view_auth = view_client.auth_with_password(&pw).await;
    match view_auth {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(info.privacy_curtain, Some(false));
        }
        other => panic!("unexpected View AuthResult: {other:?}"),
    }
    assert!(!runtime.virtual_display_status().privacy_curtain);

    let mut term_client = EncryptedTestClient::connect_and_hello(port, SessionMode::Terminal).await;
    let term_auth = term_client.auth_with_password(&pw).await;
    match term_auth {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(info.privacy_curtain, Some(false));
        }
        other => panic!("unexpected Terminal AuthResult: {other:?}"),
    }
    assert!(!runtime.virtual_display_status().privacy_curtain);

    // 3. Control session automatically activates the curtain and receives privacy_curtain: Some(true).
    let mut ctl_client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let ctl_auth = ctl_client.auth_with_password(&pw).await;
    match ctl_auth {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(info.privacy_curtain, Some(true));
        }
        other => panic!("unexpected Control AuthResult: {other:?}"),
    }
    let active_status = runtime.virtual_display_status();
    assert!(active_status.privacy_curtain_enabled);
    assert!(active_status.privacy_curtain);

    // 4. Disconnecting the Control session restores privacy_curtain == false while keeping policy armed.
    drop(ctl_client);
    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while runtime.virtual_display_status().privacy_curtain
        && tokio::time::Instant::now() < drop_deadline
    {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let after_status = runtime.virtual_display_status();
    assert!(!after_status.privacy_curtain);
    assert!(after_status.privacy_curtain_enabled);

    drop(view_client);
    drop(term_client);
    runtime.shutdown();
}

#[tokio::test]
async fn test_10_terminal_session_pty_io_disconnect_reap_and_permission_gate() {
    let dir = TempTestDir::new("t10-terminal-pty");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Terminal).await;
    let auth = client.auth_with_password(&pw).await;
    assert!(matches!(
        auth,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    client
        .send_control(&DirectControlMsg::TermOpen {
            id: "t-1".to_string(),
            cols: 80,
            rows: 24,
            cwd: None,
        })
        .await;

    let mut ready_ok = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !ready_ok {
        if let Some((CHAN_CONTROL, body)) = client.recv_decrypted(Duration::from_millis(400)).await
        {
            if let Ok(DirectControlMsg::TermReady { id, ok, .. }) = decode_json_slice(&body) {
                assert_eq!(id, "t-1");
                assert!(ok);
                ready_ok = true;
            }
        }
    }
    assert!(ready_ok, "expected TermReady ok=true");

    #[cfg(unix)]
    {
        let frame = TerminalDataHeader {
            id: "t-1".to_string(),
        }
        .encode_frame(b"echo SHPID=$$:END\n")
        .expect("encode terminal stdin frame");
        let ct = client
            .tx
            .seal(CHAN_TERMINAL, &frame)
            .expect("seal terminal stdin");
        client
            .ws
            .send(Message::Binary(ct))
            .await
            .expect("send terminal stdin");
        let mut pid_buf = String::new();
        let pid_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut parsed_pid: Option<i32> = None;
        while tokio::time::Instant::now() < pid_deadline && parsed_pid.is_none() {
            if let Some((CHAN_TERMINAL, payload)) =
                client.recv_decrypted(Duration::from_millis(400)).await
            {
                let (_, raw_bytes) = TerminalDataHeader::decode(&payload).unwrap();
                pid_buf.push_str(&String::from_utf8_lossy(raw_bytes));
                for seg in pid_buf.split("SHPID=").skip(1) {
                    if let Some((digits, _)) = seg.split_once(":END") {
                        if let Ok(p) = digits.trim().parse::<i32>() {
                            parsed_pid = Some(p);
                            break;
                        }
                    }
                }
            }
        }
        let spawned_shell_pid = parsed_pid.expect("parse shell PID from PTY output");

        drop(client);

        let disc_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < disc_deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(runtime.list_sessions().is_empty());

        extern "C" {
            fn kill(pid: core::ffi::c_int, sig: core::ffi::c_int) -> core::ffi::c_int;
        }
        let reap_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut alive = true;
        while tokio::time::Instant::now() < reap_deadline {
            // SAFETY: `kill(pid, 0)` probes process existence without delivering a signal.
            if unsafe { kill(spawned_shell_pid, 0) } != 0 {
                alive = false;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            !alive,
            "abrupt WebSocket disconnect must terminate and reap PTY shell process {spawned_shell_pid}"
        );
    }

    #[cfg(not(unix))]
    {
        drop(client);
    }

    runtime.update_config(HostConfigPatch {
        default_permissions: Some(Permissions {
            control: true,
            clipboard: true,
            files: true,
            audio: false,
            terminal: false,
        }),
        ..Default::default()
    });
    let pw2 = runtime.get_passwords().temp;
    let mut disabled_client =
        EncryptedTestClient::connect_and_hello(port, SessionMode::Terminal).await;
    assert!(matches!(
        disabled_client.auth_with_password(&pw2).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    disabled_client
        .send_control(&DirectControlMsg::TermOpen {
            id: "denied-disabled".to_string(),
            cols: 80,
            rows: 24,
            cwd: None,
        })
        .await;
    let (ch, body) = disabled_client
        .recv_decrypted(Duration::from_secs(3))
        .await
        .expect("await denied TermReady when terminal permission is false");
    assert_eq!(ch, CHAN_CONTROL);
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(&body).unwrap(),
        DirectControlMsg::TermReady {
            id: "denied-disabled".to_string(),
            ok: false,
            shell: None,
            error: Some("terminal permission denied".to_string()),
        }
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_11_session_resume_within_window_succeeds_without_password_and_rotates_token() {
    let dir = TempTestDir::new("t11-resume-ok");
    let mut cfg = make_test_config(&dir);
    cfg.accept_password = true;
    cfg.accept_approve = false;
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut c1 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-1")
            .await;
    let token_1 = match c1.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            resume_token: Some(tok),
            ..
        } => tok,
        other => panic!("expected AuthResult with resume_token, got {other:?}"),
    };
    assert_eq!(token_1.len(), 64);
    assert!(token_1
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

    // Drop c1 abruptly (without Hangup) and wait for session cleanup.
    drop(c1);
    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < drop_deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime.list_sessions().is_empty());

    // Resume on a new connection without password or approval.
    let mut c2 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-1")
            .await;
    let token_2 = match c2.auth_with_resume(&token_1).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            host_info: Some(info),
            resume_token: Some(tok),
            ..
        } => {
            assert!(perms.control);
            assert!(!info.displays.is_empty());
            tok
        }
        other => panic!("expected resume AuthResult ok=true, got {other:?}"),
    };
    assert_eq!(token_2.len(), 64);
    assert_ne!(token_2, token_1);
    assert_eq!(runtime.list_sessions().len(), 1);

    // Resuming while the previous session c2 is STILL alive supersedes c2 and issues token_3.
    let mut c3 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-1")
            .await;
    let token_3 = match c3.auth_with_resume(&token_2).await {
        DirectControlMsg::AuthResult {
            ok: true,
            resume_token: Some(tok),
            ..
        } => tok,
        other => panic!("expected live-session resume AuthResult ok=true, got {other:?}"),
    };
    assert_ne!(token_3, token_2);

    let supersede_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while runtime.list_sessions().len() > 1 && tokio::time::Instant::now() < supersede_deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(runtime.list_sessions().len(), 1);

    // Verify c3 is fully functional.
    c3.send_control(&DirectControlMsg::Ping { ts: 314.0 }).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut got_pong = false;
    while tokio::time::Instant::now() < deadline {
        if let Some((ch, body)) = c3.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_CONTROL {
                if let Ok(DirectControlMsg::Pong { ts }) = decode_json_slice(&body) {
                    if (ts - 314.0).abs() < f64::EPSILON {
                        got_pong = true;
                        break;
                    }
                }
            }
        }
    }
    assert!(got_pong, "resumed session must handle Ping/Pong");

    runtime.shutdown();
}

#[tokio::test]
async fn test_12_session_resume_rejects_reuse_wrong_client_wrong_mode_and_expired_without_lockout()
{
    let dir = TempTestDir::new("t12-resume-reject");
    let mut cfg = make_test_config(&dir);
    cfg.resume_window = Duration::from_millis(1500);
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut c1 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-a")
            .await;
    let t1 = match c1.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            resume_token: Some(tok),
            ..
        } => tok,
        other => panic!("expected initial auth ok, got {other:?}"),
    };
    drop(c1);
    let wait_drop = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < wait_drop {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Wrong client id -> Rejected with retry=true.
    let mut wrong_id =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-b")
            .await;
    let res_wrong_id = wrong_id.auth_with_resume(&t1).await;
    assert!(matches!(
        res_wrong_id,
        DirectControlMsg::AuthResult {
            ok: false,
            reason: Some(AuthFailReason::Rejected),
            retry: Some(true),
            resume_token: None,
            ..
        }
    ));
    drop(wrong_id);

    // Wrong mode -> Rejected with retry=true.
    let mut wrong_mode =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::View, "cid-a")
            .await;
    let res_wrong_mode = wrong_mode.auth_with_resume(&t1).await;
    assert!(matches!(
        res_wrong_mode,
        DirectControlMsg::AuthResult {
            ok: false,
            reason: Some(AuthFailReason::Rejected),
            retry: Some(true),
            resume_token: None,
            ..
        }
    ));
    drop(wrong_mode);

    // 6 bogus resume attempts must NOT trigger IP lockout, and auth phase stays open for retry!
    let mut c2 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-a")
            .await;
    for _ in 0..6 {
        let bad_res = c2.auth_with_resume(&"0".repeat(64)).await;
        assert!(matches!(
            bad_res,
            DirectControlMsg::AuthResult {
                ok: false,
                reason: Some(AuthFailReason::Rejected),
                retry: Some(true),
                ..
            }
        ));
    }

    // Valid token t1 still works on the same connection after failed resume attempts!
    let t2 = match c2.auth_with_resume(&t1).await {
        DirectControlMsg::AuthResult {
            ok: true,
            resume_token: Some(tok),
            ..
        } => tok,
        other => {
            panic!("expected valid resume on same connection after failed resumes, got {other:?}")
        }
    };

    // Reusing single-use t1 fails with retry=true, and connection can still fall back to password.
    let mut reuse_client =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-a")
            .await;
    let reuse_res = reuse_client.auth_with_resume(&t1).await;
    assert!(matches!(
        reuse_res,
        DirectControlMsg::AuthResult {
            ok: false,
            reason: Some(AuthFailReason::Rejected),
            retry: Some(true),
            ..
        }
    ));
    let pw_fallback = reuse_client.auth_with_password(&pw).await;
    assert!(matches!(
        pw_fallback,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    drop(reuse_client);

    // Drop c2 and wait past the 1500ms resume window -> t2 must be expired & rejected.
    drop(c2);
    let wait_all_drop = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < wait_all_drop {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    tokio::time::sleep(Duration::from_millis(1650)).await;

    let mut expired_client =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-a")
            .await;
    let expired_res = expired_client.auth_with_resume(&t2).await;
    assert!(matches!(
        expired_res,
        DirectControlMsg::AuthResult {
            ok: false,
            reason: Some(AuthFailReason::Rejected),
            retry: Some(true),
            ..
        }
    ));

    runtime.shutdown();
}

#[tokio::test]
async fn test_13_after_session_temp_password_deferred_until_resume_window_expires() {
    let dir = TempTestDir::new("t13-deferred-rotate");
    let mut cfg = make_test_config(&dir);
    cfg.temp_password_policy = TempPasswordPolicy::AfterSession;
    cfg.resume_window = Duration::from_millis(250);
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw1 = runtime.get_passwords().temp;

    let mut c1 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::View, "cid-rot")
            .await;
    let t1 = match c1.auth_with_password(&pw1).await {
        DirectControlMsg::AuthResult {
            ok: true,
            resume_token: Some(tok),
            ..
        } => tok,
        other => panic!("expected AuthResult ok=true, got {other:?}"),
    };

    // Abrupt drop must keep temp password unrotated during the resume window.
    drop(c1);
    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < drop_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        runtime.get_passwords().temp,
        pw1,
        "AfterSession password must NOT rotate immediately on drop"
    );

    // Resuming within the window cancels the scheduled rotation!
    let mut c2 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::View, "cid-rot")
            .await;
    assert!(matches!(
        c2.auth_with_resume(&t1).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // Wait longer than the original 250ms window while c2 is connected -> pw1 must STILL be intact.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(
        runtime.get_passwords().temp,
        pw1,
        "resuming within window must cancel scheduled AfterSession password rotation"
    );

    // Now drop c2 without resuming -> after the 250ms window expires, temp password MUST rotate!
    let mut events_rx = runtime.subscribe_events();
    drop(c2);
    let drop2_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < drop2_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(runtime.get_passwords().temp, pw1);

    let rotated_pw = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(HostRuntimeEvent::PasswordsChanged { passwords }) = events_rx.recv().await {
                return passwords.temp;
            }
        }
    })
    .await
    .expect("AfterSession password must rotate after resume window expires");
    assert_ne!(rotated_pw, pw1);
    assert_eq!(runtime.get_passwords().temp, rotated_pw);

    runtime.shutdown();
}

#[tokio::test]
async fn test_14_slow_control_handler_does_not_block_ping_or_input() {
    let dir = TempTestDir::new("t14-nonblocking-ctrl");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // Pipeline multiple TermOpen requests (which spawn PTY processes via spawn_blocking)
    // immediately followed by an InputEvent and Ping without waiting between sends.
    for i in 0..4u8 {
        client
            .send_control(&DirectControlMsg::TermOpen {
                id: format!("slow-term-{i}"),
                cols: 80,
                rows: 24,
                cwd: None,
            })
            .await;
    }
    client
        .send_input(&InputEvent::MouseMove { x: 0.25, y: 0.75 })
        .await;
    client
        .send_control(&DirectControlMsg::Ping { ts: 8888.0 })
        .await;

    // Pong must arrive before all 4 TermReady replies complete, proving the read loop
    // did not block awaiting TermOpen's spawn_blocking.
    let mut term_ready_count = 0usize;
    let mut pong_before_all_terms = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(500)).await else {
            break;
        };
        if ch == CHAN_CONTROL {
            match decode_json_slice::<DirectControlMsg>(&body).unwrap() {
                DirectControlMsg::TermReady { .. } => {
                    term_ready_count += 1;
                }
                DirectControlMsg::Pong { ts } if (ts - 8888.0).abs() < f64::EPSILON => {
                    pong_before_all_terms = term_ready_count < 4;
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(
        pong_before_all_terms,
        "Ping/Pong must be processed without waiting for all 4 TermOpen handlers (saw {term_ready_count} TermReady before Pong)"
    );
    assert!(
        runtime
            .recorded_input_ops()
            .iter()
            .any(|op| matches!(op, RecordedInputOp::MoveAbs { .. })),
        "input sent right after slow control handlers must be processed promptly"
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_15_unknown_or_malformed_control_json_is_ignored_while_auth_phase_remains_strict() {
    let dir = TempTestDir::new("t15-fault-tolerant-ctrl");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. Auth-phase unknown/malformed control message MUST still close the session.
    let mut unauth_client = EncryptedTestClient::connect_and_hello(port, SessionMode::View).await;
    unauth_client
        .send_encrypted(CHAN_CONTROL, br#"{"t":"unknown-auth-msg"}"#)
        .await;
    let auth_closed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(item) = unauth_client.ws.next().await {
            if matches!(item, Ok(Message::Close(_)) | Err(_)) {
                break;
            }
        }
    })
    .await;
    assert!(
        auth_closed.is_ok(),
        "unknown control message during auth phase must remain fatal"
    );

    // 2. Post-auth unknown JSON, malformed JSON, and invalid binary chunk headers must NOT kill session.
    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    client
        .send_encrypted(
            CHAN_CONTROL,
            br#"{"t":"future-unknown-feature","nested":{"ok":true}}"#,
        )
        .await;
    client
        .send_encrypted(CHAN_CONTROL, br#"{not-valid-json"#)
        .await;
    client.send_encrypted(CHAN_FILE, &[0x00, 0x01]).await;
    client.send_encrypted(CHAN_TERMINAL, &[0x00, 0x01]).await;

    client
        .send_control(&DirectControlMsg::Ping { ts: 555.0 })
        .await;
    let mut got_pong = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_CONTROL {
                if let Ok(DirectControlMsg::Pong { ts }) = decode_json_slice(&body) {
                    if (ts - 555.0).abs() < f64::EPSILON {
                        got_pong = true;
                        break;
                    }
                }
            }
        }
    }
    assert!(
        got_pong,
        "session must survive unknown/malformed control JSON and invalid chunk headers"
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_16_session_resume_narrows_permissions_and_respects_disabled_auth_methods() {
    let dir = TempTestDir::new("t16-resume-narrow");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut c1 = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "cid-narrow",
    )
    .await;
    let t1 = match c1.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            resume_token: Some(tok),
            ..
        } => {
            assert!(perms.clipboard);
            tok
        }
        other => panic!("expected AuthResult ok=true with resume_token, got {other:?}"),
    };
    drop(c1);
    let drop_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < drop_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Disabling both password & approve auth methods must reject resume (retry: true) without consuming t1.
    runtime.update_config(HostConfigPatch {
        accept_password: Some(false),
        accept_approve: Some(false),
        default_permissions: Some(Permissions {
            control: true,
            clipboard: false,
            files: true,
            audio: false,
            terminal: true,
        }),
        ..Default::default()
    });

    let mut c2 = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "cid-narrow",
    )
    .await;
    assert!(matches!(
        c2.auth_with_resume(&t1).await,
        DirectControlMsg::AuthResult {
            ok: false,
            reason: Some(AuthFailReason::Rejected),
            retry: Some(true),
            resume_token: None,
            ..
        }
    ));

    // Re-enable password auth on the same connection: resume succeeds with narrowed clipboard=false.
    runtime.update_config(HostConfigPatch {
        accept_password: Some(true),
        ..Default::default()
    });
    let t2 = match c2.auth_with_resume(&t1).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            host_info: Some(info),
            resume_token: Some(tok),
            ..
        } => {
            assert!(!perms.clipboard);
            assert!(!info.permissions.clipboard);
            assert!(perms.control);
            assert!(perms.files);
            assert!(perms.terminal);
            tok
        }
        other => panic!("expected narrowed resume AuthResult ok=true, got {other:?}"),
    };

    // Even if default_permissions.clipboard is later re-enabled, a subsequent resume using t2
    // must NOT regain the dropped clipboard permission.
    runtime.update_config(HostConfigPatch {
        default_permissions: Some(Permissions::default()),
        ..Default::default()
    });
    let mut c3 = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "cid-narrow",
    )
    .await;
    match c3.auth_with_resume(&t2).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            ..
        } => {
            assert!(
                !perms.clipboard,
                "rotated resume token must retain narrowed permissions"
            );
        }
        other => panic!("expected second resume AuthResult ok=true, got {other:?}"),
    }

    runtime.shutdown();
}

#[tokio::test]
async fn test_17_outbound_schedule_and_ws_writer_prioritize_ctrl_and_interleave_video_bulk() {
    use futures_util::Sink;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use tokio::sync::{mpsc, watch};
    use tokio_tungstenite::tungstenite::Error as WsError;

    // 1. OutboundSchedule strict priority + 1-for-1 video/bulk alternation.
    let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel();
    let (video_tx, mut video_rx) = mpsc::unbounded_channel();
    let (bulk_tx, mut bulk_rx) = mpsc::unbounded_channel();
    let mut sched = OutboundSchedule::default();

    for i in 0..3u8 {
        bulk_tx
            .send(BulkOutboundItem::Frame {
                channel: CHAN_FILE,
                payload: vec![i],
            })
            .unwrap();
        video_tx.send(vec![10 + i]).unwrap();
    }
    ctrl_tx
        .send(CtrlOutboundItem::Frame {
            channel: CHAN_CONTROL,
            payload: vec![99],
        })
        .unwrap();

    let mut order = Vec::new();
    while let Some(item) = sched.next_outbound_item(&mut ctrl_rx, &mut video_rx, &mut bulk_rx) {
        match item {
            OutboundItem::Ctrl(_) => order.push("ctrl"),
            OutboundItem::Audio(_) => order.push("audio"),
            OutboundItem::Video(_) => order.push("video"),
            OutboundItem::Bulk(_) => order.push("bulk"),
        }
    }
    assert_eq!(
        order,
        vec!["ctrl", "video", "bulk", "video", "bulk", "video", "bulk"]
    );

    // 2. Wire-level run_ws_writer: 64 KiB bulk chunk triggers flush; ctrl + video interleave immediately.
    struct RecordingSink {
        flushes: Arc<Mutex<Vec<usize>>>,
        frames: Arc<Mutex<Vec<(u8, usize)>>>,
        rx_cipher: DirectionalCipher,
        pending_in_batch: usize,
    }
    impl Sink<Message> for RecordingSink {
        type Error = WsError;
        fn poll_ready(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn start_send(mut self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
            if let Message::Binary(raw) = item {
                let (ch, payload) = self.rx_cipher.open(&raw).expect("decrypt writer frame");
                self.frames.lock().unwrap().push((ch, payload.len()));
                self.pending_in_batch += 1;
            }
            Ok(())
        }
        fn poll_flush(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            if self.pending_in_batch > 0 {
                let n = self.pending_in_batch;
                self.pending_in_batch = 0;
                self.flushes.lock().unwrap().push(n);
            }
            Poll::Ready(Ok(()))
        }
        fn poll_close(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    let key = [7u8; 32];
    let flushes = Arc::new(Mutex::new(Vec::new()));
    let frames = Arc::new(Mutex::new(Vec::new()));
    let sink = RecordingSink {
        flushes: flushes.clone(),
        frames: frames.clone(),
        rx_cipher: DirectionalCipher::new(key),
        pending_in_batch: 0,
    };
    let (c_tx, c_rx) = mpsc::unbounded_channel();
    let (v_tx, v_rx) = mpsc::unbounded_channel();
    let (b_tx, b_rx) = mpsc::unbounded_channel();
    let (done_tx, _done_rx) = watch::channel(false);

    b_tx.send(BulkOutboundItem::Frame {
        channel: CHAN_FILE,
        payload: vec![1u8; 64 * 1024],
    })
    .unwrap();
    b_tx.send(BulkOutboundItem::Frame {
        channel: CHAN_FILE,
        payload: vec![2u8; 64 * 1024],
    })
    .unwrap();
    v_tx.send(vec![3u8; 1024]).unwrap();
    v_tx.send(vec![4u8; 1024]).unwrap();
    c_tx.send(CtrlOutboundItem::Frame {
        channel: CHAN_CONTROL,
        payload: vec![5u8; 16],
    })
    .unwrap();
    drop(v_tx);
    drop(b_tx);
    drop(c_tx);

    run_ws_writer(
        sink,
        DirectionalCipher::new(key),
        OutboundChannels {
            ctrl_rx: c_rx,
            video_rx: v_rx,
            bulk_rx: b_rx,
            audio_rx: None,
        },
        done_tx,
    )
    .await;

    let recorded = frames.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            (CHAN_CONTROL, 16),
            (CHAN_VIDEO, 1024),
            (CHAN_FILE, 64 * 1024),
            (CHAN_VIDEO, 1024),
            (CHAN_FILE, 64 * 1024),
        ]
    );
    assert!(
        flushes.lock().unwrap().iter().all(|&batch| batch <= 3),
        "64 KiB bulk chunks must trigger immediate flush boundaries: {:?}",
        *flushes.lock().unwrap()
    );

    // 3. AudioOutboundQueue drops oldest packets when > 8 are queued and prioritizes audio over video/bulk.
    let aq = AudioOutboundQueue::new();
    for seq in 0u8..12 {
        aq.push(vec![seq]);
    }
    let mut popped = Vec::new();
    while let Some(p) = aq.try_pop() {
        popped.push(p[0]);
    }
    assert_eq!(popped, vec![4, 5, 6, 7, 8, 9, 10, 11]);
}

#[tokio::test]
async fn test_18_live_session_abr_backoff_and_fair_video_file_interleaving() {
    use iwr_protocol::{CodecPreference, QualityPreset, QualitySettings};

    let dir = TempTestDir::new("t18-abr-fair");
    let mut cfg = make_test_config(&dir);
    let big_file = dir.path.join("downloads").join("stream-interleave.bin");
    let file_bytes = vec![0x5Au8; 3 * 1024 * 1024];
    std::fs::write(&big_file, &file_bytes).expect("write test download file");
    cfg.quality = QualitySettings {
        preset: QualityPreset::Hd,
        bitrate_kbps: Some(25_000),
        fps: Some(60),
        codec: CodecPreference::Jpeg,
    };
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: false,
            h264_codec: false,
            max_inflight: 4,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: None,
        })
        .await;

    // 1. Collect baseline full-quality JPEG frames with fast acks.
    let mut baseline_size = 0usize;
    let mut last_seq = 0u32;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline && last_seq < 2 {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, body) = VideoFrameHeader::decode(&payload).unwrap();
            last_seq = hdr.frame_seq;
            baseline_size = body.len();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        }
    }
    assert!(baseline_size > 0, "must receive baseline JPEG frame");

    // 2. Delay VideoAck by 230ms per frame so ABR backs off JPEG quality ceiling.
    let mut backed_off_size = baseline_size;
    for _ in 0..6 {
        let mut frame_seq = None;
        let step_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < step_deadline {
            if let Some((CHAN_VIDEO, payload)) =
                client.recv_decrypted(Duration::from_millis(500)).await
            {
                let (hdr, body) = VideoFrameHeader::decode(&payload).unwrap();
                frame_seq = Some(hdr.frame_seq);
                backed_off_size = body.len();
                break;
            }
        }
        let seq = frame_seq.expect("receive frame during delayed-ack phase");
        tokio::time::sleep(Duration::from_millis(230)).await;
        client
            .send_control(&DirectControlMsg::VideoAck { seq })
            .await;
    }
    // Wait for one more frame encoded under the backed-off ABR decision.
    let post_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < post_deadline {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, body) = VideoFrameHeader::decode(&payload).unwrap();
            backed_off_size = body.len();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            break;
        }
    }
    assert!(
        backed_off_size < baseline_size,
        "ABR backoff must lower JPEG size under delayed acks (baseline={baseline_size}, backed_off={backed_off_size})"
    );

    // 3. Reset ABR via SetQuality and verify quality recovers.
    client
        .send_control(&DirectControlMsg::SetQuality {
            quality: QualitySettings {
                preset: QualityPreset::Hd,
                bitrate_kbps: Some(25_000),
                fps: Some(60),
                codec: CodecPreference::Jpeg,
            },
        })
        .await;
    let mut recovered_size = 0usize;
    let rec_deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < rec_deadline {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, body) = VideoFrameHeader::decode(&payload).unwrap();
            recovered_size = body.len();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if recovered_size * 2 > baseline_size + backed_off_size {
                break;
            }
        }
    }
    assert!(
        recovered_size > backed_off_size,
        "SetQuality reset must restore higher JPEG quality (backed_off={backed_off_size}, recovered={recovered_size}, baseline={baseline_size})"
    );

    // 4. Download 3 MiB file while video streams; verify Ping/Pong and CHAN_VIDEO interleave before FileEnd.
    client
        .send_control(&DirectControlMsg::FileRequest {
            id: "dl-fair-1".to_string(),
            path: big_file.to_string_lossy().to_string(),
            offset: None,
        })
        .await;

    let mut sent_ping = false;
    let mut pong_before_file_end = false;
    let mut file_chunks = 0usize;
    let mut deferred_ack_bytes = 0u64;
    let mut video_during_file = 0usize;
    let mut got_file_end = false;
    let dl_deadline = tokio::time::Instant::now() + Duration::from_secs(8);

    while tokio::time::Instant::now() < dl_deadline && !got_file_end {
        let Some((ch, payload)) = client.recv_decrypted(Duration::from_millis(500)).await else {
            continue;
        };
        match ch {
            CHAN_VIDEO => {
                let (hdr, _) = VideoFrameHeader::decode(&payload).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if file_chunks > 0 {
                    video_during_file += 1;
                }
            }
            CHAN_FILE => {
                let (hdr, chunk) = FileChunkHeader::decode(&payload).unwrap();
                file_chunks += 1;
                if file_chunks == 4 {
                    client
                        .send_control(&DirectControlMsg::SetQuality {
                            quality: QualitySettings {
                                preset: QualityPreset::Balanced,
                                bitrate_kbps: None,
                                fps: Some(30),
                                codec: CodecPreference::Jpeg,
                            },
                        })
                        .await;
                }
                if !sent_ping {
                    sent_ping = true;
                    client
                        .send_control(&DirectControlMsg::Ping { ts: 4242.0 })
                        .await;
                }
                if pong_before_file_end {
                    tokio::time::sleep(Duration::from_millis(12)).await;
                    client
                        .send_control(&DirectControlMsg::FileAck {
                            id: hdr.id,
                            bytes: chunk.len() as u64,
                        })
                        .await;
                } else {
                    deferred_ack_bytes += chunk.len() as u64;
                }
            }
            CHAN_CONTROL => match decode_json_slice::<DirectControlMsg>(&payload).unwrap() {
                DirectControlMsg::Pong { ts } if (ts - 4242.0).abs() < f64::EPSILON => {
                    pong_before_file_end = !got_file_end;
                    if deferred_ack_bytes > 0 {
                        client
                            .send_control(&DirectControlMsg::FileAck {
                                id: "dl-fair-1".to_string(),
                                bytes: deferred_ack_bytes,
                            })
                            .await;
                        deferred_ack_bytes = 0;
                    }
                }
                DirectControlMsg::FileEnd { id } if id == "dl-fair-1" => {
                    got_file_end = true;
                }
                _ => {}
            },
            _ => {}
        }
    }

    assert!(got_file_end, "3 MiB download must complete");
    assert_eq!(file_chunks, 48);
    assert!(
        pong_before_file_end,
        "control Ping/Pong must not wait behind bulk download chunks"
    );
    assert!(
        video_during_file > 0,
        "video frames must interleave during active file download"
    );

    runtime.shutdown();
}

async fn recv_control_until<F>(
    client: &mut EncryptedTestClient,
    timeout: Duration,
    mut pred: F,
) -> Option<DirectControlMsg>
where
    F: FnMut(&DirectControlMsg) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let Some((ch, body)) = client.recv_decrypted(rem).await {
            if ch == CHAN_CONTROL {
                if let Ok(msg) = decode_json_slice::<DirectControlMsg>(&body) {
                    if pred(&msg) {
                        return Some(msg);
                    }
                }
            }
        }
    }
    None
}

#[tokio::test]
async fn test_19_screen_lock_state_and_rate_limited_remote_unlock() {
    let dir = TempTestDir::new("t12-unlock");
    let cfg = make_test_config(&dir);
    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    runtime.set_simulated_screen_locked(true);
    runtime.set_simulated_unlock_password("os-unlock-pw");
    let temp_pw = runtime.get_passwords().temp;
    let port = runtime.bound_port();

    // Session 1 connects while host is locked: receives capabilities + initial ScreenLockState { locked: true }.
    let mut c1 = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let auth1 = c1.auth_with_password(&temp_pw).await;
    let DirectControlMsg::AuthResult {
        ok: true,
        host_info: Some(info),
        ..
    } = auth1
    else {
        panic!("expected AuthResult ok");
    };
    let caps = info.capabilities.expect("capabilities");
    assert_eq!(caps.remote_unlock, Some(true));
    if cfg!(windows) {
        assert!(caps.winlogon_service.is_some());
    } else {
        assert_eq!(caps.winlogon_service, None);
    }

    let lock_init = recv_control_until(&mut c1, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::ScreenLockState { .. })
    })
    .await
    .expect("initial ScreenLockState when locked");
    assert_eq!(
        lock_init,
        DirectControlMsg::ScreenLockState {
            locked: true,
            can_unlock: true,
            requires_service: if cfg!(windows) { Some(false) } else { None },
            remaining_attempts: Some(3),
        }
    );

    // 2 wrong attempts decrement 3 -> 2 -> 1; disconnecting must NOT reset the IP's counter.
    for expected_rem in [2u8, 1] {
        c1.send_control(&DirectControlMsg::UnlockOs {
            password: "wrong".to_string(),
        })
        .await;
        let res = recv_control_until(&mut c1, Duration::from_secs(2), |m| {
            matches!(m, DirectControlMsg::UnlockOsResult { .. })
        })
        .await
        .expect("UnlockOsResult");
        assert!(matches!(
            res,
            DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: true,
                remaining_attempts,
                ..
            } if remaining_attempts == expected_rem
        ));
    }
    runtime.update_config(HostConfigPatch {
        temp_password_policy: Some(TempPasswordPolicy::Never),
        ..Default::default()
    });
    c1.send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = c1.ws.close(None).await;
    let wait_disc = tokio::time::Instant::now() + Duration::from_secs(2);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < wait_disc {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Session 2 from same IP inherits remaining_attempts == 1, then unlocks with the right password.
    let mut c2 = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "c2c2c2c2c2c2c2c2",
    )
    .await;
    assert!(matches!(
        c2.auth_with_password(&temp_pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    let c2_lock_init = recv_control_until(&mut c2, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::ScreenLockState { .. })
    })
    .await
    .expect("c2 initial ScreenLockState");
    assert_eq!(
        c2_lock_init,
        DirectControlMsg::ScreenLockState {
            locked: true,
            can_unlock: true,
            requires_service: if cfg!(windows) { Some(false) } else { None },
            remaining_attempts: Some(1),
        }
    );

    c2.send_control(&DirectControlMsg::UnlockOs {
        password: "os-unlock-pw".to_string(),
    })
    .await;
    let ok_res = recv_control_until(&mut c2, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::UnlockOsResult { .. })
    })
    .await
    .expect("UnlockOsResult ok");
    assert_eq!(
        ok_res,
        DirectControlMsg::UnlockOsResult {
            ok: true,
            locked: false,
            remaining_attempts: 3,
            error: None,
        }
    );
    let unlocked_state = recv_control_until(&mut c2, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::ScreenLockState { locked: false, .. })
    })
    .await
    .expect("ScreenLockState unlocked");
    assert!(matches!(
        unlocked_state,
        DirectControlMsg::ScreenLockState { locked: false, .. }
    ));
    assert!(!runtime.is_simulated_screen_locked());

    // Lock flips false -> true while connected -> run_video_loop detects & broadcasts ScreenLockState { locked: true }.
    runtime.set_simulated_screen_locked(true);
    let flipped_locked = recv_control_until(&mut c2, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::ScreenLockState { locked: true, .. })
    })
    .await
    .expect("run_video_loop ScreenLockState transition");
    assert!(matches!(
        flipped_locked,
        DirectControlMsg::ScreenLockState { locked: true, .. }
    ));

    // 3 wrong attempts decrement 3 -> 2 -> 1 -> 0 lockout.
    for expected_rem in [2u8, 1, 0] {
        c2.send_control(&DirectControlMsg::UnlockOs {
            password: "wrong".to_string(),
        })
        .await;
        let res = recv_control_until(&mut c2, Duration::from_secs(2), |m| {
            matches!(m, DirectControlMsg::UnlockOsResult { .. })
        })
        .await
        .expect("UnlockOsResult");
        assert!(matches!(
            res,
            DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: true,
                remaining_attempts,
                ..
            } if remaining_attempts == expected_rem
        ));
    }

    // During cooldown, even the right password is rejected for c2 AND for a new session c3 from the same IP.
    c2.send_control(&DirectControlMsg::UnlockOs {
        password: "os-unlock-pw".to_string(),
    })
    .await;
    let blocked = recv_control_until(&mut c2, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::UnlockOsResult { .. })
    })
    .await
    .expect("blocked UnlockOsResult");
    assert!(matches!(
        blocked,
        DirectControlMsg::UnlockOsResult {
            ok: false,
            locked: true,
            remaining_attempts: 0,
            ..
        }
    ));

    let mut c3 = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "c3c3c3c3c3c3c3c3",
    )
    .await;
    assert!(matches!(
        c3.auth_with_password(&temp_pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    c3.send_control(&DirectControlMsg::UnlockOs {
        password: "os-unlock-pw".to_string(),
    })
    .await;
    let c3_blocked = recv_control_until(&mut c3, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::UnlockOsResult { .. })
    })
    .await
    .expect("c3 blocked UnlockOsResult");
    assert!(matches!(
        c3_blocked,
        DirectControlMsg::UnlockOsResult {
            ok: false,
            locked: true,
            remaining_attempts: 0,
            ..
        }
    ));
    assert!(runtime.is_simulated_screen_locked());

    c2.send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    c3.send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_20_auto_lock_on_disconnect_always_drop_resume_if_was_locked_and_never() {
    // 1. AutoLockPolicy::Always: locks immediately on explicit Hangup; on drop waits resume_window,
    //    does NOT lock if resumed within window, DOES lock after expiry.
    {
        let dir = TempTestDir::new("t13-always");
        let mut cfg = make_test_config(&dir);
        cfg.resume_window = Duration::from_millis(250);
        cfg.auto_lock_on_disconnect = AutoLockPolicy::Always;
        cfg.privacy_curtain = true;
        let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
        let temp_pw = runtime.get_passwords().temp;
        let port = runtime.bound_port();

        // Explicit Hangup locks immediately (even if unlocked during session) and clears privacy curtain.
        let mut c1 = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
        assert!(matches!(
            c1.auth_with_password(&temp_pw).await,
            DirectControlMsg::AuthResult { ok: true, .. }
        ));
        assert!(runtime.virtual_display_status().privacy_curtain);
        assert!(!runtime.is_simulated_screen_locked());
        c1.send_control(&DirectControlMsg::Hangup { reason: None }).await;
        let _ = c1.ws.close(None).await;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline && !runtime.is_simulated_screen_locked() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            runtime.is_simulated_screen_locked(),
            "Always policy must lock immediately on explicit Hangup"
        );
        assert!(
            !runtime.virtual_display_status().privacy_curtain,
            "privacy curtain must release after explicit auto-lock"
        );

        // Network Drop with AuthResume before resume_window expiry must NOT prematurely lock!
        runtime.set_simulated_screen_locked(false);
        let temp_pw2 = runtime.get_passwords().temp;
        let mut c2 = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
        let DirectControlMsg::AuthResult {
            ok: true,
            resume_token: Some(tok2),
            ..
        } = c2.auth_with_password(&temp_pw2).await
        else {
            panic!("expected resume token");
        };
        drop(c2);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            !runtime.is_simulated_screen_locked(),
            "network drop must NOT lock before resume_window expires"
        );

        let mut c2_resumed =
            EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
        assert!(matches!(
            c2_resumed.auth_with_resume(&tok2).await,
            DirectControlMsg::AuthResult { ok: true, .. }
        ));
        // Wait well past original 250ms resume window — resumed session cancelled the deferred lock!
        tokio::time::sleep(Duration::from_millis(320)).await;
        assert!(
            !runtime.is_simulated_screen_locked(),
            "successful AuthResume must cancel deferred auto-lock"
        );

        // Now drop c2_resumed without resuming and wait past resume_window -> must auto-lock!
        drop(c2_resumed);
        let exp_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < exp_deadline && !runtime.is_simulated_screen_locked() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            runtime.is_simulated_screen_locked(),
            "expired drop without resume must auto-lock under Always policy"
        );

        runtime.shutdown();
    }

    // 2. AutoLockPolicy::IfWasLocked: locks ONLY when was_locked_on_connect == true.
    {
        let dir = TempTestDir::new("t13-if-was-locked");
        let mut cfg = make_test_config(&dir);
        cfg.auto_lock_on_disconnect = AutoLockPolicy::IfWasLocked;
        let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
        let temp_pw = runtime.get_passwords().temp;
        let port = runtime.bound_port();

        // Case 2a: unlocked on connect -> explicit Hangup must NOT lock.
        runtime.set_simulated_screen_locked(false);
        let mut c_unlocked =
            EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
        assert!(matches!(
            c_unlocked.auth_with_password(&temp_pw).await,
            DirectControlMsg::AuthResult { ok: true, .. }
        ));
        c_unlocked
            .send_control(&DirectControlMsg::Hangup { reason: None })
            .await;
        let _ = c_unlocked.ws.close(None).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            !runtime.is_simulated_screen_locked(),
            "IfWasLocked must not lock when unlocked on connect"
        );

        // Case 2b: locked on connect, unlocked mid-session -> explicit Hangup MUST re-lock.
        runtime.set_simulated_screen_locked(true);
        runtime.set_simulated_unlock_password("pw123");
        let temp_pw_b = runtime.get_passwords().temp;
        let mut c_locked =
            EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
        assert!(matches!(
            c_locked.auth_with_password(&temp_pw_b).await,
            DirectControlMsg::AuthResult { ok: true, .. }
        ));
        c_locked
            .send_control(&DirectControlMsg::UnlockOs {
                password: "pw123".to_string(),
            })
            .await;
        let _ = recv_control_until(&mut c_locked, Duration::from_secs(2), |m| {
            matches!(m, DirectControlMsg::UnlockOsResult { ok: true, .. })
        })
        .await
        .expect("unlock ok");
        assert!(!runtime.is_simulated_screen_locked());

        c_locked
            .send_control(&DirectControlMsg::Hangup { reason: None })
            .await;
        let _ = c_locked.ws.close(None).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline && !runtime.is_simulated_screen_locked() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            runtime.is_simulated_screen_locked(),
            "IfWasLocked must re-lock on disconnect when host was locked on connect"
        );

        // Live patch to AutoLockPolicy::Never -> never auto-locks.
        runtime.update_config(HostConfigPatch {
            auto_lock_on_disconnect: Some(AutoLockPolicy::Never),
            ..Default::default()
        });
        runtime.set_simulated_screen_locked(false);
        let temp_pw_c = runtime.get_passwords().temp;
        let mut c_never = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
        assert!(matches!(
            c_never.auth_with_password(&temp_pw_c).await,
            DirectControlMsg::AuthResult { ok: true, .. }
        ));
        c_never
            .send_control(&DirectControlMsg::Hangup { reason: None })
            .await;
        let _ = c_never.ws.close(None).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            !runtime.is_simulated_screen_locked(),
            "Never policy must never auto-lock on disconnect"
        );

        runtime.shutdown();
    }
}

#[tokio::test]
async fn test_21_snug_staggered_hotplug_upgrades_ipad_over_phone_and_respects_manual_select() {
    let dir = TempTestDir::new("t21-snug-upgrade");
    let mut cfg = make_test_config(&dir);
    cfg.fake_vdd = false;
    cfg.fake_snug_companion = true;
    cfg.temp_password_policy = TempPasswordPolicy::Manual;
    cfg.auto_lock_on_disconnect = AutoLockPolicy::Never;

    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. Only Snug 手机屏 (#1) is present at connect time.
    runtime
        .capture_backend()
        .upsert_virtual_display(DisplayInfo {
            id: "cg-1".to_string(),
            name: "Snug 手机屏".to_string(),
            x: 1280,
            y: 0,
            width: 1080,
            height: 1900,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        });

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    match client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(info.active_display_id, "cg-1");
        }
        other => panic!("expected AuthResult ok=true, got {other:?}"),
    }

    // 2. iPad reports landscape ClientViewport and calls VirtualDisplay::Ensure(Auto).
    client
        .send_control(&DirectControlMsg::ClientViewport {
            width: 1180,
            height: 820,
            scale_factor: 2.0,
        })
        .await;
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: None,
            height: None,
            scale_factor: None,
            preset: Some(VirtualDisplayPreset::Auto),
            clarity: None,
        })
        .await;
    client
        .send_control(&DirectControlMsg::Ping { ts: 2101.0 })
        .await;
    let barrier_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < barrier_deadline {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).expect("decode video header");
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::Pong { ts } =
                    decode_json_slice(&body).expect("decode control")
                {
                    if (ts - 2101.0).abs() < f64::EPSILON {
                        break;
                    }
                }
            }
        }
    }

    // 3. Staggered hot-plug: Snug iPad Pro (#2) appears later.
    runtime
        .capture_backend()
        .upsert_virtual_display(DisplayInfo {
            id: "cg-2".to_string(),
            name: "Snug iPad Pro".to_string(),
            x: 2360,
            y: 0,
            width: 1952,
            height: 1346,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        });

    let mut upgraded_display = false;
    let mut saw_ipad_frame = false;
    let upgrade_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < upgrade_deadline && !(upgraded_display && saw_ipad_frame) {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).expect("decode video header");
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if hdr.width == 1952 && hdr.height == 1346 {
                    saw_ipad_frame = true;
                }
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    active_display_id, ..
                } = decode_json_slice(&body).expect("decode control")
                {
                    if active_display_id == "cg-2" {
                        upgraded_display = true;
                    }
                }
            }
        }
    }
    assert!(
        upgraded_display,
        "Ensure must not set user_selected_display; staggered Snug iPad Pro hotplug must upgrade active_display_id to cg-2"
    );
    assert!(
        saw_ipad_frame,
        "video stream must switch to 1952x1346 Snug iPad Pro"
    );

    // 4. Explicit manual SelectDisplay back to cg-1 must NOT be overridden.
    client
        .send_control(&DirectControlMsg::SelectDisplay {
            display_id: "cg-1".to_string(),
        })
        .await;
    let mut manual_switched = false;
    let sel_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < sel_deadline && !manual_switched {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).expect("decode video header");
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    active_display_id, ..
                } = decode_json_slice(&body).expect("decode control")
                {
                    if active_display_id == "cg-1" {
                        manual_switched = true;
                    }
                }
            }
        }
    }
    assert!(manual_switched, "manual SelectDisplay must switch to cg-1");

    let hold_deadline = tokio::time::Instant::now() + Duration::from_millis(750);
    while tokio::time::Instant::now() < hold_deadline {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(200)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).expect("decode video header");
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    active_display_id, ..
                } = decode_json_slice(&body).expect("decode control")
                {
                    assert_ne!(
                        active_display_id, "cg-2",
                        "manual SelectDisplay must not be overridden by Snug viewport reconcile"
                    );
                }
            }
        }
    }

    client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = client.ws.close(None).await;

    // 5. Portrait iPad connecting when both Snug displays already exist upgrades via ClientViewport alone.
    let mut portrait_ipad = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    match portrait_ipad.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(info.active_display_id, "cg-1");
        }
        other => panic!("expected AuthResult ok=true for portrait iPad, got {other:?}"),
    }
    portrait_ipad
        .send_control(&DirectControlMsg::ClientViewport {
            width: 820,
            height: 1180,
            scale_factor: 2.0,
        })
        .await;
    let mut portrait_upgraded = false;
    let portrait_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < portrait_deadline && !portrait_upgraded {
        if let Some((ch, body)) = portrait_ipad
            .recv_decrypted(Duration::from_millis(400))
            .await
        {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).expect("decode video header");
                portrait_ipad
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    active_display_id, ..
                } = decode_json_slice(&body).expect("decode control")
                {
                    if active_display_id == "cg-2" {
                        portrait_upgraded = true;
                    }
                }
            }
        }
    }
    assert!(
        portrait_upgraded,
        "portrait iPad ClientViewport (820x1180@2x) must upgrade from cg-1 to cg-2"
    );

    portrait_ipad
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = portrait_ipad.ws.close(None).await;
    runtime.shutdown();
}

async fn recv_clipboard_image_result(
    client: &mut EncryptedTestClient,
    expected_id: &str,
) -> (bool, Option<String>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(400)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).expect("decode video header");
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::ClipboardImageResult { id, ok, error } =
                    decode_json_slice(&body).expect("decode control")
                {
                    if id == expected_id {
                        return (ok, error);
                    }
                }
            }
        }
    }
    panic!("timed out waiting for ClipboardImageResult for id={expected_id}");
}

#[tokio::test]
async fn clipboard_image_multi_chunk_png_jpeg_transcode_and_permission_enforcement() {
    use image::codecs::jpeg::JpegEncoder;
    use image::codecs::png::PngEncoder;
    use image::{ExtendedColorType, ImageEncoder};

    let dir = TempTestDir::new("clipboard-image");
    let mut cfg = make_test_config(&dir);
    cfg.temp_password_policy = TempPasswordPolicy::Manual;
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. Multi-chunk (> 64 KiB) 200x200 PNG upload succeeds and updates host image clipboard.
    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    match client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            ..
        } => assert!(perms.clipboard),
        other => panic!("expected AuthResult ok=true, got {other:?}"),
    }

    let mut rgba = Vec::with_capacity(200 * 200 * 4);
    for y in 0..200u32 {
        for x in 0..200u32 {
            let mut h = x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263);
            h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
            rgba.push((h & 0xff) as u8);
            rgba.push(((h >> 8) & 0xff) as u8);
            rgba.push(((h >> 16) & 0xff) as u8);
            rgba.push(255);
        }
    }
    let mut big_png = Vec::new();
    PngEncoder::new(&mut big_png)
        .write_image(&rgba, 200, 200, ExtendedColorType::Rgba8)
        .expect("encode 200x200 png");
    assert!(
        big_png.len() > CLIPBOARD_IMAGE_SLICE_BYTES,
        "test PNG must span >= 2 chunks, got {} bytes",
        big_png.len()
    );

    let total_chunks = big_png.len().div_ceil(CLIPBOARD_IMAGE_SLICE_BYTES) as u16;
    assert!(total_chunks >= 2);
    client
        .send_control(&DirectControlMsg::ClipboardImageStart {
            id: "png-multi-1".to_string(),
            mime: ClipboardImageMime::Png,
            total_bytes: big_png.len() as u32,
            total_chunks,
        })
        .await;
    for (idx, slice) in big_png.chunks(CLIPBOARD_IMAGE_SLICE_BYTES).enumerate() {
        let frame = ClipboardImageChunkHeader {
            id: "png-multi-1".to_string(),
            chunk_index: idx as u16,
            total_chunks,
        }
        .encode(slice)
        .expect("encode png chunk");
        client.send_encrypted(CHAN_CLIPBOARD_IMAGE, &frame).await;
    }

    let (ok, err) = recv_clipboard_image_result(&mut client, "png-multi-1").await;
    assert!(ok, "expected multi-chunk PNG upload ok, got error: {err:?}");
    assert_eq!(
        runtime.last_clipboard_image_dims(),
        Some((200, 200, big_png.len()))
    );
    assert_eq!(runtime.read_clipboard_image_png().as_deref(), Some(big_png.as_slice()));

    // 2. JPEG payload is transcoded to valid PNG and stored cleanly.
    let mut rgb = Vec::with_capacity(64 * 48 * 3);
    for y in 0..48u8 {
        for x in 0..64u8 {
            rgb.push(x.wrapping_mul(4));
            rgb.push(y.wrapping_mul(5));
            rgb.push(128);
        }
    }
    let mut jpg_bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut jpg_bytes, 85)
        .write_image(&rgb, 64, 48, ExtendedColorType::Rgb8)
        .expect("encode jpeg");
    let jpg_chunks = jpg_bytes.len().div_ceil(CLIPBOARD_IMAGE_SLICE_BYTES) as u16;
    client
        .send_control(&DirectControlMsg::ClipboardImageStart {
            id: "jpg-1".to_string(),
            mime: ClipboardImageMime::Jpeg,
            total_bytes: jpg_bytes.len() as u32,
            total_chunks: jpg_chunks,
        })
        .await;
    for (idx, slice) in jpg_bytes.chunks(CLIPBOARD_IMAGE_SLICE_BYTES).enumerate() {
        let frame = ClipboardImageChunkHeader {
            id: "jpg-1".to_string(),
            chunk_index: idx as u16,
            total_chunks: jpg_chunks,
        }
        .encode(slice)
        .expect("encode jpg chunk");
        client.send_encrypted(CHAN_CLIPBOARD_IMAGE, &frame).await;
    }

    let (ok_jpg, err_jpg) = recv_clipboard_image_result(&mut client, "jpg-1").await;
    assert!(ok_jpg, "expected JPEG upload ok, got error: {err_jpg:?}");
    let stored_png = runtime
        .read_clipboard_image_png()
        .expect("transcoded png stored");
    assert!(stored_png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(
        runtime.last_clipboard_image_dims(),
        Some((64, 48, stored_png.len()))
    );

    client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = client.ws.close(None).await;

    // 3. Session with permissions.clipboard == false is rejected with ClipboardImageResult { ok: false }.
    runtime.update_config(HostConfigPatch {
        default_permissions: Some(Permissions {
            control: true,
            clipboard: false,
            files: true,
            audio: false,
            terminal: true,
        }),
        ..Default::default()
    });
    let mut denied_client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    match denied_client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            ..
        } => assert!(!perms.clipboard),
        other => panic!("expected AuthResult ok=true, got {other:?}"),
    }
    denied_client
        .send_control(&DirectControlMsg::ClipboardImageStart {
            id: "denied-1".to_string(),
            mime: ClipboardImageMime::Png,
            total_bytes: 69,
            total_chunks: 1,
        })
        .await;
    let (ok_denied, err_denied) = recv_clipboard_image_result(&mut denied_client, "denied-1").await;
    assert!(!ok_denied);
    assert_eq!(err_denied.as_deref(), Some("clipboard_disabled"));

    denied_client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = denied_client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_22_abrupt_drop_auto_lock_grace_holds_curtain_and_cancels_on_resume() {
    let dir = TempTestDir::new("t22-drop-grace-curtain");
    let mut cfg = make_test_config(&dir);
    cfg.auto_lock_on_disconnect = AutoLockPolicy::Always;
    cfg.resume_window = Duration::from_secs(60);
    cfg.drop_auto_lock_grace = Duration::from_millis(250);
    cfg.temp_password_policy = TempPasswordPolicy::AfterSession;

    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    let port = runtime.bound_port();
    let temp_pw = runtime.get_passwords().temp;

    // Part A: Abrupt drop with Privacy Curtain enabled holds curtain for drop_auto_lock_grace (250ms)
    // and locks BEFORE releasing the curtain, long before the 60s resume_window expires.
    let mut c1 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-g1")
            .await;
    assert!(matches!(
        c1.auth_with_password(&temp_pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    c1.send_control(&DirectControlMsg::PrivacyCurtain { enabled: true })
        .await;
    let _ = recv_control_until(&mut c1, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::PrivacyState { enabled: true })
    })
    .await
    .expect("PrivacyState true");
    assert!(runtime.virtual_display_status().privacy_curtain);
    assert!(!runtime.is_simulated_screen_locked());

    drop(c1);
    let drop_wait = tokio::time::Instant::now() + Duration::from_secs(2);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < drop_wait {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(runtime.list_sessions().is_empty());

    // Immediately after drop (~40ms): curtain is STILL active and screen is not yet locked.
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        runtime.virtual_display_status().privacy_curtain,
        "privacy curtain must stay active during drop_auto_lock_grace"
    );
    assert!(
        !runtime.is_simulated_screen_locked(),
        "screen must not lock before drop_auto_lock_grace elapses"
    );

    // Wait past drop_auto_lock_grace (~350ms, still 59+s before 60s resume_window):
    // screen IS locked and curtain HAS been released; temp password remains valid for AuthResume.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(
        runtime.is_simulated_screen_locked(),
        "host screen must lock after drop_auto_lock_grace expires"
    );
    assert!(
        !runtime.virtual_display_status().privacy_curtain,
        "privacy curtain must release immediately after lock_now completes"
    );
    assert_eq!(
        runtime.get_passwords().temp,
        temp_pw,
        "temp password must remain intact during the rest of the 60s resume_window"
    );

    // Part B: < 250ms AuthResume blip cancels auto-lock and preserves curtain until explicit Hangup.
    runtime.set_simulated_screen_locked(false);
    assert!(runtime.set_manual_privacy_curtain(true));

    let mut c2 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-g2")
            .await;
    let tok2 = match c2.auth_with_password(&temp_pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            resume_token: Some(tok),
            ..
        } => tok,
        other => panic!("expected AuthResult with resume_token, got {other:?}"),
    };
    assert!(runtime.virtual_display_status().privacy_curtain);
    assert!(!runtime.is_simulated_screen_locked());

    drop(c2);
    let drop2_wait = tokio::time::Instant::now() + Duration::from_secs(2);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < drop2_wait {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(runtime.virtual_display_status().privacy_curtain);
    assert!(!runtime.is_simulated_screen_locked());

    // Reconnect via AuthResume within ~50ms (< 250ms grace).
    let mut c2_resumed =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-g2")
            .await;
    assert!(matches!(
        c2_resumed.auth_with_resume(&tok2).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // Wait well past 250ms -> screen did NOT lock and curtain remained active seamlessly.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(
        !runtime.is_simulated_screen_locked(),
        "AuthResume within drop_auto_lock_grace must cancel deferred auto-lock"
    );
    assert!(
        runtime.virtual_display_status().privacy_curtain,
        "manual privacy curtain must remain active across AuthResume without flicker"
    );

    // Explicit Hangup locks immediately and releases curtain cleanly.
    c2_resumed
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = c2_resumed.ws.close(None).await;
    let hangup_wait = tokio::time::Instant::now() + Duration::from_secs(2);
    while (!runtime.is_simulated_screen_locked() || runtime.virtual_display_status().privacy_curtain)
        && tokio::time::Instant::now() < hangup_wait
    {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(runtime.is_simulated_screen_locked());
    assert!(!runtime.virtual_display_status().privacy_curtain);

    // Part C: Local Triple-Esc works immediately even while session_id is held during grace window.
    runtime.set_simulated_screen_locked(false);
    let temp_pw_c = runtime.get_passwords().temp;
    let mut c3 =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "cid-g3")
            .await;
    assert!(matches!(
        c3.auth_with_password(&temp_pw_c).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    assert!(runtime.virtual_display_status().privacy_curtain);

    drop(c3);
    let drop3_wait = tokio::time::Instant::now() + Duration::from_secs(2);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < drop3_wait {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(runtime.virtual_display_status().privacy_curtain);
    runtime.trigger_local_privacy_exit();
    assert!(
        !runtime.virtual_display_status().privacy_curtain,
        "local Triple-Esc must immediately dismiss held curtain during drop_auto_lock_grace"
    );
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(runtime.is_simulated_screen_locked());
    assert!(!runtime.virtual_display_status().privacy_curtain);

    runtime.shutdown();
}

#[tokio::test]
async fn test_23_switching_from_virtual_to_physical_display_keeps_vdd_online_and_remove_destroys() {
    let dir = TempTestDir::new("t23-switch-vdd-physical-rewake");
    let cfg = make_test_config(&dir);
    assert!(cfg.fake_vdd);

    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. Ensure virtual display -> DisplayChanged arrives with 2 displays and active virtual display.
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(393),
            height: Some(852),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: None,
        })
        .await;

    let mut first_vd_id = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && first_vd_id.is_none() {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    displays,
                    active_display_id,
                } = decode_json_slice(&body).unwrap()
                {
                    if displays.len() == 2
                        && displays
                            .iter()
                            .any(|d| d.id == active_display_id && d.is_virtual == Some(true))
                    {
                        first_vd_id = Some(active_display_id);
                    }
                }
            }
        }
    }
    let first_vd_id =
        first_vd_id.expect("DisplayChanged with 2 displays and active virtual display");
    assert_eq!(runtime.virtual_display_status().displays.len(), 1);

    // 2. Switch back to physical display synthetic-0 -> virtual display stays online (displays.len() == 2) for instant switching.
    client
        .send_control(&DirectControlMsg::SelectDisplay {
            display_id: "synthetic-0".to_string(),
        })
        .await;

    let mut switched_physical = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !switched_physical {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    displays,
                    active_display_id,
                } = decode_json_slice(&body).unwrap()
                {
                    if active_display_id == "synthetic-0" {
                        assert_eq!(
                            displays.len(),
                            2,
                            "SelectDisplay from virtual to physical must keep virtual display online"
                        );
                        assert!(displays.iter().any(|d| d.id == first_vd_id));
                        switched_physical = true;
                    }
                }
            }
        }
    }
    assert!(
        switched_physical,
        "must receive DisplayChanged switching back to synthetic-0 with 2 displays"
    );
    assert_eq!(
        runtime.virtual_display_status().displays.len(),
        1,
        "virtual display must remain online after non-destructive SelectDisplay to physical"
    );

    // 3. Switch back to virtual display via SelectDisplay -> reuses the existing virtual display immediately.
    client
        .send_control(&DirectControlMsg::SelectDisplay {
            display_id: first_vd_id.clone(),
        })
        .await;

    let mut second_vd_id = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && second_vd_id.is_none() {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    displays,
                    active_display_id,
                } = decode_json_slice(&body).unwrap()
                {
                    if displays.len() == 2 && active_display_id == first_vd_id {
                        second_vd_id = Some(active_display_id);
                    }
                }
            }
        }
    }
    let second_vd_id = second_vd_id.expect("DisplayChanged switching back to existing virtual display");
    assert_eq!(second_vd_id, first_vd_id);
    assert_eq!(runtime.virtual_display_status().displays.len(), 1);

    // 4. Explicit VirtualDisplayAction::Remove destroys the virtual display.
    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Remove,
            width: None,
            height: None,
            scale_factor: None,
            preset: None,
            clarity: None,
        })
        .await;
    let mut removed_vd = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !removed_vd {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::DisplayChanged {
                    displays,
                    active_display_id,
                } = decode_json_slice(&body).unwrap()
                {
                    if active_display_id == "synthetic-0" && displays.len() == 1 {
                        removed_vd = true;
                    }
                }
            }
        }
    }
    assert!(removed_vd, "VirtualDisplayAction::Remove must remove virtual display");
    assert!(runtime.virtual_display_status().displays.is_empty());

    client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_24_ctl_hello_viewport_locks_matching_snug_display_immediately_on_auth() {
    use iwr_host::snug_bridge::{ClientViewport, SnugObservationSnapshot};

    let dir = TempTestDir::new("t24-ctl-hello-viewport");
    let snug_state_path = dir.path.join("snug-observation.json");
    let mut cfg = make_test_config(&dir);
    cfg.fake_vdd = false;
    cfg.temp_password_policy = TempPasswordPolicy::Manual;
    cfg.snug_state_path = Some(snug_state_path.clone());
    cfg.fake_snug_companion = true;

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    // Tablet Snug display comes first so without CtlHello.viewport it would be picked by fallback.
    runtime
        .capture_backend()
        .upsert_virtual_display(DisplayInfo {
            id: "cg-41".to_string(),
            name: "Snug Tablet".to_string(),
            x: 1280,
            y: 0,
            width: 2360,
            height: 1640,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        });
    runtime
        .capture_backend()
        .upsert_virtual_display(DisplayInfo {
            id: "cg-42".to_string(),
            name: "Snug Phone".to_string(),
            x: 3640,
            y: 0,
            width: 786,
            height: 1704,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: None,
        });

    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello_with_viewport(
        port,
        SessionMode::Control,
        Some(ClientViewportInfo {
            width: 393,
            height: 852,
            scale_factor: 3.0,
        }),
    )
    .await;

    match client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(
                info.active_display_id, "cg-42",
                "AuthResult.hostInfo must start directly on phone Snug display matching CtlHello.viewport"
            );
        }
        other => panic!("expected AuthResult ok=true with hostInfo, got {other:?}"),
    }

    let snap: SnugObservationSnapshot = serde_json::from_str(
        &std::fs::read_to_string(&snug_state_path).expect("read snug-observation.json on auth"),
    )
    .expect("parse snug-observation.json");
    assert_eq!(snap.active_display_id.as_deref(), Some("cg-42"));
    assert_eq!(
        snap.controllers[0].viewport,
        Some(ClientViewport {
            width: 393,
            height: 852,
            scale_factor: 3.0,
        })
    );

    // Frame #1 must already match cg-42 (786x1704), with zero initial wrong-display flash.
    let mut first_video_dims = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && first_video_dims.is_none() {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                first_video_dims = Some((hdr.width, hdr.height));
            }
        }
    }
    assert_eq!(
        first_video_dims,
        Some((786, 1704)),
        "first video frame must come directly from cg-42 (786x1704)"
    );

    // Sending identical ClientViewport afterwards must not trigger a DisplayChanged jump.
    client
        .send_control(&DirectControlMsg::ClientViewport {
            width: 393,
            height: 852,
            scale_factor: 3.0,
        })
        .await;
    client
        .send_control(&DirectControlMsg::Ping { ts: 9001.0 })
        .await;
    let mut saw_display_changed = false;
    loop {
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(2))
            .await
            .expect("await Pong");
        if ch == CHAN_VIDEO {
            let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
        } else if ch == CHAN_CONTROL {
            match decode_json_slice::<DirectControlMsg>(&body).unwrap() {
                DirectControlMsg::DisplayChanged { .. } => {
                    saw_display_changed = true;
                }
                DirectControlMsg::Pong { ts } if (ts - 9001.0).abs() < f64::EPSILON => {
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(
        !saw_display_changed,
        "identical ClientViewport after CtlHello.viewport must not emit redundant DisplayChanged"
    );

    client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_25_fake_audio_streams_chan_audio_and_stops_on_set_audio_mute() {
    let dir = TempTestDir::new("t25-fake-audio");
    let mut cfg = make_test_config(&dir);
    cfg.fake_capture = true;
    cfg.share_audio = true;
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    match client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: Some(perms),
            host_info: Some(info),
            ..
        } => {
            assert!(perms.audio, "Control session should have audio permission");
            assert!(info.permissions.audio, "HostInfo permissions.audio must be true");
            assert!(info.audio, "HostInfo.audio must be true by default");
        }
        other => panic!("expected AuthResult ok=true with HostInfo, got {other:?}"),
    }

    // 1. Collect encrypted CHAN_AUDIO IMA ADPCM packets and verify valid 48kHz stereo waveform.
    let mut audio_packets = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && audio_packets.len() < 4 {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_AUDIO {
                audio_packets.push(body);
            }
        }
    }
    assert!(
        audio_packets.len() >= 4,
        "expected >= 4 CHAN_AUDIO packets, got {}",
        audio_packets.len()
    );

    let mut prev_seq: Option<u16> = None;
    for pkt in &audio_packets {
        let (hdr, payload) = AudioFrameHeader::decode(pkt).expect("decode AudioFrameHeader");
        assert_eq!(hdr.codec, AUDIO_CODEC_IMA_ADPCM);
        assert_eq!(hdr.channels, 2);
        assert_eq!(hdr.sample_rate, 48_000);
        assert_eq!(hdr.frame_count, 960);
        if let Some(p) = prev_seq {
            assert_eq!(hdr.seq, p.wrapping_add(1), "audio seq must increment");
        }
        prev_seq = Some(hdr.seq);

        let pcm = decode_ima_adpcm_stereo(payload, usize::from(hdr.frame_count))
            .expect("decode IMA ADPCM stereo");
        assert_eq!(pcm.len(), 960 * 2);
        let peak = pcm.iter().map(|&s| s.saturating_abs()).max().unwrap_or(0);
        assert!(
            peak > 3000,
            "decoded 440Hz fake audio waveform should have clear amplitude, got peak={peak}"
        );
    }

    // 2. Mute via SetAudio { enabled: false } -> CHAN_AUDIO packets must stop.
    client
        .send_control(&DirectControlMsg::SetAudio { enabled: false })
        .await;
    // Barrier-sync with Ping/Pong so the host has processed SetAudio before draining.
    client
        .send_control(&DirectControlMsg::Ping { ts: 2501.0 })
        .await;
    let barrier_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        assert!(
            tokio::time::Instant::now() < barrier_deadline,
            "timed out waiting for Pong after mute"
        );
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_CONTROL {
                if let DirectControlMsg::Pong { ts } = decode_json_slice(&body).unwrap() {
                    if (ts - 2501.0).abs() < f64::EPSILON {
                        break;
                    }
                }
            }
        }
    }

    // Drain any packets queued before Pong and verify silence window receives 0 CHAN_AUDIO packets.
    let quiet_deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    let mut muted_audio_count = 0usize;
    while tokio::time::Instant::now() < quiet_deadline {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(80)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_AUDIO {
                muted_audio_count += 1;
            }
        }
    }
    assert_eq!(
        muted_audio_count, 0,
        "must not receive CHAN_AUDIO packets while muted"
    );

    // 3. Unmute via SetAudio { enabled: true } -> CHAN_AUDIO packets resume cleanly!
    client
        .send_control(&DirectControlMsg::SetAudio { enabled: true })
        .await;
    let mut resumed_packets = 0usize;
    let resume_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < resume_deadline && resumed_packets < 3 {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_AUDIO {
                let (hdr, payload) = AudioFrameHeader::decode(&body).unwrap();
                assert_eq!(hdr.codec, AUDIO_CODEC_IMA_ADPCM);
                let pcm = decode_ima_adpcm_stereo(payload, usize::from(hdr.frame_count)).unwrap();
                assert_eq!(pcm.len(), 1920);
                resumed_packets += 1;
            }
        }
    }
    assert!(
        resumed_packets >= 3,
        "expected >= 3 CHAN_AUDIO packets after unmute, got {resumed_packets}"
    );

    client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_26_host_lock_gates_terminal_files_and_allows_terminal_unlock_not_view() {
    let dir = TempTestDir::new("t26-lock-gate");
    let cfg = make_test_config(&dir);
    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    runtime.set_simulated_screen_locked(true);
    runtime.set_simulated_unlock_password("unlock-secret-26");
    let pw = runtime.get_passwords().temp;
    let port = runtime.bound_port();

    // 1. SessionMode::Terminal connects while host is locked -> receives initial ScreenLockState { locked: true }.
    let mut term_client =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Terminal, "term26term260001")
            .await;
    assert!(matches!(
        term_client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    let init_lock = recv_control_until(&mut term_client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::ScreenLockState { .. })
    })
    .await
    .expect("Terminal session must receive initial ScreenLockState when locked");
    assert!(matches!(
        init_lock,
        DirectControlMsg::ScreenLockState {
            locked: true,
            can_unlock: true,
            ..
        }
    ));

    // TermOpen while locked must fail with TermReady { ok: false }.
    term_client
        .send_control(&DirectControlMsg::TermOpen {
            id: "locked-term".to_string(),
            cols: 80,
            rows: 24,
            cwd: None,
        })
        .await;
    let denied_term = recv_control_until(&mut term_client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::TermReady { id, .. } if id == "locked-term")
    })
    .await
    .expect("TermReady denied while locked");
    assert!(matches!(
        denied_term,
        DirectControlMsg::TermReady {
            ok: false,
            error: Some(_),
            ..
        }
    ));

    // SessionMode::View calling UnlockOs must still fail with permission_denied.
    let mut view_client =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::View, "view26view260002")
            .await;
    assert!(matches!(
        view_client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    view_client
        .send_control(&DirectControlMsg::UnlockOs {
            password: "unlock-secret-26".to_string(),
        })
        .await;
    let view_unlock_res = recv_control_until(&mut view_client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::UnlockOsResult { .. })
    })
    .await
    .expect("View UnlockOsResult");
    assert_eq!(
        view_unlock_res,
        DirectControlMsg::UnlockOsResult {
            ok: false,
            locked: true,
            remaining_attempts: 0,
            error: Some("permission_denied".to_string()),
        }
    );
    assert!(runtime.is_simulated_screen_locked());

    // Terminal session unlocks the host with valid simulated password -> ok: true, locked: false.
    term_client
        .send_control(&DirectControlMsg::UnlockOs {
            password: "unlock-secret-26".to_string(),
        })
        .await;
    let term_unlock_res = recv_control_until(&mut term_client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::UnlockOsResult { .. })
    })
    .await
    .expect("Terminal UnlockOsResult");
    assert_eq!(
        term_unlock_res,
        DirectControlMsg::UnlockOsResult {
            ok: true,
            locked: false,
            remaining_attempts: 3,
            error: None,
        }
    );
    assert!(!runtime.is_simulated_screen_locked());

    // Subsequent TermOpen succeeds with TermReady { ok: true }.
    term_client
        .send_control(&DirectControlMsg::TermOpen {
            id: "open-term".to_string(),
            cols: 80,
            rows: 24,
            cwd: None,
        })
        .await;
    let ok_term = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::TermReady { id, .. } if id == "open-term")
    })
    .await
    .expect("TermReady ok after unlock");
    assert!(matches!(
        ok_term,
        DirectControlMsg::TermReady { ok: true, .. }
    ));

    // 2. Locking the host while a terminal is already open closes the terminal (TermExit)
    //    and rejects FsList with FsListResult { error: Some(...) }.
    runtime.set_simulated_screen_locked(true);

    let exit_msg = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::TermExit { id, .. } if id == "open-term")
    })
    .await
    .expect("locking host must close already-open terminal with TermExit");
    assert!(matches!(
        exit_msg,
        DirectControlMsg::TermExit { id, .. } if id == "open-term"
    ));

    let mut file_client =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::File, "file26file260003")
            .await;
    assert!(matches!(
        file_client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    let file_init_lock = recv_control_until(&mut file_client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::ScreenLockState { .. })
    })
    .await
    .expect("File session must receive initial ScreenLockState when locked");
    assert!(matches!(
        file_init_lock,
        DirectControlMsg::ScreenLockState { locked: true, .. }
    ));

    file_client
        .send_control(&DirectControlMsg::FsList {
            req_id: "fs-locked-1".to_string(),
            path: None,
        })
        .await;
    let fs_res = recv_control_until(&mut file_client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::FsListResult { req_id, .. } if req_id == "fs-locked-1")
    })
    .await
    .expect("FsListResult while locked");
    assert!(matches!(
        fs_res,
        DirectControlMsg::FsListResult {
            result: None,
            error: Some(_),
            ..
        }
    ));

    term_client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    view_client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    file_client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_27_host_runtime_shutdown_does_not_auto_lock_even_with_always_policy() {
    let dir = TempTestDir::new("t27-shutdown-nolock");
    let mut cfg = make_test_config(&dir);
    cfg.auto_lock_on_disconnect = AutoLockPolicy::Always;
    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    let temp_pw = runtime.get_passwords().temp;
    let port = runtime.bound_port();

    let mut client =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "sd27client000001")
            .await;
    assert!(matches!(
        client.auth_with_password(&temp_pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    assert!(!runtime.is_simulated_screen_locked());

    // Shutting down the host runtime while a Control session is active must NOT auto-lock the OS.
    runtime.shutdown();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !runtime.is_simulated_screen_locked(),
        "HostRuntime::shutdown() must never trigger auto-lock on the local OS"
    );
}

#[tokio::test]
async fn test_28_smart_auto_privacy_curtain_and_auto_lock_policy_end_to_end() {
    let dir = TempTestDir::new("t28-auto-privacy-lock");
    let mut cfg = make_test_config(&dir);
    cfg.privacy_curtain_policy = Some(PrivacyCurtainPolicy::Auto);
    cfg.auto_lock_on_disconnect = AutoLockPolicy::Auto;
    cfg.resume_window = Duration::from_millis(300);
    cfg.drop_auto_lock_grace = Duration::from_millis(120);
    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    runtime
        .set_permanent_password(Some("perm-auto-test"))
        .expect("set permanent password");
    let port = runtime.bound_port();
    let temp_pw = runtime.get_passwords().temp;

    // 1. TempPassword while unlocked -> Auto privacy stays OFF and Auto lock does NOT lock on disconnect.
    runtime.set_simulated_screen_locked(false);
    let mut c_temp =
        EncryptedTestClient::connect_and_hello_with_client_id(port, SessionMode::Control, "c28-temp-0001")
            .await;
    match c_temp.auth_with_password(&temp_pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(info.privacy_curtain, Some(false));
        }
        other => panic!("unexpected TempPassword AuthResult: {other:?}"),
    }
    assert!(!runtime.virtual_display_status().privacy_curtain);
    c_temp
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = c_temp.ws.close(None).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!runtime.is_simulated_screen_locked());

    // 2. InteractiveApproval -> Auto privacy stays OFF even if host was locked, and Auto lock does not lock when unlocked.
    let mut ev_rx = runtime.subscribe_events();
    let mut c_appr = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "c28-appr-0002",
    )
    .await;
    c_appr.send_control(&DirectControlMsg::AuthApprove).await;
    let sid = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(HostRuntimeEvent::IncomingApproval { session_id, .. }) = ev_rx.recv().await {
                return session_id;
            }
        }
    })
    .await
    .expect("receive IncomingApproval");
    runtime.respond_approval(&sid, true);
    match recv_control_until(&mut c_appr, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::AuthResult { .. })
    })
    .await
    {
        Some(DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        }) => {
            assert_eq!(info.privacy_curtain, Some(false));
        }
        other => panic!("unexpected InteractiveApproval AuthResult: {other:?}"),
    }
    assert!(!runtime.virtual_display_status().privacy_curtain);
    c_appr
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = c_appr.ws.close(None).await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!runtime.is_simulated_screen_locked());

    // 3. Permanent password (UnattendedCredential) -> Auto privacy turns ON, survives AuthResume,
    //    and AutoLockPolicy::Auto locks before releasing curtain on explicit Hangup!
    let mut c_perm = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "c28-perm-0003",
    )
    .await;
    let resume_tok = match c_perm.auth_with_password("perm-auto-test").await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            resume_token: Some(tok),
            ..
        } => {
            assert_eq!(info.privacy_curtain, Some(true));
            tok
        }
        other => panic!("unexpected PermanentPassword AuthResult: {other:?}"),
    };
    assert!(runtime.virtual_display_status().privacy_curtain);

    // Network drop + AuthResume before grace keeps curtain ON without premature lock.
    drop(c_perm);
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(runtime.virtual_display_status().privacy_curtain);
    assert!(!runtime.is_simulated_screen_locked());

    let mut c_resumed = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "c28-perm-0003",
    )
    .await;
    match c_resumed.auth_with_resume(&resume_tok).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(info.privacy_curtain, Some(true));
        }
        other => panic!("unexpected AuthResume AuthResult: {other:?}"),
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!runtime.is_simulated_screen_locked());
    assert!(runtime.virtual_display_status().privacy_curtain);

    // Explicit Hangup locks and releases curtain.
    c_resumed
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = c_resumed.ws.close(None).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline
        && (!runtime.is_simulated_screen_locked() || runtime.virtual_display_status().privacy_curtain)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime.is_simulated_screen_locked());
    assert!(!runtime.virtual_display_status().privacy_curtain);

    runtime.shutdown();
}

#[tokio::test]
async fn test_29_text_input_focus_probe_gating_and_encrypted_delivery() {
    let dir = TempTestDir::new("t29-text-focus");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start HostRuntime");
    let port = runtime.bound_port();
    let temp_pw = runtime.get_passwords().temp;

    let expected_rect = NormalizedRect {
        x: 0.2,
        y: 0.3,
        width: 0.4,
        height: 0.04,
    };
    runtime.set_simulated_text_focus(Some(TextFocusProbeResult {
        editable: true,
        element_id: Some("ax:999:AXTextField:200:300:400x40".to_string()),
        caret_rect: Some(expected_rect),
    }));

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client.auth_with_password(&temp_pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. With text_focus: false, left-click tap must NOT emit TextInputFocus.
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: false,
            h264_codec: false,
            max_inflight: 4,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: None,
        })
        .await;
    client
        .send_input(&InputEvent::MouseMove { x: 0.35, y: 0.32 })
        .await;
    client.send_input(&InputEvent::MouseDown { b: 0 }).await;
    client.send_input(&InputEvent::MouseUp { b: 0 }).await;

    let unexpected = recv_control_until(&mut client, Duration::from_millis(280), |m| {
        matches!(m, DirectControlMsg::TextInputFocus { .. })
    })
    .await;
    assert!(
        unexpected.is_none(),
        "TextInputFocus must NOT be sent when text_focus capability is false"
    );

    // 2. Enable text_focus: true -> drag (> 0.04 norm distance) must NOT emit TextInputFocus.
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: false,
            h264_codec: false,
            max_inflight: 4,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: true,
            output_scale_permille: None,
        })
        .await;
    client
        .send_input(&InputEvent::MouseMove { x: 0.2, y: 0.2 })
        .await;
    client.send_input(&InputEvent::MouseDown { b: 0 }).await;
    client
        .send_input(&InputEvent::MouseMove { x: 0.35, y: 0.2 })
        .await;
    client.send_input(&InputEvent::MouseUp { b: 0 }).await;

    let drag_msg = recv_control_until(&mut client, Duration::from_millis(280), |m| {
        matches!(m, DirectControlMsg::TextInputFocus { .. })
    })
    .await;
    assert!(
        drag_msg.is_none(),
        "drag > 0.04 normalized distance must NOT trigger TextInputFocus"
    );

    // 3. Tap-like left-click md(0) -> mu(0) delivers TextInputFocus { editable: true, ... }.
    client
        .send_input(&InputEvent::MouseMove { x: 0.35, y: 0.32 })
        .await;
    client.send_input(&InputEvent::MouseDown { b: 0 }).await;
    client.send_input(&InputEvent::MouseUp { b: 0 }).await;

    let focus_msg = recv_control_until(&mut client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::TextInputFocus { .. })
    })
    .await
    .expect("expected TextInputFocus after tap with text_focus=true");
    assert_eq!(
        focus_msg,
        DirectControlMsg::TextInputFocus {
            editable: true,
            element_id: Some("ax:999:AXTextField:200:300:400x40".to_string()),
            caret_rect: Some(expected_rect),
        }
    );

    // 4. Simulated non-editable focus delivers TextInputFocus { editable: false, ... } after sample #2.
    runtime.set_simulated_text_focus(None);
    client.send_input(&InputEvent::MouseDown { b: 0 }).await;
    client.send_input(&InputEvent::MouseUp { b: 0 }).await;

    let blur_msg = recv_control_until(&mut client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::TextInputFocus { .. })
    })
    .await
    .expect("expected TextInputFocus editable=false after tap on non-editable region");
    assert_eq!(
        blur_msg,
        DirectControlMsg::TextInputFocus {
            editable: false,
            element_id: None,
            caret_rect: None,
        }
    );

    runtime.shutdown();
}

#[tokio::test]
async fn test_30_share_audio_off_on_restores_audio_and_resume_preserves_mute() {
    let dir = TempTestDir::new("t30-share-audio-toggle");
    let mut cfg = make_test_config(&dir);
    cfg.fake_capture = true;
    cfg.share_audio = true;
    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    let resume_token = match client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            resume_token: Some(tok),
            ..
        } => {
            assert!(info.audio, "initial HostInfo.audio must be true");
            tok
        }
        other => panic!("expected AuthResult ok=true with resume_token, got {other:?}"),
    };

    // 1. Toggle host share_audio OFF -> HostInfo { audio: false } and CHAN_AUDIO stops.
    runtime.update_config(HostConfigPatch {
        share_audio: Some(false),
        ..HostConfigPatch::default()
    });
    let off_info = recv_control_until(&mut client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::HostInfo(info) if !info.audio && !info.permissions.audio)
    })
    .await;
    assert!(
        off_info.is_some(),
        "expected HostInfo with audio=false when share_audio toggled OFF"
    );

    // 2. Toggle host share_audio ON -> HostInfo { audio: true } and CHAN_AUDIO packets resume!
    runtime.update_config(HostConfigPatch {
        share_audio: Some(true),
        ..HostConfigPatch::default()
    });
    let on_info = recv_control_until(&mut client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::HostInfo(info) if info.audio && info.permissions.audio)
    })
    .await;
    assert!(
        on_info.is_some(),
        "expected HostInfo with audio=true when share_audio toggled back ON"
    );

    let mut restored_audio = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && restored_audio < 3 {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
            } else if ch == CHAN_AUDIO {
                restored_audio += 1;
            }
        }
    }
    assert!(
        restored_audio >= 3,
        "expected >= 3 CHAN_AUDIO packets after share_audio OFF->ON, got {restored_audio}"
    );

    // 3. Controller explicitly mutes via SetAudio { enabled: false }, drops connection, and AuthResumes.
    client
        .send_control(&DirectControlMsg::SetAudio { enabled: false })
        .await;
    client
        .send_control(&DirectControlMsg::Ping { ts: 3001.0 })
        .await;
    let _ = recv_control_until(&mut client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::Pong { ts } if (*ts - 3001.0).abs() < f64::EPSILON)
    })
    .await;
    // Drop TCP without Hangup so resume token remains valid.
    drop(client);
    tokio::time::sleep(Duration::from_millis(80)).await;

    let mut resumed_client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    resumed_client
        .send_control(&DirectControlMsg::AuthResume {
            token: resume_token,
        })
        .await;
    let resumed_auth = recv_control_until(&mut resumed_client, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::AuthResult { .. })
    })
    .await
    .expect("expected AuthResult on AuthResume");
    match resumed_auth {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert!(
                info.permissions.audio,
                "host audio permission should still be true"
            );
            assert!(
                !info.audio,
                "AuthResume must preserve controller's explicit mute choice (audio=false)"
            );
        }
        other => panic!("expected AuthResult ok=true on AuthResume, got {other:?}"),
    }

    resumed_client
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = resumed_client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_31_single_active_control_session_auto_preemption_and_seamless_privacy_handoff() {
    let dir = TempTestDir::new("t31-control-preempt");
    let mut cfg = make_test_config(&dir);
    cfg.privacy_curtain_policy = Some(PrivacyCurtainPolicy::Auto);
    cfg.auto_lock_on_disconnect = AutoLockPolicy::Auto;
    cfg.temp_password_policy = TempPasswordPolicy::AfterSession;
    cfg.resume_window = Duration::from_secs(60);
    cfg.drop_auto_lock_grace = Duration::from_millis(120);

    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    runtime
        .set_permanent_password(Some("perm-preempt-31"))
        .expect("set permanent password");
    runtime.set_simulated_screen_locked(true);
    runtime.set_simulated_unlock_password("unlock-31");
    let port = runtime.bound_port();
    let temp_pw = runtime.get_passwords().temp;
    let mut ev_rx = runtime.subscribe_events();

    // 1. Device A connects in SessionMode::Control with temp password while screen is locked ->
    //    Smart Auto Privacy Curtain activates immediately.
    let mut dev_a = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "dev-a-3100000001",
    )
    .await;
    let tok_a = match dev_a.auth_with_password(&temp_pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            resume_token: Some(tok),
            ..
        } => {
            assert_eq!(info.privacy_curtain, Some(true));
            tok
        }
        other => panic!("expected AuthResult ok=true for dev A, got {other:?}"),
    };
    assert!(runtime.virtual_display_status().privacy_curtain);

    // Device A unlocks the host OS (screen is now unlocked, Privacy Curtain remains ON).
    dev_a
        .send_control(&DirectControlMsg::UnlockOs {
            password: "unlock-31".to_string(),
        })
        .await;
    let unlock_res = recv_control_until(&mut dev_a, Duration::from_secs(2), |m| {
        matches!(m, DirectControlMsg::UnlockOsResult { ok: true, .. })
    })
    .await;
    assert!(
        unlock_res.is_some(),
        "Device A must unlock simulated OS screen"
    );
    assert!(!runtime.is_simulated_screen_locked());
    assert!(runtime.virtual_display_status().privacy_curtain);

    // Viewer V and Terminal T connect and coexist with Device A (neither preempts A).
    let mut view_v = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::View,
        "view-v-310000002",
    )
    .await;
    assert!(matches!(
        view_v.auth_with_password("perm-preempt-31").await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    let mut term_t = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Terminal,
        "term-t-310000003",
    )
    .await;
    assert!(matches!(
        term_t.auth_with_password("perm-preempt-31").await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    let active_sessions = runtime.list_sessions();
    assert_eq!(
        active_sessions.len(),
        3,
        "A (Control), V (View), and T (Terminal) must all coexist"
    );

    // Refresh Device A liveness and drain buffered media frames right before Device B preempts A
    // so heavy parallel CI load cannot trip the 20s idle watchdog prior to preemption.
    dev_a
        .send_control(&DirectControlMsg::Ping { ts: 3100.0 })
        .await;
    assert!(
        recv_control_until(&mut dev_a, Duration::from_secs(5), |m| {
            matches!(m, DirectControlMsg::Pong { ts } if (*ts - 3100.0).abs() < f64::EPSILON)
        })
        .await
        .is_some(),
        "Device A must remain alive alongside View V and Terminal T prior to Control preemption"
    );

    // Drain events before Device B connects so we can verify zero curtain drops during preemption.
    while ev_rx.try_recv().is_ok() {}

    // 2. Device B connects in SessionMode::Control while host is now unlocked.
    let mut dev_b = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "dev-b-3100000004",
    )
    .await;
    match dev_b.auth_with_password("perm-preempt-31").await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(
                info.privacy_curtain,
                Some(true),
                "Device B must inherit active Privacy Curtain seamlessly"
            );
        }
        other => panic!("expected AuthResult ok=true for dev B, got {other:?}"),
    }

    // Device A promptly receives Hangup { reason: Some("session_preempted") } and its WS closes.
    let mut got_preempt_hangup = false;
    let mut dev_a_ws_closed = false;
    let preempt_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < preempt_deadline {
        let rem = preempt_deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, dev_a.ws.next()).await {
            Ok(Some(Ok(Message::Binary(raw)))) => {
                let (ch, body) = dev_a.rx.open(&raw).expect("decrypt dev_a frame");
                if ch == CHAN_CONTROL {
                    if let Ok(DirectControlMsg::Hangup { reason }) =
                        decode_json_slice::<DirectControlMsg>(&body)
                    {
                        if reason.as_deref() == Some("session_preempted") {
                            got_preempt_hangup = true;
                        }
                    }
                }
            }
            Ok(Some(Ok(Message::Ping(_))) | Some(Ok(Message::Pong(_)))) => continue,
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => {
                dev_a_ws_closed = true;
                break;
            }
            Ok(Some(Ok(other))) => panic!("unexpected frame on dev_a: {other:?}"),
            Err(_) => break,
        }
    }
    assert!(
        got_preempt_hangup,
        "Device A must receive Hangup {{ reason: Some(\"session_preempted\") }}"
    );
    assert!(
        dev_a_ws_closed,
        "Device A WebSocket must close after preemption Hangup"
    );

    // Wait for A's cleanup_session to finish removing A from runtime.list_sessions().
    let cleanup_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < cleanup_deadline {
        let sessions = runtime.list_sessions();
        if sessions.len() == 3 && sessions.iter().all(|s| s.controller.id != "dev-a-3100000001") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let post_preempt_sessions = runtime.list_sessions();
    assert_eq!(post_preempt_sessions.len(), 3);
    assert!(post_preempt_sessions
        .iter()
        .any(|s| s.controller.id == "dev-b-3100000004" && s.mode == SessionMode::Control));
    assert!(post_preempt_sessions
        .iter()
        .any(|s| s.controller.id == "view-v-310000002" && s.mode == SessionMode::View));
    assert!(post_preempt_sessions
        .iter()
        .any(|s| s.controller.id == "term-t-310000003" && s.mode == SessionMode::Terminal));

    // V and T remain connected and responsive!
    view_v
        .send_control(&DirectControlMsg::Ping { ts: 3101.0 })
        .await;
    assert!(
        recv_control_until(&mut view_v, Duration::from_secs(2), |m| {
            matches!(m, DirectControlMsg::Pong { ts } if (*ts - 3101.0).abs() < f64::EPSILON)
        })
        .await
        .is_some(),
        "View session V must remain alive and responsive after Control preemption"
    );
    term_t
        .send_control(&DirectControlMsg::Ping { ts: 3102.0 })
        .await;
    assert!(
        recv_control_until(&mut term_t, Duration::from_secs(2), |m| {
            matches!(m, DirectControlMsg::Pong { ts } if (*ts - 3102.0).abs() < f64::EPSILON)
        })
        .await
        .is_some(),
        "Terminal session T must remain alive and responsive after Control preemption"
    );

    // Screen did NOT auto-lock, Privacy Curtain stayed continuously ON (zero drop events),
    // and AfterSession temp-password rotation is deferred while B is actively controlling.
    assert!(!runtime.is_simulated_screen_locked());
    assert!(runtime.virtual_display_status().privacy_curtain);
    assert_eq!(
        runtime.get_passwords().temp, temp_pw,
        "temp password must NOT rotate mid-takeover while B is controlling"
    );
    while let Ok(ev) = ev_rx.try_recv() {
        assert!(
            !matches!(ev, HostRuntimeEvent::PrivacyCurtainChanged { enabled: false }),
            "Privacy Curtain must NOT flicker OFF during control session preemption: {ev:?}"
        );
    }

    // Device A's old resume_token is revoked (AuthResume must be rejected).
    let mut dev_a_resume = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "dev-a-3100000001",
    )
    .await;
    match dev_a_resume.auth_with_resume(&tok_a).await {
        DirectControlMsg::AuthResult {
            ok: false,
            reason: Some(AuthFailReason::Rejected),
            ..
        } => {}
        other => panic!("preempted Device A resume token must be rejected, got {other:?}"),
    }
    let _ = dev_a_resume.ws.close(None).await;
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(runtime.has_active_control_sessions());
    assert!(!runtime.is_simulated_screen_locked());
    assert!(runtime.virtual_display_status().privacy_curtain);

    // 3. When Device B disconnects explicitly, inherited was_locked_on_connect and
    //    unattended_curtain_activated trigger auto-lock, clean curtain release, and deferred temp-pw rotation.
    dev_b
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = dev_b.ws.close(None).await;

    let end_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < end_deadline
        && (!runtime.is_simulated_screen_locked()
            || runtime.virtual_display_status().privacy_curtain
            || runtime.get_passwords().temp == temp_pw)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        runtime.is_simulated_screen_locked(),
        "host must auto-lock on Device B disconnect via inherited lock/curtain context"
    );
    assert!(
        !runtime.virtual_display_status().privacy_curtain,
        "privacy curtain must release cleanly after Device B disconnect"
    );
    assert_ne!(
        runtime.get_passwords().temp,
        temp_pw,
        "deferred AfterSession temp password rotation must run once Control becomes idle"
    );

    view_v
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    term_t
        .send_control(&DirectControlMsg::Hangup { reason: None })
        .await;
    let _ = view_v.ws.close(None).await;
    let _ = term_t.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_32_terminal_pty_injects_gpg_tty_and_iwr_session_env_vars() {
    let dir = TempTestDir::new("t32-pty-env");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Terminal,
        "term-env-3200001",
    )
    .await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    client
        .send_control(&DirectControlMsg::TermOpen {
            id: "env-1".to_string(),
            cols: 80,
            rows: 24,
            cwd: None,
        })
        .await;
    let ready = recv_control_until(&mut client, Duration::from_secs(5), |m| {
        matches!(m, DirectControlMsg::TermReady { id, ok: true, .. } if id == "env-1")
    })
    .await;
    assert!(ready.is_some(), "expected TermReady ok=true for env-1");

    #[cfg(unix)]
    {
        let frame = TerminalDataHeader {
            id: "env-1".to_string(),
        }
        .encode_frame(b"echo \"IWRENV=${IWR_TERMINAL}|${IWR_SESSION_MODE}|${GPG_TTY}:END\"\n")
        .expect("encode terminal echo frame");
        let ct = client
            .tx
            .seal(CHAN_TERMINAL, &frame)
            .expect("seal terminal stdin");
        client
            .ws
            .send(Message::Binary(ct))
            .await
            .expect("send terminal stdin");

        let mut out_buf = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut parsed: Option<(String, String, String)> = None;
        while tokio::time::Instant::now() < deadline && parsed.is_none() {
            if let Some((CHAN_TERMINAL, payload)) =
                client.recv_decrypted(Duration::from_millis(400)).await
            {
                let (_, raw_bytes) = TerminalDataHeader::decode(&payload).unwrap();
                out_buf.push_str(&String::from_utf8_lossy(raw_bytes));
                for seg in out_buf.split("IWRENV=").skip(1) {
                    if let Some((body, _)) = seg.split_once(":END") {
                        let parts: Vec<&str> = body.trim().split('|').collect();
                        if parts.len() == 3 && !parts[0].contains('$') && !parts[0].contains('{') {
                            parsed = Some((
                                parts[0].to_string(),
                                parts[1].to_string(),
                                parts[2].to_string(),
                            ));
                            break;
                        }
                    }
                }
            }
        }
        let (iwr_term, iwr_mode, gpg_tty) = parsed.expect("parse ENV output from PTY");
        assert_eq!(iwr_term, "1");
        assert_eq!(iwr_mode, "terminal");
        assert!(
            gpg_tty.starts_with("/dev/"),
            "expected GPG_TTY to start with /dev/, got {gpg_tty:?}"
        );
    }

    let _ = client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_33_host_auth_dialog_terminal_capture_scoped_interaction_and_view_gate() {
    let dir = TempTestDir::new("t33-auth-dialog");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut term_client = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Terminal,
        "term-auth-330001",
    )
    .await;
    assert!(matches!(
        term_client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    let pw2 = runtime.get_passwords().temp;
    let mut view_client = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::View,
        "view-auth-330002",
    )
    .await;
    assert!(matches!(
        view_client.auth_with_password(&pw2).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // Trigger simulated macOS system auth dialog.
    runtime.set_simulated_auth_dialog(Some(DetectedAuthDialog {
        dialog_id: 901,
        owner: "coreautha".to_string(),
        x: 100,
        y: 120,
        width: 420,
        height: 260,
    }));

    // Terminal session receives HostAuthDialogState with valid cropped JPEG bytes.
    let active_msg = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogState { active: true, .. }
        )
    })
    .await
    .expect("terminal client must receive HostAuthDialogState active=true");
    match active_msg {
        DirectControlMsg::HostAuthDialogState {
            active,
            dialog_id,
            owner,
            width,
            height,
            image_jpeg_base64,
            can_interact,
            screen_recording_permitted,
        } => {
            assert!(active);
            assert_eq!(dialog_id, Some(901));
            assert_eq!(owner.as_deref(), Some("coreautha"));
            assert_eq!(width, Some(420));
            assert_eq!(height, Some(260));
            assert!(can_interact);
            assert_eq!(screen_recording_permitted, Some(true));
            let b64 = image_jpeg_base64.expect("expected JPEG base64 snapshot");
            let jpeg = decode_base64(&b64).expect("valid base64 JPEG");
            assert!(jpeg.len() > 16);
            assert_eq!(&jpeg[..2], &[0xff, 0xd8], "JPEG SOI must be FF D8");
            assert_eq!(
                &jpeg[jpeg.len() - 2..],
                &[0xff, 0xd9],
                "JPEG EOI must be FF D9"
            );
        }
        other => panic!("unexpected control message: {other:?}"),
    }

    // View session must NOT receive HostAuthDialogState, and its action must be rejected.
    view_client
        .send_control(&DirectControlMsg::Ping { ts: 3301.0 })
        .await;
    let view_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut saw_view_pong = false;
    while tokio::time::Instant::now() < view_deadline && !saw_view_pong {
        if let Some((CHAN_CONTROL, body)) = view_client
            .recv_decrypted(Duration::from_millis(300))
            .await
        {
            if let Ok(msg) = decode_json_slice::<DirectControlMsg>(&body) {
                assert!(
                    !matches!(msg, DirectControlMsg::HostAuthDialogState { .. }),
                    "SessionMode::View must never receive HostAuthDialogState"
                );
                if matches!(msg, DirectControlMsg::Pong { ts } if (ts - 3301.0).abs() < f64::EPSILON)
                {
                    saw_view_pong = true;
                }
            }
        }
    }
    assert!(saw_view_pong, "expected Pong on view client");

    let ops_before_view = runtime.recorded_input_ops().len();
    view_client
        .send_control(&DirectControlMsg::HostAuthDialogAction {
            req_id: "view-act-1".to_string(),
            dialog_id: Some(901),
            op: HostAuthDialogOp::Click { nx: 0.5, ny: 0.5 },
        })
        .await;
    let view_res = recv_control_until(&mut view_client, Duration::from_secs(2), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogActionResult { req_id, .. } if req_id == "view-act-1"
        )
    })
    .await
    .expect("view action rejection result");
    assert_eq!(
        view_res,
        DirectControlMsg::HostAuthDialogActionResult {
            req_id: "view-act-1".to_string(),
            ok: false,
            active: false,
            error: Some("permission_denied".to_string()),
        }
    );
    assert_eq!(runtime.recorded_input_ops().len(), ops_before_view);

    // Terminal session executes Click, SubmitText, and Key(Escape) bounded to dialog rect.
    let ops_before_term = runtime.recorded_input_ops().len();
    term_client
        .send_control(&DirectControlMsg::HostAuthDialogAction {
            req_id: "term-click-1".to_string(),
            dialog_id: Some(901),
            op: HostAuthDialogOp::Click { nx: 0.5, ny: 0.5 },
        })
        .await;
    let click_res = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogActionResult { req_id, .. } if req_id == "term-click-1"
        )
    })
    .await
    .expect("click result");
    assert_eq!(
        click_res,
        DirectControlMsg::HostAuthDialogActionResult {
            req_id: "term-click-1".to_string(),
            ok: true,
            active: true,
            error: None,
        }
    );

    term_client
        .send_control(&DirectControlMsg::HostAuthDialogAction {
            req_id: "term-text-1".to_string(),
            dialog_id: Some(901),
            op: HostAuthDialogOp::SubmitText {
                text: "p@ss".to_string(),
                press_enter: true,
            },
        })
        .await;
    let text_res = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogActionResult { req_id, .. } if req_id == "term-text-1"
        )
    })
    .await
    .expect("submitText result");
    assert_eq!(
        text_res,
        DirectControlMsg::HostAuthDialogActionResult {
            req_id: "term-text-1".to_string(),
            ok: true,
            active: true,
            error: None,
        }
    );

    term_client
        .send_control(&DirectControlMsg::HostAuthDialogAction {
            req_id: "term-key-1".to_string(),
            dialog_id: Some(901),
            op: HostAuthDialogOp::Key {
                key: HostAuthDialogKey::Escape,
            },
        })
        .await;
    let key_res = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogActionResult { req_id, .. } if req_id == "term-key-1"
        )
    })
    .await
    .expect("key result");
    assert_eq!(
        key_res,
        DirectControlMsg::HostAuthDialogActionResult {
            req_id: "term-key-1".to_string(),
            ok: true,
            active: true,
            error: None,
        }
    );

    let new_ops = &runtime.recorded_input_ops()[ops_before_term..];
    assert!(new_ops.iter().any(|op| matches!(
        op,
        RecordedInputOp::MoveAbs { x, y, .. } if (100..=519).contains(x) && (120..=379).contains(y)
    )));
    assert!(new_ops
        .contains(&RecordedInputOp::MouseButton { button: 0, down: true }));
    assert!(new_ops
        .contains(&RecordedInputOp::MouseButton { button: 0, down: false }));
    assert!(new_ops.contains(&RecordedInputOp::TypeText {
        text: "p@ss".to_string()
    }));
    assert!(new_ops.contains(&RecordedInputOp::Key {
        code: "Enter".to_string(),
        down: true
    }));
    assert!(new_ops.contains(&RecordedInputOp::Key {
        code: "Escape".to_string(),
        down: true
    }));

    // Control session connecting while dialog is active immediately receives HostAuthDialogState.
    let pw3 = runtime.get_passwords().temp;
    let mut ctrl_client = EncryptedTestClient::connect_and_hello_with_client_id(
        port,
        SessionMode::Control,
        "ctrl-auth-330003",
    )
    .await;
    assert!(matches!(
        ctrl_client.auth_with_password(&pw3).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    let ctrl_initial_dialog = recv_control_until(&mut ctrl_client, Duration::from_secs(3), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogState {
                active: true,
                dialog_id: Some(901),
                ..
            }
        )
    })
    .await;
    assert!(
        ctrl_initial_dialog.is_some(),
        "Control session connecting while dialog is active must immediately receive HostAuthDialogState"
    );
    let _ = ctrl_client.ws.close(None).await;

    // Clearing dialog pushes active=false and rejects subsequent click with dialog_closed.
    runtime.set_simulated_auth_dialog(None);
    let closed_state = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogState { active: false, .. }
        )
    })
    .await
    .expect("terminal client receives active=false when dialog closes");
    assert_eq!(
        closed_state,
        DirectControlMsg::HostAuthDialogState {
            active: false,
            dialog_id: None,
            owner: None,
            width: None,
            height: None,
            image_jpeg_base64: None,
            can_interact: true,
            screen_recording_permitted: Some(true),
        }
    );

    let ops_after_close = runtime.recorded_input_ops().len();
    term_client
        .send_control(&DirectControlMsg::HostAuthDialogAction {
            req_id: "term-click-closed".to_string(),
            dialog_id: Some(901),
            op: HostAuthDialogOp::Click { nx: 0.5, ny: 0.5 },
        })
        .await;
    let closed_res = recv_control_until(&mut term_client, Duration::from_secs(3), |m| {
        matches!(
            m,
            DirectControlMsg::HostAuthDialogActionResult { req_id, .. }
                if req_id == "term-click-closed"
        )
    })
    .await
    .expect("closed dialog action result");
    assert_eq!(
        closed_res,
        DirectControlMsg::HostAuthDialogActionResult {
            req_id: "term-click-closed".to_string(),
            ok: false,
            active: false,
            error: Some("dialog_closed".to_string()),
        }
    );
    assert_eq!(runtime.recorded_input_ops().len(), ops_after_close);

    let _ = view_client.ws.close(None).await;
    let _ = term_client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_26_snug_clarity_app_launcher_and_workbench_actions_roundtrip() {
    let dir = TempTestDir::new("t26-snug-app-launcher");
    let mut cfg = make_test_config(&dir);
    cfg.temp_password_policy = TempPasswordPolicy::Manual;

    let runtime = HostRuntime::start(cfg).expect("start HostRuntime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. View-mode session sees app_launcher capability, but AppList / AppLaunch are rejected.
    let mut view_client = EncryptedTestClient::connect_and_hello(port, SessionMode::View).await;
    match view_client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(
                info.capabilities.as_ref().and_then(|c| c.app_launcher),
                Some(true)
            );
        }
        other => panic!("unexpected View AuthResult: {other:?}"),
    }
    view_client
        .send_control(&DirectControlMsg::AppList {
            req_id: "view-apps".to_string(),
        })
        .await;
    let view_list_res = recv_control_until(&mut view_client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::AppListResult { req_id, .. } if req_id == "view-apps")
    })
    .await
    .expect("AppListResult for View");
    assert_eq!(
        view_list_res,
        DirectControlMsg::AppListResult {
            req_id: "view-apps".to_string(),
            apps: None,
            error: Some("permission_denied".to_string()),
        }
    );

    view_client
        .send_control(&DirectControlMsg::AppLaunch {
            req_id: "view-launch".to_string(),
            app_id: "sys-explorer".to_string(),
        })
        .await;
    let view_launch_res = recv_control_until(&mut view_client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::AppLaunchResult { req_id, .. } if req_id == "view-launch")
    })
    .await
    .expect("AppLaunchResult for View");
    assert_eq!(
        view_launch_res,
        DirectControlMsg::AppLaunchResult {
            req_id: "view-launch".to_string(),
            app_id: "sys-explorer".to_string(),
            ok: false,
            window_id: None,
            error: Some("permission_denied".to_string()),
        }
    );
    let _ = view_client.ws.close(None).await;

    // 2. Control-mode session tests clarity presets (Readable 1080x1900 -> Sharpest 1320x2322).
    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    match client.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(
                info.capabilities.as_ref().and_then(|c| c.app_launcher),
                Some(true)
            );
        }
        other => panic!("unexpected Control AuthResult: {other:?}"),
    }

    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: None,
            height: None,
            scale_factor: None,
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: Some(VirtualDisplayClarity::Readable),
        })
        .await;
    let mut saw_readable = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_readable {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if hdr.width == 1080 && hdr.height == 1900 {
                    saw_readable = true;
                }
            }
        }
    }
    assert!(saw_readable, "Readable Phone preset must stream 1080x1900");

    client
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Resize,
            width: None,
            height: None,
            scale_factor: None,
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: Some(VirtualDisplayClarity::Sharpest),
        })
        .await;
    let mut saw_sharpest = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !saw_sharpest {
        if let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(300)).await {
            if ch == CHAN_VIDEO {
                let (hdr, _) = VideoFrameHeader::decode(&body).unwrap();
                client
                    .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                    .await;
                if hdr.width == 1320 && hdr.height == 2322 {
                    saw_sharpest = true;
                }
            }
        }
    }
    assert!(saw_sharpest, "Sharpest Phone preset must stream 1320x2322");

    // 3. AppList returns simulated apps; arbitrary app_id is rejected; allowlisted launch spawns window.
    client
        .send_control(&DirectControlMsg::AppList {
            req_id: "apps-1".to_string(),
        })
        .await;
    let apps = match recv_control_until(&mut client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::AppListResult { req_id, .. } if req_id == "apps-1")
    })
    .await
    .expect("AppListResult")
    {
        DirectControlMsg::AppListResult {
            apps: Some(apps),
            error: None,
            ..
        } => apps,
        other => panic!("expected AppListResult with apps, got {other:?}"),
    };
    assert!(!apps.is_empty());

    // Arbitrary / unallowlisted app_id must fail cleanly.
    client
        .send_control(&DirectControlMsg::AppLaunch {
            req_id: "bad-launch".to_string(),
            app_id: "C:\\Windows\\System32\\cmd.exe".to_string(),
        })
        .await;
    let bad_res = recv_control_until(&mut client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::AppLaunchResult { req_id, .. } if req_id == "bad-launch")
    })
    .await
    .expect("bad AppLaunchResult");
    match bad_res {
        DirectControlMsg::AppLaunchResult {
            ok: false,
            window_id: None,
            error: Some(err),
            ..
        } => assert!(err.contains("disallowed")),
        other => panic!("expected disallowed AppLaunchResult, got {other:?}"),
    }

    // Launch allowlisted app.
    let target_app_id = apps[0].id.clone();
    client
        .send_control(&DirectControlMsg::AppLaunch {
            req_id: "ok-launch".to_string(),
            app_id: target_app_id.clone(),
        })
        .await;
    let launched_win_id = match recv_control_until(&mut client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::AppLaunchResult { req_id, .. } if req_id == "ok-launch")
    })
    .await
    .expect("ok AppLaunchResult")
    {
        DirectControlMsg::AppLaunchResult {
            app_id,
            ok: true,
            window_id: Some(win_id),
            error: None,
            ..
        } => {
            assert_eq!(app_id, target_app_id);
            win_id
        }
        other => panic!("expected ok AppLaunchResult with window_id, got {other:?}"),
    };

    // 4. Exercise SnugFit, Restore, and Close via WindowAction + WindowList.
    client
        .send_control(&DirectControlMsg::WindowAction {
            window_id: launched_win_id.clone(),
            action: WindowWorkbenchAction::Restore,
        })
        .await;
    client
        .send_control(&DirectControlMsg::WindowList {
            req_id: "wl-restored".to_string(),
        })
        .await;
    match recv_control_until(&mut client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::WindowListResult { req_id, .. } if req_id == "wl-restored")
    })
    .await
    .expect("WindowListResult after Restore")
    {
        DirectControlMsg::WindowListResult {
            windows: Some(wins),
            ..
        } => {
            let w = wins.iter().find(|w| w.id == launched_win_id).unwrap();
            assert_eq!(w.can_restore, None);
        }
        other => panic!("unexpected WindowListResult: {other:?}"),
    }

    client
        .send_control(&DirectControlMsg::WindowAction {
            window_id: launched_win_id.clone(),
            action: WindowWorkbenchAction::SnugFit,
        })
        .await;
    client
        .send_control(&DirectControlMsg::WindowList {
            req_id: "wl-fitted".to_string(),
        })
        .await;
    match recv_control_until(&mut client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::WindowListResult { req_id, .. } if req_id == "wl-fitted")
    })
    .await
    .expect("WindowListResult after SnugFit")
    {
        DirectControlMsg::WindowListResult {
            windows: Some(wins),
            ..
        } => {
            let w = wins.iter().find(|w| w.id == launched_win_id).unwrap();
            assert_eq!(w.can_restore, Some(true));
            assert_eq!(w.on_active_display, Some(true));
        }
        other => panic!("unexpected WindowListResult: {other:?}"),
    }

    client
        .send_control(&DirectControlMsg::WindowAction {
            window_id: launched_win_id.clone(),
            action: WindowWorkbenchAction::Close,
        })
        .await;
    client
        .send_control(&DirectControlMsg::WindowList {
            req_id: "wl-closed".to_string(),
        })
        .await;
    match recv_control_until(&mut client, Duration::from_secs(3), |m| {
        matches!(m, DirectControlMsg::WindowListResult { req_id, .. } if req_id == "wl-closed")
    })
    .await
    .expect("WindowListResult after Close")
    {
        DirectControlMsg::WindowListResult {
            windows: Some(wins),
            ..
        } => {
            assert!(!wins.iter().any(|w| w.id == launched_win_id));
        }
        other => panic!("unexpected WindowListResult: {other:?}"),
    }

    let _ = client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_34_stream_caps_output_scale_permille_scales_stream_without_resizing_display_or_breaking_input(
) {
    let dir = TempTestDir::new("t34-output-scale");
    let cfg = make_test_config(&dir);
    let runtime = HostRuntime::start(cfg).expect("start runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. Native mode (1000) receives 1280x720 frames.
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: true,
            h264_codec: false,
            max_inflight: 4,
            lossless_settle: true,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: Some(1000),
        })
        .await;

    let mut saw_native = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, _) = VideoFrameHeader::decode(&payload).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if (hdr.width, hdr.height) == (1280, 720) {
                saw_native = true;
                break;
            }
        }
    }
    assert!(saw_native, "expected native 1280x720 video frame");

    // 2. Toggle Performance mode (500 permille) -> stream dimensions halve to 640x360.
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: true,
            h264_codec: false,
            max_inflight: 4,
            lossless_settle: true,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: Some(500),
        })
        .await;

    let mut saw_scaled = false;
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline2 {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, _) = VideoFrameHeader::decode(&payload).unwrap();
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if (hdr.width, hdr.height) == (640, 360) {
                saw_scaled = true;
                break;
            }
        }
    }
    assert!(
        saw_scaled,
        "expected scaled 640x360 video frame after outputScalePermille=500"
    );

    // 3. Display info remains native 1280x720 and pointer input still maps to native display center (~640, ~360).
    let displays = runtime.capture_backend().list_displays();
    let primary = displays.iter().find(|d| d.primary).unwrap();
    assert_eq!((primary.width, primary.height), (1280, 720));

    client
        .send_input(&InputEvent::MouseMove { x: 0.5, y: 0.5 })
        .await;
    let deadline3 = tokio::time::Instant::now() + Duration::from_secs(2);
    let mut mapped_ok = false;
    while tokio::time::Instant::now() < deadline3 {
        if runtime.recorded_input_ops().iter().any(|op| {
            matches!(
                op,
                RecordedInputOp::MoveAbs { x, y, .. }
                    if (638..=641).contains(x) && (358..=361).contains(y)
            )
        }) {
            mapped_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        mapped_ok,
        "pointer input at (0.5, 0.5) must still map to native 1280x720 center while stream is 640x360"
    );

    let _ = client.ws.close(None).await;
    runtime.shutdown();
}

#[test]
fn h264_session_driver_falls_back_to_tiled_on_hw_init_failure_and_emits_lossless_settle() {
    use iwr_host::h264_session::{H264SessionDriver, H264StepOutcome, H264StepRequest};
    use iwr_protocol::{
        decode_h264_video_payload, CodecPreference, QualityPreset, QualitySettings,
        TiledVideoPayload, H264_FLAG_KEYFRAME, TILE_FLAG_LOSSLESS_SETTLE, VIDEO_CODEC_H264,
        VIDEO_CODEC_PNG, VIDEO_CODEC_TILED,
    };

    let frame = iwr_capture::render_synthetic_rgba(64, 48, 0);
    let quality = QualitySettings {
        preset: QualityPreset::Balanced,
        bitrate_kbps: None,
        fps: None,
        codec: CodecPreference::H264,
    };
    let mk_req = |needs_full_encode: bool| H264StepRequest {
        quality: quality.clone(),
        abr_scale: 1000,
        abr_fps: 60,
        force_keyframe: false,
        needs_full_encode,
        allow_lossless_settle: true,
        allow_settle_pass: true,
        use_tiled_settle: true,
        measure_time: false,
    };

    let mut failing =
        H264SessionDriver::with_factory(false, |_| Err("simulated missing hardware".to_string()));
    assert!(matches!(
        failing.encode_step(&frame, mk_req(true), std::time::Instant::now()),
        H264StepOutcome::FallbackToTiled
    ));
    assert!(failing.is_unavailable());
    assert!(!failing.is_active());

    let t0 = std::time::Instant::now();
    let mut driver = H264SessionDriver::new(true);
    let first = match driver.encode_step(&frame, mk_req(true), t0) {
        H264StepOutcome::Encoded { frame, .. } => frame,
        _ => panic!("expected first H.264 IDR frame"),
    };
    assert_eq!(first.codec, VIDEO_CODEC_H264);
    let (flags, _) = decode_h264_video_payload(&first.bytes).expect("valid H.264 payload");
    assert_ne!(flags & H264_FLAG_KEYFRAME, 0);
    assert!(driver.has_pending_lossless_settle());

    assert!(matches!(
        driver.encode_step(&frame, mk_req(false), t0 + Duration::from_millis(50)),
        H264StepOutcome::Idle
    ));

    let settle = match driver.encode_step(&frame, mk_req(false), t0 + Duration::from_millis(220)) {
        H264StepOutcome::Encoded { frame, .. } => frame,
        _ => panic!("expected PNG lossless settle frame when static"),
    };
    assert_eq!(settle.codec, VIDEO_CODEC_TILED);
    assert!(settle.is_lossless_settle);
    let tiled = TiledVideoPayload::decode(&settle.bytes, 64, 48).expect("valid settle payload");
    assert_ne!(tiled.flags & TILE_FLAG_LOSSLESS_SETTLE, 0);
    assert_eq!(tiled.tiles.len(), 1);
    assert_eq!(tiled.tiles[0].codec, VIDEO_CODEC_PNG);
    assert!(!driver.has_pending_lossless_settle());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_hardware_h264_driver_encodes_under_codec_preference_auto() {
    use iwr_host::h264_session::{H264SessionDriver, H264StepOutcome, H264StepRequest};
    use iwr_protocol::{
        decode_h264_video_payload, scan_annex_b_nal_types, CodecPreference, QualityPreset,
        QualitySettings, H264_FLAG_KEYFRAME, VIDEO_CODEC_H264,
    };

    let frame = iwr_capture::render_synthetic_rgba(640, 360, 0);
    let req = H264StepRequest {
        quality: QualitySettings {
            preset: QualityPreset::Balanced,
            bitrate_kbps: None,
            fps: None,
            codec: CodecPreference::Auto,
        },
        abr_scale: 1000,
        abr_fps: 60,
        force_keyframe: true,
        needs_full_encode: true,
        allow_lossless_settle: false,
        allow_settle_pass: false,
        use_tiled_settle: true,
        measure_time: false,
    };

    // Real hardware path (fake_capture = false) uses VideoToolbox under CodecPreference::Auto.
    let mut driver = H264SessionDriver::new(false);
    let encoded = match driver.encode_step(&frame, req, std::time::Instant::now()) {
        H264StepOutcome::Encoded { frame, .. } => frame,
        H264StepOutcome::Idle => panic!("expected VideoToolbox IDR keyframe"),
        H264StepOutcome::FallbackToTiled => {
            panic!("expected VideoToolbox hardware H.264 encoder to succeed on macOS")
        }
    };
    assert_eq!(encoded.codec, VIDEO_CODEC_H264);
    let (flags, annex_b) = decode_h264_video_payload(&encoded.bytes).expect("valid H.264 payload");
    assert_ne!(flags & H264_FLAG_KEYFRAME, 0);
    let nals = scan_annex_b_nal_types(annex_b);
    assert!(nals.contains(&7) && nals.contains(&8) && nals.contains(&5));
}

#[tokio::test]
async fn live_session_streams_h264_keyframes_deltas_resize_wake_and_codec_transitions() {
    use iwr_protocol::{
        decode_h264_video_payload, scan_annex_b_nal_types, CodecPreference, QualityPreset,
        QualitySettings, H264_FLAG_KEYFRAME, VIDEO_CODEC_H264, VIDEO_CODEC_TILED,
    };

    let dir = TempTestDir::new("t35-h264-stream");
    let mut cfg = make_test_config(&dir);
    cfg.quality = QualitySettings {
        preset: QualityPreset::Custom,
        bitrate_kbps: Some(12_000),
        fps: Some(60),
        codec: CodecPreference::H264,
    };
    let runtime = HostRuntime::start(cfg).expect("start host runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. Without h264_codec capability, host stays on VIDEO_CODEC_TILED even if quality.codec == H264.
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: true,
            h264_codec: false,
            max_inflight: 6,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: Some(500),
        })
        .await;

    let mut saw_tiled_before_cap = false;
    let deadline0 = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline0 {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, _) = VideoFrameHeader::decode(&payload).expect("decode video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            assert_ne!(
                hdr.codec, VIDEO_CODEC_H264,
                "must not send H.264 before controller advertises h264_codec"
            );
            if hdr.codec == VIDEO_CODEC_TILED {
                saw_tiled_before_cap = true;
                break;
            }
        }
    }
    assert!(saw_tiled_before_cap, "expected VIDEO_CODEC_TILED fallback");

    // 2. Enable h264_codec at 640x360 -> receive IDR keyframe (SPS+PPS+IDR) followed by P-slice delta.
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: true,
            h264_codec: true,
            max_inflight: 6,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: Some(500),
        })
        .await;

    let mut first_key_len = None;
    let mut saw_delta = false;
    let deadline1 = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline1 && !saw_delta {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, body) = VideoFrameHeader::decode(&payload).expect("decode video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if hdr.codec != VIDEO_CODEC_H264 || (hdr.width, hdr.height) != (640, 360) {
                continue;
            }
            let (flags, annex_b) =
                decode_h264_video_payload(body).expect("valid H.264 frame payload");
            let nals = scan_annex_b_nal_types(annex_b);
            if first_key_len.is_none() {
                assert_ne!(flags & H264_FLAG_KEYFRAME, 0, "first H.264 frame must be IDR");
                assert_eq!(&nals[..3], &[7, 8, 5], "keyframe must start with SPS, PPS, IDR");
                first_key_len = Some(annex_b.len());
            } else if (flags & H264_FLAG_KEYFRAME) == 0 {
                assert!(nals.contains(&1), "delta frame must carry non-IDR P-slice");
                assert!(
                    annex_b.len() < first_key_len.unwrap_or(usize::MAX),
                    "delta P-slice should be smaller than full I_PCM IDR"
                );
                saw_delta = true;
            }
        }
    }
    assert!(first_key_len.is_some(), "expected 640x360 H.264 IDR keyframe");
    assert!(saw_delta, "expected subsequent 640x360 H.264 delta frame");

    // 3. Resolution change (outputScalePermille 500 -> 250 => 320x180) forces a new IDR keyframe.
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: true,
            h264_codec: true,
            max_inflight: 6,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: Some(250),
        })
        .await;

    let mut saw_resized_idr = false;
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline2 {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, body) = VideoFrameHeader::decode(&payload).expect("decode video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if hdr.codec == VIDEO_CODEC_H264 && (hdr.width, hdr.height) == (320, 180) {
                let (flags, _) = decode_h264_video_payload(body).expect("valid resized H.264");
                assert_ne!(
                    flags & H264_FLAG_KEYFRAME,
                    0,
                    "first H.264 frame after resolution change must be an IDR keyframe"
                );
                saw_resized_idr = true;
                break;
            }
        }
    }
    assert!(saw_resized_idr, "expected 320x180 H.264 IDR keyframe");

    // 4. WakeDisplay forces a fresh IDR keyframe; Auto keeps H.264 when client supports it;
    //    explicit Jpeg resumes VIDEO_CODEC_TILED.
    client.send_control(&DirectControlMsg::WakeDisplay).await;
    let mut saw_wake_idr = false;
    let deadline3 = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline3 {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, body) = VideoFrameHeader::decode(&payload).expect("valid video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if hdr.codec == VIDEO_CODEC_H264 {
                let (flags, _) = decode_h264_video_payload(body).expect("valid H.264");
                if (flags & H264_FLAG_KEYFRAME) != 0 {
                    saw_wake_idr = true;
                    break;
                }
            }
        }
    }
    assert!(saw_wake_idr, "expected IDR keyframe after WakeDisplay");

    // Switching to Auto in synthetic fake-capture mode (no hardware encoder) falls back to Tiled.
    client
        .send_control(&DirectControlMsg::SetQuality {
            quality: QualitySettings {
                preset: QualityPreset::Balanced,
                bitrate_kbps: None,
                fps: None,
                codec: CodecPreference::Auto,
            },
        })
        .await;
    let mut saw_tiled_under_auto_fake = false;
    let deadline_auto = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline_auto {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, _) = VideoFrameHeader::decode(&payload).expect("decode video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if hdr.codec == VIDEO_CODEC_TILED {
                saw_tiled_under_auto_fake = true;
                break;
            }
        }
    }
    assert!(
        saw_tiled_under_auto_fake,
        "expected VIDEO_CODEC_TILED under CodecPreference::Auto when running synthetic fake-capture without hardware H.264"
    );

    // Switching explicitly to H264 re-activates VIDEO_CODEC_H264 with a fresh IDR keyframe.
    client
        .send_control(&DirectControlMsg::SetQuality {
            quality: QualitySettings {
                preset: QualityPreset::Balanced,
                bitrate_kbps: None,
                fps: None,
                codec: CodecPreference::H264,
            },
        })
        .await;
    let mut saw_h264_reentry = false;
    let deadline_reentry = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline_reentry {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, body) = VideoFrameHeader::decode(&payload).expect("decode video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if hdr.codec == VIDEO_CODEC_H264 {
                let (flags, _) = decode_h264_video_payload(body).expect("valid H.264 re-entry");
                assert_ne!(
                    flags & H264_FLAG_KEYFRAME,
                    0,
                    "re-entering H.264 must emit a fresh IDR keyframe"
                );
                saw_h264_reentry = true;
                break;
            }
        }
    }
    assert!(
        saw_h264_reentry,
        "expected fresh H.264 IDR keyframe after switching back to CodecPreference::H264"
    );

    // Switching explicitly to Jpeg forces VIDEO_CODEC_TILED even when h264_codec=true.
    client
        .send_control(&DirectControlMsg::SetQuality {
            quality: QualitySettings {
                preset: QualityPreset::Balanced,
                bitrate_kbps: None,
                fps: None,
                codec: CodecPreference::Jpeg,
            },
        })
        .await;
    let mut saw_tiled_after_jpeg = false;
    let deadline4 = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline4 {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, _) = VideoFrameHeader::decode(&payload).expect("decode video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if hdr.codec == VIDEO_CODEC_TILED {
                saw_tiled_after_jpeg = true;
                break;
            }
        }
    }
    assert!(
        saw_tiled_after_jpeg,
        "expected VIDEO_CODEC_TILED after switching codec explicitly to Jpeg"
    );

    // Auto with h264_codec=false falls back to VIDEO_CODEC_TILED.
    client
        .send_control(&DirectControlMsg::SetQuality {
            quality: QualitySettings {
                preset: QualityPreset::Balanced,
                bitrate_kbps: None,
                fps: None,
                codec: CodecPreference::Auto,
            },
        })
        .await;
    client
        .send_control(&DirectControlMsg::StreamCaps {
            tiled_codec: true,
            h264_codec: false,
            max_inflight: 6,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: Some(250),
        })
        .await;
    let mut saw_tiled_auto_no_cap = false;
    let deadline5 = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < deadline5 {
        if let Some((CHAN_VIDEO, payload)) = client.recv_decrypted(Duration::from_millis(500)).await
        {
            let (hdr, _) = VideoFrameHeader::decode(&payload).expect("decode video header");
            client
                .send_control(&DirectControlMsg::VideoAck { seq: hdr.frame_seq })
                .await;
            if hdr.codec == VIDEO_CODEC_TILED {
                saw_tiled_auto_no_cap = true;
                break;
            }
        }
    }
    assert!(
        saw_tiled_auto_no_cap,
        "expected VIDEO_CODEC_TILED under Auto when client disables h264_codec"
    );

    let _ = client.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn blind_relay_end_to_end_e2ee_session_and_live_config_clear() {
    let relay = start_blind_relay_server(RelayConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        auth_token: Some("relay-top-secret-token".to_string()),
        ..Default::default()
    })
    .expect("start blind relay server");
    let relay_port = relay.bound_port();
    assert!(relay_port > 0);

    {
        let mut sock = TcpStream::connect(("127.0.0.1", relay_port))
            .await
            .expect("connect relay health");
        sock.write_all(
            b"GET /iwr-relay/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut resp = String::new();
        sock.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "got: {resp}");
        assert!(
            resp.contains(r#""mode":"blind-relay""#) && resp.contains(r#""registeredHosts":0"#),
            "unexpected health payload: {resp}"
        );
    }

    let dir = TempTestDir::new("blind-relay-e2e");
    let mut cfg = make_test_config(&dir);
    let expected_fp = cfg.identity.fingerprint();

    let offline_url = format!("ws://127.0.0.1:{relay_port}/iwr-relay/connect?fp={expected_fp}");
    let offline_err = connect_async(&offline_url)
        .await
        .expect_err("offline host must return 503");
    assert!(
        offline_err.to_string().contains("503"),
        "expected HTTP 503 for offline host, got: {offline_err}"
    );

    cfg.relay_url = Some(format!("ws://127.0.0.1:{relay_port}"));
    cfg.relay_token = Some("relay-top-secret-token".to_string());
    let runtime = HostRuntime::start(cfg).expect("start HostRuntime with relay");

    let reg_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while relay.registered_hosts() != 1 {
        assert!(
            tokio::time::Instant::now() < reg_deadline,
            "timed out waiting for HostRuntime to bind to blind relay"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    {
        let mut sock = TcpStream::connect(("127.0.0.1", relay_port))
            .await
            .expect("connect relay health after bind");
        sock.write_all(
            b"GET /iwr-relay/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut resp = String::new();
        sock.read_to_string(&mut resp).await.unwrap();
        assert!(
            resp.contains(r#""registeredHosts":1"#),
            "expected registeredHosts:1, got: {resp}"
        );
    }

    for path in ["/iwr-relay/connect", "/iwr-direct"] {
        let relay_ws_url = format!("ws://127.0.0.1:{relay_port}{path}?fp={expected_fp}");
        let mut client = EncryptedTestClient::connect_url_and_hello(
            &relay_ws_url,
            SessionMode::Control,
            "fedcba9876543210",
            None,
        )
        .await;
        assert_eq!(client.host_hello.host.fingerprint, expected_fp);

        let auth_res = client.auth_with_password(&runtime.get_passwords().temp).await;
        match auth_res {
            DirectControlMsg::AuthResult {
                ok: true,
                host_info: Some(info),
                ..
            } => {
                assert_eq!(info.fingerprint, expected_fp);
                assert!(!info.displays.is_empty());
            }
            other => panic!("expected successful relayed AuthResult, got {other:?}"),
        }

        let mut got_video = false;
        let vid_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < vid_deadline {
            if let Some((CHAN_VIDEO, payload)) =
                client.recv_decrypted(Duration::from_millis(500)).await
            {
                let (hdr, jpeg) = VideoFrameHeader::decode(&payload).expect("decode video frame");
                assert_eq!(hdr.codec, VIDEO_CODEC_JPEG);
                assert_eq!(&jpeg[0..2], &[0xff, 0xd8]);
                got_video = true;
                break;
            }
        }
        assert!(got_video, "expected encrypted video frame over blind relay ({path})");

        client
            .send_input(&InputEvent::MouseMove { x: 0.25, y: 0.75 })
            .await;
        let inp_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !runtime
            .recorded_input_ops()
            .iter()
            .any(|op| matches!(op, RecordedInputOp::MoveAbs { .. }))
        {
            assert!(
                tokio::time::Instant::now() < inp_deadline,
                "expected encrypted input op to reach host over blind relay"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let _ = client.ws.close(None).await;
    }

    runtime.update_config(HostConfigPatch {
        relay_url: Some(String::new()),
        ..Default::default()
    });
    let clear_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while relay.registered_hosts() != 0 {
        assert!(
            tokio::time::Instant::now() < clear_deadline,
            "relay registration must drop immediately when relay_url is cleared"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    runtime.shutdown();
    relay.shutdown();
}

#[tokio::test]
async fn blind_relay_rejects_wrong_token_spoofed_fingerprint_forged_sig_and_pair_timeout() {
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

    let relay = start_blind_relay_server(RelayConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        auth_token: Some("correct-relay-token".to_string()),
        pair_timeout: Duration::from_millis(180),
        ..Default::default()
    })
    .expect("start blind relay");
    let relay_port = relay.bound_port();

    let dir = TempTestDir::new("blind-relay-bad-tok");
    let mut bad_cfg = make_test_config(&dir);
    bad_cfg.relay_url = Some(format!("ws://127.0.0.1:{relay_port}"));
    bad_cfg.relay_token = Some("wrong-relay-token".to_string());
    let bad_host = HostRuntime::start(bad_cfg).expect("start host with bad token");
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(relay.registered_hosts(), 0);
    bad_host.shutdown();

    let victim_id = IdentityKeypair::generate();
    let victim_fp = victim_id.fingerprint();
    let victim_fp_bytes: [u8; 8] = iwr_protocol::decode_hex(&victim_fp)
        .unwrap()
        .try_into()
        .unwrap();
    let attacker_id = IdentityKeypair::generate();
    assert_ne!(attacker_id.fingerprint(), victim_fp);

    {
        let url = format!("ws://127.0.0.1:{relay_port}/iwr-relay/host?fp={victim_fp}");
        let (mut ws, _) = connect_async(&url).await.expect("connect host tunnel");
        let Some(Ok(Message::Text(chal_txt))) = ws.next().await else {
            panic!("expected relay-challenge");
        };
        let chal: serde_json::Value = serde_json::from_str(&chal_txt).unwrap();
        let nonce = decode_base64_fixed::<16>(chal["nonce"].as_str().unwrap()).unwrap();
        let transcript = build_relay_bind_transcript(&victim_fp_bytes, &nonce);
        let sig = attacker_id.sign(&transcript);
        let spoof_bind = serde_json::json!({
            "t": "relay-bind",
            "identityPk": encode_base64(&attacker_id.public_bytes()),
            "signature": encode_base64(&sig),
            "token": "correct-relay-token",
        });
        ws.send(Message::Text(spoof_bind.to_string())).await.unwrap();
        let close_frame = tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("close timeout");
        match close_frame {
            Some(Ok(Message::Close(Some(cf)))) => assert_eq!(cf.code, CloseCode::Policy),
            None | Some(Err(_)) => {}
            other => panic!("expected Policy close for spoofed fingerprint, got {other:?}"),
        }
        assert_eq!(relay.registered_hosts(), 0);
    }

    {
        let url = format!("ws://127.0.0.1:{relay_port}/iwr-relay/host?fp={victim_fp}");
        let (mut ws, _) = connect_async(&url).await.expect("connect host tunnel");
        let Some(Ok(Message::Text(chal_txt))) = ws.next().await else {
            panic!("expected relay-challenge");
        };
        let chal: serde_json::Value = serde_json::from_str(&chal_txt).unwrap();
        let nonce = decode_base64_fixed::<16>(chal["nonce"].as_str().unwrap()).unwrap();
        let transcript = build_relay_bind_transcript(&victim_fp_bytes, &nonce);
        let mut forged_sig = victim_id.sign(&transcript);
        forged_sig[0] ^= 0xff;
        let bad_sig_bind = serde_json::json!({
            "t": "relay-bind",
            "identityPk": encode_base64(&victim_id.public_bytes()),
            "signature": encode_base64(&forged_sig),
            "token": "correct-relay-token",
        });
        ws.send(Message::Text(bad_sig_bind.to_string())).await.unwrap();
        let close_frame = tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await
            .expect("close timeout");
        match close_frame {
            Some(Ok(Message::Close(Some(cf)))) => assert_eq!(cf.code, CloseCode::Policy),
            None | Some(Err(_)) => {}
            other => panic!("expected Policy close for forged signature, got {other:?}"),
        }
        assert_eq!(relay.registered_hosts(), 0);
    }

    {
        let url = format!("ws://127.0.0.1:{relay_port}/iwr-relay/host?fp={victim_fp}");
        let (mut host_ws, _) = connect_async(&url).await.expect("connect honest host tunnel");
        let Some(Ok(Message::Text(chal_txt))) = host_ws.next().await else {
            panic!("expected relay-challenge");
        };
        let chal: serde_json::Value = serde_json::from_str(&chal_txt).unwrap();
        let nonce = decode_base64_fixed::<16>(chal["nonce"].as_str().unwrap()).unwrap();
        let transcript = build_relay_bind_transcript(&victim_fp_bytes, &nonce);
        let valid_sig = victim_id.sign(&transcript);
        let valid_bind = serde_json::json!({
            "t": "relay-bind",
            "identityPk": encode_base64(&victim_id.public_bytes()),
            "signature": encode_base64(&valid_sig),
            "token": "correct-relay-token",
        });
        host_ws
            .send(Message::Text(valid_bind.to_string()))
            .await
            .unwrap();

        let reg_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while relay.registered_hosts() != 1 {
            assert!(tokio::time::Instant::now() < reg_deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let ctl_url = format!("ws://127.0.0.1:{relay_port}/iwr-direct?fp={victim_fp}");
        let (mut ctl_ws, _) = connect_async(&ctl_url).await.expect("connect controller");
        let Some(Ok(Message::Text(inc_txt))) =
            tokio::time::timeout(Duration::from_secs(2), host_ws.next())
                .await
                .expect("relay-incoming timeout")
        else {
            panic!("expected relay-incoming message");
        };
        let inc: serde_json::Value = serde_json::from_str(&inc_txt).unwrap();
        assert_eq!(inc["t"], "relay-incoming");
        assert!(inc["pairId"].as_str().is_some_and(|s| s.len() == 32));

        let ctl_close = tokio::time::timeout(Duration::from_secs(2), ctl_ws.next())
            .await
            .expect("pair_timeout close");
        match ctl_close {
            Some(Ok(Message::Close(Some(cf)))) => assert_eq!(cf.code, CloseCode::Again),
            other => panic!("expected 1013 (CloseCode::Again) on pair timeout, got {other:?}"),
        }
        let _ = host_ws.close(None).await;
    }

    relay.shutdown();
}

async fn recv_host_clipboard_image(
    client: &mut EncryptedTestClient,
    timeout: Duration,
) -> (String, ClipboardImageMime, Vec<u8>) {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut expected: Option<(String, ClipboardImageMime, usize, u16)> = None;
    let mut slices: std::collections::BTreeMap<u16, Vec<u8>> = std::collections::BTreeMap::new();

    while tokio::time::Instant::now() < deadline {
        let Some((ch, body)) = client.recv_decrypted(Duration::from_millis(400)).await else {
            continue;
        };
        if ch == CHAN_CONTROL {
            if let Ok(DirectControlMsg::ClipboardImageStart {
                id,
                mime,
                total_bytes,
                total_chunks,
            }) = decode_json_slice::<DirectControlMsg>(&body)
            {
                expected = Some((id, mime, total_bytes as usize, total_chunks));
                slices.clear();
            }
        } else if ch == CHAN_CLIPBOARD_IMAGE {
            let (hdr, data) =
                ClipboardImageChunkHeader::decode(&body).expect("decode image chunk");
            if let Some((ref exp_id, exp_mime, exp_bytes, exp_chunks)) = expected {
                if &hdr.id == exp_id {
                    assert_eq!(hdr.total_chunks, exp_chunks);
                    slices.insert(hdr.chunk_index, data.to_vec());
                    if slices.len() == usize::from(exp_chunks) {
                        let mut out = Vec::with_capacity(exp_bytes);
                        for idx in 0..exp_chunks {
                            out.extend_from_slice(slices.get(&idx).expect("contiguous chunk"));
                        }
                        assert_eq!(out.len(), exp_bytes);
                        return (exp_id.clone(), exp_mime, out);
                    }
                }
            }
        }
    }
    panic!("timed out waiting for host clipboard image stream");
}

#[tokio::test]
async fn test_p02_host_to_client_clipboard_image_poll_pull_and_self_echo_suppression() {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::{ExtendedColorType, ImageEncoder};

    let dir = TempTestDir::new("p02-clip-img");
    let cfg = make_test_config(&dir);
    let runtime = HostRuntime::start(cfg).expect("start host");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client1 = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        client1.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    let mut client2 = EncryptedTestClient::connect_and_hello(port, SessionMode::View).await;
    assert!(matches!(
        client2.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // Build a multi-chunk (> 128 KiB, >= 3 slices) incompressible RGBA PNG so CHAN_CLIPBOARD_IMAGE streams multiple slices.
    let (w, h) = (200u32, 200u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    let mut state = 0x1234_5678u32;
    for _ in 0..(w * h * 4) {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        rgba.push((state >> 24) as u8);
    }
    let mut multi_chunk_png = Vec::new();
    PngEncoder::new_with_quality(
        &mut multi_chunk_png,
        CompressionType::Fast,
        FilterType::NoFilter,
    )
    .write_image(&rgba, w, h, ExtendedColorType::Rgba8)
    .expect("encode test png");
    assert!(
        multi_chunk_png.len() > CLIPBOARD_IMAGE_SLICE_BYTES * 2,
        "expected multi-chunk PNG > 32 KiB, got {}",
        multi_chunk_png.len()
    );

    // 1. Local host OS image copy is detected by background polling and streamed to both connected controllers.
    assert!(runtime.write_local_clipboard_image(&multi_chunk_png));
    let (_id1, mime1, rx_png1) = recv_host_clipboard_image(&mut client1, Duration::from_secs(4)).await;
    let (_id2, mime2, rx_png2) = recv_host_clipboard_image(&mut client2, Duration::from_secs(4)).await;
    assert_eq!(mime1, ClipboardImageMime::Png);
    assert_eq!(mime2, ClipboardImageMime::Png);
    assert_eq!(rx_png1, multi_chunk_png);
    assert_eq!(rx_png2, multi_chunk_png);

    // 2. Controller 1 pushes a new PNG image to host -> host broadcasts to Controller 2,
    //    replies ClipboardImageResult { ok: true } to Controller 1, and NEVER echoes back to Controller 1!
    let mut c1_png = Vec::new();
    PngEncoder::new(&mut c1_png)
        .write_image(&[10, 200, 120, 255, 40, 50, 220, 255], 2, 1, ExtendedColorType::Rgba8)
        .unwrap();
    client1
        .send_control(&DirectControlMsg::ClipboardImageStart {
            id: "c1_push_1".to_string(),
            mime: ClipboardImageMime::Png,
            total_bytes: c1_png.len() as u32,
            total_chunks: 1,
        })
        .await;
    let chunk0 = ClipboardImageChunkHeader {
        id: "c1_push_1".to_string(),
        chunk_index: 0,
        total_chunks: 1,
    }
    .encode(&c1_png)
    .unwrap();
    client1.send_encrypted(CHAN_CLIPBOARD_IMAGE, &chunk0).await;

    // Wait for Controller 1's ClipboardImageResult and confirm no echoed ClipboardImageStart arrives over 450ms.
    let mut got_push_ack = false;
    let echo_check_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    while tokio::time::Instant::now() < echo_check_deadline {
        if let Some((ch, body)) = client1.recv_decrypted(Duration::from_millis(120)).await {
            assert_ne!(
                ch, CHAN_CLIPBOARD_IMAGE,
                "controller 1 must not receive self-echoed CHAN_CLIPBOARD_IMAGE"
            );
            if ch == CHAN_CONTROL {
                match decode_json_slice::<DirectControlMsg>(&body) {
                    Ok(DirectControlMsg::ClipboardImageResult { id, ok, .. })
                        if id == "c1_push_1" =>
                    {
                        assert!(ok);
                        got_push_ack = true;
                    }
                    Ok(DirectControlMsg::ClipboardImageStart { .. }) => {
                        panic!("controller 1 must not receive self-echoed ClipboardImageStart");
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(got_push_ack, "expected ClipboardImageResult ack for c1_push_1");

    // Controller 2 DOES receive the broadcast image pushed by Controller 1.
    let (_bcast_id, _bcast_mime, rx_c2_bcast) =
        recv_host_clipboard_image(&mut client2, Duration::from_secs(3)).await;
    assert_eq!(rx_c2_bcast, c1_png);

    // 3. On-demand `ClipboardImagePull` and `ClipboardPull` stream the current host PNG image cleanly.
    client1
        .send_control(&DirectControlMsg::ClipboardImagePull {
            req_id: "pull_img_1".to_string(),
        })
        .await;
    let (pulled_id, pulled_mime, pulled_bytes) =
        recv_host_clipboard_image(&mut client1, Duration::from_secs(3)).await;
    assert_eq!(pulled_id, "pull_img_1");
    assert_eq!(pulled_mime, ClipboardImageMime::Png);
    assert_eq!(pulled_bytes, c1_png);

    client1
        .send_control(&DirectControlMsg::ClipboardPull {
            req_id: "pull_both_1".to_string(),
        })
        .await;
    let (_pull2_id, _pull2_mime, pulled_via_clip_pull) =
        recv_host_clipboard_image(&mut client1, Duration::from_secs(3)).await;
    assert_eq!(pulled_via_clip_pull, c1_png);

    let _ = client1.ws.close(None).await;
    let _ = client2.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn test_p02_folder_upload_streaming_zip_download_and_resumable_transfers() {
    use iwr_host::files_zip::compute_crc32;

    let dir = TempTestDir::new("p02-folder-zip-resume");
    let mut cfg = make_test_config(&dir);
    cfg.sandbox_files = true;
    let download_dir = cfg.download_dir.clone();
    let runtime = HostRuntime::start(cfg).expect("start host");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    let mut client = EncryptedTestClient::connect_and_hello(port, SessionMode::File).await;
    assert!(matches!(
        client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    // 1. Upload nested folder structure via relative subpaths in FileOffer.
    let nested_files: [(&str, Vec<u8>); 2] = [
        ("Workspace/src/lib.rs", b"pub fn answer() -> u32 { 42 }\n".to_vec()),
        (
            "Workspace/docs/架构说明.md",
            (0..40_000usize)
                .map(|i| b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789\n"[i % 37])
                .collect(),
        ),
    ];
    for (idx, (rel_path, content)) in nested_files.iter().enumerate() {
        let up_id = format!("folder-up-{idx}");
        client
            .send_control(&DirectControlMsg::FileOffer {
                id: up_id.clone(),
                name: (*rel_path).to_string(),
                size: content.len() as u64,
                target_dir: None,
                offset: None,
            })
            .await;
        let (_, body) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
        assert_eq!(
            decode_json_slice::<DirectControlMsg>(&body).unwrap(),
            DirectControlMsg::FileAccept {
                id: up_id.clone(),
                offset: None,
            }
        );
        let mut off = 0usize;
        while off < content.len() {
            let end = (off + FILE_CHUNK_BYTES).min(content.len());
            let frame = FileChunkHeader {
                id: up_id.clone(),
                offset: off as u64,
            }
            .encode_chunk(&content[off..end])
            .unwrap();
            client.send_encrypted(CHAN_FILE, &frame).await;
            off = end;
        }
        client
            .send_control(&DirectControlMsg::FileEnd { id: up_id.clone() })
            .await;
        let (_, done_body) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
        assert!(matches!(
            decode_json_slice::<DirectControlMsg>(&done_body).unwrap(),
            DirectControlMsg::FileDone { id, .. } if id == up_id
        ));
    }
    assert_eq!(
        std::fs::read(download_dir.join("Workspace/src/lib.rs")).unwrap(),
        nested_files[0].1
    );
    assert_eq!(
        std::fs::read(download_dir.join("Workspace/docs/架构说明.md")).unwrap(),
        nested_files[1].1
    );

    // 2. Request directory download `FileRequest { path: "Workspace", offset: None }` -> streams `Workspace.zip`!
    client
        .send_control(&DirectControlMsg::FileRequest {
            id: "zip-dl-full".to_string(),
            path: "Workspace".to_string(),
            offset: None,
        })
        .await;
    let mut zip_bytes = Vec::new();
    let mut zip_expected_size = None;
    loop {
        let (ch, body) = client.recv_decrypted(Duration::from_secs(5)).await.unwrap();
        if ch == CHAN_CONTROL {
            match decode_json_slice::<DirectControlMsg>(&body).unwrap() {
                DirectControlMsg::FileOffer {
                    id,
                    name,
                    size,
                    offset,
                    ..
                } if id == "zip-dl-full" => {
                    assert_eq!(name, "Workspace.zip");
                    assert_eq!(offset, None);
                    zip_expected_size = Some(size as usize);
                }
                DirectControlMsg::FileEnd { id } if id == "zip-dl-full" => break,
                other => panic!("unexpected control message during zip download: {other:?}"),
            }
        } else if ch == CHAN_FILE {
            let (hdr, chunk) = FileChunkHeader::decode(&body).unwrap();
            assert_eq!(hdr.id, "zip-dl-full");
            assert_eq!(hdr.offset as usize, zip_bytes.len());
            zip_bytes.extend_from_slice(chunk);
            client
                .send_control(&DirectControlMsg::FileAck {
                    id: "zip-dl-full".to_string(),
                    bytes: chunk.len() as u64,
                })
                .await;
        }
    }
    assert_eq!(Some(zip_bytes.len()), zip_expected_size);

    // Parse streamed ZIP entries and verify contents + CRC32.
    let eocd = &zip_bytes[zip_bytes.len() - 22..];
    assert_eq!(&eocd[0..4], &0x0605_4b50u32.to_le_bytes());
    let entry_count = u16::from_le_bytes([eocd[10], eocd[11]]) as usize;
    let mut pos = 0usize;
    let mut zip_files = std::collections::HashMap::new();
    for _ in 0..entry_count {
        assert_eq!(&zip_bytes[pos..pos + 4], &0x0403_4b50u32.to_le_bytes());
        let crc = u32::from_le_bytes(zip_bytes[pos + 14..pos + 18].try_into().unwrap());
        let sz = u32::from_le_bytes(zip_bytes[pos + 18..pos + 22].try_into().unwrap()) as usize;
        let nlen = u16::from_le_bytes([zip_bytes[pos + 26], zip_bytes[pos + 27]]) as usize;
        let elen = u16::from_le_bytes([zip_bytes[pos + 28], zip_bytes[pos + 29]]) as usize;
        let entry_name = std::str::from_utf8(&zip_bytes[pos + 30..pos + 30 + nlen])
            .unwrap()
            .to_string();
        let data_off = pos + 30 + nlen + elen;
        let data = &zip_bytes[data_off..data_off + sz];
        assert_eq!(compute_crc32(data), crc);
        zip_files.insert(entry_name, data.to_vec());
        pos = data_off + sz;
    }
    assert_eq!(zip_files.get("src/lib.rs"), Some(&nested_files[0].1));
    assert_eq!(zip_files.get("docs/架构说明.md"), Some(&nested_files[1].1));

    // 3. Resumed directory ZIP download from mid-archive offset.
    let resume_zip_off = zip_bytes.len() / 2;
    client
        .send_control(&DirectControlMsg::FileRequest {
            id: "zip-dl-resumed".to_string(),
            path: "Workspace".to_string(),
            offset: Some(resume_zip_off as u64),
        })
        .await;
    let mut resumed_tail = Vec::new();
    let mut cur_off = resume_zip_off as u64;
    loop {
        let (ch, body) = client.recv_decrypted(Duration::from_secs(5)).await.unwrap();
        if ch == CHAN_CONTROL {
            match decode_json_slice::<DirectControlMsg>(&body).unwrap() {
                DirectControlMsg::FileOffer {
                    id,
                    size,
                    offset,
                    ..
                } if id == "zip-dl-resumed" => {
                    assert_eq!(size as usize, zip_bytes.len());
                    assert_eq!(offset, Some(resume_zip_off as u64));
                }
                DirectControlMsg::FileEnd { id } if id == "zip-dl-resumed" => break,
                _ => {}
            }
        } else if ch == CHAN_FILE {
            let (hdr, chunk) = FileChunkHeader::decode(&body).unwrap();
            assert_eq!(hdr.id, "zip-dl-resumed");
            assert_eq!(hdr.offset, cur_off);
            cur_off += chunk.len() as u64;
            resumed_tail.extend_from_slice(chunk);
            client
                .send_control(&DirectControlMsg::FileAck {
                    id: "zip-dl-resumed".to_string(),
                    bytes: chunk.len() as u64,
                })
                .await;
        }
    }
    assert_eq!(resumed_tail.as_slice(), &zip_bytes[resume_zip_off..]);

    // 4. Resumable upload across abrupt client disconnect and reconnect!
    let big_resumable: Vec<u8> = (0..150_000usize).map(|i| ((i * 59 + 7) & 0xff) as u8).collect();
    client
        .send_control(&DirectControlMsg::FileOffer {
            id: "res-up-a".to_string(),
            name: "Workspace/resumed-artifact.bin".to_string(),
            size: big_resumable.len() as u64,
            target_dir: None,
            offset: Some(0),
        })
        .await;
    let (_, accept_a) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(&accept_a).unwrap(),
        DirectControlMsg::FileAccept {
            id: "res-up-a".to_string(),
            offset: Some(0),
        }
    );
    let first_half = 65_536usize;
    let chunk_a = FileChunkHeader {
        id: "res-up-a".to_string(),
        offset: 0,
    }
    .encode_chunk(&big_resumable[..first_half])
    .unwrap();
    client.send_encrypted(CHAN_FILE, &chunk_a).await;
    // Ping/Pong barrier so we know the host processed `chunk_a` before we sever the socket!
    client
        .send_control(&DirectControlMsg::Ping { ts: 777.0 })
        .await;
    loop {
        let (ch, body) = client.recv_decrypted(Duration::from_secs(3)).await.unwrap();
        if ch == CHAN_CONTROL
            && matches!(
                decode_json_slice::<DirectControlMsg>(&body),
                Ok(DirectControlMsg::Pong { ts }) if (ts - 777.0).abs() < 1e-6
            )
        {
            break;
        }
    }
    drop(client);
    while !runtime.list_sessions().is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Reconnect and resume from preserved `.part` file!
    let mut client_re = EncryptedTestClient::connect_and_hello(port, SessionMode::File).await;
    assert!(matches!(
        client_re.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    client_re
        .send_control(&DirectControlMsg::FileOffer {
            id: "res-up-b".to_string(),
            name: "Workspace/resumed-artifact.bin".to_string(),
            size: big_resumable.len() as u64,
            target_dir: None,
            offset: Some(0),
        })
        .await;
    let (_, accept_b) = client_re
        .recv_decrypted(Duration::from_secs(3))
        .await
        .unwrap();
    assert_eq!(
        decode_json_slice::<DirectControlMsg>(&accept_b).unwrap(),
        DirectControlMsg::FileAccept {
            id: "res-up-b".to_string(),
            offset: Some(first_half as u64),
        }
    );
    let mut rem_off = first_half;
    while rem_off < big_resumable.len() {
        let end = (rem_off + FILE_CHUNK_BYTES).min(big_resumable.len());
        let frame = FileChunkHeader {
            id: "res-up-b".to_string(),
            offset: rem_off as u64,
        }
        .encode_chunk(&big_resumable[rem_off..end])
        .unwrap();
        client_re.send_encrypted(CHAN_FILE, &frame).await;
        rem_off = end;
    }
    client_re
        .send_control(&DirectControlMsg::FileEnd {
            id: "res-up-b".to_string(),
        })
        .await;
    let (_, done_b) = client_re
        .recv_decrypted(Duration::from_secs(3))
        .await
        .unwrap();
    let final_resumed_path = match decode_json_slice::<DirectControlMsg>(&done_b).unwrap() {
        DirectControlMsg::FileDone { id, path } if id == "res-up-b" => PathBuf::from(path),
        other => panic!("expected FileDone for res-up-b, got {other:?}"),
    };
    assert_eq!(std::fs::read(&final_resumed_path).unwrap(), big_resumable);

    let _ = client_re.ws.close(None).await;
    runtime.shutdown();
}

#[tokio::test]
async fn encrypted_pen_input_respects_control_permission_and_releases_active_stroke_on_disconnect() {
    let dir = TempTestDir::new("pen-e2ee");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start host runtime");
    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. View-mode session must never inject InputEvent::Pen even if sent on CHAN_INPUT.
    let mut view_client = EncryptedTestClient::connect_and_hello(port, SessionMode::View).await;
    assert!(matches!(
        view_client.auth_with_password(&pw).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));
    view_client
        .send_input(&InputEvent::Pen {
            phase: PenPhase::Down,
            x: 0.5,
            y: 0.5,
            pressure: 0.8,
            tilt_x: 10,
            tilt_y: -10,
            twist: 45,
            eraser: false,
            barrel: false,
        })
        .await;
    view_client
        .send_control(&DirectControlMsg::Ping { ts: 42.0 })
        .await;
    loop {
        let (ch, body) = view_client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await view pong");
        if ch == CHAN_CONTROL
            && matches!(decode_json_slice::<DirectControlMsg>(&body).unwrap(), DirectControlMsg::Pong { ts } if (ts - 42.0).abs() < f64::EPSILON)
        {
            break;
        }
    }
    assert!(
        runtime.recorded_input_ops().is_empty(),
        "view-only session must reject CHAN_INPUT pen frames"
    );
    let _ = view_client.ws.close(None).await;

    // 2. Control-mode session delivers encrypted hover -> down -> move and auto-emits PenPhase::Up on disconnect.
    let pw_ctl = runtime.get_passwords().temp;
    let mut ctl_client = EncryptedTestClient::connect_and_hello(port, SessionMode::Control).await;
    assert!(matches!(
        ctl_client.auth_with_password(&pw_ctl).await,
        DirectControlMsg::AuthResult { ok: true, .. }
    ));

    ctl_client
        .send_input(&InputEvent::Pen {
            phase: PenPhase::Hover,
            x: 0.2,
            y: 0.3,
            pressure: 0.0,
            tilt_x: 5,
            tilt_y: -5,
            twist: 0,
            eraser: false,
            barrel: false,
        })
        .await;
    ctl_client
        .send_input(&InputEvent::Pen {
            phase: PenPhase::Down,
            x: 0.25,
            y: 0.5,
            pressure: 0.65,
            tilt_x: -20,
            tilt_y: 15,
            twist: 120,
            eraser: true,
            barrel: true,
        })
        .await;
    ctl_client
        .send_input(&InputEvent::Pen {
            phase: PenPhase::Move,
            x: 0.75,
            y: 0.5,
            pressure: 0.9,
            tilt_x: -25,
            tilt_y: 20,
            twist: 135,
            eraser: true,
            barrel: true,
        })
        .await;

    ctl_client
        .send_control(&DirectControlMsg::Ping { ts: 99.0 })
        .await;
    loop {
        let (ch, body) = ctl_client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("await control pong");
        if ch == CHAN_CONTROL
            && matches!(decode_json_slice::<DirectControlMsg>(&body).unwrap(), DirectControlMsg::Pong { ts } if (ts - 99.0).abs() < f64::EPSILON)
        {
            break;
        }
    }

    // Abruptly disconnect mid-stroke without sending PenPhase::Up!
    let _ = ctl_client.ws.close(None).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime.list_sessions().is_empty());

    let pen_ops: Vec<_> = runtime
        .recorded_input_ops()
        .into_iter()
        .filter_map(|op| match op {
            RecordedInputOp::Pen { sample, .. } => Some(sample),
            _ => None,
        })
        .collect();
    assert_eq!(pen_ops.len(), 4, "expected Hover, Down, Move, and synthesized Up: {pen_ops:?}");
    assert_eq!(pen_ops[0].phase, PenPhase::Hover);
    assert_eq!(pen_ops[1].phase, PenPhase::Down);
    assert!(pen_ops[1].eraser && pen_ops[1].barrel);
    assert_eq!(pen_ops[1].tilt_x, -20);
    assert_eq!(pen_ops[1].tilt_y, 15);
    assert_eq!(pen_ops[1].twist, 120);
    assert_eq!(pen_ops[2].phase, PenPhase::Move);
    assert!((pen_ops[2].pressure - 0.9).abs() < 1e-5);
    assert_eq!(pen_ops[3].phase, PenPhase::Up);
    assert_eq!(pen_ops[3].pressure, 0.0);
    assert_eq!(pen_ops[3].x, pen_ops[2].x);
    assert_eq!(pen_ops[3].y, pen_ops[2].y);
    assert!(pen_ops[3].barrel, "synthesized PenPhase::Up must preserve latched barrel button");

    runtime.shutdown();
}

#[tokio::test]
async fn test_desktop_connect_defaults_to_physical_suppresses_snug_assertion_and_supports_opt_in_toggle() {
    let dir = TempTestDir::new("t-desktop-physical-optin");
    let snug_state_path = dir.path.join("snug-observation.json");
    let mut cfg = make_test_config(&dir);
    cfg.fake_vdd = false;
    cfg.temp_password_policy = TempPasswordPolicy::Manual;
    cfg.snug_state_path = Some(snug_state_path.clone());
    cfg.fake_snug_companion = true;

    let runtime = HostRuntime::start(cfg).expect("start runtime");
    // Pre-existing Snug virtual display on the host.
    runtime
        .capture_backend()
        .upsert_virtual_display(DisplayInfo {
            id: "cg-41".to_string(),
            name: "Snug Tablet".to_string(),
            x: 1280,
            y: 0,
            width: 2360,
            height: 1640,
            scale_factor: 2.0,
            primary: false,
            is_virtual: Some(true),
            preset: Some(VirtualDisplayPreset::Tablet),
        });

    let port = runtime.bound_port();
    let pw = runtime.get_passwords().temp;

    // 1. Desktop macOS controller with explicit preferVirtualDisplay=false lands on physical display
    //    and suppresses the Snug power assertion.
    let mut desktop = EncryptedTestClient::connect_and_hello_custom(
        port,
        SessionMode::Control,
        HelloClientInfo {
            id: "desktop-mac-0001".to_string(),
            name: "Test-Desktop".to_string(),
            platform: Platform::Macos,
            host_fingerprint: None,
        },
        Some(ClientViewportInfo {
            width: 1440,
            height: 900,
            scale_factor: 2.0,
        }),
        Some(false),
    )
    .await;

    match desktop.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(
                info.active_display_id, "synthetic-0",
                "desktop controller with preferVirtualDisplay=false must start on physical display"
            );
        }
        other => panic!("expected AuthResult ok=true, got {other:?}"),
    }
    assert!(
        !runtime.snug_power_assertion_wanted(),
        "desktop physical-screen session must NOT trigger Snug power assertion"
    );

    // Sending ClientViewport and letting the 500ms display poll run must NOT auto-switch to Snug.
    desktop
        .send_control(&DirectControlMsg::ClientViewport {
            width: 1680,
            height: 1050,
            scale_factor: 2.0,
        })
        .await;
    let stay_deadline = tokio::time::Instant::now() + Duration::from_millis(750);
    while tokio::time::Instant::now() < stay_deadline {
        if let Some((CHAN_CONTROL, body)) = desktop.recv_decrypted(Duration::from_millis(120)).await {
            if let Ok(DirectControlMsg::DisplayChanged {
                active_display_id, ..
            }) = decode_json_slice::<DirectControlMsg>(&body)
            {
                panic!(
                    "desktop physical session unexpectedly auto-switched to display {active_display_id}"
                );
            }
        }
    }
    assert!(!runtime.snug_power_assertion_wanted());

    // 2. Explicit VirtualDisplayAction::Ensure mid-session activates Snug and enables Snug assertion.
    desktop
        .send_control(&DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(2560),
            height: Some(1440),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Auto),
            clarity: None,
        })
        .await;
    let mut switched_to_snug = false;
    let ensure_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < ensure_deadline && !switched_to_snug {
        if let Some((CHAN_CONTROL, body)) = desktop.recv_decrypted(Duration::from_millis(200)).await {
            if let Ok(DirectControlMsg::DisplayChanged {
                active_display_id, ..
            }) = decode_json_slice::<DirectControlMsg>(&body)
            {
                if active_display_id == "cg-41" {
                    switched_to_snug = true;
                }
            }
        }
    }
    assert!(
        switched_to_snug,
        "explicit VirtualDisplayAction::Ensure from desktop must switch to Snug display"
    );
    assert!(
        runtime.snug_power_assertion_wanted(),
        "Snug power assertion must activate after explicit VirtualDisplayAction::Ensure"
    );

    // 3. Toggling back to physical via SelectDisplay returns to synthetic-0 and clears Snug assertion.
    desktop
        .send_control(&DirectControlMsg::SelectDisplay {
            display_id: "synthetic-0".to_string(),
        })
        .await;
    let mut switched_back_physical = false;
    let back_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < back_deadline && !switched_back_physical {
        if let Some((CHAN_CONTROL, body)) = desktop.recv_decrypted(Duration::from_millis(200)).await {
            if let Ok(DirectControlMsg::DisplayChanged {
                active_display_id, ..
            }) = decode_json_slice::<DirectControlMsg>(&body)
            {
                if active_display_id == "synthetic-0" {
                    switched_back_physical = true;
                }
            }
        }
    }
    assert!(switched_back_physical);
    assert!(
        !runtime.snug_power_assertion_wanted(),
        "returning to physical display must clear Snug power assertion"
    );

    let _ = desktop.ws.close(None).await;

    // 4. Legacy desktop client (preferVirtualDisplay omitted / None) also stays on physical display.
    for (idx, plat) in [Platform::Macos, Platform::Windows, Platform::Linux]
        .into_iter()
        .enumerate()
    {
        let mut legacy = EncryptedTestClient::connect_and_hello_custom(
            port,
            SessionMode::Control,
            HelloClientInfo {
                id: format!("legacy-desktop-{idx:04}"),
                name: "Legacy-Desktop".to_string(),
                platform: plat,
                host_fingerprint: None,
            },
            Some(ClientViewportInfo {
                width: 1920,
                height: 1080,
                scale_factor: 1.0,
            }),
            None,
        )
        .await;
        match legacy.auth_with_password(&pw).await {
            DirectControlMsg::AuthResult {
                ok: true,
                host_info: Some(info),
                ..
            } => {
                assert_eq!(
                    info.active_display_id, "synthetic-0",
                    "legacy {plat:?} desktop client without preferVirtualDisplay must land on physical display"
                );
            }
            other => panic!("expected AuthResult ok=true for {plat:?}, got {other:?}"),
        }
        assert!(!runtime.snug_power_assertion_wanted());
        let _ = legacy.ws.close(None).await;
    }

    // 5. Mobile client with explicit preferVirtualDisplay=true still lands on Snug & enables assertion.
    let mut mobile = EncryptedTestClient::connect_and_hello_custom(
        port,
        SessionMode::Control,
        HelloClientInfo {
            id: "mobile-ios-0001".to_string(),
            name: "Test-iPad".to_string(),
            platform: Platform::Ios,
            host_fingerprint: None,
        },
        Some(ClientViewportInfo {
            width: 1180,
            height: 820,
            scale_factor: 2.0,
        }),
        Some(true),
    )
    .await;
    match mobile.auth_with_password(&pw).await {
        DirectControlMsg::AuthResult {
            ok: true,
            host_info: Some(info),
            ..
        } => {
            assert_eq!(
                info.active_display_id, "cg-41",
                "mobile client with preferVirtualDisplay=true must land on Snug display"
            );
        }
        other => panic!("expected AuthResult ok=true for mobile, got {other:?}"),
    }
    assert!(
        runtime.snug_power_assertion_wanted(),
        "mobile session with preferVirtualDisplay=true must enable Snug power assertion"
    );
    let _ = mobile.ws.close(None).await;

    runtime.shutdown();
}

async fn connect_and_hello_with_host_fp(
    port: u16,
    mode: SessionMode,
    client_id: &str,
    host_fingerprint: Option<String>,
) -> EncryptedTestClient {
    EncryptedTestClient::connect_and_hello_custom(
        port,
        mode,
        HelloClientInfo {
            id: client_id.to_string(),
            name: "Desktop-Peer".to_string(),
            platform: Platform::Macos,
            host_fingerprint,
        },
        None,
        None,
    )
    .await
}

#[tokio::test]
async fn loop_guard_rejects_reciprocal_and_self_desktop_modes_allows_file_terminal_legacy_and_recovers() {
    let dir = TempTestDir::new("loop-guard");
    let runtime = HostRuntime::start(make_test_config(&dir)).expect("start host");
    let port = runtime.bound_port();
    let host_fp = runtime.fingerprint();
    let pw = runtime.get_passwords().temp;
    let peer_a_fp = "1111222233334444".to_string();

    // 1. Mark host as actively viewing/controlling peer A in desktop mode.
    runtime.set_outbound_targets([peer_a_fp.to_uppercase()]);
    assert_eq!(runtime.outbound_targets(), vec![peer_a_fp.clone()]);

    // 2. Peer A attempts inbound Control and View -> immediately rejected with ReciprocalControl (no retry).
    for mode in [SessionMode::Control, SessionMode::View] {
        let mut client =
            connect_and_hello_with_host_fp(port, mode, "peer-a-ctl", Some(peer_a_fp.clone())).await;
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("expected immediate auth-result rejection");
        assert_eq!(ch, CHAN_CONTROL);
        let msg: DirectControlMsg = decode_json_slice(&body).expect("decode auth-result");
        assert!(
            matches!(
                msg,
                DirectControlMsg::AuthResult {
                    ok: false,
                    reason: Some(AuthFailReason::ReciprocalControl),
                    retry: Some(false),
                    ..
                }
            ),
            "expected ReciprocalControl for mode {mode:?}, got {msg:?}"
        );
    }
    assert!(runtime.list_sessions().is_empty());

    // 3. Self-connection (peer sends this host's own fingerprint) rejected in Control & View with SelfConnection.
    for mode in [SessionMode::Control, SessionMode::View] {
        let mut client =
            connect_and_hello_with_host_fp(port, mode, "self-ctl", Some(host_fp.clone())).await;
        let (ch, body) = client
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("expected immediate self_connection rejection");
        assert_eq!(ch, CHAN_CONTROL);
        let msg: DirectControlMsg = decode_json_slice(&body).expect("decode auth-result");
        assert!(
            matches!(
                msg,
                DirectControlMsg::AuthResult {
                    ok: false,
                    reason: Some(AuthFailReason::SelfConnection),
                    retry: Some(false),
                    ..
                }
            ),
            "expected SelfConnection for mode {mode:?}, got {msg:?}"
        );
    }
    assert!(runtime.list_sessions().is_empty());

    // 4. File and Terminal modes are ALWAYS allowed for both reciprocal peer A and self!
    for (mode, fp) in [
        (SessionMode::File, peer_a_fp.clone()),
        (SessionMode::Terminal, peer_a_fp.clone()),
        (SessionMode::File, host_fp.clone()),
        (SessionMode::Terminal, host_fp.clone()),
    ] {
        let mut client = connect_and_hello_with_host_fp(port, mode, "non-video-ctl", Some(fp)).await;
        let auth_res = client.auth_with_password(&pw).await;
        assert!(
            matches!(auth_res, DirectControlMsg::AuthResult { ok: true, .. }),
            "expected {mode:?} to succeed, got {auth_res:?}"
        );
        let _ = client.ws.close(None).await;
    }

    // 5. Legacy / web / mobile client omitting hostFingerprint is allowed in Control even while outbound_targets is active.
    {
        let mut legacy = connect_and_hello_with_host_fp(port, SessionMode::Control, "legacy-web", None).await;
        let auth_res = legacy.auth_with_password(&pw).await;
        assert!(
            matches!(auth_res, DirectControlMsg::AuthResult { ok: true, .. }),
            "expected legacy client without hostFingerprint to connect, got {auth_res:?}"
        );
        let _ = legacy.ws.close(None).await;
    }

    // 6. Simultaneous race guard: peer A passes run_auth_phase entry while outbound_targets is empty,
    //    then outbound_targets adds peer A before auth completes -> rejected atomically before upsert_session_record!
    let mut events_rx = runtime.subscribe_events();
    runtime.set_outbound_targets(Vec::<String>::new());
    {
        let mut racing = connect_and_hello_with_host_fp(
            port,
            SessionMode::Control,
            "race-peer-a",
            Some(peer_a_fp.clone()),
        )
        .await;
        racing
            .send_control(&DirectControlMsg::AuthApprove)
            .await;

        let req_sid = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(HostRuntimeEvent::IncomingApproval { session_id, .. }) =
                    events_rx.recv().await
                {
                    return session_id;
                }
            }
        })
        .await
        .expect("approval request event");

        // While peer A is awaiting approval, local desktop establishes outbound viewer targeting peer A.
        runtime.set_outbound_targets([peer_a_fp.clone()]);
        runtime.respond_approval(&req_sid, true);

        let (ch, body) = racing
            .recv_decrypted(Duration::from_secs(3))
            .await
            .expect("expected race auth-result");
        assert_eq!(ch, CHAN_CONTROL);
        let msg: DirectControlMsg = decode_json_slice(&body).expect("decode race auth-result");
        assert!(
            matches!(
                msg,
                DirectControlMsg::AuthResult {
                    ok: false,
                    reason: Some(AuthFailReason::ReciprocalControl),
                    retry: Some(false),
                    ..
                }
            ),
            "expected atomic race guard ReciprocalControl, got {msg:?}"
        );
        let _ = racing.ws.close(None).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !runtime.list_sessions().is_empty() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(runtime.list_sessions().is_empty());

    // 7. Cleanup recovery: clearing outbound_targets immediately re-allows inbound Control from peer A!
    runtime.set_outbound_targets(Vec::<String>::new());
    let pw_after = runtime.get_passwords().temp;
    {
        let mut recovered = connect_and_hello_with_host_fp(
            port,
            SessionMode::Control,
            "peer-a-recovered",
            Some(peer_a_fp),
        )
        .await;
        let auth_res = recovered.auth_with_password(&pw_after).await;
        assert!(
            matches!(auth_res, DirectControlMsg::AuthResult { ok: true, .. }),
            "expected peer A to connect once outbound target cleared, got {auth_res:?}"
        );
        let _ = recovered.ws.close(None).await;
    }

    runtime.shutdown();
}
