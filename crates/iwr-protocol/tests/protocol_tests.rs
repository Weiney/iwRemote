use iwr_protocol::{
    build_connect_link, compute_password_proof, compute_transcript_hash, decode_base64,
    decode_hex, derive_password_key, derive_session_keys, encode_base64, encode_hex, encode_qr,
    fingerprint_of, normalize_host_addr, parse_connect_link, sanitize_file_name,
    verify_identity_sig, verify_password_proof, x25519_diffie_hellman, x25519_keypair,
    x25519_public_key, AuthFailReason, AuthMethod, AutoLockPolicy, ClientViewportInfo,
    CodecPreference, ConnectLinkData, CtlHello, CtlHelloTag, DirectControlMsg, DirectionalCipher,
    DisplayInfo, FileChunkHeader, FileMsg, HelloAuthParams, HelloClientInfo, HelloHostInfo,
    HostCapabilities, HostHello, HostHelloTag, HostInfoPayload, HostAuthDialogKey,
    HostAuthDialogOp, IdentityKeypair, InputEvent,
    KeyboardPopupMode, LinkScheme, NormalizedRect, NoticeLevel, Permissions, Platform,
    PrivacyCurtainPolicy, ProtocolError, QrError,
    QrMatrix, QualityPreset, QualitySettings, RemoteAppInfo, RemoteAppSource, RemoteCursorShape,
    RemoteWindowInfo, ScreenshotChunkHeader, SessionMode, SpecialAction, TerminalDataHeader,
    TiledVideoPayload, VideoFrameHeader, VideoTileRect, VirtualDisplayAction, VirtualDisplayClarity,
    VirtualDisplayDriver, VirtualDisplayPreset, WindowWorkbenchAction, AudioFrameHeader,
    AUDIO_CODEC_IMA_ADPCM, AUDIO_CODEC_PCM_S16LE,
    AUDIO_HEADER_BYTES, CHAN_AUDIO, CHAN_CONTROL, CHAN_FILE, CHAN_INPUT, CHAN_SCREENSHOT,
    CHAN_TERMINAL, CHAN_VIDEO, DEFAULT_DIRECT_PORT, HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN,
    PBKDF2_ITERATIONS, PROTOCOL_VERSION,
    TILE_FLAG_KEYFRAME, TILE_FLAG_LOSSLESS_SETTLE, VIDEO_CODEC_H264, VIDEO_CODEC_JPEG,
    VIDEO_CODEC_PNG, VIDEO_CODEC_TILED, H264_FLAG_KEYFRAME, decode_h264_video_payload,
    decode_ima_adpcm_stereo, encode_audio_packet, encode_h264_video_payload,
    encode_ima_adpcm_stereo,
};
use serde::Deserialize;

#[test]
fn ed25519_identity_fingerprint_and_transcript_signature() {
    let secret = [0x42u8; 32];
    let kp = IdentityKeypair::from_secret_bytes(secret);
    let pk = kp.public_bytes();
    assert_eq!(kp.secret_bytes(), secret);

    let fp = kp.fingerprint();
    assert_eq!(fp.len(), 16);
    assert!(fp.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    assert_eq!(fp, fingerprint_of(&pk));

    let ctl_pk = [0x11u8; 32];
    let ctl_nonce = [0x22u8; 16];
    let host_pk = [0x33u8; 32];
    let host_nonce = [0x44u8; 16];

    let th1 = compute_transcript_hash(&ctl_pk, &ctl_nonce, &host_pk, &host_nonce);
    let th_swapped = compute_transcript_hash(&host_pk, &host_nonce, &ctl_pk, &ctl_nonce);
    assert_ne!(th1, th_swapped);

    let sig = kp.sign(&th1);
    assert!(verify_identity_sig(&pk, &th1, &sig));
    assert!(!verify_identity_sig(&pk, &th_swapped, &sig));

    let mut tampered_sig = sig;
    tampered_sig[0] ^= 0x01;
    assert!(!verify_identity_sig(&pk, &th1, &tampered_sig));

    let other_kp = IdentityKeypair::generate();
    assert_ne!(other_kp.public_bytes(), pk);
    assert!(!verify_identity_sig(&other_kp.public_bytes(), &th1, &sig));
}

#[test]
fn x25519_handshake_session_keys_and_zero_shared_secret_rejection() {
    let (ctl_sk, ctl_pk) = x25519_keypair();
    let (host_sk, host_pk) = x25519_keypair();
    assert_eq!(x25519_public_key(&ctl_sk), ctl_pk);
    assert_eq!(x25519_public_key(&host_sk), host_pk);

    let shared_ctl = x25519_diffie_hellman(&ctl_sk, &host_pk).expect("ctl DH ok");
    let shared_host = x25519_diffie_hellman(&host_sk, &ctl_pk).expect("host DH ok");
    assert_eq!(shared_ctl, shared_host);
    assert_ne!(shared_ctl, [0u8; 32]);

    // Low-order all-zero public key produces all-zero shared secret and MUST be rejected.
    let zero_pk = [0u8; 32];
    assert_eq!(
        x25519_diffie_hellman(&ctl_sk, &zero_pk),
        Err(ProtocolError::InvalidSharedSecret)
    );

    let ctl_nonce = [0xA5u8; 16];
    let host_nonce = [0x5Au8; 16];
    let transcript = compute_transcript_hash(&ctl_pk, &ctl_nonce, &host_pk, &host_nonce);

    assert_eq!(
        derive_session_keys(&[0u8; 32], &ctl_nonce, &host_nonce, &transcript),
        Err(ProtocolError::InvalidSharedSecret)
    );

    let keys = derive_session_keys(&shared_ctl, &ctl_nonce, &host_nonce, &transcript)
        .expect("valid session keys");
    assert_ne!(keys.c2h_key, keys.h2c_key);
    assert_ne!(keys.c2h_key, keys.auth_token);
    assert_ne!(keys.h2c_key, keys.auth_token);
}

#[test]
fn password_pbkdf2_and_constant_time_proof_verification() {
    let salt = [0x77u8; 16];
    let auth_token = [0x99u8; 32];
    let pw_key = derive_password_key("s3cr3t-pass", &salt, 1_000);
    let proof = compute_password_proof(&pw_key, &auth_token);

    assert!(verify_password_proof(&pw_key, &auth_token, &proof));

    let wrong_pw_key = derive_password_key("wrong-pass", &salt, 1_000);
    assert!(!verify_password_proof(&wrong_pw_key, &auth_token, &proof));

    let mut wrong_token = auth_token;
    wrong_token[31] ^= 1;
    assert!(!verify_password_proof(&pw_key, &wrong_token, &proof));

    let mut bad_proof = proof;
    bad_proof[15] ^= 0x80;
    assert!(!verify_password_proof(&pw_key, &auth_token, &bad_proof));
    assert!(!verify_password_proof(&pw_key, &auth_token, &proof[..31]));
}

#[test]
fn directional_cipher_enforces_monotonic_seq_and_rejects_replay_reorder_and_tamper() {
    let key = [0x3Cu8; 32];
    let mut tx = DirectionalCipher::new(key);
    let mut rx = DirectionalCipher::new(key);

    assert_eq!(tx.seq(), 0);
    assert_eq!(rx.seq(), 0);

    let f0 = tx.seal(CHAN_CONTROL, br#"{"t":"ping","ts":1}"#).unwrap();
    let f1 = tx.seal(CHAN_INPUT, br#"{"t":"reset"}"#).unwrap();
    let f2 = tx.seal(CHAN_VIDEO, &[1, 2, 3, 4]).unwrap();
    assert_eq!(tx.seq(), 3);

    assert_eq!(&f0[0..8], &0u64.to_be_bytes());
    assert_eq!(&f1[0..8], &1u64.to_be_bytes());
    assert_eq!(&f2[0..8], &2u64.to_be_bytes());

    // Short frame rejected without advancing seq
    assert_eq!(
        rx.open(&f0[..24]),
        Err(ProtocolError::FrameTooShort { len: 24 })
    );
    assert_eq!(rx.seq(), 0);

    // Out-of-order frame (seq 1 when expecting 0) rejected without advancing seq
    assert_eq!(
        rx.open(&f1),
        Err(ProtocolError::InvalidSequence {
            expected: 0,
            got: 1,
        })
    );
    assert_eq!(rx.seq(), 0);

    // Valid frame 0 opens and advances seq to 1
    let (ch0, body0) = rx.open(&f0).expect("open f0");
    assert_eq!(ch0, CHAN_CONTROL);
    assert_eq!(body0, br#"{"t":"ping","ts":1}"#);
    assert_eq!(rx.seq(), 1);

    // Replayed frame 0 rejected without advancing seq
    assert_eq!(
        rx.open(&f0),
        Err(ProtocolError::InvalidSequence {
            expected: 1,
            got: 0,
        })
    );
    assert_eq!(rx.seq(), 1);

    // Frame 2 rewritten with outer seq header = 1 must fail AEAD (both nonce and AAD mismatch) without advancing seq
    let mut forged_seq = f2.clone();
    forged_seq[0..8].copy_from_slice(&1u64.to_be_bytes());
    assert_eq!(rx.open(&forged_seq), Err(ProtocolError::AeadFailure));
    assert_eq!(rx.seq(), 1);

    // Tampered ciphertext byte on frame 1 fails AEAD without advancing seq
    let mut tampered_f1 = f1.clone();
    let last = tampered_f1.len() - 1;
    tampered_f1[last] ^= 0x01;
    assert_eq!(rx.open(&tampered_f1), Err(ProtocolError::AeadFailure));
    assert_eq!(rx.seq(), 1);

    // Genuine frame 1 and frame 2 still succeed cleanly
    let (ch1, body1) = rx.open(&f1).expect("open f1");
    assert_eq!(ch1, CHAN_INPUT);
    assert_eq!(body1, br#"{"t":"reset"}"#);
    assert_eq!(rx.seq(), 2);

    let (ch2, body2) = rx.open(&f2).expect("open f2");
    assert_eq!(ch2, CHAN_VIDEO);
    assert_eq!(body2, &[1, 2, 3, 4]);
    assert_eq!(rx.seq(), 3);
}

#[test]
fn wire_json_messages_and_binary_headers_round_trip() {
    let ctl_hello = CtlHello {
        t: CtlHelloTag::CtlHello,
        proto: PROTOCOL_VERSION,
        ephemeral_pk: encode_base64(&[1u8; 32]),
        nonce: encode_base64(&[2u8; 16]),
        client: HelloClientInfo {
            id: "0123456789abcdef".to_string(),
            name: "iPhone".to_string(),
            platform: Platform::Ios,
            host_fingerprint: None,
        },
        mode: SessionMode::Control,
        viewport: None,
        prefer_virtual_display: None,
    };
    let ctl_json = serde_json::to_value(&ctl_hello).unwrap();
    assert_eq!(ctl_json["t"], "ctl-hello");
    assert_eq!(ctl_json["proto"], 3);
    assert!(ctl_json.get("ephemeralPk").is_some());
    assert!(ctl_json.get("viewport").is_none());
    assert!(ctl_json.get("preferVirtualDisplay").is_none());
    let ctl_parsed: CtlHello = serde_json::from_value(ctl_json).unwrap();
    assert_eq!(ctl_parsed, ctl_hello);

    let ctl_hello_vp = CtlHello {
        viewport: Some(ClientViewportInfo {
            width: 393,
            height: 852,
            scale_factor: 3.0,
        }),
        prefer_virtual_display: Some(false),
        ..ctl_hello.clone()
    };
    let ctl_vp_json = serde_json::to_value(&ctl_hello_vp).unwrap();
    assert_eq!(ctl_vp_json["viewport"]["width"], 393);
    assert_eq!(ctl_vp_json["viewport"]["height"], 852);
    assert_eq!(ctl_vp_json["viewport"]["scaleFactor"], 3.0);
    assert_eq!(ctl_vp_json["preferVirtualDisplay"], false);
    assert_eq!(
        serde_json::from_value::<CtlHello>(ctl_vp_json).unwrap(),
        ctl_hello_vp
    );

    let ctl_hello_vd_true = CtlHello {
        prefer_virtual_display: Some(true),
        ..ctl_hello.clone()
    };
    let ctl_vd_true_json = serde_json::to_value(&ctl_hello_vd_true).unwrap();
    assert_eq!(ctl_vd_true_json["preferVirtualDisplay"], true);
    assert_eq!(
        serde_json::from_value::<CtlHello>(ctl_vd_true_json).unwrap(),
        ctl_hello_vd_true
    );

    // Wrong tag must fail CtlHello deserialization
    assert!(serde_json::from_str::<CtlHello>(r#"{"t":"host-hello","proto":3}"#).is_err());

    let host_hello = HostHello {
        t: HostHelloTag::HostHello,
        proto: PROTOCOL_VERSION,
        ephemeral_pk: encode_base64(&[3u8; 32]),
        nonce: encode_base64(&[4u8; 16]),
        identity_pk: encode_base64(&[5u8; 32]),
        signature: encode_base64(&[6u8; 64]),
        host: HelloHostInfo {
            fingerprint: "a1b2c3d4e5f60718".to_string(),
            name: "Desktop-PC".to_string(),
            platform: Platform::Windows,
        },
        auth: HelloAuthParams {
            methods: vec![AuthMethod::Password, AuthMethod::Approve],
            salt: encode_base64(&[7u8; 16]),
            iterations: PBKDF2_ITERATIONS,
        },
    };
    let hh_json = serde_json::to_value(&host_hello).unwrap();
    assert_eq!(hh_json["t"], "host-hello");
    assert!(hh_json.get("identityPk").is_some());
    assert_eq!(
        serde_json::from_value::<HostHello>(hh_json).unwrap(),
        host_hello
    );

    let auth_ok = DirectControlMsg::AuthResult {
        ok: true,
        permissions: Some(Permissions::default()),
        host_info: Some(HostInfoPayload {
            fingerprint: "a1b2c3d4e5f60718".to_string(),
            name: "Workstation".to_string(),
            platform: Platform::Windows,
            displays: vec![DisplayInfo {
                id: "0".to_string(),
                name: "Primary".to_string(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_factor: 1.25,
                primary: true,
                is_virtual: Some(false),
                preset: Some(VirtualDisplayPreset::Auto),
            }],
            active_display_id: "0".to_string(),
            permissions: Permissions::default(),
            quality: QualitySettings {
                preset: QualityPreset::Balanced,
                bitrate_kbps: None,
                fps: None,
                codec: CodecPreference::Jpeg,
            },
            audio: false,
            capabilities: Some(HostCapabilities {
                virtual_display: true,
                virtual_display_driver: VirtualDisplayDriver::Vdd,
                privacy_curtain: true,
                window_workbench: true,
                snug_companion: false,
                terminal: true,
                remote_unlock: Some(true),
                winlogon_service: Some(false),
                app_launcher: Some(true),
            }),
            privacy_curtain: Some(false),
        }),
        reason: None,
        retry: None,
        remaining: None,
        resume_token: None,
    };
    let auth_ok_str = serde_json::to_string(&auth_ok).unwrap();
    assert!(auth_ok_str.contains(r#""hostInfo""#));
    assert!(auth_ok_str.contains(r#""activeDisplayId":"0""#));
    assert!(!auth_ok_str.contains("resumeToken"));
    assert_eq!(
        serde_json::from_str::<DirectControlMsg>(&auth_ok_str).unwrap(),
        auth_ok
    );

    for msg in [
        DirectControlMsg::AuthPassword {
            proof: "abcd==".to_string(),
        },
        DirectControlMsg::AuthApprove,
        DirectControlMsg::AuthResume {
            token: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        },
        DirectControlMsg::AuthResult {
            ok: false,
            permissions: None,
            host_info: None,
            reason: Some(AuthFailReason::BadPassword),
            retry: Some(true),
            remaining: Some(4),
            resume_token: None,
        },
        DirectControlMsg::VideoAck { seq: 42 },
        DirectControlMsg::Special {
            action: SpecialAction::CtrlAltDel,
        },
        DirectControlMsg::ClientViewport {
            width: 393,
            height: 852,
            scale_factor: 3.0,
        },
        DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(393),
            height: Some(852),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: Some(VirtualDisplayClarity::Readable),
        },
        DirectControlMsg::WindowAction {
            window_id: "hwnd-1".to_string(),
            action: WindowWorkbenchAction::LeftHalf,
        },
        DirectControlMsg::WindowListResult {
            req_id: "r1".to_string(),
            windows: Some(vec![
                RemoteWindowInfo {
                    id: "hwnd-1".to_string(),
                    title: "Code".to_string(),
                    app_name: "Code.exe".to_string(),
                    minimized: false,
                    on_active_display: Some(true),
                    icon_data_url: Some("data:image/png;base64,iVBORw0KGgo=".to_string()),
                    can_restore: Some(true),
                    executable: Some("Code.exe".to_string()),
                },
                RemoteWindowInfo {
                    id: "hwnd-2".to_string(),
                    title: "Notes".to_string(),
                    app_name: "notepad.exe".to_string(),
                    minimized: true,
                    on_active_display: None,
                    icon_data_url: None,
                    can_restore: None,
                    executable: None,
                },
            ]),
            error: None,
        },
        DirectControlMsg::Notice {
            level: NoticeLevel::Info,
            code: "ok".to_string(),
            text: "ready".to_string(),
        },
        DirectControlMsg::FsMkdir {
            req_id: "mk-1".to_string(),
            parent: Some("C:\\Users".to_string()),
            name: "docs".to_string(),
        },
        DirectControlMsg::FsMkdirResult {
            req_id: "mk-1".to_string(),
            path: Some("C:\\Users\\docs".to_string()),
            error: None,
        },
        DirectControlMsg::ClipboardPull {
            req_id: "cp-1".to_string(),
        },
        DirectControlMsg::ClipboardPullResult {
            req_id: "cp-1".to_string(),
            text: Some("hello".to_string()),
            error: None,
        },
        DirectControlMsg::FileAck {
            id: "dl-1".to_string(),
            bytes: 65_536,
        },
        DirectControlMsg::Hangup {
            reason: Some("user_hangup".to_string()),
        },
    ] {
        let s = serde_json::to_string(&msg).unwrap();
        assert_eq!(serde_json::from_str::<DirectControlMsg>(&s).unwrap(), msg);
    }

    let file_offer = FileMsg::FileOffer {
        id: "0123abcd".to_string(),
        name: "report.pdf".to_string(),
        size: 131_072,
        target_dir: None,
        offset: None,
    };
    let fo_str = serde_json::to_string(&file_offer).unwrap();
    assert!(fo_str.contains(r#""targetDir":null"#));
    assert_eq!(serde_json::from_str::<FileMsg>(&fo_str).unwrap(), file_offer);
    // DirectControlMsg also parses 0x01 file control messages cleanly
    assert!(matches!(
        serde_json::from_str::<DirectControlMsg>(&fo_str).unwrap(),
        DirectControlMsg::FileOffer { .. }
    ));

    let ev = InputEvent::MouseMove { x: 0.25, y: 0.75 };
    assert_eq!(
        serde_json::from_str::<InputEvent>(&serde_json::to_string(&ev).unwrap()).unwrap(),
        ev
    );

    // 0x03 VideoFrameHeader
    let vh = VideoFrameHeader {
        codec: VIDEO_CODEC_JPEG,
        frame_seq: 77,
        width: 1920,
        height: 1080,
        ts_ms: 1_733_145_600_123,
    };
    let encoded_vf = vh.encode_frame(&[0xFF, 0xD8, 0xFF, 0xD9]);
    assert_eq!(encoded_vf.len(), VideoFrameHeader::LEN + 4);
    let (vh_dec, img_dec) = VideoFrameHeader::decode(&encoded_vf).unwrap();
    assert_eq!(vh_dec, vh);
    assert_eq!(img_dec, &[0xFF, 0xD8, 0xFF, 0xD9]);
    assert!(VideoFrameHeader::decode(&encoded_vf[..16]).is_err());

    let vh_png = VideoFrameHeader {
        codec: VIDEO_CODEC_PNG,
        ..vh
    };
    assert_eq!(
        VideoFrameHeader::decode(&vh_png.encode()).unwrap().0,
        vh_png
    );
    let mut bad_codec = vh.encode();
    bad_codec[0] = 99;
    assert!(VideoFrameHeader::decode(&bad_codec).is_err());

    // 0x04 FileChunkHeader
    let fch = FileChunkHeader {
        id: "a1b2c3d4".to_string(),
        offset: 65_536,
    };
    let encoded_fc = fch.encode_chunk(b"hello-file").unwrap();
    let (fch_dec, chunk_bytes) = FileChunkHeader::decode(&encoded_fc).unwrap();
    assert_eq!(fch_dec, fch);
    assert_eq!(chunk_bytes, b"hello-file");
    assert_eq!(CHAN_FILE, 0x04);
    assert!(FileChunkHeader {
        id: String::new(),
        offset: 0
    }
    .encode()
    .is_err());

    // 0x05 ScreenshotChunkHeader
    let sch = ScreenshotChunkHeader {
        req_id: "shot-01".to_string(),
        chunk_idx: 1,
        total_chunks: 3,
        width: 2560,
        height: 1440,
    };
    let encoded_sc = sch.encode_chunk(&[0x89, b'P', b'N', b'G']).unwrap();
    let (sch_dec, png_slice) = ScreenshotChunkHeader::decode(&encoded_sc).unwrap();
    assert_eq!(sch_dec, sch);
    assert_eq!(png_slice, &[0x89, b'P', b'N', b'G']);
    assert_eq!(CHAN_SCREENSHOT, 0x05);
    assert!(ScreenshotChunkHeader {
        chunk_idx: 3,
        ..sch
    }
    .encode()
    .is_err());

    assert_eq!(sanitize_file_name("../evil\\CON.txt "), "_CON.txt");
    assert_eq!(sanitize_file_name(".."), "file");
}

#[test]
fn normalize_and_parse_serverless_direct_links_and_invites() {
    assert_eq!(
        normalize_host_addr("192.168.1.50", DEFAULT_DIRECT_PORT),
        Some("192.168.1.50:21120".to_string())
    );
    assert_eq!(
        normalize_host_addr("192.168.1.50:21120", DEFAULT_DIRECT_PORT),
        Some("192.168.1.50:21120".to_string())
    );
    assert_eq!(
        normalize_host_addr("100.64.0.8:30000", DEFAULT_DIRECT_PORT),
        Some("100.64.0.8:30000".to_string())
    );
    assert_eq!(
        normalize_host_addr("[::1]:21120", DEFAULT_DIRECT_PORT),
        Some("[::1]:21120".to_string())
    );
    assert_eq!(
        normalize_host_addr("[fe80::1]:21120", DEFAULT_DIRECT_PORT),
        Some("[fe80::1]:21120".to_string())
    );
    assert_eq!(
        normalize_host_addr("Office.LOCAL:21120", DEFAULT_DIRECT_PORT),
        Some("office.local:21120".to_string())
    );
    assert_eq!(
        normalize_host_addr("office.local", DEFAULT_DIRECT_PORT),
        Some("office.local:21120".to_string())
    );

    // Reject zone %, invalid ports, malformed IPs, dangerous schemes, plain numbers
    for bad in [
        "",
        "   ",
        "[fe80::1%eth0]:21120",
        "[fe80::1%25eth0]:21120",
        "192.168.1.50:0",
        "192.168.1.50:70000",
        "999.168.1.50:21120",
        "999.168.1.50",
        "123456789",
        "hello",
        "http://evil.com/ws",
        "javascript:alert(1)",
    ] {
        assert_eq!(
            normalize_host_addr(bad, DEFAULT_DIRECT_PORT),
            None,
            "expected None for {bad:?}"
        );
    }

    let full = ConnectLinkData {
        addr: "192.168.1.50:21120".to_string(),
        alt_addrs: vec![
            "100.64.0.8:21120".to_string(),
            "[fd7a:115c:a1e0::5]:21120".to_string(),
        ],
        relay: None,
        fingerprint: Some("a1b2c3d4e5f60718".to_string()),
        password: Some("ab12cd".to_string()),
        mode: Some(SessionMode::Control),
        virtual_display: Some(VirtualDisplayPreset::Auto),
        privacy: Some(true),
    };

    let iwr_url = build_connect_link(&full, LinkScheme::Iwr);
    assert!(iwr_url.starts_with("iwr://connect?"));
    assert!(iwr_url.contains("addr=192.168.1.50%3A21120"));
    assert!(iwr_url.contains("fp=a1b2c3d4e5f60718"));
    assert!(iwr_url.contains("vd=auto"));
    assert_eq!(parse_connect_link(&iwr_url), Some(full.clone()));

    let web_url = build_connect_link(
        &full,
        LinkScheme::WebOrigin("https://viewer.example.com/".to_string()),
    );
    assert!(web_url.starts_with("https://viewer.example.com/#/connect?"));
    assert_eq!(parse_connect_link(&web_url), Some(full.clone()));

    assert_eq!(
        parse_connect_link("iwr://connect?addr=192.168.1.50"),
        Some(ConnectLinkData {
            addr: "192.168.1.50:21120".to_string(),
            ..Default::default()
        })
    );
    assert_eq!(
        parse_connect_link("snug://connect?addr=192.168.1.50:21120"),
        None,
        "snug:// is not an iwRemote custom URL scheme"
    );

    // Hash route & bare endpoints
    assert_eq!(
        parse_connect_link(
            "#/connect?addr=office.local:21120&fp=A1B2C3D4E5F60718&pwd=sec99&mode=view&vd=tablet&privacy=0"
        ),
        Some(ConnectLinkData {
            addr: "office.local:21120".to_string(),
            alt_addrs: vec![],
            relay: None,
            fingerprint: Some("a1b2c3d4e5f60718".to_string()),
            password: Some("sec99".to_string()),
            mode: Some(SessionMode::View),
            virtual_display: Some(VirtualDisplayPreset::Tablet),
            privacy: Some(false),
        })
    );
    assert_eq!(
        parse_connect_link("192.168.1.50"),
        Some(ConnectLinkData {
            addr: "192.168.1.50:21120".to_string(),
            ..Default::default()
        })
    );
    assert_eq!(
        parse_connect_link("[fe80::1]:21120"),
        Some(ConnectLinkData {
            addr: "[fe80::1]:21120".to_string(),
            ..Default::default()
        })
    );
    assert_eq!(
        parse_connect_link("office.local:21120"),
        Some(ConnectLinkData {
            addr: "office.local:21120".to_string(),
            ..Default::default()
        })
    );

    // Multi-line Chinese and English invite text
    let zh_invite = "iwRemote 直连邀请\n地址：192.168.1.50:21120\n指纹：a1b2c3d4e5f60718\n密码：ab12cd";
    assert_eq!(
        parse_connect_link(zh_invite),
        Some(ConnectLinkData {
            addr: "192.168.1.50:21120".to_string(),
            fingerprint: Some("a1b2c3d4e5f60718".to_string()),
            password: Some("ab12cd".to_string()),
            ..Default::default()
        })
    );

    let en_invite = "Connect to my PC:\nHost: office.local:21120\nFP: 0123456789ABCDEF\nPassword: xyz987";
    assert_eq!(
        parse_connect_link(en_invite),
        Some(ConnectLinkData {
            addr: "office.local:21120".to_string(),
            fingerprint: Some("0123456789abcdef".to_string()),
            password: Some("xyz987".to_string()),
            ..Default::default()
        })
    );

    let embedded_iwr =
        "点击连接我的电脑：iwr://connect?addr=192.168.1.50:21120&fp=a1b2c3d4e5f60718&pwd=xyz789&vd=phone";
    assert_eq!(
        parse_connect_link(embedded_iwr),
        Some(ConnectLinkData {
            addr: "192.168.1.50:21120".to_string(),
            fingerprint: Some("a1b2c3d4e5f60718".to_string()),
            password: Some("xyz789".to_string()),
            virtual_display: Some(VirtualDisplayPreset::Phone),
            ..Default::default()
        })
    );

    // Relay query parameter, standalone wss:// endpoint, and multi-line relay invite
    let relay_link_data = ConnectLinkData {
        addr: "192.168.1.50:21120".to_string(),
        relay: Some("wss://relay.example.com:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718".to_string()),
        fingerprint: Some("a1b2c3d4e5f60718".to_string()),
        password: Some("ab12cd".to_string()),
        ..Default::default()
    };
    let iwr_relay_url = build_connect_link(&relay_link_data, LinkScheme::Iwr);
    assert!(iwr_relay_url.contains("relay=wss%3A%2F%2Frelay.example.com%3A21121"));
    assert_eq!(parse_connect_link(&iwr_relay_url), Some(relay_link_data.clone()));
    assert!(
        iwr_protocol::links::try_build_connect_link(
            &ConnectLinkData {
                addr: "192.168.1.50:21120".to_string(),
                relay: Some("http://relay.example.com:21121".to_string()),
                ..Default::default()
            },
            LinkScheme::Iwr,
        )
        .is_err()
    );

    assert_eq!(
        parse_connect_link("wss://relay.example.com:21121/iwr-relay/connect?fp=A1B2C3D4E5F60718"),
        Some(ConnectLinkData {
            addr: "wss://relay.example.com:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718".to_string(),
            fingerprint: Some("a1b2c3d4e5f60718".to_string()),
            ..Default::default()
        })
    );

    let invite_with_relay = "iwRemote 直连邀请\n直连地址: 192.168.1.50:21120\n中继地址: wss://relay.example.com:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718\n指纹: a1b2c3d4e5f60718";
    assert_eq!(
        parse_connect_link(invite_with_relay),
        Some(ConnectLinkData {
            addr: "192.168.1.50:21120".to_string(),
            relay: Some("wss://relay.example.com:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718".to_string()),
            fingerprint: Some("a1b2c3d4e5f60718".to_string()),
            ..Default::default()
        })
    );
    assert_eq!(
        parse_connect_link("点击连接：snug://connect?addr=192.168.1.50:21120"),
        None
    );
    assert_eq!(
        parse_connect_link("iwr://connect?addr=192.168.1.50:21120&relay=http://evil.com:21121"),
        None
    );
    assert_eq!(
        parse_connect_link("ws://user:pass@relay.example.com:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718"),
        None
    );

    // Dangerous schemes, missing #/connect, zone %, bad fp, oversized input MUST return None
    for rejected in [
        "",
        "   ",
        "javascript:alert(1)",
        "javascript:192.168.1.50:21120",
        "file:///etc/passwd?addr=192.168.1.50:21120",
        "data:text/html,iwr://connect?addr=192.168.1.50",
        "vbscript:msgbox(1)",
        "http://192.168.1.50:21120",
        "https://evil.example.com/ws",
        "[fe80::1%eth0]:21120",
        "iwr://connect?addr=%5Bfe80%3A%3A1%25eth0%5D%3A21120",
        "iwr://connect?addr=192.168.1.50:21120&fp=not-valid-hex",
        "iwr://connect?addr=192.168.1.50:21120&fp=1234",
        &format!("iwr://connect?addr=192.168.1.50:21120&pwd={}", "a".repeat(2050)),
    ] {
        assert_eq!(
            parse_connect_link(rejected),
            None,
            "expected None for {rejected:?}"
        );
    }
}

fn assert_finder_at(qr: &QrMatrix, r0: isize, c0: isize) {
    for dr in 0..7isize {
        for dc in 0..7isize {
            let dist = (dr - 3).abs().max((dc - 3).abs());
            let expected = if dist == 2 { 0 } else { 1 };
            let r = (r0 + dr) as usize;
            let c = (c0 + dc) as usize;
            assert_eq!(qr.modules[r * qr.size + c], expected);
        }
    }
    for dr in -1..=7isize {
        for dc in -1..=7isize {
            if (0..7).contains(&dr) && (0..7).contains(&dc) {
                continue;
            }
            let r = r0 + dr;
            let c = c0 + dc;
            if r >= 0 && (r as usize) < qr.size && c >= 0 && (c as usize) < qr.size {
                assert_eq!(qr.modules[(r as usize) * qr.size + (c as usize)], 0);
            }
        }
    }
}

fn verify_and_decode_qr_level_l(qr: &QrMatrix) -> String {
    let size = qr.size;
    assert!((21..=61).contains(&size) && (size - 17).is_multiple_of(4));
    let version = (size - 17) / 4;
    assert!((1..=11).contains(&version));
    assert_eq!(qr.modules.len(), size * size);

    let at = |r: usize, c: usize| -> u32 { u32::from(qr.modules[r * size + c]) };

    let tl_coords: [(usize, usize); 15] = [
        (0, 8),
        (1, 8),
        (2, 8),
        (3, 8),
        (4, 8),
        (5, 8),
        (7, 8),
        (8, 8),
        (8, 7),
        (8, 5),
        (8, 4),
        (8, 3),
        (8, 2),
        (8, 1),
        (8, 0),
    ];
    let mut fmt1 = 0u32;
    for (i, &(r, c)) in tl_coords.iter().enumerate() {
        fmt1 |= at(r, c) << i;
    }
    let mut fmt2 = 0u32;
    for i in 0..8 {
        fmt2 |= at(8, size - 1 - i) << i;
    }
    for i in 8..15 {
        fmt2 |= at(size - 15 + i, 8) << i;
    }
    assert_eq!(fmt1, fmt2);

    let unmasked_fmt = fmt1 ^ 0x5412;
    let data5 = unmasked_fmt >> 10;
    assert_eq!(data5 >> 3, 0b01); // ECC Level L
    let mask = (data5 & 0b111) as u8;

    let mut rem = unmasked_fmt;
    for i in (10..=14).rev() {
        if ((rem >> i) & 1) != 0 {
            rem ^= 0x537 << (i - 10);
        }
    }
    assert_eq!(rem, 0);

    if version >= 7 {
        let mut v1 = 0u32;
        let mut v2 = 0u32;
        for i in 0..18 {
            let a = i / 3;
            let b = i % 3;
            v1 |= at(size - 11 + b, a) << i;
            v2 |= at(a, size - 11 + b) << i;
        }
        assert_eq!(v1, v2);
        assert_eq!((v1 >> 12) as usize, version);
        let mut vrem = v1;
        for i in (12..=17).rev() {
            if ((vrem >> i) & 1) != 0 {
                vrem ^= 0x1f25 << (i - 12);
            }
        }
        assert_eq!(vrem, 0);
    }

    let mut reserved = vec![false; size * size];
    fn mark_rect(reserved: &mut [bool], size: usize, r0: usize, c0: usize, h: usize, w: usize) {
        for r in r0..(r0 + h) {
            for c in c0..(c0 + w) {
                if r < size && c < size {
                    reserved[r * size + c] = true;
                }
            }
        }
    }
    mark_rect(&mut reserved, size, 0, 0, 9, 9);
    mark_rect(&mut reserved, size, 0, size - 8, 9, 8);
    mark_rect(&mut reserved, size, size - 8, 0, 8, 9);
    for i in 8..(size - 8) {
        reserved[6 * size + i] = true;
        reserved[i * size + 6] = true;
    }
    if version >= 2 {
        let coords: Vec<usize> = if version <= 6 {
            vec![6, size - 7]
        } else {
            vec![6, (6 + size - 7) / 2, size - 7]
        };
        for &cr in &coords {
            for &cc in &coords {
                if (cr == 6 && cc == 6)
                    || (cr == 6 && cc == size - 7)
                    || (cr == size - 7 && cc == 6)
                {
                    continue;
                }
                mark_rect(&mut reserved, size, cr - 2, cc - 2, 5, 5);
            }
        }
    }
    if version >= 7 {
        mark_rect(&mut reserved, size, size - 11, 0, 3, 6);
        mark_rect(&mut reserved, size, 0, size - 11, 6, 3);
    }

    let mask_fn = |r: usize, c: usize| -> bool {
        match mask {
            0 => (r + c).is_multiple_of(2),
            1 => r.is_multiple_of(2),
            2 => c.is_multiple_of(3),
            3 => (r + c).is_multiple_of(3),
            4 => ((r / 2) + (c / 3)).is_multiple_of(2),
            5 => ((r * c) % 2) + ((r * c) % 3) == 0,
            6 => (((r * c) % 2) + ((r * c) % 3)).is_multiple_of(2),
            _ => (((r + c) % 2) + ((r * c) % 3)).is_multiple_of(2),
        }
    };

    let mut bits = Vec::new();
    let mut upward = true;
    let mut col = (size - 1) as isize;
    while col > 0 {
        if col == 6 {
            col = 5;
        }
        for step in 0..size {
            let row = if upward { size - 1 - step } else { step };
            for c in [col as usize, (col - 1) as usize] {
                if !reserved[row * size + c] {
                    let raw = qr.modules[row * size + c];
                    bits.push(if mask_fn(row, c) { raw ^ 1 } else { raw });
                }
            }
        }
        upward = !upward;
        col -= 2;
    }

    let mut codewords = Vec::new();
    let mut i = 0;
    while i + 8 <= bits.len() {
        let mut b = 0u8;
        for k in 0..8 {
            b = (b << 1) | bits[i + k];
        }
        codewords.push(b);
        i += 8;
    }

    let (ec_len, g1_b, g1_d, g2_b, g2_d): (usize, usize, usize, usize, usize) = match version {
        1 => (7, 1, 19, 0, 0),
        2 => (10, 1, 34, 0, 0),
        3 => (15, 1, 55, 0, 0),
        4 => (20, 1, 80, 0, 0),
        5 => (26, 1, 108, 0, 0),
        6 => (18, 2, 68, 0, 0),
        7 => (20, 2, 78, 0, 0),
        8 => (24, 2, 97, 0, 0),
        9 => (30, 2, 116, 0, 0),
        10 => (18, 2, 68, 2, 69),
        11 => (20, 4, 81, 0, 0),
        _ => unreachable!(),
    };
    let mut block_lengths = vec![g1_d; g1_b];
    block_lengths.extend(vec![g2_d; g2_b]);
    let num_blocks = block_lengths.len();
    let mut data_blocks = vec![Vec::<u8>::new(); num_blocks];
    let mut ec_blocks = vec![Vec::<u8>::new(); num_blocks];

    let mut idx = 0;
    let max_d = *block_lengths.iter().max().unwrap();
    for col_idx in 0..max_d {
        for b in 0..num_blocks {
            if col_idx < block_lengths[b] {
                data_blocks[b].push(codewords[idx]);
                idx += 1;
            }
        }
    }
    for _ in 0..ec_len {
        for blk in ec_blocks.iter_mut().take(num_blocks) {
            blk.push(codewords[idx]);
            idx += 1;
        }
    }

    let mut exp = [0u8; 512];
    let mut log = [0usize; 256];
    let mut x = 1usize;
    for k in 0..255 {
        exp[k] = x as u8;
        exp[k + 255] = x as u8;
        log[x] = k;
        x <<= 1;
        if (x & 0x100) != 0 {
            x ^= 0x11d;
        }
    }
    for b in 0..num_blocks {
        let mut full = data_blocks[b].clone();
        full.extend_from_slice(&ec_blocks[b]);
        for j in 0..ec_len {
            let mut syn = 0u8;
            for &byte in &full {
                syn = if syn == 0 {
                    byte
                } else {
                    exp[log[usize::from(syn)] + j] ^ byte
                };
            }
            assert_eq!(syn, 0, "non-zero RS syndrome in block {b}, root {j}");
        }
    }

    let mut data_bits = Vec::new();
    for blk in &data_blocks {
        for &byte in blk {
            for k in (0..8).rev() {
                data_bits.push((byte >> k) & 1);
            }
        }
    }
    let read_bits = |offset: usize, len: usize| -> usize {
        let mut v = 0usize;
        for k in 0..len {
            v = (v << 1) | usize::from(data_bits[offset + k]);
        }
        v
    };
    assert_eq!(read_bits(0, 4), 0b0100);
    let count_bits = if version <= 9 { 8 } else { 16 };
    let byte_len = read_bits(4, count_bits);
    let mut payload = vec![0u8; byte_len];
    for (k, byte) in payload.iter_mut().enumerate().take(byte_len) {
        *byte = read_bits(4 + count_bits + k * 8, 8) as u8;
    }
    String::from_utf8(payload).unwrap()
}

#[test]
fn qr_encoder_v1_to_v11_finder_patterns_and_295_byte_capacity() {
    let url = "iwr://connect?addr=192.168.1.50%3A21120&alt=100.64.0.8%3A21120&fp=a1b2c3d4e5f60718&pwd=ab12cd&mode=control&vd=auto";
    let qr = encode_qr(url).expect("encode iwr link");
    assert_finder_at(&qr, 0, 0);
    assert_finder_at(&qr, 0, (qr.size - 7) as isize);
    assert_finder_at(&qr, (qr.size - 7) as isize, 0);
    assert_eq!(qr.modules[(qr.size - 8) * qr.size + 8], 1);
    assert_eq!(verify_and_decode_qr_level_l(&qr), url);

    for sample in [
        "a".to_string(),
        "iwr://connect?addr=192.168.1.50:21120".to_string(),
        "v7-sample-".repeat(15),
        "x".repeat(250),
        "z".repeat(295),
    ] {
        let m = encode_qr(&sample).expect("encode sample");
        assert_eq!(verify_and_decode_qr_level_l(&m), sample);
    }

    assert_eq!(encode_qr(""), Err(QrError::EmptyInput));
    assert_eq!(
        encode_qr(&"a".repeat(296)),
        Err(QrError::PayloadTooLarge {
            byte_len: 296,
            max_bytes: 295,
        })
    );
    assert_eq!(
        encode_qr(&"中".repeat(100)),
        Err(QrError::PayloadTooLarge {
            byte_len: 300,
            max_bytes: 295,
        })
    );
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TestVectorSpec {
    protocol_version: u32,
    aad: String,
    nonce_layout: String,
    transcript_prefix: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CipherFrameVector {
    seq: u64,
    channel: u8,
    plaintext_utf8: Option<String>,
    plaintext_hex: String,
    frame_hex: String,
    frame_b64: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct V3TestVectors {
    spec: TestVectorSpec,
    ctl_ephemeral_sk_hex: String,
    ctl_ephemeral_pk_hex: String,
    ctl_nonce_hex: String,
    host_ephemeral_sk_hex: String,
    host_ephemeral_pk_hex: String,
    host_nonce_hex: String,
    host_identity_sk_hex: String,
    host_identity_pk_hex: String,
    host_fingerprint: String,
    shared_secret_hex: String,
    transcript_hash_hex: String,
    host_signature_hex: String,
    c2h_key_hex: String,
    h2c_key_hex: String,
    auth_token_hex: String,
    password: String,
    password_salt_hex: String,
    password_iterations: u32,
    password_key_hex: String,
    password_proof_hex: String,
    password_proof_b64: String,
    c2h_frames: Vec<CipherFrameVector>,
    h2c_frames: Vec<CipherFrameVector>,
}

fn hex32(h: &str) -> [u8; 32] {
    decode_hex(h).unwrap().try_into().unwrap()
}

fn hex16(h: &str) -> [u8; 16] {
    decode_hex(h).unwrap().try_into().unwrap()
}

fn hex64(h: &str) -> [u8; 64] {
    decode_hex(h).unwrap().try_into().unwrap()
}

#[test]
fn deterministic_v3_test_vectors_match_byte_for_byte() {
    let raw = include_str!("../fixtures/v3-test-vectors.json");
    let vecs: V3TestVectors = serde_json::from_str(raw).expect("valid v3-test-vectors.json");

    assert_eq!(vecs.spec.protocol_version, PROTOCOL_VERSION);
    assert_eq!(vecs.spec.aad, "seq_be_8B");
    assert!(!vecs.spec.nonce_layout.is_empty());
    assert_eq!(vecs.spec.transcript_prefix, "iwr-v3-hello");

    let ctl_sk = hex32(&vecs.ctl_ephemeral_sk_hex);
    let ctl_pk = x25519_public_key(&ctl_sk);
    assert_eq!(encode_hex(&ctl_pk), vecs.ctl_ephemeral_pk_hex);

    let host_sk = hex32(&vecs.host_ephemeral_sk_hex);
    let host_pk = x25519_public_key(&host_sk);
    assert_eq!(encode_hex(&host_pk), vecs.host_ephemeral_pk_hex);

    let shared_c = x25519_diffie_hellman(&ctl_sk, &host_pk).unwrap();
    let shared_h = x25519_diffie_hellman(&host_sk, &ctl_pk).unwrap();
    assert_eq!(shared_c, shared_h);
    assert_eq!(encode_hex(&shared_c), vecs.shared_secret_hex);

    let host_id = IdentityKeypair::from_secret_bytes(hex32(&vecs.host_identity_sk_hex));
    assert_eq!(encode_hex(&host_id.public_bytes()), vecs.host_identity_pk_hex);
    assert_eq!(host_id.fingerprint(), vecs.host_fingerprint);

    let ctl_nonce = hex16(&vecs.ctl_nonce_hex);
    let host_nonce = hex16(&vecs.host_nonce_hex);
    let transcript = compute_transcript_hash(&ctl_pk, &ctl_nonce, &host_pk, &host_nonce);
    assert_eq!(encode_hex(&transcript), vecs.transcript_hash_hex);

    let sig = host_id.sign(&transcript);
    assert_eq!(encode_hex(&sig), vecs.host_signature_hex);
    assert!(verify_identity_sig(
        &host_id.public_bytes(),
        &transcript,
        &hex64(&vecs.host_signature_hex)
    ));

    let keys = derive_session_keys(&shared_c, &ctl_nonce, &host_nonce, &transcript).unwrap();
    assert_eq!(encode_hex(&keys.c2h_key), vecs.c2h_key_hex);
    assert_eq!(encode_hex(&keys.h2c_key), vecs.h2c_key_hex);
    assert_eq!(encode_hex(&keys.auth_token), vecs.auth_token_hex);

    let salt = hex16(&vecs.password_salt_hex);
    let pw_key = derive_password_key(&vecs.password, &salt, vecs.password_iterations);
    assert_eq!(encode_hex(&pw_key), vecs.password_key_hex);

    let proof = compute_password_proof(&pw_key, &keys.auth_token);
    assert_eq!(encode_hex(&proof), vecs.password_proof_hex);
    assert_eq!(encode_base64(&proof), vecs.password_proof_b64);
    assert!(verify_password_proof(&pw_key, &keys.auth_token, &proof));

    assert!(vecs.c2h_frames.len() >= 2);
    let mut c2h_seal = DirectionalCipher::new(keys.c2h_key);
    let mut c2h_open = DirectionalCipher::new(keys.c2h_key);
    for fv in &vecs.c2h_frames {
        assert_eq!(c2h_seal.seq(), fv.seq);
        let pt = decode_hex(&fv.plaintext_hex).unwrap();
        if let Some(ref utf8) = fv.plaintext_utf8 {
            assert_eq!(pt, utf8.as_bytes());
        }
        let sealed = c2h_seal.seal(fv.channel, &pt).unwrap();
        assert_eq!(encode_hex(&sealed), fv.frame_hex);
        assert_eq!(encode_base64(&sealed), fv.frame_b64);
        assert_eq!(decode_base64(&fv.frame_b64).unwrap(), sealed);

        let (ch, opened) = c2h_open.open(&sealed).unwrap();
        assert_eq!(ch, fv.channel);
        assert_eq!(opened, pt);
    }

    assert!(vecs.h2c_frames.len() >= 2);
    let mut h2c_seal = DirectionalCipher::new(keys.h2c_key);
    let mut h2c_open = DirectionalCipher::new(keys.h2c_key);
    for fv in &vecs.h2c_frames {
        assert_eq!(h2c_seal.seq(), fv.seq);
        let pt = decode_hex(&fv.plaintext_hex).unwrap();
        let sealed = h2c_seal.seal(fv.channel, &pt).unwrap();
        assert_eq!(encode_hex(&sealed), fv.frame_hex);
        assert_eq!(encode_base64(&sealed), fv.frame_b64);

        let (ch, opened) = h2c_open.open(&sealed).unwrap();
        assert_eq!(ch, fv.channel);
        assert_eq!(opened, pt);
    }
}

#[test]
fn decode_hex_and_sanitize_file_name_edge_cases() {
    use iwr_protocol::sanitize_file_name;

    assert!(decode_hex("abc").is_err(), "odd-length hex must fail");
    assert!(decode_hex("zz").is_err(), "non-hex chars must fail");
    assert_eq!(decode_hex("").unwrap(), Vec::<u8>::new());
    assert_eq!(decode_hex("0aFF").unwrap(), vec![0x0a, 0xff]);

    // Windows reserved device names (with and without extension) must be neutralized
    let com1 = sanitize_file_name("COM1.txt");
    assert!(!com1.eq_ignore_ascii_case("COM1.txt"));
    assert!(com1.ends_with(".txt"));
    let nul = sanitize_file_name("nul");
    assert!(!nul.eq_ignore_ascii_case("nul"));
    assert!(!nul.is_empty());

    // Multi-byte UTF-8 names longer than 255 bytes must truncate cleanly on a char boundary
    let long_utf8 = "中文测试文件名".repeat(30) + ".bin";
    let sanitized = sanitize_file_name(&long_utf8);
    assert!(sanitized.len() <= 255);
    assert!(sanitized.is_char_boundary(sanitized.len()));
    assert!(!sanitized.is_empty());
}

#[test]
fn tiled_video_payload_and_header_round_trip_and_bounds_validation() {
    let payload = TiledVideoPayload {
        flags: TILE_FLAG_KEYFRAME | TILE_FLAG_LOSSLESS_SETTLE,
        tiles: vec![
            VideoTileRect {
                x: 0,
                y: 0,
                w: 128,
                h: 64,
                codec: VIDEO_CODEC_JPEG,
                bytes: vec![0xff, 0xd8, 0x01, 0xff, 0xd9],
            },
            VideoTileRect {
                x: 128,
                y: 64,
                w: 64,
                h: 48,
                codec: VIDEO_CODEC_PNG,
                bytes: vec![0x89, b'P', b'N', b'G'],
            },
        ],
    };

    let encoded_payload = payload.encode();
    assert_eq!(encoded_payload[0], TILE_FLAG_KEYFRAME | TILE_FLAG_LOSSLESS_SETTLE);
    assert_eq!(&encoded_payload[1..3], &2u16.to_be_bytes());
    assert_eq!(encoded_payload.len(), 3 + (13 + 5) + (13 + 4));

    let vh = VideoFrameHeader {
        codec: VIDEO_CODEC_TILED,
        frame_seq: 123,
        width: 1920,
        height: 1080,
        ts_ms: 987_654_321,
    };
    let wire_frame = vh.encode_frame(&encoded_payload);
    let (dec_vh, dec_tail) = VideoFrameHeader::decode(&wire_frame).expect("decode VIDEO_CODEC_TILED");
    assert_eq!(dec_vh, vh);
    let dec_payload =
        TiledVideoPayload::decode(dec_tail, dec_vh.width, dec_vh.height).expect("decode tiled payload");
    assert_eq!(dec_payload, payload);

    // Unknown codec 99 is still rejected.
    let mut bad_vh = vh.encode();
    bad_vh[0] = 99;
    assert!(VideoFrameHeader::decode(&bad_vh).is_err());

    // Empty tile list round-trips cleanly.
    let empty_payload = TiledVideoPayload {
        flags: 0,
        tiles: Vec::new(),
    };
    assert_eq!(
        TiledVideoPayload::decode(&empty_payload.encode(), 1920, 1080).unwrap(),
        empty_payload
    );

    // Too-short header rejected.
    assert!(TiledVideoPayload::decode(&[0u8; 2], 1920, 1080).is_err());

    // rect_count > 4096 rejected.
    assert!(TiledVideoPayload::decode(&[0u8, 0x10, 0x01], 1920, 1080).is_err());

    // Zero width or height rejected.
    let zero_w = TiledVideoPayload {
        flags: 0,
        tiles: vec![VideoTileRect {
            x: 0,
            y: 0,
            w: 0,
            h: 64,
            codec: VIDEO_CODEC_PNG,
            bytes: vec![1],
        }],
    };
    assert!(TiledVideoPayload::decode(&zero_w.encode(), 1920, 1080).is_err());

    let zero_h = TiledVideoPayload {
        flags: 0,
        tiles: vec![VideoTileRect {
            x: 0,
            y: 0,
            w: 64,
            h: 0,
            codec: VIDEO_CODEC_PNG,
            bytes: vec![1],
        }],
    };
    assert!(TiledVideoPayload::decode(&zero_h.encode(), 1920, 1080).is_err());

    // Out-of-bounds x + w or y + h (including u16 overflow) rejected.
    for (x, y, w, h) in [
        (1900, 0, 64, 64),
        (0, 1050, 64, 64),
        (65530, 0, 10, 10),
        (0, 65530, 10, 10),
    ] {
        let oob = TiledVideoPayload {
            flags: 0,
            tiles: vec![VideoTileRect {
                x,
                y,
                w,
                h,
                codec: VIDEO_CODEC_JPEG,
                bytes: vec![1],
            }],
        };
        assert!(TiledVideoPayload::decode(&oob.encode(), 1920, 1080).is_err());
    }

    // Invalid tile codec rejected.
    let bad_tile_codec = TiledVideoPayload {
        flags: 0,
        tiles: vec![VideoTileRect {
            x: 0,
            y: 0,
            w: 64,
            h: 64,
            codec: VIDEO_CODEC_TILED,
            bytes: vec![1],
        }],
    };
    assert!(TiledVideoPayload::decode(&bad_tile_codec.encode(), 1920, 1080).is_err());

    // Truncated tile data rejected.
    let mut trunc = payload.encode();
    trunc.pop();
    assert!(TiledVideoPayload::decode(&trunc, 1920, 1080).is_err());
}

#[test]
fn stream_caps_and_cursor_shape_json_round_trip() {
    let caps = DirectControlMsg::StreamCaps {
        tiled_codec: true,
        h264_codec: true,
        max_inflight: 4,
        lossless_settle: true,
        cursor_shape: true,
        text_focus: true,
        output_scale_permille: None,
    };
    let caps_json = serde_json::to_value(&caps).unwrap();
    assert_eq!(caps_json["t"], "stream-caps");
    assert_eq!(caps_json["tiledCodec"], true);
    assert_eq!(caps_json["h264Codec"], true);
    assert_eq!(caps_json["maxInflight"], 4);
    assert_eq!(caps_json["losslessSettle"], true);
    assert_eq!(caps_json["cursorShape"], true);
    assert_eq!(caps_json["textFocus"], true);
    assert_eq!(serde_json::from_value::<DirectControlMsg>(caps_json).unwrap(), caps);

    // Defaults apply when optional fields are omitted.
    let parsed_defaults: DirectControlMsg = serde_json::from_str(r#"{"t":"stream-caps"}"#).unwrap();
    assert_eq!(
        parsed_defaults,
        DirectControlMsg::StreamCaps {
            tiled_codec: false,
            h264_codec: false,
            max_inflight: 0,
            lossless_settle: false,
            cursor_shape: false,
            text_focus: false,
            output_scale_permille: None,
        }
    );

    let shapes = [
        (RemoteCursorShape::Default, "default"),
        (RemoteCursorShape::Pointer, "pointer"),
        (RemoteCursorShape::Text, "text"),
        (RemoteCursorShape::Crosshair, "crosshair"),
        (RemoteCursorShape::Move, "move"),
        (RemoteCursorShape::EwResize, "ew-resize"),
        (RemoteCursorShape::NsResize, "ns-resize"),
        (RemoteCursorShape::NwseResize, "nwse-resize"),
        (RemoteCursorShape::NeswResize, "nesw-resize"),
        (RemoteCursorShape::Wait, "wait"),
        (RemoteCursorShape::Progress, "progress"),
        (RemoteCursorShape::NotAllowed, "not-allowed"),
        (RemoteCursorShape::Grab, "grab"),
        (RemoteCursorShape::Grabbing, "grabbing"),
        (RemoteCursorShape::None, "none"),
    ];
    for (shape, expected_name) in shapes {
        let msg = DirectControlMsg::CursorShape { shape };
        let val = serde_json::to_value(&msg).unwrap();
        assert_eq!(val["t"], "cursor-shape");
        assert_eq!(val["shape"], expected_name);
        assert_eq!(serde_json::from_value::<DirectControlMsg>(val).unwrap(), msg);
    }
}

#[test]
fn directional_cipher_seal_into_matches_seal_byte_for_byte_with_buffer_reuse() {
    let key = [0x5Au8; 32];
    let mut tx_alloc = DirectionalCipher::new(key);
    let mut tx_into = DirectionalCipher::new(key);
    let mut rx = DirectionalCipher::new(key);

    let mut scratch = Vec::with_capacity(256);
    let initial_ptr = scratch.as_ptr();
    let initial_cap = scratch.capacity();

    for (ch, payload) in [
        (CHAN_CONTROL, b"{\"t\":\"stream-caps\"}".as_slice()),
        (CHAN_VIDEO, &[0x11u8; 128]),
        (CHAN_INPUT, b"{\"t\":\"reset\"}".as_slice()),
    ] {
        let expected = tx_alloc.seal(ch, payload).unwrap();
        tx_into.seal_into(ch, payload, &mut scratch).unwrap();
        assert_eq!(scratch, expected);
        assert_eq!(scratch.as_ptr(), initial_ptr, "scratch buffer must not reallocate");
        assert_eq!(scratch.capacity(), initial_cap);

        let (got_ch, got_payload) = rx.open(&scratch).unwrap();
        assert_eq!(got_ch, ch);
        assert_eq!(got_payload, payload);
    }
}

#[test]
fn terminal_wire_header_mode_permissions_and_control_messages_contract() {
    assert_eq!(CHAN_TERMINAL, 0x06);

    // 1. TerminalDataHeader binary wire contract: [id_len: u8 (1..=255)] [id_utf8] [raw_pty_bytes]
    let hdr = TerminalDataHeader {
        id: "tab-01".to_string(),
    };
    let mut encoded = Vec::new();
    hdr.encode(&mut encoded).expect("encode TerminalDataHeader");
    assert_eq!(encoded, b"\x06tab-01");
    encoded.extend_from_slice(b"echo hello\r\n");

    let (dec_hdr, pty_bytes) = TerminalDataHeader::decode(&encoded).expect("decode terminal frame");
    assert_eq!(dec_hdr, hdr);
    assert_eq!(pty_bytes, b"echo hello\r\n");

    // Empty PTY payload after valid header is valid.
    let mut hdr_only = Vec::new();
    hdr.encode(&mut hdr_only).unwrap();
    let (dec_empty, tail_empty) = TerminalDataHeader::decode(&hdr_only).unwrap();
    assert_eq!(dec_empty, hdr);
    assert!(tail_empty.is_empty());

    // 255-byte boundary ID succeeds; 0-byte and 256-byte IDs fail.
    let max_id = "x".repeat(255);
    let mut max_buf = Vec::new();
    TerminalDataHeader { id: max_id.clone() }
        .encode(&mut max_buf)
        .expect("255-byte terminal id");
    max_buf.push(0x07);
    let (dec_max, tail_max) = TerminalDataHeader::decode(&max_buf).unwrap();
    assert_eq!(dec_max.id, max_id);
    assert_eq!(tail_max, &[0x07]);

    assert!(TerminalDataHeader { id: String::new() }
        .encode(&mut Vec::new())
        .is_err());
    assert!(TerminalDataHeader {
        id: "x".repeat(256),
    }
    .encode(&mut Vec::new())
    .is_err());

    // Malformed / truncated / non-UTF8 frames rejected.
    assert!(TerminalDataHeader::decode(&[]).is_err());
    assert!(TerminalDataHeader::decode(&[0]).is_err());
    assert!(TerminalDataHeader::decode(&[4, b'a', b'b']).is_err());
    assert!(TerminalDataHeader::decode(&[2, 0xff, 0xfe, b'x']).is_err());

    // 2. SessionMode::Terminal JSON + connect link round-trip.
    assert_eq!(
        serde_json::to_string(&SessionMode::Terminal).unwrap(),
        "\"terminal\""
    );
    assert_eq!(
        serde_json::from_str::<SessionMode>("\"terminal\"").unwrap(),
        SessionMode::Terminal
    );
    let link_data = ConnectLinkData {
        addr: "192.168.1.50:21120".to_string(),
        fingerprint: Some("a1b2c3d4e5f60718".to_string()),
        mode: Some(SessionMode::Terminal),
        ..Default::default()
    };
    let iwr_link = build_connect_link(&link_data, LinkScheme::Iwr);
    assert!(iwr_link.contains("mode=terminal"), "got {iwr_link}");
    assert_eq!(parse_connect_link(&iwr_link), Some(link_data.clone()));

    let web_link = build_connect_link(
        &link_data,
        LinkScheme::WebOrigin("https://viewer.example.com".to_string()),
    );
    assert!(web_link.contains("mode=terminal"), "got {web_link}");
    assert_eq!(parse_connect_link(&web_link), Some(link_data));

    // 3. Permissions legacy JSON upgrade defaults `terminal` to true; HostCapabilities defaults `terminal` to false.
    assert!(Permissions::default().terminal);
    let legacy_perms: Permissions =
        serde_json::from_str(r#"{"control":true,"clipboard":true,"files":false}"#)
            .expect("legacy Permissions without terminal field");
    assert!(legacy_perms.terminal);
    assert!(!legacy_perms.audio);

    let explicit_false_perms: Permissions = serde_json::from_str(
        r#"{"control":true,"clipboard":true,"files":true,"audio":false,"terminal":false}"#,
    )
    .unwrap();
    assert!(!explicit_false_perms.terminal);

    let legacy_caps: HostCapabilities = serde_json::from_str(
        r#"{"virtualDisplay":false,"virtualDisplayDriver":"none","privacyCurtain":false,"windowWorkbench":false}"#,
    )
    .unwrap();
    assert!(!legacy_caps.terminal);

    // 4. Exact JSON wire serialization & round-trip of all 5 DirectControlMsg::Term* variants.
    let cases: [(DirectControlMsg, serde_json::Value); 8] = [
        (
            DirectControlMsg::TermOpen {
                id: "t1".to_string(),
                cols: 80,
                rows: 24,
                cwd: None,
            },
            serde_json::json!({ "t": "term-open", "id": "t1", "cols": 80, "rows": 24 }),
        ),
        (
            DirectControlMsg::TermOpen {
                id: "t2".to_string(),
                cols: 120,
                rows: 40,
                cwd: Some("/tmp".to_string()),
            },
            serde_json::json!({ "t": "term-open", "id": "t2", "cols": 120, "rows": 40, "cwd": "/tmp" }),
        ),
        (
            DirectControlMsg::TermReady {
                id: "t1".to_string(),
                ok: true,
                shell: Some("/bin/zsh".to_string()),
                error: None,
            },
            serde_json::json!({ "t": "term-ready", "id": "t1", "ok": true, "shell": "/bin/zsh" }),
        ),
        (
            DirectControlMsg::TermReady {
                id: "t1".to_string(),
                ok: false,
                shell: None,
                error: Some("terminal permission denied".to_string()),
            },
            serde_json::json!({ "t": "term-ready", "id": "t1", "ok": false, "error": "terminal permission denied" }),
        ),
        (
            DirectControlMsg::TermResize {
                id: "t1".to_string(),
                cols: 132,
                rows: 43,
            },
            serde_json::json!({ "t": "term-resize", "id": "t1", "cols": 132, "rows": 43 }),
        ),
        (
            DirectControlMsg::TermClose {
                id: "t1".to_string(),
            },
            serde_json::json!({ "t": "term-close", "id": "t1" }),
        ),
        (
            DirectControlMsg::TermExit {
                id: "t1".to_string(),
                exit_code: Some(0),
                reason: None,
            },
            serde_json::json!({ "t": "term-exit", "id": "t1", "exitCode": 0 }),
        ),
        (
            DirectControlMsg::TermExit {
                id: "t1".to_string(),
                exit_code: None,
                reason: Some("sighup".to_string()),
            },
            serde_json::json!({ "t": "term-exit", "id": "t1", "reason": "sighup" }),
        ),
    ];

    for (msg, expected_json) in cases {
        let actual_json = serde_json::to_value(&msg).expect("serialize DirectControlMsg::Term*");
        assert_eq!(actual_json, expected_json);
        let parsed: DirectControlMsg =
            serde_json::from_value(expected_json).expect("deserialize DirectControlMsg::Term*");
        assert_eq!(parsed, msg);
    }
}

#[test]
fn auth_resume_and_auth_result_resume_token_wire_contract() {
    let token = "a".repeat(64);
    let cases = [
        (
            DirectControlMsg::AuthResume {
                token: token.clone(),
            },
            serde_json::json!({
                "t": "auth-resume",
                "token": token,
            }),
        ),
        (
            DirectControlMsg::AuthResult {
                ok: true,
                permissions: Some(Permissions::default()),
                host_info: None,
                reason: None,
                retry: None,
                remaining: None,
                resume_token: Some(token.clone()),
            },
            serde_json::json!({
                "t": "auth-result",
                "ok": true,
                "permissions": {
                    "control": true,
                    "clipboard": true,
                    "files": true,
                    "audio": true,
                    "terminal": true,
                },
                "resumeToken": token,
            }),
        ),
        (
            DirectControlMsg::AuthResult {
                ok: false,
                permissions: None,
                host_info: None,
                reason: Some(AuthFailReason::Rejected),
                retry: Some(true),
                remaining: None,
                resume_token: None,
            },
            serde_json::json!({
                "t": "auth-result",
                "ok": false,
                "reason": "rejected",
                "retry": true,
            }),
        ),
    ];

    for (msg, expected_json) in cases {
        let actual_json = serde_json::to_value(&msg).expect("serialize auth msg");
        assert_eq!(actual_json, expected_json);
        let parsed: DirectControlMsg =
            serde_json::from_value(expected_json).expect("deserialize auth msg");
        assert_eq!(parsed, msg);
    }

    // Legacy auth-result JSON without resumeToken still decodes with resume_token = None.
    let legacy: DirectControlMsg =
        serde_json::from_str(r#"{"t":"auth-result","ok":true}"#).expect("decode legacy auth-result");
    assert_eq!(
        legacy,
        DirectControlMsg::AuthResult {
            ok: true,
            permissions: None,
            host_info: None,
            reason: None,
            retry: None,
            remaining: None,
            resume_token: None,
        }
    );
}

#[test]
fn auto_lock_policy_remote_unlock_capabilities_and_messages_round_trip() {
    assert_eq!(AutoLockPolicy::default(), AutoLockPolicy::Always);
    for (policy, expected) in [
        (AutoLockPolicy::Auto, "\"auto\""),
        (AutoLockPolicy::Always, "\"always\""),
        (AutoLockPolicy::IfWasLocked, "\"if_was_locked\""),
        (AutoLockPolicy::Never, "\"never\""),
    ] {
        assert_eq!(serde_json::to_string(&policy).unwrap(), expected);
        assert_eq!(
            serde_json::from_str::<AutoLockPolicy>(expected).unwrap(),
            policy
        );
    }

    assert_eq!(PrivacyCurtainPolicy::default(), PrivacyCurtainPolicy::Auto);
    for (policy, expected) in [
        (PrivacyCurtainPolicy::Off, "\"off\""),
        (PrivacyCurtainPolicy::Auto, "\"auto\""),
        (PrivacyCurtainPolicy::Always, "\"always\""),
    ] {
        assert_eq!(serde_json::to_string(&policy).unwrap(), expected);
        assert_eq!(
            serde_json::from_str::<PrivacyCurtainPolicy>(expected).unwrap(),
            policy
        );
    }

    let legacy_caps: HostCapabilities = serde_json::from_str(
        r#"{"virtualDisplay":false,"virtualDisplayDriver":"none","privacyCurtain":false,"windowWorkbench":false}"#,
    )
    .unwrap();
    assert_eq!(legacy_caps.remote_unlock, None);
    assert_eq!(legacy_caps.winlogon_service, None);

    let full_caps = HostCapabilities {
        virtual_display: false,
        virtual_display_driver: VirtualDisplayDriver::None,
        privacy_curtain: false,
        window_workbench: false,
        snug_companion: false,
        terminal: true,
        remote_unlock: Some(true),
        winlogon_service: Some(true),
        app_launcher: Some(true),
    };
    let caps_json = serde_json::to_value(&full_caps).unwrap();
    assert_eq!(caps_json["remoteUnlock"], true);
    assert_eq!(caps_json["winlogonService"], true);
    assert_eq!(caps_json["appLauncher"], true);
    assert_eq!(
        serde_json::from_value::<HostCapabilities>(caps_json).unwrap(),
        full_caps
    );

    let cases: [(DirectControlMsg, serde_json::Value); 5] = [
        (
            DirectControlMsg::ScreenLockState {
                locked: true,
                can_unlock: true,
                requires_service: Some(false),
                remaining_attempts: Some(5),
            },
            serde_json::json!({
                "t": "screen-lock-state",
                "locked": true,
                "canUnlock": true,
                "requiresService": false,
                "remainingAttempts": 5,
            }),
        ),
        (
            DirectControlMsg::ScreenLockState {
                locked: false,
                can_unlock: false,
                requires_service: None,
                remaining_attempts: None,
            },
            serde_json::json!({
                "t": "screen-lock-state",
                "locked": false,
                "canUnlock": false,
            }),
        ),
        (
            DirectControlMsg::UnlockOs {
                password: "my-os-password".to_string(),
            },
            serde_json::json!({
                "t": "unlock-os",
                "password": "my-os-password",
            }),
        ),
        (
            DirectControlMsg::UnlockOsResult {
                ok: true,
                locked: false,
                remaining_attempts: 5,
                error: None,
            },
            serde_json::json!({
                "t": "unlock-os-result",
                "ok": true,
                "locked": false,
                "remainingAttempts": 5,
            }),
        ),
        (
            DirectControlMsg::UnlockOsResult {
                ok: false,
                locked: true,
                remaining_attempts: 2,
                error: Some("bad_credentials".to_string()),
            },
            serde_json::json!({
                "t": "unlock-os-result",
                "ok": false,
                "locked": true,
                "remainingAttempts": 2,
                "error": "bad_credentials",
            }),
        ),
    ];

    for (msg, expected_json) in cases {
        let actual = serde_json::to_value(&msg).unwrap();
        assert_eq!(actual, expected_json);
        let decoded: DirectControlMsg = serde_json::from_value(expected_json).unwrap();
        assert_eq!(decoded, msg);
    }
}

#[test]
fn audio_frame_header_and_stereo_ima_adpcm_round_trip_and_snr() {
    assert_eq!(CHAN_AUDIO, 0x08);
    assert_eq!(AUDIO_CODEC_IMA_ADPCM, 1);
    assert_eq!(AUDIO_CODEC_PCM_S16LE, 2);
    assert_eq!(AUDIO_HEADER_BYTES, 10);
    assert!(Permissions::default().audio);

    // 1. AudioFrameHeader exact little-endian 10-byte wire layout & validation.
    let hdr = AudioFrameHeader {
        codec: AUDIO_CODEC_IMA_ADPCM,
        channels: 2,
        sample_rate: 48_000,
        frame_count: 960,
        seq: 0x1234,
    };
    let encoded_hdr = hdr.encode();
    assert_eq!(encoded_hdr.len(), 10);
    assert_eq!(encoded_hdr[0], 1);
    assert_eq!(encoded_hdr[1], 2);
    assert_eq!(&encoded_hdr[2..6], &48_000u32.to_le_bytes());
    assert_eq!(&encoded_hdr[6..8], &960u16.to_le_bytes());
    assert_eq!(&encoded_hdr[8..10], &0x1234u16.to_le_bytes());

    let (dec_hdr, tail) = AudioFrameHeader::decode(&encoded_hdr).expect("decode 10-byte header");
    assert_eq!(dec_hdr, hdr);
    assert!(tail.is_empty());

    assert!(AudioFrameHeader::decode(&encoded_hdr[..9]).is_err());
    let mut bad_codec = encoded_hdr;
    bad_codec[0] = 9;
    assert!(AudioFrameHeader::decode(&bad_codec).is_err());
    let mut bad_ch = encoded_hdr;
    bad_ch[1] = 6;
    assert!(AudioFrameHeader::decode(&bad_ch).is_err());
    let mut bad_rate = encoded_hdr;
    bad_rate[2..6].copy_from_slice(&0u32.to_le_bytes());
    assert!(AudioFrameHeader::decode(&bad_rate).is_err());
    let mut zero_frames = encoded_hdr;
    zero_frames[6..8].copy_from_slice(&0u16.to_le_bytes());
    assert!(AudioFrameHeader::decode(&zero_frames).is_err());
    let mut too_many_frames = encoded_hdr;
    too_many_frames[6..8].copy_from_slice(&4097u16.to_le_bytes());
    assert!(AudioFrameHeader::decode(&too_many_frames).is_err());

    // 2. Stereo 440Hz / 880Hz sine wave IMA ADPCM round-trip across two consecutive chunks.
    let make_chunk = |chunk_idx: usize| -> Vec<i16> {
        let mut pcm = Vec::with_capacity(960 * 2);
        for i in 0..960 {
            let t = ((chunk_idx * 960 + i) as f64) / 48_000.0;
            let l = (12_000.0 * (2.0 * std::f64::consts::PI * 440.0 * t).sin()).round() as i16;
            let r = (10_000.0 * (2.0 * std::f64::consts::PI * 880.0 * t).sin()).round() as i16;
            pcm.push(l);
            pcm.push(r);
        }
        pcm
    };

    let mut step_hint = (0u8, 0u8);
    let pcm1 = make_chunk(0);
    let pcm2 = make_chunk(1);

    let pkt1 = encode_audio_packet(48_000, 1, &pcm1, &mut step_hint);
    assert_ne!(step_hint, (0, 0), "step_hint should advance after encoding");
    let pkt2 = encode_audio_packet(48_000, 2, &pcm2, &mut step_hint);

    // Exact wire packet size: 10-byte header + 8-byte stereo IMA state + 959 packed nibble bytes = 977 bytes.
    assert_eq!(pkt1.len(), 10 + 967);
    assert_eq!(pkt2.len(), 10 + 967);

    // Decode chunk 2 completely independently (without chunk 1!) to prove self-contained packets.
    let (h2, p2) = AudioFrameHeader::decode(&pkt2).expect("decode pkt2 header");
    assert_eq!(h2.codec, AUDIO_CODEC_IMA_ADPCM);
    assert_eq!(h2.channels, 2);
    assert_eq!(h2.sample_rate, 48_000);
    assert_eq!(h2.frame_count, 960);
    assert_eq!(h2.seq, 2);

    let dec2 = decode_ima_adpcm_stereo(p2, usize::from(h2.frame_count)).expect("decode pkt2 adpcm");
    assert_eq!(dec2.len(), pcm2.len());
    // First stereo frame matches verbatim.
    assert_eq!(dec2[0], pcm2[0]);
    assert_eq!(dec2[1], pcm2[1]);

    // Verify high SNR (> 30 dB) on stereo sine wave.
    let mut sig_pow = 0.0f64;
    let mut err_pow = 0.0f64;
    for (&orig, &dec) in pcm2.iter().zip(dec2.iter()) {
        let s = f64::from(orig);
        let e = f64::from(orig) - f64::from(dec);
        sig_pow += s * s;
        err_pow += e * e;
    }
    let snr_db = 10.0 * (sig_pow / err_pow.max(1e-9)).log10();
    assert!(snr_db > 30.0, "expected IMA ADPCM SNR > 30 dB, got {snr_db:.2} dB");

    // Verify encode_ima_adpcm_stereo nibble packing: low nibble = Left, high nibble = Right.
    let mut hint = (0u8, 0u8);
    let tiny = vec![0i16, 0i16, 10_000i16, -10_000i16];
    let tiny_enc = encode_ima_adpcm_stereo(&tiny, &mut hint);
    assert_eq!(tiny_enc.len(), 9);
    let tiny_dec = decode_ima_adpcm_stereo(&tiny_enc, 2).unwrap();
    assert_eq!(tiny_dec[0], 0);
    assert_eq!(tiny_dec[1], 0);
    assert!(tiny_dec[2] > 0, "left sample must decode positive");
    assert!(tiny_dec[3] < 0, "right sample must decode negative");
    assert!(decode_ima_adpcm_stereo(&tiny_enc[..8], 2).is_err());
}

#[test]
fn keyboard_popup_mode_normalized_rect_and_text_input_focus_round_trip() {
    assert_eq!(KeyboardPopupMode::default(), KeyboardPopupMode::Auto);
    for (mode, expected) in [
        (KeyboardPopupMode::Auto, "\"auto\""),
        (KeyboardPopupMode::Pill, "\"pill\""),
        (KeyboardPopupMode::Manual, "\"manual\""),
    ] {
        assert_eq!(serde_json::to_string(&mode).unwrap(), expected);
        assert_eq!(serde_json::from_str::<KeyboardPopupMode>(expected).unwrap(), mode);
    }

    let rect = NormalizedRect {
        x: 0.125,
        y: 0.25,
        width: 0.5,
        height: 0.04,
    };
    let rect_json = serde_json::to_value(rect).unwrap();
    assert_eq!(rect_json["x"], 0.125);
    assert_eq!(rect_json["y"], 0.25);
    assert_eq!(rect_json["width"], 0.5);
    assert_eq!(rect_json["height"], 0.04);
    assert_eq!(serde_json::from_value::<NormalizedRect>(rect_json).unwrap(), rect);

    let msg_editable = DirectControlMsg::TextInputFocus {
        editable: true,
        element_id: Some("ax:123:AXTextField:10:20:300x32".to_string()),
        caret_rect: Some(rect),
    };
    let val_editable = serde_json::to_value(&msg_editable).unwrap();
    assert_eq!(val_editable["t"], "text-input-focus");
    assert_eq!(val_editable["editable"], true);
    assert_eq!(val_editable["elementId"], "ax:123:AXTextField:10:20:300x32");
    assert_eq!(val_editable["caretRect"]["width"], 0.5);
    assert_eq!(
        serde_json::from_value::<DirectControlMsg>(val_editable).unwrap(),
        msg_editable
    );

    let msg_non_editable = DirectControlMsg::TextInputFocus {
        editable: false,
        element_id: None,
        caret_rect: None,
    };
    let raw_non_editable = serde_json::to_string(&msg_non_editable).unwrap();
    assert!(!raw_non_editable.contains("elementId"));
    assert!(!raw_non_editable.contains("caretRect"));
    assert_eq!(
        serde_json::from_str::<DirectControlMsg>(&raw_non_editable).unwrap(),
        msg_non_editable
    );
    assert_eq!(
        serde_json::from_str::<DirectControlMsg>(r#"{"t":"text-input-focus","editable":false}"#)
            .unwrap(),
        msg_non_editable
    );
}

#[test]
fn host_auth_dialog_messages_round_trip_and_match_camel_case_wire_contract() {
    assert_eq!(HOST_AUTH_DIALOG_IMAGE_MAX_BASE64_LEN, 512 * 1024);

    let state_active = DirectControlMsg::HostAuthDialogState {
        active: true,
        dialog_id: Some(42),
        owner: Some("coreautha".to_string()),
        width: Some(420),
        height: Some(260),
        image_jpeg_base64: Some("/9j/4AAQSkZJRg==".to_string()),
        can_interact: true,
        screen_recording_permitted: Some(true),
    };
    let state_json = serde_json::to_value(&state_active).unwrap();
    assert_eq!(state_json["t"], "host-auth-dialog-state");
    assert_eq!(state_json["active"], true);
    assert_eq!(state_json["dialogId"], 42);
    assert_eq!(state_json["owner"], "coreautha");
    assert_eq!(state_json["width"], 420);
    assert_eq!(state_json["height"], 260);
    assert_eq!(state_json["imageJpegBase64"], "/9j/4AAQSkZJRg==");
    assert_eq!(state_json["canInteract"], true);
    assert_eq!(state_json["screenRecordingPermitted"], true);
    assert_eq!(
        serde_json::from_value::<DirectControlMsg>(state_json).unwrap(),
        state_active
    );

    let state_inactive = DirectControlMsg::HostAuthDialogState {
        active: false,
        dialog_id: None,
        owner: None,
        width: None,
        height: None,
        image_jpeg_base64: None,
        can_interact: false,
        screen_recording_permitted: None,
    };
    let inactive_str = serde_json::to_string(&state_inactive).unwrap();
    assert!(!inactive_str.contains("dialogId"));
    assert!(!inactive_str.contains("imageJpegBase64"));
    assert!(!inactive_str.contains("screenRecordingPermitted"));
    assert_eq!(
        serde_json::from_str::<DirectControlMsg>(&inactive_str).unwrap(),
        state_inactive
    );

    for (op, expected_kind) in [
        (HostAuthDialogOp::Click { nx: 0.5, ny: 0.75 }, "click"),
        (
            HostAuthDialogOp::SubmitText {
                text: "s3cr3t".to_string(),
                press_enter: true,
            },
            "submitText",
        ),
        (
            HostAuthDialogOp::Key {
                key: HostAuthDialogKey::Escape,
            },
            "key",
        ),
    ] {
        let action = DirectControlMsg::HostAuthDialogAction {
            req_id: "auth-act-1".to_string(),
            dialog_id: Some(42),
            op,
        };
        let v = serde_json::to_value(&action).unwrap();
        assert_eq!(v["t"], "host-auth-dialog-action");
        assert_eq!(v["reqId"], "auth-act-1");
        assert_eq!(v["dialogId"], 42);
        assert_eq!(v["op"]["kind"], expected_kind);
        assert_eq!(serde_json::from_value::<DirectControlMsg>(v).unwrap(), action);
    }

    let submit_default: DirectControlMsg = serde_json::from_str(
        r#"{"t":"host-auth-dialog-action","reqId":"r2","op":{"kind":"submitText","text":"pw"}}"#,
    )
    .unwrap();
    assert_eq!(
        submit_default,
        DirectControlMsg::HostAuthDialogAction {
            req_id: "r2".to_string(),
            dialog_id: None,
            op: HostAuthDialogOp::SubmitText {
                text: "pw".to_string(),
                press_enter: false,
            },
        }
    );

    // Invalid key variant must fail deserialization.
    assert!(serde_json::from_str::<DirectControlMsg>(
        r#"{"t":"host-auth-dialog-action","reqId":"r3","op":{"kind":"key","key":"delete"}}"#
    )
    .is_err());

    let res_ok = DirectControlMsg::HostAuthDialogActionResult {
        req_id: "auth-act-1".to_string(),
        ok: true,
        active: false,
        error: None,
    };
    let res_str = serde_json::to_string(&res_ok).unwrap();
    assert!(!res_str.contains("error"));
    assert_eq!(
        serde_json::from_str::<DirectControlMsg>(&res_str).unwrap(),
        res_ok
    );

    let res_err = DirectControlMsg::HostAuthDialogActionResult {
        req_id: "auth-act-2".to_string(),
        ok: false,
        active: true,
        error: Some("dialog_changed".to_string()),
    };
    let res_err_val = serde_json::to_value(&res_err).unwrap();
    assert_eq!(res_err_val["error"], "dialog_changed");
    assert_eq!(
        serde_json::from_value::<DirectControlMsg>(res_err_val).unwrap(),
        res_err
    );
}

#[test]
fn snug_clarity_workbench_actions_and_app_launcher_wire_parity() {
    for (clarity, expected) in [
        (VirtualDisplayClarity::Readable, "readable"),
        (VirtualDisplayClarity::Sharpest, "sharpest"),
    ] {
        let msg = DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Ensure,
            width: Some(1080),
            height: Some(1900),
            scale_factor: Some(2.0),
            preset: Some(VirtualDisplayPreset::Phone),
            clarity: Some(clarity),
        };
        let val = serde_json::to_value(&msg).unwrap();
        assert_eq!(val["t"], "virtual-display");
        assert_eq!(val["clarity"], expected);
        assert_eq!(serde_json::from_value::<DirectControlMsg>(val).unwrap(), msg);
    }

    // Legacy virtual-display without clarity deserializes cleanly with clarity: None.
    let legacy_vd: DirectControlMsg = serde_json::from_str(
        r#"{"t":"virtual-display","action":"resize","width":800,"height":600}"#,
    )
    .unwrap();
    assert_eq!(
        legacy_vd,
        DirectControlMsg::VirtualDisplay {
            action: VirtualDisplayAction::Resize,
            width: Some(800),
            height: Some(600),
            scale_factor: None,
            preset: None,
            clarity: None,
        }
    );

    for (action, expected) in [
        (WindowWorkbenchAction::SnugFit, "snug-fit"),
        (WindowWorkbenchAction::Restore, "restore"),
        (WindowWorkbenchAction::Close, "close"),
    ] {
        let msg = DirectControlMsg::WindowAction {
            window_id: "hwnd-42".to_string(),
            action,
        };
        let val = serde_json::to_value(&msg).unwrap();
        assert_eq!(val["t"], "window-action");
        assert_eq!(val["windowId"], "hwnd-42");
        assert_eq!(val["action"], expected);
        assert_eq!(serde_json::from_value::<DirectControlMsg>(val).unwrap(), msg);
    }

    let list_req = DirectControlMsg::AppList {
        req_id: "app-req-1".to_string(),
    };
    assert_eq!(
        serde_json::to_value(&list_req).unwrap(),
        serde_json::json!({ "t": "app-list", "reqId": "app-req-1" })
    );

    let list_res = DirectControlMsg::AppListResult {
        req_id: "app-req-1".to_string(),
        apps: Some(vec![
            RemoteAppInfo {
                id: "sys-explorer".to_string(),
                name: "文件资源管理器".to_string(),
                icon_data_url: Some("data:image/png;base64,iVBORw0KGgo=".to_string()),
                source: Some(RemoteAppSource::System),
            },
            RemoteAppInfo {
                id: "lnk-123".to_string(),
                name: "Visual Studio Code".to_string(),
                icon_data_url: None,
                source: Some(RemoteAppSource::StartMenu),
            },
        ]),
        error: None,
    };
    let list_val = serde_json::to_value(&list_res).unwrap();
    assert_eq!(list_val["t"], "app-list-result");
    assert_eq!(list_val["apps"][0]["source"], "system");
    assert_eq!(list_val["apps"][1]["source"], "start-menu");
    assert!(!list_val.as_object().unwrap().contains_key("error"));
    assert_eq!(
        serde_json::from_value::<DirectControlMsg>(list_val).unwrap(),
        list_res
    );

    let launch_req = DirectControlMsg::AppLaunch {
        req_id: "launch-1".to_string(),
        app_id: "sys-explorer".to_string(),
    };
    assert_eq!(
        serde_json::to_value(&launch_req).unwrap(),
        serde_json::json!({ "t": "app-launch", "reqId": "launch-1", "appId": "sys-explorer" })
    );

    let launch_res = DirectControlMsg::AppLaunchResult {
        req_id: "launch-1".to_string(),
        app_id: "sys-explorer".to_string(),
        ok: true,
        window_id: Some("hwnd-9001".to_string()),
        error: None,
    };
    let launch_val = serde_json::to_value(&launch_res).unwrap();
    assert_eq!(
        launch_val,
        serde_json::json!({
            "t": "app-launch-result",
            "reqId": "launch-1",
            "appId": "sys-explorer",
            "ok": true,
            "windowId": "hwnd-9001"
        })
    );
    assert_eq!(
        serde_json::from_value::<DirectControlMsg>(launch_val).unwrap(),
        launch_res
    );
}

#[test]
fn h264_video_frame_header_and_annex_b_payload_round_trip_and_validate_keyframe_order() {
    assert_eq!(VIDEO_CODEC_H264, 4);
    assert_eq!(H264_FLAG_KEYFRAME, 0x01);

    let keyframe_annex_b = [
        0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xc0, 0x1f, 0x8c, 0x68, // SPS (type 7)
        0x00, 0x00, 0x00, 0x01, 0x68, 0xce, 0x3c, 0x80,             // PPS (type 8)
        0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x21,             // IDR (type 5)
    ];
    let payload = encode_h264_video_payload(H264_FLAG_KEYFRAME, &keyframe_annex_b);
    let vh = VideoFrameHeader {
        codec: VIDEO_CODEC_H264,
        frame_seq: 512,
        width: 1920,
        height: 1080,
        ts_ms: 1_733_145_600_999,
    };
    let wire = vh.encode_frame(&payload);
    let (dec_vh, dec_tail) = VideoFrameHeader::decode(&wire).expect("decode VIDEO_CODEC_H264");
    assert_eq!(dec_vh, vh);
    let (flags, annex_b) = decode_h264_video_payload(dec_tail).expect("decode keyframe H264 payload");
    assert_eq!(flags, H264_FLAG_KEYFRAME);
    assert_eq!(annex_b, &keyframe_annex_b);

    // Non-IDR delta payload (flags = 0, NAL type 1)
    let delta_annex_b = [0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x02];
    let delta_payload = encode_h264_video_payload(0, &delta_annex_b);
    let (d_flags, d_annex_b) = decode_h264_video_payload(&delta_payload).expect("decode delta payload");
    assert_eq!(d_flags, 0);
    assert_eq!(d_annex_b, &delta_annex_b);

    // Keyframe missing SPS/PPS before IDR must be rejected.
    let idr_without_sps = encode_h264_video_payload(
        H264_FLAG_KEYFRAME,
        &[0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84],
    );
    assert!(decode_h264_video_payload(&idr_without_sps).is_err());

    // Keyframe with SPS placed AFTER IDR must be rejected.
    let sps_after_idr = encode_h264_video_payload(
        H264_FLAG_KEYFRAME,
        &[
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88,
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xc0, 0x1f,
            0x00, 0x00, 0x00, 0x01, 0x68, 0xce,
        ],
    );
    assert!(decode_h264_video_payload(&sps_after_idr).is_err());

    // Missing Annex-B start code or empty payload rejected.
    assert!(decode_h264_video_payload(&[]).is_err());
    assert!(decode_h264_video_payload(&[0x01, 0xAA, 0xBB, 0xCC, 0xDD]).is_err());
}

#[test]
fn relay_ws_endpoints_and_connect_links_round_trip_and_reject_bad_schemes() {
    use iwr_protocol::{
        build_relay_connect_endpoint, normalize_relay_base_url, normalize_ws_endpoint,
        try_build_connect_link,
    };

    assert_eq!(
        normalize_ws_endpoint("WS://Relay.Example.COM:21121/iwr-relay/connect?fp=A1B2C3D4E5F60718"),
        Some("ws://relay.example.com:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718".to_string())
    );
    assert_eq!(
        normalize_relay_base_url("wss://Relay.Example.COM:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718"),
        Some("wss://relay.example.com:21121".to_string())
    );
    assert_eq!(
        build_relay_connect_endpoint("wss://relay.example.com:21121/", "A1B2C3D4E5F60718"),
        Some("wss://relay.example.com:21121/iwr-relay/connect?fp=a1b2c3d4e5f60718".to_string())
    );

    for bad in [
        "http://relay.example.com:21121",
        "https://relay.example.com:21121",
        "javascript:alert(1)",
        "ws://user:pass@relay.example.com:21121",
        "ws://user@relay.example.com:21121",
        "ws://relay.example.com:21121#frag",
        "ws://relay.example.com:21121/../etc/passwd",
        "ws://relay.example.com:21121/iwr-direct?fp=nothex",
        "ws://123456789:21121",
    ] {
        assert_eq!(normalize_ws_endpoint(bad), None, "must reject {bad:?}");
        assert_eq!(
            normalize_host_addr(bad, DEFAULT_DIRECT_PORT),
            None,
            "normalize_host_addr must reject {bad:?}"
        );
    }

    let with_relay = ConnectLinkData {
        addr: "192.168.1.50:21120".to_string(),
        alt_addrs: vec!["100.64.0.8:21120".to_string()],
        relay: Some("wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237f75a6".to_string()),
        fingerprint: Some("03396219237f75a6".to_string()),
        password: Some("ab12cd".to_string()),
        mode: Some(SessionMode::Control),
        virtual_display: Some(VirtualDisplayPreset::Auto),
        privacy: Some(false),
    };
    let built = build_connect_link(&with_relay, LinkScheme::Iwr);
    assert!(built.contains("relay=wss%3A%2F%2Frelay.example.com%3A21121"));
    assert_eq!(parse_connect_link(&built), Some(with_relay));

    assert!(try_build_connect_link(
        &ConnectLinkData {
            addr: "192.168.1.50:21120".to_string(),
            relay: Some("http://evil.com:21121".to_string()),
            ..Default::default()
        },
        LinkScheme::Iwr
    )
    .is_err());

    assert_eq!(
        parse_connect_link("wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237F75A6"),
        Some(ConnectLinkData {
            addr: "wss://relay.example.com:21121/iwr-relay/connect?fp=03396219237f75a6".to_string(),
            fingerprint: Some("03396219237f75a6".to_string()),
            ..Default::default()
        })
    );
}

#[test]
fn input_event_pen_round_trips_camel_case_wire_contract_across_all_phases() {
    use iwr_protocol::PenPhase;

    for (phase, expected_phase_str) in [
        (PenPhase::Hover, "hover"),
        (PenPhase::Down, "down"),
        (PenPhase::Move, "move"),
        (PenPhase::Up, "up"),
        (PenPhase::Cancel, "cancel"),
    ] {
        let evt = InputEvent::Pen {
            phase,
            x: 0.25,
            y: 0.75,
            pressure: 0.5,
            tilt_x: -15,
            tilt_y: 30,
            twist: 270,
            eraser: true,
            barrel: false,
        };
        let val = serde_json::to_value(&evt).expect("serialize InputEvent::Pen");
        assert_eq!(val["t"], "pen");
        assert_eq!(val["phase"], expected_phase_str);
        assert_eq!(val["x"], 0.25);
        assert_eq!(val["y"], 0.75);
        assert_eq!(val["pressure"], 0.5);
        assert_eq!(val["tiltX"], -15);
        assert_eq!(val["tiltY"], 30);
        assert_eq!(val["twist"], 270);
        assert_eq!(val["eraser"], true);
        assert_eq!(val["barrel"], false);
        assert!(val.get("tilt_x").is_none(), "must use camelCase tiltX");
        assert!(val.get("tilt_y").is_none(), "must use camelCase tiltY");

        let json_str = serde_json::to_string(&evt).expect("encode pen JSON");
        let parsed: InputEvent = serde_json::from_str(&json_str).expect("decode pen JSON");
        assert_eq!(parsed, evt);
    }

    assert!(
        serde_json::from_str::<InputEvent>(
            r#"{"t":"pen","phase":"unknown","x":0.5,"y":0.5,"pressure":0.5,"tiltX":0,"tiltY":0,"twist":0,"eraser":false,"barrel":false}"#
        )
        .is_err(),
        "invalid PenPhase string must fail deserialization"
    );
}
